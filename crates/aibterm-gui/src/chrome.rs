//! Top tab bar, command palette (⌘K), command-split bar, status bar, and modals.

use crate::layout_view::smart_session_title;
use crate::prefs::{CursorStyle, GuiPrefs, InteractionMode, ThemeId};
use crate::rpc::RpcSnapshot;
use crate::theme::{ghost_btn, primary_btn, tab_pill, ThemePalette};
use aibterm_core::{help_text, AutoLayoutMode, CheckpointId, HarnessKind, SessionId, SplitDir};
use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Frame, Key, Margin, RichText, Stroke,
    TextEdit, Ui,
};

#[derive(Debug, Clone)]
pub enum PaletteAction {
    NewShell,
    SplitRight,
    SplitDown,
    CloseSession,
    ClearScreen,
    ToggleInputMode,
    SetTheme(ThemeId),
    SetCursor(CursorStyle),
    LayoutAuto(AutoLayoutMode),
    LayoutSave,
    LayoutLoad,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    CreateCheckpoint,
    RestoreCheckpoint(CheckpointId),
    SpawnHarness(HarnessKind),
    ToggleStatusBar,
    ShowHelp,
    Daemon(DaemonAction),
}

#[derive(Debug, Clone)]
pub enum TopBarAction {
    NewShell,
    FocusSession(SessionId),
    KillSession(SessionId),
    CheckpointSession(SessionId),
    CopyScreen(SessionId),
    Split(SplitDir),
    LayoutAuto(AutoLayoutMode),
    LayoutSave,
    LayoutLoad,
    SetInteraction(InteractionMode),
    SetCursor(CursorStyle),
    SetTheme(ThemeId),
    ZoomDelta(f32),
    ZoomReset,
    ToggleOptionAsAlt,
    ToggleStatusBar,
    SpawnHarness(HarnessKind),
    OpenPalette,
    ToggleHelp,
    RestartDaemon,
    StopDaemon,
}

pub fn draw_top_bar(
    ctx: &egui::Context,
    snap: &RpcSnapshot,
    focused: Option<SessionId>,
    prefs: &GuiPrefs,
    theme: &ThemePalette,
) -> Vec<TopBarAction> {
    let mut actions = Vec::new();
    egui::TopBottomPanel::top("chrome")
        .exact_height(46.0)
        .frame(
            Frame::new()
                .fill(theme.panel)
                .stroke(Stroke::new(1.0, theme.hairline))
                .inner_margin(Margin::symmetric(12, 0)),
        )
        .show(ctx, |ui| {
            ui.horizontal_centered(|ui| {
                ui.label(
                    RichText::new("aibterm")
                        .color(theme.text)
                        .size(15.0)
                        .strong(),
                );
                ui.add_space(6.0);
                if ui
                    .add(primary_btn("+", theme).min_size(egui::vec2(26.0, 26.0)))
                    .on_hover_text("New shell (⌘N)")
                    .clicked()
                {
                    actions.push(TopBarAction::NewShell);
                }

                ui.menu_button(RichText::new("▾").color(theme.muted).size(12.0), |ui| {
                    ui.label(RichText::new("Spawn session").color(theme.muted).size(11.0));
                    if ui.button("Shell (⌘N)").clicked() {
                        actions.push(TopBarAction::NewShell);
                        ui.close_menu();
                    }
                    if !snap.harnesses.is_empty() {
                        ui.separator();
                        for h in &snap.harnesses {
                            if h.kind == HarnessKind::Shell {
                                continue;
                            }
                            let label = if !h.spawnable {
                                format!("{} (detect only)", h.kind.as_str())
                            } else if h.available {
                                h.kind.as_str().to_string()
                            } else {
                                format!("{} (not found)", h.kind.as_str())
                            };
                            if ui
                                .add_enabled(h.available && h.spawnable, egui::Button::new(label))
                                .clicked()
                            {
                                actions.push(TopBarAction::SpawnHarness(h.kind.clone()));
                                ui.close_menu();
                            }
                        }
                    }
                });

                ui.add_space(6.0);

                egui::ScrollArea::horizontal()
                    .id_salt("tab_strip")
                    .max_width((ui.available_width() - 320.0).max(120.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            for (idx, s) in snap.sessions.iter().enumerate() {
                                let selected = focused == Some(s.id);
                                let dot = if s.alive { "●" } else { "○" };
                                let title = smart_session_title(Some(s), &s.id);
                                let num = if idx < 9 {
                                    format!("{} ", idx + 1)
                                } else {
                                    String::new()
                                };
                                let label = format!("{dot} {num}{title}");
                                let resp = ui.add(tab_pill(&label, selected, theme));
                                if resp.clicked() {
                                    actions.push(TopBarAction::FocusSession(s.id));
                                }
                                resp.context_menu(|ui| {
                                    if ui.button("Split right (⌘D)").clicked() {
                                        actions.push(TopBarAction::FocusSession(s.id));
                                        actions.push(TopBarAction::Split(SplitDir::Vertical));
                                        ui.close_menu();
                                    }
                                    if ui.button("Split down (⌘⇧D)").clicked() {
                                        actions.push(TopBarAction::FocusSession(s.id));
                                        actions.push(TopBarAction::Split(SplitDir::Horizontal));
                                        ui.close_menu();
                                    }
                                    if ui.button("Checkpoint").clicked() {
                                        actions.push(TopBarAction::CheckpointSession(s.id));
                                        ui.close_menu();
                                    }
                                    if ui.button("Copy screen").clicked() {
                                        actions.push(TopBarAction::CopyScreen(s.id));
                                        ui.close_menu();
                                    }
                                    ui.separator();
                                    if ui.button("Kill session (⌘W)").clicked() {
                                        actions.push(TopBarAction::KillSession(s.id));
                                        ui.close_menu();
                                    }
                                });
                            }
                        });
                    });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (c, t) = if snap.connected {
                        (theme.ok, snap.status.as_str())
                    } else {
                        (theme.bad, "offline")
                    };
                    ui.label(RichText::new(t).color(theme.muted).size(11.5));
                    ui.colored_label(c, "●");

                    if ui.add(ghost_btn("Help", theme)).clicked() {
                        actions.push(TopBarAction::ToggleHelp);
                    }
                    if ui
                        .add(ghost_btn("⌘K", theme))
                        .on_hover_text("Command Palette (⌘K)")
                        .clicked()
                    {
                        actions.push(TopBarAction::OpenPalette);
                    }

                    ui.menu_button(RichText::new("View").color(theme.muted).size(12.5), |ui| {
                        ui.label(RichText::new("Theme").color(theme.muted).size(11.0));
                        for tid in ThemeId::all() {
                            let mark = if prefs.theme == *tid { "● " } else { "○ " };
                            if ui.button(format!("{mark}{}", tid.label())).clicked() {
                                actions.push(TopBarAction::SetTheme(*tid));
                                ui.close_menu();
                            }
                        }
                        ui.separator();
                        ui.label(RichText::new("Font size").color(theme.muted).size(11.0));
                        ui.horizontal(|ui| {
                            if ui.button("−").clicked() {
                                actions.push(TopBarAction::ZoomDelta(-1.0));
                            }
                            ui.label(format!("{:.0}px", prefs.font_size));
                            if ui.button("+").clicked() {
                                actions.push(TopBarAction::ZoomDelta(1.0));
                            }
                            if ui.button("Reset").clicked() {
                                actions.push(TopBarAction::ZoomReset);
                            }
                        });
                        ui.separator();
                        ui.label(RichText::new("Input mode").color(theme.muted).size(11.0));
                        for mode in [InteractionMode::Terminal, InteractionMode::CommandSplit] {
                            let mark = if prefs.interaction == mode {
                                "● "
                            } else {
                                "○ "
                            };
                            if ui.button(format!("{mark}{}", mode.label())).clicked() {
                                actions.push(TopBarAction::SetInteraction(mode));
                                ui.close_menu();
                            }
                        }
                        let alt_mark = if prefs.option_as_alt { "☑ " } else { "☐ " };
                        if ui.button(format!("{alt_mark}Option as Alt/Meta")).clicked() {
                            actions.push(TopBarAction::ToggleOptionAsAlt);
                            ui.close_menu();
                        }
                        let bar_mark = if prefs.show_status_bar {
                            "☑ "
                        } else {
                            "☐ "
                        };
                        if ui.button(format!("{bar_mark}Show status bar")).clicked() {
                            actions.push(TopBarAction::ToggleStatusBar);
                            ui.close_menu();
                        }
                        ui.separator();
                        ui.label(RichText::new("Cursor").color(theme.muted).size(11.0));
                        for style in CursorStyle::all() {
                            let mark = if prefs.cursor_style == *style {
                                "● "
                            } else {
                                "○ "
                            };
                            if ui.button(format!("{mark}{}", style.label())).clicked() {
                                actions.push(TopBarAction::SetCursor(*style));
                                ui.close_menu();
                            }
                        }
                    });

                    ui.menu_button(
                        RichText::new("Daemon").color(theme.muted).size(12.5),
                        |ui| {
                            if ui.button("Restart daemon…").clicked() {
                                actions.push(TopBarAction::RestartDaemon);
                                ui.close_menu();
                            }
                            if ui.button("Stop daemon…").clicked() {
                                actions.push(TopBarAction::StopDaemon);
                                ui.close_menu();
                            }
                        },
                    );

                    ui.menu_button(
                        RichText::new("Layout").color(theme.muted).size(12.5),
                        |ui| {
                            if ui.button("Split right (⌘D)").clicked() {
                                actions.push(TopBarAction::Split(SplitDir::Vertical));
                                ui.close_menu();
                            }
                            if ui.button("Split down (⌘⇧D)").clicked() {
                                actions.push(TopBarAction::Split(SplitDir::Horizontal));
                                ui.close_menu();
                            }
                            ui.separator();
                            for (name, mode) in [
                                ("Tabs (Stack)", AutoLayoutMode::Stack),
                                ("Tile", AutoLayoutMode::Tile),
                                ("Grid", AutoLayoutMode::Grid),
                            ] {
                                if ui.button(name).clicked() {
                                    actions.push(TopBarAction::LayoutAuto(mode));
                                    ui.close_menu();
                                }
                            }
                            ui.separator();
                            if ui.button("Save default").clicked() {
                                actions.push(TopBarAction::LayoutSave);
                                ui.close_menu();
                            }
                            if ui.button("Load default").clicked() {
                                actions.push(TopBarAction::LayoutLoad);
                                ui.close_menu();
                            }
                        },
                    );
                });
            });
        });
    actions
}

pub struct CommandSplitOutput {
    pub submit_line: Option<String>,
    pub ctrl_c: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CommandBarKey {
    Ignore,
    CtrlC,
    Submit,
    HistoryPrev,
    HistoryNext,
}

/// Keys handled by the command bar before the text field sees them.
///
/// On Linux and Windows egui sets `modifiers.command` for Control, so a
/// `command` check before Ctrl-C drops the interrupt. `mac_cmd` is the Mac ⌘ key.
fn command_bar_key(key: Key, modifiers: egui::Modifiers) -> CommandBarKey {
    if modifiers.ctrl && key == Key::C && !modifiers.mac_cmd {
        return CommandBarKey::CtrlC;
    }
    if modifiers.command || modifiers.mac_cmd {
        return CommandBarKey::Ignore;
    }
    match key {
        Key::Enter => CommandBarKey::Submit,
        Key::ArrowUp => CommandBarKey::HistoryPrev,
        Key::ArrowDown => CommandBarKey::HistoryNext,
        _ => CommandBarKey::Ignore,
    }
}

pub struct CommandSplitParams<'a> {
    pub command_line: &'a mut String,
    pub command_id: egui::Id,
    pub cmd_focus_at_start: bool,
    pub wants_focus: &'a mut bool,
    pub history: &'a [String],
    pub history_idx: &'a mut Option<usize>,
    pub theme: &'a ThemePalette,
}

pub fn draw_command_split_bar(
    ctx: &egui::Context,
    params: CommandSplitParams<'_>,
) -> CommandSplitOutput {
    let CommandSplitParams {
        command_line,
        command_id,
        cmd_focus_at_start,
        wants_focus,
        history,
        history_idx,
        theme,
    } = params;
    let mut out = CommandSplitOutput {
        submit_line: None,
        ctrl_c: false,
    };

    if cmd_focus_at_start {
        ctx.input(|i| {
            for ev in &i.events {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = ev
                {
                    match command_bar_key(*key, *modifiers) {
                        CommandBarKey::Ignore => {}
                        CommandBarKey::CtrlC => out.ctrl_c = true,
                        CommandBarKey::Submit => {
                            out.submit_line = Some(std::mem::take(command_line));
                            *history_idx = None;
                        }
                        CommandBarKey::HistoryPrev if !history.is_empty() => {
                            let next = match *history_idx {
                                None => history.len() - 1,
                                Some(idx) => idx.saturating_sub(1),
                            };
                            *history_idx = Some(next);
                            *command_line = history[next].clone();
                        }
                        CommandBarKey::HistoryPrev => {}
                        CommandBarKey::HistoryNext => {
                            if let Some(idx) = *history_idx {
                                if idx + 1 < history.len() {
                                    *history_idx = Some(idx + 1);
                                    *command_line = history[idx + 1].clone();
                                } else {
                                    *history_idx = None;
                                    command_line.clear();
                                }
                            }
                        }
                    }
                }
            }
        });
    }

    egui::TopBottomPanel::bottom("cmd")
        .exact_height(56.0)
        .frame(
            Frame::new()
                .fill(theme.panel)
                .stroke(Stroke::new(1.0, theme.hairline))
                .inner_margin(Margin::symmetric(14, 8)),
        )
        .show(ctx, |ui| {
            Frame::new()
                .fill(theme.term_bg)
                .stroke(Stroke::new(1.5, theme.accent))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("❯")
                                .color(theme.accent)
                                .monospace()
                                .size(15.0)
                                .strong(),
                        );
                        let te = TextEdit::singleline(command_line)
                            .id(command_id)
                            .frame(false)
                            .desired_width(ui.available_width())
                            .text_color(theme.term_fg)
                            .hint_text(
                                RichText::new(
                                    "Command — Enter sends · ↑↓ history · Ctrl-C interrupts",
                                )
                                .color(theme.muted),
                            )
                            .font(FontId::new(14.5, FontFamily::Monospace));
                        let resp = ui.add(te);
                        if *wants_focus || out.submit_line.is_some() || out.ctrl_c {
                            resp.request_focus();
                            *wants_focus = false;
                        }
                    });
                });
        });

    out
}

pub fn draw_status_bar(
    ctx: &egui::Context,
    snap: &RpcSnapshot,
    focused: Option<SessionId>,
    prefs: &GuiPrefs,
    theme: &ThemePalette,
) -> Option<InteractionMode> {
    let mut toggle_mode = None;
    let info = focused.and_then(|id| snap.sessions.iter().find(|s| s.id == id));
    let screen = focused.and_then(|id| snap.screens.get(&id));

    egui::TopBottomPanel::bottom("status_bar")
        .exact_height(24.0)
        .frame(
            Frame::new()
                .fill(theme.panel)
                .stroke(Stroke::new(1.0, theme.hairline))
                .inner_margin(Margin::symmetric(12, 2)),
        )
        .show(ctx, |ui| {
            ui.horizontal_centered(|ui| {
                if let Some(s) = info {
                    let dir = s.pwd.as_deref().unwrap_or(&s.cwd);
                    ui.label(RichText::new(dir).color(theme.muted).size(11.0).monospace());
                } else {
                    ui.label(
                        RichText::new("no active session")
                            .color(theme.muted)
                            .size(11.0),
                    );
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new("⌘K palette · ⌘D split · ⌘N new")
                            .color(theme.muted)
                            .size(11.0),
                    );
                    ui.separator();
                    ui.label(
                        RichText::new(prefs.theme.label())
                            .color(theme.muted)
                            .size(11.0),
                    );
                    ui.separator();
                    let mode_label = match prefs.interaction {
                        InteractionMode::Terminal => "direct",
                        InteractionMode::CommandSplit => "cmd+out",
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(mode_label).color(theme.accent).size(11.0),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::NONE),
                        )
                        .on_hover_text("Click to toggle Terminal / Command+Output mode")
                        .clicked()
                    {
                        toggle_mode = Some(match prefs.interaction {
                            InteractionMode::Terminal => InteractionMode::CommandSplit,
                            InteractionMode::CommandSplit => InteractionMode::Terminal,
                        });
                    }
                    if let Some(sc) = screen {
                        ui.separator();
                        ui.label(
                            RichText::new(format!(
                                "Ln {}, Col {} · {}×{}",
                                sc.cursor_row + 1,
                                sc.cursor_col + 1,
                                sc.cols,
                                sc.rows
                            ))
                            .color(theme.muted)
                            .size(11.0)
                            .monospace(),
                        );
                        if !sc.styled.viewport_active {
                            ui.separator();
                            ui.label(
                                RichText::new("SCROLLED")
                                    .color(theme.warn)
                                    .size(10.5)
                                    .strong(),
                            );
                        }
                    }
                });
            });
        });

    toggle_mode
}

pub fn draw_command_palette(
    ctx: &egui::Context,
    open: &mut bool,
    query: &mut String,
    selected_idx: &mut usize,
    snap: &RpcSnapshot,
    prefs: &GuiPrefs,
    theme: &ThemePalette,
) -> Option<PaletteAction> {
    if !*open {
        return None;
    }

    let mut entries: Vec<(String, String, PaletteAction)> = vec![
        ("New Shell Tab".into(), "⌘N".into(), PaletteAction::NewShell),
        ("Split Right".into(), "⌘D".into(), PaletteAction::SplitRight),
        ("Split Down".into(), "⌘⇧D".into(), PaletteAction::SplitDown),
        (
            "Close Focused Pane".into(),
            "⌘W".into(),
            PaletteAction::CloseSession,
        ),
        (
            "Clear Screen".into(),
            "⌘⇧K".into(),
            PaletteAction::ClearScreen,
        ),
        (
            format!("Switch Input Mode (now: {})", prefs.interaction.label()),
            "View".into(),
            PaletteAction::ToggleInputMode,
        ),
        (
            "Layout: Tabs (Stack)".into(),
            "Layout".into(),
            PaletteAction::LayoutAuto(AutoLayoutMode::Stack),
        ),
        (
            "Layout: Tile".into(),
            "Layout".into(),
            PaletteAction::LayoutAuto(AutoLayoutMode::Tile),
        ),
        (
            "Layout: Grid".into(),
            "Layout".into(),
            PaletteAction::LayoutAuto(AutoLayoutMode::Grid),
        ),
        (
            "Layout: Save Default".into(),
            "Layout".into(),
            PaletteAction::LayoutSave,
        ),
        (
            "Layout: Load Default".into(),
            "Layout".into(),
            PaletteAction::LayoutLoad,
        ),
        ("Zoom In".into(), "⌘+".into(), PaletteAction::ZoomIn),
        ("Zoom Out".into(), "⌘-".into(), PaletteAction::ZoomOut),
        ("Zoom Reset".into(), "⌘0".into(), PaletteAction::ZoomReset),
        (
            "Create Checkpoint".into(),
            "Session".into(),
            PaletteAction::CreateCheckpoint,
        ),
        (
            "Toggle Status Bar".into(),
            "View".into(),
            PaletteAction::ToggleStatusBar,
        ),
        ("Show Help".into(), "⌘/".into(), PaletteAction::ShowHelp),
        (
            "Daemon: Restart".into(),
            "Daemon".into(),
            PaletteAction::Daemon(DaemonAction::Restart),
        ),
        (
            "Daemon: Stop".into(),
            "Daemon".into(),
            PaletteAction::Daemon(DaemonAction::Stop),
        ),
    ];

    for tid in ThemeId::all() {
        entries.push((
            format!("Theme: {}", tid.label()),
            "Theme".into(),
            PaletteAction::SetTheme(*tid),
        ));
    }
    for cs in CursorStyle::all() {
        entries.push((
            format!("Cursor: {}", cs.label()),
            "Cursor".into(),
            PaletteAction::SetCursor(*cs),
        ));
    }
    for h in &snap.harnesses {
        if h.available && h.spawnable && h.kind != HarnessKind::Shell {
            entries.push((
                format!("Spawn Harness: {}", h.kind.as_str()),
                "AI".into(),
                PaletteAction::SpawnHarness(h.kind.clone()),
            ));
        }
    }
    for cp in &snap.checkpoints {
        entries.push((
            format!(
                "Restore Checkpoint: {} ({})",
                cp.label,
                &cp.id.to_string()[..8]
            ),
            "Checkpoint".into(),
            PaletteAction::RestoreCheckpoint(cp.id),
        ));
    }

    let q = query.trim().to_ascii_lowercase();
    let filtered: Vec<_> = entries
        .into_iter()
        .filter(|(label, cat, _)| {
            q.is_empty()
                || label.to_ascii_lowercase().contains(&q)
                || cat.to_ascii_lowercase().contains(&q)
        })
        .collect();

    if *selected_idx >= filtered.len() {
        *selected_idx = filtered.len().saturating_sub(1);
    }

    let mut chosen = None;
    let mut close_now = false;

    ctx.input(|i| {
        if i.key_pressed(Key::Escape) {
            close_now = true;
        } else if i.key_pressed(Key::ArrowDown) && !filtered.is_empty() {
            *selected_idx = (*selected_idx + 1) % filtered.len();
        } else if i.key_pressed(Key::ArrowUp) && !filtered.is_empty() {
            *selected_idx = (*selected_idx + filtered.len() - 1) % filtered.len();
        } else if i.key_pressed(Key::Enter) {
            if let Some((_, _, act)) = filtered.get(*selected_idx) {
                chosen = Some(act.clone());
                close_now = true;
            }
        }
    });

    egui::Window::new("Command Palette")
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_TOP, [0.0, 72.0])
        .fixed_size([520.0, 380.0])
        .frame(
            Frame::new()
                .fill(theme.panel)
                .stroke(Stroke::new(1.5, theme.accent))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(14)),
        )
        .show(ctx, |ui| {
            let te = TextEdit::singleline(query)
                .hint_text("Type a command, theme, cursor, or harness…")
                .desired_width(ui.available_width())
                .font(FontId::new(14.5, FontFamily::Proportional));
            let resp = ui.add(te);
            resp.request_focus();
            ui.add_space(8.0);
            egui::ScrollArea::vertical()
                .max_height(310.0)
                .show(ui, |ui| {
                    for (idx, (label, badge, act)) in filtered.iter().enumerate() {
                        let is_sel = idx == *selected_idx;
                        let row_frame = Frame::new()
                            .fill(if is_sel {
                                theme.panel_active
                            } else {
                                Color32::TRANSPARENT
                            })
                            .corner_radius(CornerRadius::same(7))
                            .inner_margin(Margin::symmetric(10, 6));
                        let row_resp = row_frame.show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(label)
                                        .color(if is_sel { theme.text } else { theme.muted })
                                        .size(13.0),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            RichText::new(badge)
                                                .color(theme.accent)
                                                .size(11.0)
                                                .monospace(),
                                        );
                                    },
                                );
                            });
                        });
                        if row_resp.response.interact(egui::Sense::click()).clicked() {
                            chosen = Some(act.clone());
                            close_now = true;
                        }
                    }
                });
        });

    if close_now {
        *open = false;
        query.clear();
    }
    chosen
}

pub fn draw_help_window(ctx: &egui::Context, show_help: &mut bool, theme: &ThemePalette) {
    if !*show_help {
        return;
    }
    egui::Window::new("Help — aibterm")
        .collapsible(false)
        .resizable(true)
        .default_size([640.0, 480.0])
        .frame(
            Frame::new()
                .fill(theme.panel)
                .stroke(Stroke::new(1.0, theme.hairline))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(16)),
        )
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .max_height(390.0)
                .show(ui, |ui| {
                    ui.monospace(help_text());
                });
            ui.add_space(10.0);
            if ui.add(ghost_btn("Close", theme)).clicked() {
                *show_help = false;
            }
        });
}

pub fn centered_card(ui: &mut Ui, theme: &ThemePalette, add: impl FnOnce(&mut Ui)) {
    ui.vertical_centered(|ui| {
        ui.add_space(ui.available_height() * 0.2);
        Frame::new()
            .fill(theme.panel)
            .stroke(Stroke::new(1.0, theme.hairline))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::same(28))
            .show(ui, |ui| {
                ui.set_min_width(400.0);
                add(ui);
            });
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonAction {
    Restart,
    Stop,
}

/// Confirmation modal: running sessions end when the daemon stops.
/// Returns `Some(action)` once the user confirms.
pub fn draw_daemon_confirm(
    ctx: &egui::Context,
    pending: &mut Option<DaemonAction>,
    session_count: usize,
    theme: &ThemePalette,
) -> Option<DaemonAction> {
    let action = (*pending)?;
    let verb = match action {
        DaemonAction::Restart => "Restart",
        DaemonAction::Stop => "Stop",
    };
    let mut confirmed = None;
    let mut close = false;
    egui::Window::new(format!("{verb} daemon?"))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .frame(
            Frame::new()
                .fill(theme.panel)
                .stroke(Stroke::new(1.0, theme.hairline))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(16)),
        )
        .show(ctx, |ui| {
            ui.label(format!(
                "{session_count} running session(s) will end. Checkpoints are kept."
            ));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.add(primary_btn(verb, theme)).clicked() {
                    confirmed = Some(action);
                    close = true;
                }
                if ui.add(ghost_btn("Cancel", theme)).clicked() {
                    close = true;
                }
            });
        });
    if close {
        *pending = None;
    }
    confirmed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctrl_c_works_when_command_means_ctrl() {
        let linux = egui::Modifiers {
            ctrl: true,
            command: true,
            ..egui::Modifiers::NONE
        };
        assert_eq!(command_bar_key(Key::C, linux), CommandBarKey::CtrlC);
        assert_eq!(command_bar_key(Key::Enter, linux), CommandBarKey::Ignore);
    }

    #[test]
    fn mac_cmd_c_is_not_an_interrupt() {
        let cmd = egui::Modifiers {
            mac_cmd: true,
            command: true,
            ..egui::Modifiers::NONE
        };
        assert_eq!(command_bar_key(Key::C, cmd), CommandBarKey::Ignore);

        let ctrl = egui::Modifiers {
            ctrl: true,
            ..egui::Modifiers::NONE
        };
        assert_eq!(command_bar_key(Key::C, ctrl), CommandBarKey::CtrlC);
        assert_eq!(
            command_bar_key(Key::Enter, egui::Modifiers::NONE),
            CommandBarKey::Submit
        );
    }
}
