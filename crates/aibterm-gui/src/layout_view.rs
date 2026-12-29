//! Recursive split-pane / stacked layout renderer with draggable splitters.

use crate::prefs::CursorStyle;
use crate::rpc::PaneScreen;
use crate::terminal_view::{
    paint_terminal_pane, SelectionRange, TerminalContextAction, TerminalPaintParams,
};
use crate::theme::{subtle_icon_btn, ThemePalette};
use aibterm_core::{
    LayoutNode, LayoutSpec, ScrollAction, SessionId, SessionInfo, SplitDir, TerminalMouseEvent,
};
use eframe::egui::{
    self, CornerRadius, CursorIcon, Frame, Margin, Pos2, Rect, RichText, Sense, Stroke, Ui,
    UiBuilder, Vec2,
};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

pub enum PaneAction {
    Focus(SessionId),
    Split(SessionId, SplitDir),
    Kill(SessionId),
    Restart(SessionId),
    Scroll(SessionId, ScrollAction),
    Write(SessionId, String),
    Mouse(SessionId, TerminalMouseEvent),
    Context(SessionId, TerminalContextAction),
}

pub struct LayoutRenderParams<'a> {
    pub layout: &'a LayoutSpec,
    pub sessions: &'a [SessionInfo],
    pub screens: &'a HashMap<SessionId, Arc<PaneScreen>>,
    pub focused: Option<SessionId>,
    pub term_focus_id: egui::Id,
    pub selection: Option<SelectionRange>,
    pub bell_flashes: &'a HashSet<SessionId>,
    pub cursor_style: CursorStyle,
    pub blink_hz: f64,
    pub font_size: f32,
    pub theme: &'a ThemePalette,
    pub scroll_accums: &'a mut HashMap<SessionId, f32>,
}

pub struct LayoutRenderOutput {
    pub pane_sizes: Vec<(SessionId, u16, u16, u32, u32)>,
    pub focused_ime_rects: Option<(Rect, Rect)>,
    pub actions: Vec<PaneAction>,
    pub updated_selection: Option<Option<SelectionRange>>,
    pub updated_layout: Option<LayoutSpec>,
}

pub fn render_layout(ui: &mut Ui, params: &mut LayoutRenderParams<'_>) -> LayoutRenderOutput {
    let mut out = LayoutRenderOutput {
        pane_sizes: Vec::new(),
        focused_ime_rects: None,
        actions: Vec::new(),
        updated_selection: None,
        updated_layout: None,
    };

    let avail = ui.available_rect_before_wrap();
    let mut working_layout = params.layout.clone();
    let valid_ids = working_layout.session_ids();
    let has_visible = valid_ids
        .iter()
        .any(|id| params.sessions.iter().any(|s| s.id == *id));

    if !has_visible {
        if let Some(id) = params
            .focused
            .or_else(|| params.sessions.first().map(|s| s.id))
        {
            render_single_pane(ui, avail, id, params, &mut out);
        }
        return out;
    }

    let mut mutated = false;
    let mut path = Vec::new();
    render_node(
        ui,
        avail,
        &mut working_layout.root,
        &mut path,
        &mut mutated,
        params,
        &mut out,
    );
    if mutated {
        out.updated_layout = Some(working_layout);
    }
    out
}

fn render_node(
    ui: &mut Ui,
    rect: Rect,
    node: &mut LayoutNode,
    path: &mut Vec<u8>,
    mutated: &mut bool,
    params: &mut LayoutRenderParams<'_>,
    out: &mut LayoutRenderOutput,
) {
    match node {
        LayoutNode::Pane { session_id } => {
            if let Some(id) = *session_id {
                render_single_pane(ui, rect, id, params, out);
            } else if let Some(fallback) = params.sessions.first().map(|s| s.id) {
                render_single_pane(ui, rect, fallback, params, out);
            }
        }
        LayoutNode::Split {
            dir,
            ratio,
            children,
        } => {
            let splitter_thickness = 6.0;
            // The layout is re-cloned from the daemon snapshot every frame, so an
            // in-progress drag ratio must live in egui memory to accumulate.
            let ratio_id = ui.make_persistent_id(("splitter-ratio", path.clone()));
            // (ratio, last-update time). Kept briefly after release until the daemon
            // snapshot catches up, so the divider doesn't snap back.
            let now = ui.input(|i| i.time);
            if let Some((v, t)) = ui.ctx().data(|d| d.get_temp::<(f32, f64)>(ratio_id)) {
                if (*ratio - v).abs() < 0.003 || now - t > 1.5 {
                    ui.ctx().data_mut(|m| m.remove::<(f32, f64)>(ratio_id));
                } else {
                    *ratio = v;
                    ui.ctx().request_repaint();
                }
            }
            let r = ratio.clamp(0.15, 0.85);
            let (left_rect, bar_rect, right_rect) = match dir {
                SplitDir::Vertical => {
                    let usable = (rect.width() - splitter_thickness).max(80.0);
                    let w0 = (usable * r).round();
                    let r0 = Rect::from_min_size(rect.min, Vec2::new(w0, rect.height()));
                    let bar = Rect::from_min_size(
                        Pos2::new(r0.max.x, rect.min.y),
                        Vec2::new(splitter_thickness, rect.height()),
                    );
                    let r1 = Rect::from_min_max(Pos2::new(bar.max.x, rect.min.y), rect.max);
                    (r0, bar, r1)
                }
                SplitDir::Horizontal => {
                    let usable = (rect.height() - splitter_thickness).max(80.0);
                    let h0 = (usable * r).round();
                    let r0 = Rect::from_min_size(rect.min, Vec2::new(rect.width(), h0));
                    let bar = Rect::from_min_size(
                        Pos2::new(rect.min.x, r0.max.y),
                        Vec2::new(rect.width(), splitter_thickness),
                    );
                    let r1 = Rect::from_min_max(Pos2::new(rect.min.x, bar.max.y), rect.max);
                    (r0, bar, r1)
                }
            };

            path.push(0);
            render_node(ui, left_rect, &mut children.0, path, mutated, params, out);
            path.pop();

            path.push(1);
            render_node(ui, right_rect, &mut children.1, path, mutated, params, out);
            path.pop();
            // Registered after both children so it sits on top of any pane frame
            // stroke/margin that overlaps the bar; the hit area is wider than the
            // painted bar so it is easy to grab.
            let id = ui.make_persistent_id(("splitter", path.clone()));
            let hit = match dir {
                SplitDir::Vertical => bar_rect.expand2(Vec2::new(3.0, 0.0)),
                SplitDir::Horizontal => bar_rect.expand2(Vec2::new(0.0, 3.0)),
            };
            let resp = ui.interact(hit, id, Sense::click_and_drag());
            if resp.hovered() || resp.dragged() {
                let icon = match dir {
                    SplitDir::Vertical => CursorIcon::ResizeHorizontal,
                    SplitDir::Horizontal => CursorIcon::ResizeVertical,
                };
                ui.ctx().set_cursor_icon(icon);
                let line = bar_rect.shrink2(match dir {
                    SplitDir::Vertical => Vec2::new(2.0, 8.0),
                    SplitDir::Horizontal => Vec2::new(8.0, 2.0),
                });
                ui.painter()
                    .rect_filled(line, CornerRadius::same(2), params.theme.accent);
            }
            if resp.dragged() {
                // Absolute pointer position -> ratio, so it never depends on the
                // (stale) snapshot ratio or accumulated per-frame deltas.
                if let Some(pos) = resp
                    .interact_pointer_pos()
                    .or_else(|| ui.ctx().pointer_latest_pos())
                {
                    let (offset, total) = match dir {
                        SplitDir::Vertical => (
                            pos.x - rect.min.x,
                            (rect.width() - splitter_thickness).max(80.0),
                        ),
                        SplitDir::Horizontal => (
                            pos.y - rect.min.y,
                            (rect.height() - splitter_thickness).max(80.0),
                        ),
                    };
                    let v = ((offset - splitter_thickness / 2.0) / total).clamp(0.15, 0.85);
                    *ratio = v;
                    ui.ctx().data_mut(|m| m.insert_temp(ratio_id, (v, now)));
                    ui.ctx().request_repaint();
                }
            }
            if resp.drag_stopped() {
                *mutated = true;
            }
        }
        LayoutNode::Stack { panes, active } => {
            if panes.is_empty() {
                return;
            }
            let idx = (*active).min(panes.len() - 1);
            path.push(idx as u8);
            render_node(ui, rect, &mut panes[idx], path, mutated, params, out);
            path.pop();
        }
    }
}

fn render_single_pane(
    ui: &mut Ui,
    rect: Rect,
    id: SessionId,
    params: &mut LayoutRenderParams<'_>,
    out: &mut LayoutRenderOutput,
) {
    let info = params.sessions.iter().find(|s| s.id == id);
    let alive = info.map(|s| s.alive).unwrap_or(true);
    let focused = params.focused == Some(id);
    let bell_flash = params.bell_flashes.contains(&id);
    let empty_screen = PaneScreen::default();
    let screen: &PaneScreen = params
        .screens
        .get(&id)
        .map(Arc::as_ref)
        .unwrap_or(&empty_screen);

    let border_stroke = if bell_flash {
        Stroke::new(2.0, params.theme.warn)
    } else if focused {
        Stroke::new(1.5, params.theme.accent)
    } else {
        Stroke::new(1.0, params.theme.hairline)
    };

    let pane_title = smart_session_title(info, &id);
    let harness_badge = info
        .and_then(|s| s.harness.as_ref())
        .map(|h| h.as_str())
        .unwrap_or("shell");

    ui.scope_builder(UiBuilder::new().max_rect(rect), |ui| {
        Frame::new()
            .fill(params.theme.panel)
            .stroke(border_stroke)
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::ZERO)
            .show(ui, |ui| {
                ui.set_min_size(rect.size());
                ui.set_max_size(rect.size());

                // Compact pane header
                Frame::new()
                    .fill(if focused {
                        params.theme.panel_elevated
                    } else {
                        params.theme.panel
                    })
                    .inner_margin(Margin::symmetric(10, 5))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let dot_color = if alive {
                                params.theme.ok
                            } else {
                                params.theme.bad
                            };
                            ui.colored_label(dot_color, "●");
                            ui.label(
                                RichText::new(&pane_title)
                                    .color(if focused {
                                        params.theme.text
                                    } else {
                                        params.theme.muted
                                    })
                                    .size(12.0)
                                    .strong(),
                            );
                            if harness_badge != "shell" {
                                ui.label(
                                    RichText::new(format!("[{harness_badge}]"))
                                        .color(params.theme.accent)
                                        .size(11.0),
                                );
                            }
                            if screen.styled.alt_screen {
                                ui.label(
                                    RichText::new("ALT")
                                        .color(params.theme.warn)
                                        .size(10.5)
                                        .monospace(),
                                );
                            }

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add(subtle_icon_btn("×", params.theme))
                                        .on_hover_text("Close pane (⌘W)")
                                        .clicked()
                                    {
                                        out.actions.push(PaneAction::Kill(id));
                                    }
                                    if ui
                                        .add(subtle_icon_btn("⊟", params.theme))
                                        .on_hover_text("Split down (⌘⇧D)")
                                        .clicked()
                                    {
                                        out.actions
                                            .push(PaneAction::Split(id, SplitDir::Horizontal));
                                    }
                                    if ui
                                        .add(subtle_icon_btn("⊞", params.theme))
                                        .on_hover_text("Split right (⌘D)")
                                        .clicked()
                                    {
                                        out.actions.push(PaneAction::Split(id, SplitDir::Vertical));
                                    }
                                    ui.label(
                                        RichText::new(format!("{}×{}", screen.cols, screen.rows))
                                            .color(params.theme.muted)
                                            .size(10.5)
                                            .monospace(),
                                    );
                                },
                            );
                        });
                    });

                // Terminal surface
                let scroll_accum = params.scroll_accums.entry(id).or_insert(0.0);
                let has_selection = params
                    .selection
                    .is_some_and(|s| s.session_id == id && !s.is_empty());

                let term_res = Frame::new()
                    .fill(params.theme.term_bg)
                    .inner_margin(Margin::symmetric(6, 4))
                    .show(ui, |ui| {
                        paint_terminal_pane(
                            ui,
                            TerminalPaintParams {
                                session_id: id,
                                cwd: info.map_or("", |s| {
                                    s.pwd.as_deref().filter(|p| !p.is_empty()).unwrap_or(&s.cwd)
                                }),
                                focus_id: focused.then_some(params.term_focus_id),
                                screen,
                                alive,
                                focused,
                                has_selection,
                                selection: params.selection,
                                cursor_style: params.cursor_style,
                                blink_hz: params.blink_hz,
                                font_size: params.font_size,
                                theme: params.theme,
                                scroll_accum,
                            },
                        )
                    })
                    .inner;

                out.pane_sizes.push((
                    id,
                    term_res.grid_size.0,
                    term_res.grid_size.1,
                    term_res.cell_px.0,
                    term_res.cell_px.1,
                ));
                if focused {
                    out.focused_ime_rects = Some((term_res.pane_rect, term_res.cursor_rect));
                }
                if term_res.clicked {
                    out.actions.push(PaneAction::Focus(id));
                }
                if let Some(sel_update) = term_res.updated_selection {
                    out.updated_selection = Some(sel_update);
                }
                if let Some(sa) = term_res.scroll_action {
                    out.actions.push(PaneAction::Scroll(id, sa));
                }
                if let Some(bytes) = term_res.alt_scroll_bytes {
                    out.actions.push(PaneAction::Write(id, bytes));
                }
                for mev in term_res.mouse_events {
                    out.actions.push(PaneAction::Mouse(id, mev));
                }
                if term_res.restart_clicked {
                    out.actions.push(PaneAction::Restart(id));
                }
                if term_res.close_clicked {
                    out.actions.push(PaneAction::Kill(id));
                }
                if let Some(ctx_action) = term_res.context_action {
                    out.actions.push(PaneAction::Context(id, ctx_action));
                }
            });
    });
}

pub fn smart_session_title(info: Option<&SessionInfo>, id: &SessionId) -> String {
    let short = &id.to_string()[..8];
    let Some(s) = info else {
        return short.to_string();
    };
    if !s.title.is_empty() && !s.title.starts_with("session-") {
        return truncate_label(&s.title, 26);
    }
    let dir_src = s.pwd.as_deref().unwrap_or(s.cwd.as_str());
    if let Some(name) = Path::new(dir_src).file_name().and_then(|n| n.to_str()) {
        if !name.is_empty() {
            return format!("{name} · {short}");
        }
    }
    short.to_string()
}

fn truncate_label(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod splitter_tests {
    use super::*;
    use crate::prefs::ThemeId;
    use aibterm_core::{auto_layout, AutoLayoutMode};
    use egui::{Event, PointerButton, RawInput};

    fn info(id: SessionId) -> SessionInfo {
        SessionInfo {
            id,
            title: "t".into(),
            cwd: "/".into(),
            pwd: None,
            cols: 80,
            rows: 24,
            alive: true,
            harness: None,
            created_at: "now".into(),
            agent_meta: aibterm_core::AgentMeta::default(),
        }
    }

    fn ratio_of(l: &LayoutSpec) -> f32 {
        match &l.root {
            LayoutNode::Split { ratio, .. } => *ratio,
            other => panic!("not a split: {other:?}"),
        }
    }

    #[test]
    fn dragging_divider_changes_ratio() {
        let (a, b) = (SessionId::new(), SessionId::new());
        let layout = auto_layout(AutoLayoutMode::Tile, &[a, b]);
        assert!(matches!(layout.root, LayoutNode::Split { .. }));
        let sessions = vec![info(a), info(b)];
        let screens = HashMap::new();
        let theme = ThemePalette::for_id(ThemeId::default());
        let bells = HashSet::new();
        let mut accums = HashMap::new();
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 600.0));

        let mut last_updated: Option<LayoutSpec> = None;
        let mut frame = |events: Vec<Event>| {
            let mut raw = RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            raw.events = events;
            let mut got = None;
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default()
                    .frame(Frame::new())
                    .show(ctx, |ui| {
                        let mut params = LayoutRenderParams {
                            layout: &layout,
                            sessions: &sessions,
                            screens: &screens,
                            focused: Some(a),
                            term_focus_id: egui::Id::new("term"),
                            selection: None,
                            bell_flashes: &bells,
                            cursor_style: crate::prefs::CursorStyle::default(),
                            blink_hz: 1.0,
                            font_size: 14.0,
                            theme: &theme,
                            scroll_accums: &mut accums,
                        };
                        let out = render_layout(ui, &mut params);
                        if out.updated_layout.is_some() {
                            got = out.updated_layout;
                        }
                    });
            });
            if got.is_some() {
                last_updated = got;
            }
        };

        let y = 300.0;
        let bar_x = 500.0;
        let mv = |x: f32| Event::PointerMoved(Pos2::new(x, y));
        let btn = |x: f32, pressed: bool| Event::PointerButton {
            pos: Pos2::new(x, y),
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(vec![]);
        frame(vec![mv(bar_x)]);
        frame(vec![mv(bar_x)]);
        frame(vec![btn(bar_x, true)]);
        for i in 1..=6 {
            frame(vec![mv(bar_x + 10.0 * i as f32)]);
        }
        frame(vec![btn(bar_x + 60.0, false)]);
        frame(vec![]);
        let l = last_updated.expect("drag must produce an updated layout");
        let r = ratio_of(&l);
        assert!(r > 0.55, "ratio should grow after dragging right, got {r}");
    }
}
