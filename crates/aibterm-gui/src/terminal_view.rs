//! Styled VT cell-grid renderer, mouse selection, scrollback, and cursor painting.

use crate::input::to_key_mods;
use crate::links::Link;
use crate::prefs::CursorStyle;
use crate::rpc::PaneScreen;
use crate::theme::ThemePalette;
use aibterm_core::{
    KeyMods, MouseAction, MouseButton, ScrollAction, SessionId, StyledRow, StyledScreen,
    TerminalMouseEvent, STYLE_BOLD, STYLE_FAINT, STYLE_INVERSE, STYLE_INVISIBLE, STYLE_OVERLINE,
    STYLE_STRIKETHROUGH, STYLE_UNDERLINE,
};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Sense, Stroke, StrokeKind,
    Ui, Vec2,
};

/// Monospace cell metrics calibrated from painted text advance.
#[derive(Debug, Clone)]
pub struct CellMetrics {
    pub w: f32,
    pub h: f32,
    pub font: FontId,
}

impl CellMetrics {
    pub fn from_ui(ui: &Ui, size: f32) -> Self {
        let font = FontId::new(size, FontFamily::Monospace);
        let sample_w = ui
            .painter()
            .layout_no_wrap("0123456789".to_string(), font.clone(), Color32::WHITE)
            .size()
            .x;
        let w = (sample_w / 10.0).max(5.0);
        let h = (ui.fonts(|f| f.row_height(&font)) * 1.12)
            .ceil()
            .max((size * 1.2).ceil());
        Self { w, h, font }
    }

    pub fn grid_size(&self, rect: Rect) -> (u16, u16) {
        let cols = ((rect.width() - 10.0) / self.w).floor().clamp(20.0, 300.0) as u16;
        let rows = ((rect.height() - 6.0) / self.h).floor().clamp(5.0, 120.0) as u16;
        (cols, rows)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectionRange {
    pub session_id: SessionId,
    pub anchor: (u16, u16),
    pub head: (u16, u16),
    pub dragging: bool,
}

impl SelectionRange {
    pub fn normalized(&self) -> ((u16, u16), (u16, u16)) {
        let a = (self.anchor.1, self.anchor.0);
        let b = (self.head.1, self.head.0);
        if a <= b {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head && !self.dragging
    }

    pub fn row_cols(&self, row: u16, max_col: u16) -> Option<(u16, u16)> {
        let ((c0, r0), (c1, r1)) = self.normalized();
        if row < r0 || row > r1 {
            return None;
        }
        let start = if row == r0 { c0 } else { 0 };
        let end = if row == r1 { c1 } else { max_col };
        (start <= end).then_some((start, end))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalContextAction {
    CopySelection,
    CopyScreen,
    Paste,
    ClearScreen,
    SplitRight,
    SplitDown,
    Checkpoint,
    Restart,
    Kill,
}

pub struct TerminalPaintParams<'a> {
    pub cwd: &'a str,
    pub session_id: SessionId,
    pub focus_id: Option<egui::Id>,
    pub screen: &'a PaneScreen,
    pub alive: bool,
    pub focused: bool,
    pub has_selection: bool,
    pub selection: Option<SelectionRange>,
    pub cursor_style: CursorStyle,
    pub blink_hz: f64,
    pub font_size: f32,
    pub theme: &'a ThemePalette,
    pub scroll_accum: &'a mut f32,
}

pub struct TerminalPaneResult {
    pub grid_size: (u16, u16),
    pub cell_px: (u32, u32),
    pub pane_rect: Rect,
    pub cursor_rect: Rect,
    pub clicked: bool,
    pub scroll_action: Option<ScrollAction>,
    pub alt_scroll_bytes: Option<String>,
    pub mouse_events: Vec<TerminalMouseEvent>,
    pub context_action: Option<TerminalContextAction>,
    pub updated_selection: Option<Option<SelectionRange>>,
    pub restart_clicked: bool,
    pub close_clicked: bool,
}

pub fn paint_terminal_pane(ui: &mut Ui, params: TerminalPaintParams<'_>) -> TerminalPaneResult {
    let rect = ui.available_rect_before_wrap();
    ui.advance_cursor_after_rect(rect);
    let widget_id = params
        .focus_id
        .unwrap_or_else(|| ui.make_persistent_id(("term_pane", params.session_id)));
    let sense = ui.interact(rect, widget_id, Sense::click_and_drag());
    let cells = CellMetrics::from_ui(ui, params.font_size);
    let grid_size = cells.grid_size(rect);
    let cell_px = (
        cells.w.round().max(1.0) as u32,
        cells.h.round().max(1.0) as u32,
    );
    let origin = rect.min + Vec2::new(4.0, 3.0);

    let bg_color = params
        .screen
        .styled
        .default_bg
        .map(|[r, g, b]| Color32::from_rgb(r, g, b))
        .unwrap_or(params.theme.term_bg);
    let fg_default = params
        .screen
        .styled
        .default_fg
        .map(|[r, g, b]| Color32::from_rgb(r, g, b))
        .unwrap_or(params.theme.term_fg);

    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::ZERO, bg_color);

    let shift_held = ui.input(|i| i.modifiers.shift);
    // Capture once on press. The pointer moves into the popup and the PTY
    // can replace its contents before the user chooses an action.
    let key = widget_id.with(("link", params.session_id));
    let pressed = ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Secondary));
    if pressed && sense.hovered() {
        let link = ui
            .input(|i| i.pointer.press_origin().or(i.pointer.interact_pos()))
            .and_then(|p| {
                if p.x < origin.x || p.y < origin.y {
                    return None;
                }
                let col = ((p.x - origin.x) / cells.w) as u16;
                let row = ((p.y - origin.y) / cells.h) as u16;
                link_at(&params.screen.styled, row, col, params.cwd)
            });
        ui.data_mut(|d| d.insert_temp(key, link));
    }
    let menu_open = sense.context_menu_opened();
    let local_link =
        (menu_open || sense.secondary_clicked() || ui.input(|i| i.pointer.secondary_down()))
            && ui.data(|d| d.get_temp::<Option<Link>>(key).flatten().is_some());
    let track_mouse =
        params.screen.styled.mouse_tracking && !shift_held && !local_link && !menu_open;
    let mut mouse_events = Vec::new();
    let mut updated_selection: Option<Option<SelectionRange>> = None;

    if track_mouse {
        mouse_events.extend(collect_vt_mouse_events(
            ui,
            rect,
            origin,
            &cells,
            params.scroll_accum,
            widget_id,
        ));
    } else {
        let pointer_cell = sense
            .interact_pointer_pos()
            .or_else(|| ui.ctx().pointer_latest_pos())
            .map(|p| {
                let col = ((p.x - origin.x) / cells.w).floor().max(0.0) as u16;
                let row = ((p.y - origin.y) / cells.h).floor().max(0.0) as u16;
                (
                    col.min(grid_size.0.saturating_sub(1)),
                    row.min(grid_size.1.saturating_sub(1)),
                )
            });

        if sense.double_clicked() {
            if let Some((col, row)) = pointer_cell {
                let (w_start, w_end) = word_bounds_at(&params.screen.styled, row, col);
                updated_selection = Some(Some(SelectionRange {
                    session_id: params.session_id,
                    anchor: (w_start, row),
                    head: (w_end, row),
                    dragging: false,
                }));
            }
        } else if sense.triple_clicked() {
            if let Some((_, row)) = pointer_cell {
                updated_selection = Some(Some(SelectionRange {
                    session_id: params.session_id,
                    anchor: (0, row),
                    head: (grid_size.0.saturating_sub(1), row),
                    dragging: false,
                }));
            }
        } else if sense.drag_started_by(egui::PointerButton::Primary) {
            if let Some(cell) = pointer_cell {
                updated_selection = Some(Some(SelectionRange {
                    session_id: params.session_id,
                    anchor: cell,
                    head: cell,
                    dragging: true,
                }));
            }
        } else if sense.dragged_by(egui::PointerButton::Primary) {
            if let (Some(cell), Some(mut sel)) = (pointer_cell, params.selection) {
                if sel.session_id == params.session_id && sel.dragging {
                    sel.head = cell;
                    updated_selection = Some(Some(sel));
                }
            }
        } else if sense.drag_stopped_by(egui::PointerButton::Primary) {
            if let Some(mut sel) = params.selection {
                if sel.session_id == params.session_id && sel.dragging {
                    sel.dragging = false;
                    if sel.anchor == sel.head {
                        updated_selection = Some(None);
                    } else {
                        updated_selection = Some(Some(sel));
                    }
                }
            }
        } else if sense.clicked() {
            updated_selection = Some(None);
        }
    }

    let active_sel = match updated_selection {
        Some(inner) => inner,
        None => params
            .selection
            .filter(|s| s.session_id == params.session_id),
    };

    if params.screen.styled.rows.is_empty() && !params.screen.text.is_empty() {
        paint_plain_fallback(&painter, origin, &cells, &params.screen.text, fg_default);
    } else {
        paint_styled_rows(
            &painter,
            origin,
            &cells,
            &params.screen.styled,
            active_sel,
            params.theme,
            fg_default,
            bg_color,
            grid_size.0,
        );
    }

    let cursor_rect = paint_cursor(
        &painter,
        rect,
        origin,
        &cells,
        &params,
        ui.input(|i| i.time),
        bg_color,
    );

    paint_scrollbar(&painter, rect, &params.screen.styled, params.theme);

    let mut scroll_action = None;
    let mut alt_scroll_bytes = None;
    if !track_mouse && ui.rect_contains_pointer(rect) {
        let delta_y = ui.input(|i| i.smooth_scroll_delta.y);
        if delta_y.abs() > 0.1 {
            *params.scroll_accum += delta_y;
            let step = (cells.h * 0.75).max(8.0);
            let lines = (*params.scroll_accum / step).trunc() as i32;
            if lines != 0 {
                *params.scroll_accum -= lines as f32 * step;
                if params.screen.styled.alt_screen {
                    let count = lines.unsigned_abs().min(8);
                    let seq = if lines > 0 {
                        if params.screen.styled.app_cursor {
                            "\x1bOA"
                        } else {
                            "\x1b[A"
                        }
                    } else if params.screen.styled.app_cursor {
                        "\x1bOB"
                    } else {
                        "\x1b[B"
                    };
                    alt_scroll_bytes = Some(seq.repeat(count as usize));
                } else {
                    // Up is negative in libghostty-vt ScrollViewport::Delta.
                    scroll_action = Some(ScrollAction::Delta { lines: -lines });
                }
            }
        }
    }

    if !params.screen.styled.viewport_active {
        let pill_rect = Rect::from_min_size(
            Pos2::new(rect.max.x - 74.0, rect.max.y - 30.0),
            Vec2::new(62.0, 22.0),
        );
        let pill_resp = ui.put(
            pill_rect,
            egui::Button::new(
                egui::RichText::new("↓ Live")
                    .color(Color32::WHITE)
                    .size(11.5),
            )
            .fill(params.theme.accent)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(11)),
        );
        if pill_resp.clicked() {
            scroll_action = Some(ScrollAction::Bottom);
        }
    }

    let mut restart_clicked = false;
    let mut close_clicked = false;
    if !params.alive {
        let banner_rect = Rect::from_min_size(
            Pos2::new(rect.min.x + 10.0, rect.max.y - 38.0),
            Vec2::new((rect.width() - 20.0).max(200.0), 30.0),
        );
        painter.rect_filled(
            banner_rect,
            CornerRadius::same(8),
            Color32::from_rgba_unmultiplied(30, 20, 26, 235),
        );
        painter.rect_stroke(
            banner_rect,
            CornerRadius::same(8),
            Stroke::new(1.0, params.theme.bad),
            StrokeKind::Inside,
        );
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(banner_rect.shrink2(Vec2::new(10.0, 4.0))),
            |ui| {
                ui.horizontal_centered(|ui| {
                    ui.colored_label(params.theme.bad, "● Process exited");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(crate::theme::ghost_btn("Close", params.theme))
                            .clicked()
                        {
                            close_clicked = true;
                        }
                        if ui
                            .add(crate::theme::primary_btn("Restart", params.theme))
                            .clicked()
                        {
                            restart_clicked = true;
                        }
                    });
                });
            },
        );
    }

    let mut context_action = None;
    if !track_mouse {
        sense.context_menu(|ui| {
            if let Some(link) = ui.data(|d| d.get_temp::<Option<Link>>(key).flatten()) {
                link.menu(ui);
            }
            if params.has_selection && ui.button("Copy selection").clicked() {
                context_action = Some(TerminalContextAction::CopySelection);
                ui.close_menu();
            }
            if ui.button("Copy screen").clicked() {
                context_action = Some(TerminalContextAction::CopyScreen);
                ui.close_menu();
            }
            if ui.button("Paste").clicked() {
                context_action = Some(TerminalContextAction::Paste);
                ui.close_menu();
            }
            if ui.button("Clear screen").clicked() {
                context_action = Some(TerminalContextAction::ClearScreen);
                ui.close_menu();
            }
            ui.separator();
            if ui.button("Split right (⌘D)").clicked() {
                context_action = Some(TerminalContextAction::SplitRight);
                ui.close_menu();
            }
            if ui.button("Split down (⌘⇧D)").clicked() {
                context_action = Some(TerminalContextAction::SplitDown);
                ui.close_menu();
            }
            ui.separator();
            if ui.button("Create checkpoint").clicked() {
                context_action = Some(TerminalContextAction::Checkpoint);
                ui.close_menu();
            }
            if !params.alive && ui.button("Restart shell").clicked() {
                context_action = Some(TerminalContextAction::Restart);
                ui.close_menu();
            }
            if ui.button("Kill session").clicked() {
                context_action = Some(TerminalContextAction::Kill);
                ui.close_menu();
            }
        });
    }

    TerminalPaneResult {
        grid_size,
        cell_px,
        pane_rect: rect,
        cursor_rect,
        clicked: sense.clicked(),
        scroll_action,
        alt_scroll_bytes,
        mouse_events,
        context_action,
        updated_selection,
        restart_clicked,
        close_clicked,
    }
}

/// Buttons pressed inside this pane. A release (or drag) that leaves the rect
/// still belongs to the pane; dropping it leaves the PTY in a stuck button-down state.
#[derive(Clone, Copy, Default)]
struct VtButtonCapture(u8);

fn pointer_bit(button: egui::PointerButton) -> u8 {
    match button {
        egui::PointerButton::Primary => 1,
        egui::PointerButton::Secondary => 2,
        egui::PointerButton::Middle => 4,
        egui::PointerButton::Extra1 => 8,
        egui::PointerButton::Extra2 => 16,
    }
}

fn term_button(button: egui::PointerButton) -> MouseButton {
    match button {
        egui::PointerButton::Primary => MouseButton::Left,
        egui::PointerButton::Secondary => MouseButton::Right,
        egui::PointerButton::Middle => MouseButton::Middle,
        egui::PointerButton::Extra1 => MouseButton::Button4,
        egui::PointerButton::Extra2 => MouseButton::Button5,
    }
}

fn clamp_to_rect(pos: Pos2, rect: Rect) -> Pos2 {
    let max_x = (rect.max.x - 0.01).max(rect.min.x);
    let max_y = (rect.max.y - 0.01).max(rect.min.y);
    Pos2::new(
        pos.x.clamp(rect.min.x, max_x),
        pos.y.clamp(rect.min.y, max_y),
    )
}

struct MouseGeom {
    origin: Pos2,
    sw: u32,
    sh: u32,
    cw: u32,
    ch: u32,
}

fn push_mouse(
    out: &mut Vec<TerminalMouseEvent>,
    geom: &MouseGeom,
    action: MouseAction,
    button: Option<MouseButton>,
    mods: KeyMods,
    pos: Pos2,
    any_button_pressed: bool,
) {
    out.push(TerminalMouseEvent {
        action,
        button,
        mods,
        x_px: (pos.x - geom.origin.x).max(0.0),
        y_px: (pos.y - geom.origin.y).max(0.0),
        screen_width_px: geom.sw,
        screen_height_px: geom.sh,
        cell_width_px: geom.cw,
        cell_height_px: geom.ch,
        any_button_pressed,
    });
}

fn collect_vt_mouse_events(
    ui: &Ui,
    rect: Rect,
    origin: Pos2,
    cells: &CellMetrics,
    scroll_accum: &mut f32,
    widget_id: egui::Id,
) -> Vec<TerminalMouseEvent> {
    let mut out = Vec::new();
    let geom = MouseGeom {
        origin,
        sw: rect.width().max(1.0) as u32,
        sh: rect.height().max(1.0) as u32,
        cw: cells.w.round().max(1.0) as u32,
        ch: cells.h.round().max(1.0) as u32,
    };

    // NOTE: must be computed *outside* `ui.input`: that closure holds egui's context lock and
    // `rect_contains_pointer` / `data` take it again (parking_lot RwLock is not re-entrant).
    let mut capture: VtButtonCapture = ui.ctx().data(|d| d.get_temp(widget_id).unwrap_or_default());
    let hovered = ui.rect_contains_pointer(rect);
    ui.input(|i| {
        let any_down = i.pointer.any_down();
        let mods = to_key_mods(i.modifiers);
        for ev in &i.events {
            match ev {
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                } => {
                    let bit = pointer_bit(*button);
                    let inside = rect.contains(*pos);
                    if *pressed {
                        if !inside {
                            continue;
                        }
                        capture.0 |= bit;
                    } else if !inside && capture.0 & bit == 0 {
                        continue;
                    }
                    if !*pressed {
                        capture.0 &= !bit;
                    }
                    let pos = clamp_to_rect(*pos, rect);
                    push_mouse(
                        &mut out,
                        &geom,
                        if *pressed {
                            MouseAction::Press
                        } else {
                            MouseAction::Release
                        },
                        Some(term_button(*button)),
                        to_key_mods(*modifiers),
                        pos,
                        any_down,
                    );
                }
                egui::Event::PointerMoved(pos) => {
                    let inside = rect.contains(*pos);
                    if !inside && capture.0 == 0 {
                        continue;
                    }
                    let held_btn = if i.pointer.primary_down() || capture.0 & 1 != 0 {
                        Some(MouseButton::Left)
                    } else if i.pointer.secondary_down() || capture.0 & 2 != 0 {
                        Some(MouseButton::Right)
                    } else if i.pointer.middle_down() || capture.0 & 4 != 0 {
                        Some(MouseButton::Middle)
                    } else {
                        None
                    };
                    let pos = clamp_to_rect(*pos, rect);
                    push_mouse(
                        &mut out,
                        &geom,
                        MouseAction::Motion,
                        held_btn,
                        mods,
                        pos,
                        any_down,
                    );
                }
                _ => {}
            }
        }

        if hovered && i.smooth_scroll_delta.y.abs() > 0.1 {
            if let Some(pos) = i.pointer.hover_pos() {
                *scroll_accum += i.smooth_scroll_delta.y;
                let step = (cells.h * 0.75).max(8.0);
                let ticks = (*scroll_accum / step).trunc() as i32;
                if ticks != 0 {
                    *scroll_accum -= ticks as f32 * step;
                    let btn = if ticks > 0 {
                        MouseButton::WheelUp
                    } else {
                        MouseButton::WheelDown
                    };
                    for _ in 0..ticks.unsigned_abs().min(6) {
                        push_mouse(
                            &mut out,
                            &geom,
                            MouseAction::Press,
                            Some(btn),
                            mods,
                            pos,
                            any_down,
                        );
                    }
                }
            }
        }
    });

    ui.ctx().data_mut(|d| {
        if capture.0 == 0 {
            d.remove::<VtButtonCapture>(widget_id);
        } else {
            d.insert_temp(widget_id, capture);
        }
    });

    out
}

fn paint_plain_fallback(
    painter: &egui::Painter,
    origin: Pos2,
    cells: &CellMetrics,
    text: &str,
    fg: Color32,
) {
    for (row_idx, line) in text.lines().enumerate() {
        let pos = Pos2::new(origin.x, origin.y + row_idx as f32 * cells.h);
        painter.text(pos, Align2::LEFT_TOP, line, cells.font.clone(), fg);
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_styled_rows(
    painter: &egui::Painter,
    origin: Pos2,
    cells: &CellMetrics,
    styled: &StyledScreen,
    selection: Option<SelectionRange>,
    theme: &ThemePalette,
    fg_default: Color32,
    bg_default: Color32,
    max_cols: u16,
) {
    for (row_idx, row) in styled.rows.iter().enumerate() {
        let y = origin.y + row_idx as f32 * cells.h;

        if let Some(sel) = selection {
            if let Some((c0, c1)) = sel.row_cols(row_idx as u16, max_cols.saturating_sub(1)) {
                let sel_rect = Rect::from_min_size(
                    Pos2::new(origin.x + c0 as f32 * cells.w, y),
                    Vec2::new((c1 - c0 + 1) as f32 * cells.w, cells.h),
                );
                painter.rect_filled(sel_rect, CornerRadius::ZERO, theme.selection_bg);
            }
        }

        for span in &row.spans {
            let x = origin.x + span.col as f32 * cells.w;
            let span_rect = Rect::from_min_size(
                Pos2::new(x, y),
                Vec2::new(span.width.max(1) as f32 * cells.w, cells.h),
            );

            let mut fg = span
                .fg
                .map(|[r, g, b]| Color32::from_rgb(r, g, b))
                .unwrap_or(fg_default);
            let mut bg = span
                .bg
                .map(|[r, g, b]| Color32::from_rgb(r, g, b))
                .unwrap_or(bg_default);

            if span.flags & STYLE_INVERSE != 0 {
                std::mem::swap(&mut fg, &mut bg);
            }
            if span.flags & STYLE_FAINT != 0 {
                fg = Color32::from_rgba_unmultiplied(fg.r(), fg.g(), fg.b(), 155);
            }
            if span.flags & STYLE_BOLD != 0 {
                fg = brighten(fg);
            }

            if bg != bg_default || span.flags & STYLE_INVERSE != 0 {
                painter.rect_filled(span_rect, CornerRadius::ZERO, bg);
                if let Some(sel) = selection {
                    if let Some((c0, c1)) = sel.row_cols(row_idx as u16, max_cols.saturating_sub(1))
                    {
                        let s0 = span.col.max(c0);
                        let s1 = (span.col + span.width.saturating_sub(1)).min(c1);
                        if s0 <= s1 {
                            let overlay = Rect::from_min_size(
                                Pos2::new(origin.x + s0 as f32 * cells.w, y),
                                Vec2::new((s1 - s0 + 1) as f32 * cells.w, cells.h),
                            );
                            painter.rect_filled(overlay, CornerRadius::ZERO, theme.selection_bg);
                        }
                    }
                }
            }

            if span.flags & STYLE_INVISIBLE == 0 && !span.text.is_empty() {
                let pos = Pos2::new(x, y);
                painter.text(pos, Align2::LEFT_TOP, &span.text, cells.font.clone(), fg);
                if span.flags & STYLE_BOLD != 0 {
                    painter.text(
                        Pos2::new(x + 0.45, y),
                        Align2::LEFT_TOP,
                        &span.text,
                        cells.font.clone(),
                        fg,
                    );
                }
            }

            if span.flags & STYLE_UNDERLINE != 0 {
                let uy = y + cells.h - 2.0;
                painter.line_segment(
                    [Pos2::new(x, uy), Pos2::new(span_rect.max.x, uy)],
                    Stroke::new(1.0, fg),
                );
            }
            if span.flags & STYLE_STRIKETHROUGH != 0 {
                let sy = y + cells.h * 0.5;
                painter.line_segment(
                    [Pos2::new(x, sy), Pos2::new(span_rect.max.x, sy)],
                    Stroke::new(1.0, fg),
                );
            }
            if span.flags & STYLE_OVERLINE != 0 {
                let oy = y + 1.0;
                painter.line_segment(
                    [Pos2::new(x, oy), Pos2::new(span_rect.max.x, oy)],
                    Stroke::new(1.0, fg),
                );
            }
        }
    }
}

fn paint_cursor(
    painter: &egui::Painter,
    rect: Rect,
    origin: Pos2,
    cells: &CellMetrics,
    params: &TerminalPaintParams<'_>,
    time: f64,
    bg_color: Color32,
) -> Rect {
    let styled = &params.screen.styled;
    let (col, row, visible) = if let Some((vx, vy)) = styled.cursor_viewport {
        (vx, vy, params.screen.cursor_visible)
    } else if !styled.viewport_active {
        // Scrolled into history: cursor is off-screen.
        return Rect::from_min_size(origin, Vec2::new(cells.w, cells.h));
    } else {
        (
            params.screen.cursor_col,
            params.screen.cursor_row,
            params.screen.cursor_visible,
        )
    };

    let x = (origin.x + col as f32 * cells.w).min((rect.max.x - cells.w - 2.0).max(rect.min.x));
    let y = origin.y + row as f32 * cells.h;
    let cell = Rect::from_min_size(Pos2::new(x, y), Vec2::new(cells.w, cells.h));

    if !visible && !params.screen.text.is_empty() {
        return cell;
    }
    if y + cells.h > rect.max.y + 2.0 {
        return cell;
    }

    if !params.focused {
        painter.rect_stroke(
            cell.shrink(0.5),
            CornerRadius::ZERO,
            Stroke::new(1.0, params.theme.muted),
            StrokeKind::Inside,
        );
        return cell;
    }

    let effective_style = match params.cursor_style {
        CursorStyle::Auto => match styled.vt_cursor_shape.as_deref() {
            Some("bar") => CursorStyle::Bar,
            Some("underline") => CursorStyle::Underline,
            Some("hollow") => CursorStyle::HollowBlock,
            _ => CursorStyle::Block,
        },
        other => other,
    };

    let phase = (time * params.blink_hz).fract();
    let blink_on = phase < 0.55;
    if effective_style.blinks() && !blink_on && !matches!(effective_style, CursorStyle::Spinner) {
        return cell;
    }

    let cursor_color = params.theme.cursor;
    match effective_style {
        CursorStyle::Block | CursorStyle::BlinkBlock | CursorStyle::Auto => {
            painter.rect_filled(cell, CornerRadius::ZERO, cursor_color);
            if let Some(ch) = glyph_at(styled, row, col) {
                if ch != " " {
                    painter.text(cell.min, Align2::LEFT_TOP, ch, cells.font.clone(), bg_color);
                }
            }
        }
        CursorStyle::Bar | CursorStyle::BlinkBar => {
            let bar = Rect::from_min_size(cell.min, Vec2::new(2.5, cells.h));
            painter.rect_filled(bar, CornerRadius::ZERO, cursor_color);
        }
        CursorStyle::Underline => {
            let under = Rect::from_min_size(
                Pos2::new(cell.min.x, cell.max.y - 2.5),
                Vec2::new(cells.w, 2.5),
            );
            painter.rect_filled(under, CornerRadius::ZERO, cursor_color);
        }
        CursorStyle::HollowBlock => {
            painter.rect_stroke(
                cell.shrink(0.5),
                CornerRadius::ZERO,
                Stroke::new(1.5, cursor_color),
                StrokeKind::Inside,
            );
        }
        CursorStyle::Spinner => {
            const FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
            let idx = ((time * params.blink_hz * 4.0) as usize) % FRAMES.len();
            painter.rect_filled(cell, CornerRadius::ZERO, params.theme.panel_active);
            painter.text(
                cell.center(),
                Align2::CENTER_CENTER,
                FRAMES[idx],
                cells.font.clone(),
                cursor_color,
            );
        }
    }

    cell
}

fn paint_scrollbar(
    painter: &egui::Painter,
    rect: Rect,
    styled: &StyledScreen,
    theme: &ThemePalette,
) {
    if styled.scroll_total <= styled.scroll_len || styled.scroll_total == 0 {
        return;
    }
    let track_h = (rect.height() - 12.0).max(20.0);
    let thumb_h =
        ((styled.scroll_len as f32 / styled.scroll_total as f32) * track_h).clamp(18.0, track_h);
    let max_offset = (styled.scroll_total.saturating_sub(styled.scroll_len)).max(1) as f32;
    let frac = (styled.scroll_offset as f32 / max_offset).clamp(0.0, 1.0);
    let y = rect.min.y + 6.0 + frac * (track_h - thumb_h);
    let thumb = Rect::from_min_size(Pos2::new(rect.max.x - 6.0, y), Vec2::new(4.0, thumb_h));
    let color = if styled.viewport_active {
        Color32::from_rgba_unmultiplied(theme.muted.r(), theme.muted.g(), theme.muted.b(), 110)
    } else {
        theme.accent
    };
    painter.rect_filled(thumb, CornerRadius::same(2), color);
}

fn brighten(c: Color32) -> Color32 {
    Color32::from_rgb(
        c.r().saturating_add(24),
        c.g().saturating_add(24),
        c.b().saturating_add(24),
    )
}

/// One selectable glyph. ASCII runs are split per column; a wide grapheme
/// (CJK, emoji) stays one unit covering `span.width` columns.
struct RowUnit {
    start: u16,
    end: u16,
    text: String,
}

fn row_units(row: &StyledRow) -> Vec<RowUnit> {
    let mut units = Vec::new();
    let mut cur = 0u16;
    for span in &row.spans {
        while cur < span.col {
            units.push(RowUnit {
                start: cur,
                end: cur,
                text: " ".into(),
            });
            cur = cur.saturating_add(1);
        }
        let width = span.width.max(1);
        let end = span.col.saturating_add(width).saturating_sub(1);
        let char_count = span.text.chars().count();
        if char_count > 0 && span.width as usize == char_count && span.text.is_ascii() {
            for (i, ch) in span.text.chars().enumerate() {
                let col = span.col.saturating_add(i as u16);
                units.push(RowUnit {
                    start: col,
                    end: col,
                    text: ch.to_string(),
                });
            }
        } else if !span.text.is_empty() {
            units.push(RowUnit {
                start: span.col,
                end,
                text: span.text.clone(),
            });
        }
        cur = span.col.saturating_add(width);
    }
    units
}

fn link_at(screen: &StyledScreen, row: u16, col: u16, cwd: &str) -> Option<Link> {
    if let Some(link) = screen
        .links
        .iter()
        .find(|l| l.row == row && (l.start..l.end).contains(&col))
    {
        return Link::parse(&link.uri, cwd);
    }
    let row = row as usize;
    let mut first = row;
    while first > 0 && screen.rows.get(first - 1)?.wrapped {
        first -= 1;
    }
    let mut line = String::new();
    let mut hit = None;
    for (y, r) in screen.rows.iter().enumerate().skip(first) {
        for unit in row_units(r) {
            if y == row && (unit.start..=unit.end).contains(&col) {
                hit = Some(line.len());
            }
            line.push_str(&unit.text);
        }
        if !r.wrapped {
            break;
        }
    }
    let hit = hit?;
    // Quoted filenames may contain spaces. Check for a matching pair around the hit.
    if let Some((start, quote)) = line[..hit]
        .char_indices()
        .rev()
        .find(|(_, c)| matches!(c, '"' | '\'' | '`'))
    {
        if let Some(end) = line[hit..].find(quote) {
            let inner = &line[start + 1..hit + end];
            if inner.contains(' ')
                && (inner.starts_with(['/', '~', '.']) || inner.contains(['/', '\\']))
            {
                return Link::parse(inner, cwd);
            }
        }
    }
    let separator = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '<' | '>' | '|');
    let left = line[..hit]
        .char_indices()
        .rev()
        .find(|(_, c)| separator(*c))
        .map_or(0, |(i, c)| i + c.len_utf8());
    let right = hit + line[hit..].find(separator).unwrap_or(line.len() - hit);
    let raw = &line[left..right];
    let mut token = raw
        .split_once("](")
        .map_or(raw, |(_, target)| target)
        .trim_start_matches(['(', '[', '{'])
        .trim_end_matches(['.', ',', ';', ':', '!']);
    // Keep balanced punctuation in a URL, e.g. a Wikipedia article title.
    for (open, close) in [('(', ')'), ('[', ']'), ('{', '}')] {
        if token.ends_with(close) && token.matches(close).count() > token.matches(open).count() {
            token = &token[..token.len() - 1];
        }
    }
    let start = left + line[left..right].find(token)?;
    if !(start..start + token.len()).contains(&hit) {
        return None;
    }
    Link::parse(token, cwd)
}

fn glyph_at(styled: &StyledScreen, row_idx: u16, col: u16) -> Option<String> {
    let row = styled.rows.get(row_idx as usize)?;
    for unit in row_units(row) {
        if col == unit.start {
            return Some(unit.text);
        }
        if col > unit.start && col <= unit.end {
            // Spacer column of a wide glyph. The grapheme is anchored at `start`.
            return None;
        }
    }
    None
}

fn word_bounds_at(styled: &StyledScreen, row_idx: u16, col: u16) -> (u16, u16) {
    let Some(row) = styled.rows.get(row_idx as usize) else {
        return (col, col);
    };
    let units = row_units(row);
    let Some(idx) = units.iter().position(|u| col >= u.start && col <= u.end) else {
        return (col, col);
    };
    let is_word = |u: &RowUnit| u.text.chars().next().is_some_and(|c| !c.is_whitespace());
    if !is_word(&units[idx]) {
        return (col, col);
    }
    let mut start = idx;
    while start > 0 && is_word(&units[start - 1]) {
        start -= 1;
    }
    let mut end = idx;
    while end + 1 < units.len() && is_word(&units[end + 1]) {
        end += 1;
    }
    (units[start].start, units[end].end)
}

/// Extract selected text cleanly from `StyledScreen` (joining soft-wrapped rows without newlines).
/// Column indexes are display columns. A wide grapheme is copied whole when any of its columns
/// is inside the selection.
pub fn extract_selected_text(styled: &StyledScreen, plain: &str, sel: SelectionRange) -> String {
    if styled.rows.is_empty() {
        return plain.to_string();
    }
    let ((c0, r0), (c1, r1)) = sel.normalized();
    let mut out = String::new();
    for r in r0..=r1 {
        let Some(row) = styled.rows.get(r as usize) else {
            continue;
        };
        let sel_start = if r == r0 { c0 } else { 0 };
        let sel_end = if r == r1 { c1 } else { u16::MAX };
        let mut line = String::new();
        for unit in row_units(row) {
            if unit.end < sel_start || unit.start > sel_end {
                continue;
            }
            line.push_str(&unit.text);
        }
        out.push_str(line.trim_end());
        if r < r1 && !row.wrapped {
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prefs::ThemeId;
    use aibterm_core::{StyledRow, StyledSpan};

    fn link_row(text: &str, wrapped: bool) -> StyledRow {
        StyledRow {
            spans: vec![StyledSpan {
                col: 0,
                width: text.len() as u16,
                text: text.into(),
                fg: None,
                bg: None,
                flags: 0,
            }],
            wrapped,
        }
    }

    #[test]
    fn links_follow_display_cells_and_soft_wraps() {
        let mut screen = StyledScreen {
            rows: vec![
                link_row("(https://exam", true),
                link_row("ple.org/a(b)).", false),
                link_row("next", false),
            ],
            ..Default::default()
        };
        for (row, col) in [(0, 1), (1, 0), (1, 11)] {
            assert_eq!(
                link_at(&screen, row, col, "").unwrap().text,
                "https://example.org/a(b)"
            );
        }
        assert!(link_at(&screen, 0, 0, "").is_none());
        assert!(link_at(&screen, 1, 12, "").is_none());
        assert!(link_at(&screen, 2, 2, "").is_none());
        screen.links.push(aibterm_core::ScreenLink {
            row: 0,
            start: 1,
            end: 5,
            uri: "mailto:test@example.org".into(),
        });
        assert_eq!(
            link_at(&screen, 0, 3, "").unwrap().text,
            "mailto:test@example.org"
        );
    }

    #[test]
    fn quoted_paths_and_markdown_links() {
        let mut screen = StyledScreen {
            rows: vec![link_row(r#"see "./a file.pdf""#, false)],
            ..Default::default()
        };
        let cwd = std::env::temp_dir();
        assert_eq!(
            link_at(&screen, 0, 10, cwd.to_str().unwrap()).unwrap().text,
            "./a file.pdf"
        );
        screen.rows[0] = link_row("[site](https://example.org)", false);
        assert_eq!(
            link_at(&screen, 0, 10, "").unwrap().text,
            "https://example.org"
        );
    }

    #[test]
    fn extract_selection_joins_wrapped_lines() {
        let styled = StyledScreen {
            rows: vec![
                StyledRow {
                    spans: vec![StyledSpan {
                        col: 0,
                        width: 5,
                        text: "hello".into(),
                        fg: None,
                        bg: None,
                        flags: 0,
                    }],
                    wrapped: true,
                },
                StyledRow {
                    spans: vec![StyledSpan {
                        col: 0,
                        width: 5,
                        text: "world".into(),
                        fg: None,
                        bg: None,
                        flags: 0,
                    }],
                    wrapped: false,
                },
            ],
            ..Default::default()
        };
        let sel = SelectionRange {
            session_id: SessionId::new(),
            anchor: (1, 0),
            head: (3, 1),
            dragging: false,
        };
        assert_eq!(extract_selected_text(&styled, "", sel), "elloworl");
    }

    fn wide_row() -> StyledScreen {
        StyledScreen {
            rows: vec![StyledRow {
                spans: vec![
                    StyledSpan {
                        col: 0,
                        width: 2,
                        text: "字".into(),
                        fg: None,
                        bg: None,
                        flags: 0,
                    },
                    StyledSpan {
                        col: 2,
                        width: 5,
                        text: "hello".into(),
                        fg: None,
                        bg: None,
                        flags: 0,
                    },
                ],
                wrapped: false,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn wide_char_selection_uses_display_columns() {
        let styled = wide_row();
        let whole = SelectionRange {
            session_id: SessionId::new(),
            anchor: (0, 0),
            head: (1, 0),
            dragging: false,
        };
        assert_eq!(extract_selected_text(&styled, "", whole), "字");

        let letters = SelectionRange {
            session_id: SessionId::new(),
            anchor: (2, 0),
            head: (4, 0),
            dragging: false,
        };
        assert_eq!(extract_selected_text(&styled, "", letters), "hel");

        // The spacer column of 字 still copies the grapheme once, plus the next letter.
        let overlap = SelectionRange {
            session_id: SessionId::new(),
            anchor: (1, 0),
            head: (2, 0),
            dragging: false,
        };
        assert_eq!(extract_selected_text(&styled, "", overlap), "字h");
    }

    #[test]
    fn wide_char_glyph_and_word_bounds_follow_columns() {
        let styled = wide_row();
        assert_eq!(glyph_at(&styled, 0, 0).as_deref(), Some("字"));
        assert_eq!(glyph_at(&styled, 0, 1), None);
        assert_eq!(glyph_at(&styled, 0, 3).as_deref(), Some("e"));
        assert_eq!(word_bounds_at(&styled, 0, 4), (0, 6));
        assert_eq!(word_bounds_at(&styled, 0, 1), (0, 6));
    }

    #[test]
    fn mouse_release_outside_pane_is_forwarded() {
        let screen = mouse_screen();
        let ctx = egui::Context::default();
        let theme = ThemePalette::for_id(ThemeId::default());
        let mut accum = 0.0f32;
        let press = run_pane(
            &ctx,
            &screen,
            &theme,
            &mut accum,
            vec![
                egui::Event::PointerMoved(Pos2::new(40.0, 40.0)),
                egui::Event::PointerButton {
                    pos: Pos2::new(40.0, 40.0),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert!(
            press.iter().any(|e| e.action == MouseAction::Press),
            "press inside the pane was dropped: {press:?}"
        );

        let release = run_pane(
            &ctx,
            &screen,
            &theme,
            &mut accum,
            vec![
                egui::Event::PointerMoved(Pos2::new(4000.0, 4000.0)),
                egui::Event::PointerButton {
                    pos: Pos2::new(4000.0, 4000.0),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let up = release
            .iter()
            .find(|e| e.action == MouseAction::Release)
            .unwrap_or_else(|| panic!("release outside the pane was dropped: {release:?}"));
        assert!(
            up.x_px < 2000.0,
            "release was not clamped to the pane: {up:?}"
        );
    }

    #[test]
    fn mouse_release_outside_without_press_is_ignored() {
        let screen = mouse_screen();
        let ctx = egui::Context::default();
        let theme = ThemePalette::for_id(ThemeId::default());
        let mut accum = 0.0f32;
        let events = run_pane(
            &ctx,
            &screen,
            &theme,
            &mut accum,
            vec![egui::Event::PointerButton {
                pos: Pos2::new(4000.0, 4000.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(
            events.iter().all(|e| e.action != MouseAction::Release),
            "spurious release: {events:?}"
        );
    }

    #[test]
    fn right_click_link_stays_local_during_mouse_tracking() {
        let mut screen = mouse_screen();
        screen
            .styled
            .rows
            .push(link_row("https://example.org", false));
        let ctx = egui::Context::default();
        let theme = ThemePalette::for_id(ThemeId::default());
        let mut accum = 0.;
        let pos = Pos2::new(40., 18.);
        run_pane(
            &ctx,
            &screen,
            &theme,
            &mut accum,
            vec![egui::Event::PointerMoved(pos)],
        );
        for pressed in [true, false] {
            let events = run_pane(
                &ctx,
                &screen,
                &theme,
                &mut accum,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            assert!(events.is_empty(), "{events:?}");
            screen.styled.rows.clear();
        }
        // Let egui finish sizing the popup before locating the actual button.
        let mut frame = |events| run_frame(&ctx, &screen, &theme, &mut accum, events).1;
        frame(vec![]);
        let output = frame(vec![]);
        let label = |name: &str| {
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(t) if t.galley.text() == name => {
                        Some(t.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing menu item {name}"))
        };
        label("Open");
        label("Open With…");
        let pos = label("Copy Link");
        frame(vec![egui::Event::PointerMoved(pos)]);
        let click = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![click(true)]);
        let result = frame(vec![click(false)]);
        assert!(result
            .platform_output
            .commands
            .iter()
            .any(|cmd| matches!(cmd,
                egui::OutputCommand::CopyText(text) if text == "https://example.org"
            )));
    }

    fn mouse_screen() -> crate::rpc::PaneScreen {
        crate::rpc::PaneScreen {
            text: String::new(),
            cols: 80,
            rows: 24,
            cursor_col: 0,
            cursor_row: 0,
            cursor_visible: true,
            styled: aibterm_core::StyledScreen {
                mouse_tracking: true,
                ..Default::default()
            },
            generation: 1,
        }
    }

    fn run_pane(
        ctx: &egui::Context,
        screen: &crate::rpc::PaneScreen,
        theme: &ThemePalette,
        accum: &mut f32,
        events: Vec<egui::Event>,
    ) -> Vec<TerminalMouseEvent> {
        run_frame(ctx, screen, theme, accum, events).0
    }

    fn run_frame(
        ctx: &egui::Context,
        screen: &crate::rpc::PaneScreen,
        theme: &ThemePalette,
        accum: &mut f32,
        events: Vec<egui::Event>,
    ) -> (Vec<TerminalMouseEvent>, egui::FullOutput) {
        let mut found = Vec::new();
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0))),
            events,
            ..Default::default()
        };
        let output = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let out = paint_terminal_pane(
                    ui,
                    TerminalPaintParams {
                        cwd: "",
                        session_id: ui.data_mut(|d| {
                            *d.get_temp_mut_or_insert_with(
                                egui::Id::new("test session"),
                                SessionId::new,
                            )
                        }),
                        focus_id: Some(ui.id().with("mouse-release")),
                        screen,
                        alive: true,
                        focused: true,
                        has_selection: false,
                        selection: None,
                        cursor_style: crate::prefs::CursorStyle::default(),
                        blink_hz: 1.0,
                        font_size: 14.0,
                        theme,
                        scroll_accum: accum,
                    },
                );
                found = out.mouse_events;
            });
        });
        (found, output)
    }
}

#[cfg(test)]
mod deadlock_tests {
    use super::*;
    use crate::prefs::ThemeId;

    /// Regression: with mouse tracking on (e.g. Claude Code), painting called
    /// `rect_contains_pointer` inside `ctx.input`, re-entering egui's context lock and
    /// freezing the whole window. Run the paint on a worker thread so a regression fails
    /// the test instead of hanging the suite.
    #[test]
    fn painting_with_mouse_tracking_does_not_deadlock() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let styled = aibterm_core::StyledScreen {
                mouse_tracking: true,
                ..Default::default()
            };
            let screen = crate::rpc::PaneScreen {
                text: String::new(),
                cols: 80,
                rows: 24,
                cursor_col: 0,
                cursor_row: 0,
                cursor_visible: true,
                styled,
                generation: 1,
            };
            let ctx = egui::Context::default();
            let theme = ThemePalette::for_id(ThemeId::default());
            let id = SessionId::new();
            let mut accum = 0.0f32;
            for _ in 0..3 {
                let raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
                    ..Default::default()
                };
                let _ = ctx.run(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let _ = paint_terminal_pane(
                            ui,
                            TerminalPaintParams {
                                cwd: "",
                                session_id: id,
                                focus_id: None,
                                screen: &screen,
                                alive: true,
                                focused: true,
                                has_selection: false,
                                selection: None,
                                cursor_style: crate::prefs::CursorStyle::default(),
                                blink_hz: 1.0,
                                font_size: 14.0,
                                theme: &theme,
                                scroll_accum: &mut accum,
                            },
                        );
                    });
                });
            }
            let _ = tx.send(());
        });
        rx.recv_timeout(std::time::Duration::from_secs(20))
            .expect("paint deadlocked (egui context lock re-entered)");
    }
}
