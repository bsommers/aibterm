//! Modern, daemon-first terminal GUI powered by libghostty-vt RenderState + egui/wgpu.

#[cfg(any(target_os = "macos", test))]
mod bundle;
mod chrome;
mod input;
mod layout_view;
mod links;
mod prefs;
mod rpc;
mod terminal_view;
mod theme;

use aibterm_core::{ScrollAction, SessionId, SplitDir};
use chrome::{
    centered_card, draw_command_palette, draw_command_split_bar, draw_help_window, draw_status_bar,
    draw_top_bar, CommandSplitParams, PaletteAction, TopBarAction,
};
use eframe::egui::{self, Frame, Key, Margin};
use input::{collect_terminal_inputs, gui_shortcut_mod, TerminalInputItem};
use layout_view::{render_layout, LayoutRenderParams, PaneAction};
use prefs::{CursorStyle, GuiPrefs, InteractionMode, ThemeId};
use rpc::{RpcHandle, RpcReq, RpcSnapshot};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use terminal_view::{extract_selected_text, SelectionRange, TerminalContextAction};
use theme::{apply_theme, ghost_btn, install_system_fonts, primary_btn, ThemePalette};

fn main() -> eframe::Result<()> {
    #[cfg(target_os = "macos")]
    if bundle::launched_from_app() {
        // Finder starts an app in /. Resolve the first shell's cwd before
        // starting any threads. A focused session still takes precedence.
        if let Some(home) = std::env::var_os("HOME") {
            let _ = std::env::set_current_dir(home);
        }
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1320.0, 840.0])
            .with_min_inner_size([780.0, 480.0])
            .with_title("aibterm"),
        ..Default::default()
    };

    eframe::run_native(
        "aibterm",
        options,
        Box::new(|cc| {
            let prefs = GuiPrefs::load();
            let theme = ThemePalette::for_id(prefs.theme);
            install_system_fonts(&cc.egui_ctx);
            apply_theme(&cc.egui_ctx, &theme, prefs.font_size);
            let rpc = RpcHandle::start(cc.egui_ctx.clone());
            Ok(Box::new(GuiApp::new(rpc, prefs)))
        }),
    )
}

struct GuiApp {
    rpc: RpcHandle,
    prefs: GuiPrefs,
    focused: Option<SessionId>,
    auto_spawned_initial: bool,
    show_help: bool,
    pending_daemon: Option<chrome::DaemonAction>,
    show_palette: bool,
    palette_query: String,
    palette_selected: usize,
    command_line: String,
    command_history: Vec<String>,
    command_history_idx: Option<usize>,
    term_focus_id: egui::Id,
    command_id: egui::Id,
    term_wants_focus: bool,
    selection: Option<SelectionRange>,
    scroll_accums: HashMap<SessionId, f32>,
    last_resizes: HashMap<SessionId, (u16, u16, u32, u32)>,
    pending_paste: Option<SessionId>,
    last_focus_sent: Option<(SessionId, bool)>,
    last_clipboard_seq: HashMap<SessionId, u64>,
    last_bell_seq: HashMap<SessionId, u64>,
    bell_until: HashMap<SessionId, Instant>,
}

impl GuiApp {
    fn new(rpc: RpcHandle, prefs: GuiPrefs) -> Self {
        Self {
            rpc,
            prefs,
            focused: None,
            auto_spawned_initial: false,
            show_help: false,
            pending_daemon: None,
            show_palette: false,
            palette_query: String::new(),
            palette_selected: 0,
            command_line: String::new(),
            command_history: Vec::new(),
            command_history_idx: None,
            term_focus_id: egui::Id::new("aibterm_terminal_focus"),
            command_id: egui::Id::new("aibterm_command_line"),
            term_wants_focus: true,
            selection: None,
            scroll_accums: HashMap::new(),
            last_resizes: HashMap::new(),
            pending_paste: None,
            last_focus_sent: None,
            last_clipboard_seq: HashMap::new(),
            last_bell_seq: HashMap::new(),
            bell_until: HashMap::new(),
        }
    }

    /// Directory for a new session: where the focused session is, if that is
    /// a directory here. The daemon refuses a directory that does not exist,
    /// and a session can report one that is gone or that is on another host
    /// (a shell inside `ssh`), so those fall back to the session's starting
    /// directory, then to this process's directory, then to home.
    fn default_cwd(&self, snap: &RpcSnapshot) -> String {
        let focused = self
            .focused
            .and_then(|id| snap.sessions.iter().find(|s| s.id == id));
        if aibterm_client::ConnectOpts::default().tcp.is_some() {
            // The daemon is elsewhere: its directories cannot be checked from
            // here. Pass the session's on, or none (the daemon then uses home).
            return focused
                .and_then(|s| s.pwd.clone().filter(|p| !p.is_empty()))
                .or_else(|| focused.map(|s| s.cwd.clone()))
                .unwrap_or_default();
        }
        let from_session = focused
            .into_iter()
            .flat_map(|s| [s.pwd.clone(), Some(s.cwd.clone())])
            .flatten()
            .map(PathBuf::from);
        let fallbacks = [
            std::env::current_dir().ok(),
            std::env::var_os("HOME").map(PathBuf::from),
        ];
        from_session
            .chain(fallbacks.into_iter().flatten())
            .find(|dir| dir.is_absolute() && dir.is_dir())
            .unwrap_or_else(|| PathBuf::from("/"))
            .display()
            .to_string()
    }

    fn focused_grid_size(&self, snap: &RpcSnapshot) -> (u16, u16) {
        if let Some(id) = self.focused {
            if let Some(sc) = snap.screens.get(&id) {
                if sc.cols >= 20 && sc.rows >= 5 {
                    return (sc.cols, sc.rows);
                }
            }
        }
        (100, 32)
    }

    fn set_theme(&mut self, ctx: &egui::Context, id: ThemeId) {
        self.prefs.theme = id;
        self.prefs.save();
        let theme = ThemePalette::for_id(id);
        apply_theme(ctx, &theme, self.prefs.font_size);
    }

    fn adjust_zoom(&mut self, ctx: &egui::Context, delta: f32) {
        self.prefs.font_size = (self.prefs.font_size + delta).clamp(10.0, 28.0);
        self.prefs.save();
        let theme = ThemePalette::for_id(self.prefs.theme);
        apply_theme(ctx, &theme, self.prefs.font_size);
    }

    fn reset_zoom(&mut self, ctx: &egui::Context) {
        self.prefs.font_size = 14.0;
        self.prefs.save();
        let theme = ThemePalette::for_id(self.prefs.theme);
        apply_theme(ctx, &theme, self.prefs.font_size);
    }

    fn set_cursor_style(&mut self, style: CursorStyle) {
        self.prefs.cursor_style = style;
        self.prefs.save();
    }

    fn set_interaction(&mut self, mode: InteractionMode) {
        self.prefs.interaction = mode;
        self.prefs.save();
        self.term_wants_focus = true;
    }

    /// Ask for confirmation when sessions would end; otherwise act immediately.
    fn request_daemon_action(&mut self, snap: &RpcSnapshot, act: chrome::DaemonAction) {
        if snap.connected && !snap.sessions.is_empty() {
            self.pending_daemon = Some(act);
        } else {
            self.send_daemon_action(act);
        }
    }

    fn send_daemon_action(&mut self, act: chrome::DaemonAction) {
        self.rpc.send(match act {
            chrome::DaemonAction::Restart => RpcReq::RestartDaemon,
            chrome::DaemonAction::Stop => RpcReq::StopDaemon,
        });
    }

    fn focus_session(&mut self, snap: &RpcSnapshot, id: SessionId) {
        self.focused = Some(id);
        self.term_wants_focus = true;
        let mut layout = snap.layout.clone();
        if layout.focused != Some(id) {
            layout.focus_session(id);
            self.rpc.send(RpcReq::LayoutApply { layout });
        }
    }

    fn copy_focused_or_selection(&self, ctx: &egui::Context, snap: &RpcSnapshot, id: SessionId) {
        if let Some(sel) = self.selection {
            if sel.session_id == id && !sel.is_empty() {
                if let Some(sc) = snap.screens.get(&id) {
                    let text = extract_selected_text(&sc.styled, &sc.text, sel);
                    ctx.copy_text(text);
                    return;
                }
            }
        }
        if let Some(sc) = snap.screens.get(&id) {
            ctx.copy_text(sc.text.clone());
        }
    }

    fn handle_global_shortcuts(&mut self, ctx: &egui::Context, snap: &RpcSnapshot) {
        let mut new_shell = false;
        let mut kill_focused = false;
        let mut split_dir: Option<SplitDir> = None;
        let mut tab_index: Option<usize> = None;
        let mut tab_step: isize = 0;
        let mut toggle_palette = false;
        let mut copy_req = false;
        let mut paste_req = false;
        let mut zoom_delta: Option<f32> = None;
        let mut zoom_reset = false;
        let mut clear_screen = false;
        let mut scroll_delta: Option<i32> = None;

        ctx.input(|i| {
            if i.modifiers.shift && i.key_pressed(Key::PageUp) {
                scroll_delta = Some(-12);
            }
            if i.modifiers.shift && i.key_pressed(Key::PageDown) {
                scroll_delta = Some(12);
            }
            if !gui_shortcut_mod(i.modifiers) {
                return;
            }
            if i.key_pressed(Key::Slash) || (!cfg!(target_os = "macos") && i.key_pressed(Key::H)) {
                self.show_help = !self.show_help;
            } else if i.key_pressed(Key::N) || i.key_pressed(Key::T) {
                new_shell = true;
            } else if i.key_pressed(Key::W) {
                kill_focused = true;
            } else if i.key_pressed(Key::D) {
                split_dir = Some(if i.modifiers.shift {
                    SplitDir::Horizontal
                } else {
                    SplitDir::Vertical
                });
            } else if i.key_pressed(Key::K) && i.modifiers.shift && cfg!(target_os = "macos") {
                clear_screen = true;
            } else if i.key_pressed(Key::K) || (i.modifiers.shift && i.key_pressed(Key::P)) {
                toggle_palette = true;
            } else if i.key_pressed(Key::C) {
                copy_req = true;
            } else if i.key_pressed(Key::V) {
                paste_req = true;
            } else if i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals) {
                zoom_delta = Some(1.0);
            } else if i.key_pressed(Key::Minus) {
                zoom_delta = Some(-1.0);
            } else if i.key_pressed(Key::Num0) {
                zoom_reset = true;
            } else if i.key_pressed(Key::OpenBracket) {
                tab_step = -1;
            } else if i.key_pressed(Key::CloseBracket) {
                tab_step = 1;
            } else {
                let nums = [
                    Key::Num1,
                    Key::Num2,
                    Key::Num3,
                    Key::Num4,
                    Key::Num5,
                    Key::Num6,
                    Key::Num7,
                    Key::Num8,
                    Key::Num9,
                ];
                for (idx, k) in nums.iter().enumerate() {
                    if i.key_pressed(*k) {
                        tab_index = Some(idx);
                    }
                }
            }
        });

        if toggle_palette {
            self.show_palette = !self.show_palette;
            if self.show_palette {
                self.palette_selected = 0;
                self.rpc.send(RpcReq::CheckpointList);
            } else {
                self.term_wants_focus = true;
            }
        }
        if new_shell {
            let (cols, rows) = self.focused_grid_size(snap);
            self.rpc.send(RpcReq::CreateSession {
                cwd: self.default_cwd(snap),
                cols,
                rows,
                shell: None,
            });
        }
        if kill_focused {
            if let Some(id) = self.focused {
                self.rpc.send(RpcReq::KillSession { id });
            }
        }
        if let Some(dir) = split_dir {
            if let Some(target) = self.focused {
                let (cols, rows) = self.focused_grid_size(snap);
                self.rpc.send(RpcReq::SplitSession {
                    target,
                    dir,
                    cwd: self.default_cwd(snap),
                    cols: (cols / 2).max(20),
                    rows: (rows / 2).max(5),
                });
            }
        }
        if let Some(idx) = tab_index {
            if let Some(s) = snap.sessions.get(idx) {
                self.focus_session(snap, s.id);
            }
        }
        if tab_step != 0 && !snap.sessions.is_empty() {
            let cur = self
                .focused
                .and_then(|id| snap.sessions.iter().position(|s| s.id == id))
                .unwrap_or(0);
            let len = snap.sessions.len() as isize;
            let next = ((cur as isize + tab_step).rem_euclid(len)) as usize;
            self.focus_session(snap, snap.sessions[next].id);
        }
        if copy_req {
            if let Some(id) = self.focused {
                self.copy_focused_or_selection(ctx, snap, id);
            }
        }
        // Keyboard paste (Cmd/Ctrl+V) already arrives as a native `Event::Paste`
        // that the terminal input path forwards; requesting it again would paste twice.
        let _ = paste_req;
        if let Some(d) = zoom_delta {
            self.adjust_zoom(ctx, d);
        }
        if zoom_reset {
            self.reset_zoom(ctx);
        }
        if clear_screen {
            if let Some(id) = self.focused {
                self.rpc.send(RpcReq::Write {
                    id,
                    data: "\x0c".into(),
                });
            }
        }
        if let Some(lines) = scroll_delta {
            if let Some(id) = self.focused {
                self.rpc.send(RpcReq::Scroll {
                    id,
                    action: ScrollAction::Delta { lines },
                });
            }
        }
    }

    fn apply_palette_action(
        &mut self,
        ctx: &egui::Context,
        snap: &RpcSnapshot,
        act: PaletteAction,
    ) {
        let (cols, rows) = self.focused_grid_size(snap);
        let cwd = self.default_cwd(snap);
        match act {
            PaletteAction::NewShell => self.rpc.send(RpcReq::CreateSession {
                cwd,
                cols,
                rows,
                shell: None,
            }),
            PaletteAction::SplitRight => {
                if let Some(target) = self.focused {
                    self.rpc.send(RpcReq::SplitSession {
                        target,
                        dir: SplitDir::Vertical,
                        cwd,
                        cols: (cols / 2).max(20),
                        rows,
                    });
                }
            }
            PaletteAction::SplitDown => {
                if let Some(target) = self.focused {
                    self.rpc.send(RpcReq::SplitSession {
                        target,
                        dir: SplitDir::Horizontal,
                        cwd,
                        cols,
                        rows: (rows / 2).max(5),
                    });
                }
            }
            PaletteAction::CloseSession => {
                if let Some(id) = self.focused {
                    self.rpc.send(RpcReq::KillSession { id });
                }
            }
            PaletteAction::ClearScreen => {
                if let Some(id) = self.focused {
                    self.rpc.send(RpcReq::Write {
                        id,
                        data: "\x0c".into(),
                    });
                }
            }
            PaletteAction::ToggleInputMode => {
                let next = match self.prefs.interaction {
                    InteractionMode::Terminal => InteractionMode::CommandSplit,
                    InteractionMode::CommandSplit => InteractionMode::Terminal,
                };
                self.set_interaction(next);
            }
            PaletteAction::SetTheme(t) => self.set_theme(ctx, t),
            PaletteAction::SetCursor(c) => self.set_cursor_style(c),
            PaletteAction::LayoutAuto(mode) => self.rpc.send(RpcReq::LayoutAuto { mode }),
            PaletteAction::LayoutSave => self.rpc.send(RpcReq::LayoutSave {
                name: "default".into(),
            }),
            PaletteAction::LayoutLoad => self.rpc.send(RpcReq::LayoutLoad {
                name: "default".into(),
            }),
            PaletteAction::ZoomIn => self.adjust_zoom(ctx, 1.0),
            PaletteAction::ZoomOut => self.adjust_zoom(ctx, -1.0),
            PaletteAction::ZoomReset => self.reset_zoom(ctx),
            PaletteAction::CreateCheckpoint => {
                if let Some(session_id) = self.focused {
                    self.rpc.send(RpcReq::CheckpointCreate {
                        session_id,
                        label: "gui".into(),
                    });
                }
            }
            PaletteAction::RestoreCheckpoint(checkpoint_id) => {
                self.rpc.send(RpcReq::CheckpointRestore { checkpoint_id });
            }
            PaletteAction::SpawnHarness(kind) => self.rpc.send(RpcReq::HarnessSpawn {
                kind,
                cwd,
                cols,
                rows,
            }),
            PaletteAction::ToggleStatusBar => {
                self.prefs.show_status_bar = !self.prefs.show_status_bar;
                self.prefs.save();
            }
            PaletteAction::ShowHelp => self.show_help = true,
            PaletteAction::Daemon(a) => self.request_daemon_action(snap, a),
        }
        self.term_wants_focus = true;
    }

    fn apply_top_bar_action(&mut self, ctx: &egui::Context, snap: &RpcSnapshot, act: TopBarAction) {
        let (cols, rows) = self.focused_grid_size(snap);
        let cwd = self.default_cwd(snap);
        match act {
            TopBarAction::NewShell => self.rpc.send(RpcReq::CreateSession {
                cwd,
                cols,
                rows,
                shell: None,
            }),
            TopBarAction::FocusSession(id) => self.focus_session(snap, id),
            TopBarAction::KillSession(id) => self.rpc.send(RpcReq::KillSession { id }),
            TopBarAction::CheckpointSession(session_id) => {
                self.rpc.send(RpcReq::CheckpointCreate {
                    session_id,
                    label: "gui".into(),
                })
            }
            TopBarAction::CopyScreen(id) => {
                if let Some(sc) = snap.screens.get(&id) {
                    ctx.copy_text(sc.text.clone());
                }
            }
            TopBarAction::Split(dir) => {
                if let Some(target) = self.focused {
                    self.rpc.send(RpcReq::SplitSession {
                        target,
                        dir,
                        cwd,
                        cols: (cols / 2).max(20),
                        rows: (rows / 2).max(5),
                    });
                }
            }
            TopBarAction::LayoutAuto(mode) => self.rpc.send(RpcReq::LayoutAuto { mode }),
            TopBarAction::LayoutSave => self.rpc.send(RpcReq::LayoutSave {
                name: "default".into(),
            }),
            TopBarAction::LayoutLoad => self.rpc.send(RpcReq::LayoutLoad {
                name: "default".into(),
            }),
            TopBarAction::SetInteraction(mode) => self.set_interaction(mode),
            TopBarAction::SetCursor(style) => self.set_cursor_style(style),
            TopBarAction::SetTheme(tid) => self.set_theme(ctx, tid),
            TopBarAction::ZoomDelta(d) => self.adjust_zoom(ctx, d),
            TopBarAction::ZoomReset => self.reset_zoom(ctx),
            TopBarAction::ToggleOptionAsAlt => {
                self.prefs.option_as_alt = !self.prefs.option_as_alt;
                self.prefs.save();
            }
            TopBarAction::ToggleStatusBar => {
                self.prefs.show_status_bar = !self.prefs.show_status_bar;
                self.prefs.save();
            }
            TopBarAction::SpawnHarness(kind) => self.rpc.send(RpcReq::HarnessSpawn {
                kind,
                cwd,
                cols,
                rows,
            }),
            TopBarAction::OpenPalette => {
                self.show_palette = true;
                self.palette_selected = 0;
                self.rpc.send(RpcReq::CheckpointList);
            }
            TopBarAction::ToggleHelp => self.show_help = !self.show_help,
            TopBarAction::RestartDaemon => {
                self.request_daemon_action(snap, chrome::DaemonAction::Restart)
            }
            TopBarAction::StopDaemon => {
                self.request_daemon_action(snap, chrome::DaemonAction::Stop)
            }
        }
    }
}

impl eframe::App for GuiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        links::show_error(ctx);
        let theme = ThemePalette::for_id(self.prefs.theme);
        let snap = self.rpc.snapshot();

        if let Some(created) = self.rpc.take_last_created() {
            self.focused = Some(created);
            self.term_wants_focus = true;
        }
        if snap.initial_check_done
            && snap.connected
            && snap.sessions.is_empty()
            && !self.auto_spawned_initial
        {
            self.auto_spawned_initial = true;
            self.rpc.send(RpcReq::CreateSession {
                cwd: self.default_cwd(&snap),
                cols: 100,
                rows: 32,
                shell: None,
            });
        }

        if let Some(id) = self.focused {
            if !snap.sessions.iter().any(|s| s.id == id) {
                self.focused = snap
                    .layout
                    .focused
                    .or_else(|| snap.sessions.first().map(|s| s.id));
            }
        } else {
            self.focused = snap
                .layout
                .focused
                .or_else(|| snap.sessions.first().map(|s| s.id));
        }

        let live_ids: HashSet<SessionId> = snap.sessions.iter().map(|s| s.id).collect();
        self.scroll_accums.retain(|id, _| live_ids.contains(id));
        self.last_resizes.retain(|id, _| live_ids.contains(id));
        self.last_clipboard_seq
            .retain(|id, _| live_ids.contains(id));
        self.last_bell_seq.retain(|id, _| live_ids.contains(id));
        self.bell_until.retain(|id, _| live_ids.contains(id));

        let now = Instant::now();
        for (id, sc) in &snap.screens {
            // First sight of a session: record its current counters as the
            // baseline instead of replaying stale clipboard writes / bells.
            match self.last_clipboard_seq.get(id).copied() {
                None => {
                    self.last_clipboard_seq.insert(*id, sc.styled.clipboard_seq);
                }
                Some(prev) if sc.styled.clipboard_seq > prev => {
                    self.last_clipboard_seq.insert(*id, sc.styled.clipboard_seq);
                    if let Some(text) = &sc.styled.clipboard_text {
                        ctx.copy_text(text.clone());
                    }
                }
                _ => {}
            }
            match self.last_bell_seq.get(id).copied() {
                None => {
                    self.last_bell_seq.insert(*id, sc.styled.bell_seq);
                }
                Some(prev) if sc.styled.bell_seq > prev => {
                    self.last_bell_seq.insert(*id, sc.styled.bell_seq);
                    self.bell_until
                        .insert(*id, now + Duration::from_millis(220));
                }
                _ => {}
            }
        }
        let bell_flashes: HashSet<SessionId> = self
            .bell_until
            .iter()
            .filter_map(|(id, until)| (*until > now).then_some(*id))
            .collect();
        if !bell_flashes.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(60));
        }

        if self.prefs.cursor_style.blinks() && self.focused.is_some() && !self.show_palette {
            ctx.request_repaint_after(Duration::from_millis(80));
        }

        let cmd_focus_at_start = ctx.memory(|m| m.focused()) == Some(self.command_id);

        self.handle_global_shortcuts(ctx, &snap);

        for act in draw_top_bar(ctx, &snap, self.focused, &self.prefs, &theme) {
            self.apply_top_bar_action(ctx, &snap, act);
        }

        if self.prefs.show_status_bar {
            if let Some(next_mode) = draw_status_bar(ctx, &snap, self.focused, &self.prefs, &theme)
            {
                self.set_interaction(next_mode);
            }
        }

        if self.prefs.interaction == InteractionMode::CommandSplit
            && snap.connected
            && !snap.sessions.is_empty()
            && !self.show_help
            && !self.show_palette
        {
            let cmd_out = draw_command_split_bar(
                ctx,
                CommandSplitParams {
                    command_line: &mut self.command_line,
                    command_id: self.command_id,
                    cmd_focus_at_start,
                    wants_focus: &mut self.term_wants_focus,
                    history: &self.command_history,
                    history_idx: &mut self.command_history_idx,
                    theme: &theme,
                },
            );
            if cmd_out.ctrl_c {
                if let Some(id) = self.focused {
                    self.rpc.send(RpcReq::Write {
                        id,
                        data: "\u{03}".into(),
                    });
                }
                self.command_line.clear();
            } else if let Some(line) = cmd_out.submit_line {
                if !line.trim().is_empty()
                    && self.command_history.last().map(String::as_str) != Some(line.as_str())
                {
                    self.command_history.push(line.clone());
                }
                if let Some(id) = self.focused {
                    self.rpc.send(RpcReq::Write {
                        id,
                        data: format!("{line}\r"),
                    });
                }
            }
        }

        let mut layout_out = None;
        egui::CentralPanel::default()
            .frame(Frame::new().fill(theme.bg).inner_margin(Margin::same(10)))
            .show(ctx, |ui| {
                if !snap.initial_check_done {
                    centered_card(ui, &theme, |ui| {
                        ui.spinner();
                        ui.label("Connecting to aibtermd…");
                    });
                    return;
                }
                if !snap.connected {
                    centered_card(ui, &theme, |ui| {
                        ui.label(egui::RichText::new("Daemon offline").size(22.0).strong());
                        if let Some(err) = &snap.connect_error {
                            ui.label(egui::RichText::new(err).color(theme.bad).size(12.0));
                        }
                        ui.label(
                            egui::RichText::new("Start aibtermd, then open a shell.")
                                .color(theme.muted)
                                .size(13.0),
                        );
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if ui.add(primary_btn("Start daemon", &theme)).clicked() {
                                self.rpc.send(RpcReq::StartDaemon);
                            }
                            if ui.add(ghost_btn("Reconnect", &theme)).clicked() {
                                self.rpc.send(RpcReq::Connect);
                            }
                        });
                    });
                    return;
                }

                if snap.sessions.is_empty() {
                    centered_card(ui, &theme, |ui| {
                        ui.label(
                            egui::RichText::new("No active sessions")
                                .size(22.0)
                                .strong(),
                        );
                        ui.label(
                            egui::RichText::new("Open a shell or spawn a coding harness.")
                                .color(theme.muted)
                                .size(13.0),
                        );
                        ui.add_space(12.0);
                        if ui.add(primary_btn("New shell", &theme)).clicked() {
                            self.rpc.send(RpcReq::CreateSession {
                                cwd: self.default_cwd(&snap),
                                cols: 100,
                                rows: 32,
                                shell: None,
                            });
                        }
                    });
                    return;
                }

                if let Some(id) = self.focused {
                    let dropped = ctx.input(|i| {
                        let paths: Vec<String> = i
                            .raw
                            .dropped_files
                            .iter()
                            .filter_map(|f| f.path.as_ref().map(|p| p.display().to_string()))
                            .collect();
                        (!paths.is_empty()).then_some(paths)
                    });
                    if let Some(paths) = dropped {
                        self.rpc.send(RpcReq::DropPaths {
                            session_id: id,
                            paths,
                        });
                    }
                }

                let mut params = LayoutRenderParams {
                    layout: &snap.layout,
                    sessions: &snap.sessions,
                    screens: &snap.screens,
                    focused: self.focused,
                    term_focus_id: self.term_focus_id,
                    selection: self.selection,
                    bell_flashes: &bell_flashes,
                    cursor_style: self.prefs.cursor_style,
                    blink_hz: self.prefs.blink_hz,
                    font_size: self.prefs.font_size,
                    theme: &theme,
                    scroll_accums: &mut self.scroll_accums,
                };
                layout_out = Some(render_layout(ui, &mut params));
            });

        if let Some(out) = layout_out {
            if let Some(sel) = out.updated_selection {
                self.selection = sel;
            }
            if let Some(layout) = out.updated_layout {
                self.rpc.send(RpcReq::LayoutApply { layout });
            }
            for (id, cols, rows, cell_width_px, cell_height_px) in out.pane_sizes {
                let dims = (cols, rows, cell_width_px, cell_height_px);
                if self.last_resizes.get(&id).copied() != Some(dims) {
                    self.last_resizes.insert(id, dims);
                    self.rpc.send(RpcReq::Resize {
                        id,
                        cols,
                        rows,
                        cell_width_px,
                        cell_height_px,
                    });
                }
            }
            for act in out.actions {
                match act {
                    PaneAction::Focus(id) => self.focus_session(&snap, id),
                    PaneAction::Split(target, dir) => {
                        let (cols, rows) = self.focused_grid_size(&snap);
                        self.rpc.send(RpcReq::SplitSession {
                            target,
                            dir,
                            cwd: self.default_cwd(&snap),
                            cols: (cols / 2).max(20),
                            rows: (rows / 2).max(5),
                        });
                    }
                    PaneAction::Kill(id) => self.rpc.send(RpcReq::KillSession { id }),
                    PaneAction::Restart(id) => {
                        self.rpc.send(RpcReq::RestartSession { id });
                    }
                    PaneAction::Scroll(id, action) => self.rpc.send(RpcReq::Scroll { id, action }),
                    PaneAction::Write(id, data) => self.rpc.send(RpcReq::Write { id, data }),
                    PaneAction::Mouse(id, event) => self.rpc.send(RpcReq::Mouse { id, event }),
                    PaneAction::Context(id, ctx_act) => match ctx_act {
                        TerminalContextAction::CopySelection
                        | TerminalContextAction::CopyScreen => {
                            self.copy_focused_or_selection(ctx, &snap, id);
                        }
                        TerminalContextAction::Paste => {
                            self.pending_paste = Some(id);
                            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                        }
                        TerminalContextAction::ClearScreen => {
                            self.rpc.send(RpcReq::Write {
                                id,
                                data: "\x0c".into(),
                            });
                        }
                        TerminalContextAction::SplitRight => {
                            let (cols, rows) = self.focused_grid_size(&snap);
                            self.rpc.send(RpcReq::SplitSession {
                                target: id,
                                dir: SplitDir::Vertical,
                                cwd: self.default_cwd(&snap),
                                cols: (cols / 2).max(20),
                                rows,
                            });
                        }
                        TerminalContextAction::SplitDown => {
                            let (cols, rows) = self.focused_grid_size(&snap);
                            self.rpc.send(RpcReq::SplitSession {
                                target: id,
                                dir: SplitDir::Horizontal,
                                cwd: self.default_cwd(&snap),
                                cols,
                                rows: (rows / 2).max(5),
                            });
                        }
                        TerminalContextAction::Checkpoint => {
                            self.rpc.send(RpcReq::CheckpointCreate {
                                session_id: id,
                                label: "gui".into(),
                            });
                        }
                        TerminalContextAction::Restart => {
                            self.rpc.send(RpcReq::RestartSession { id });
                        }
                        TerminalContextAction::Kill => self.rpc.send(RpcReq::KillSession { id }),
                    },
                }
            }

            if self.prefs.interaction == InteractionMode::Terminal
                && snap.connected
                && !snap.sessions.is_empty()
                && !self.show_help
                && !self.show_palette
            {
                if let Some((pane_rect, cursor_rect)) = out.focused_ime_rects {
                    if self.term_wants_focus || ctx.memory(|m| m.focused()).is_none() {
                        if !ctx.memory(|m| m.has_focus(self.term_focus_id)) {
                            ctx.memory_mut(|m| m.request_focus(self.term_focus_id));
                        }
                        self.term_wants_focus = false;
                    }
                    if ctx.memory(|m| m.has_focus(self.term_focus_id)) {
                        ctx.memory_mut(|m| {
                            m.set_focus_lock_filter(
                                self.term_focus_id,
                                egui::EventFilter {
                                    tab: true,
                                    horizontal_arrows: true,
                                    vertical_arrows: true,
                                    escape: true,
                                },
                            );
                        });
                        ctx.output_mut(|o| {
                            o.ime = Some(egui::output::IMEOutput {
                                rect: pane_rect,
                                cursor_rect,
                            });
                        });

                        if let Some(id) = self.focused {
                            let kitty_report_events = snap
                                .screens
                                .get(&id)
                                .is_some_and(|s| s.styled.kitty_report_events);
                            let items = collect_terminal_inputs(
                                ctx,
                                kitty_report_events,
                                self.prefs.option_as_alt,
                            );
                            for item in items {
                                match item {
                                    TerminalInputItem::Key(event) => {
                                        self.rpc.send(RpcReq::Key { id, event });
                                    }
                                    TerminalInputItem::Text(data) => {
                                        self.rpc.send(RpcReq::Write { id, data });
                                    }
                                    TerminalInputItem::Paste(text) => {
                                        // A context-menu paste in flight is delivered by the
                                        // pending_paste block below; don't send it twice.
                                        if self.pending_paste.is_none() {
                                            self.rpc.send(RpcReq::Paste { id, text });
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        if let (Some(id), true) = (self.focused, snap.connected && !snap.sessions.is_empty()) {
            let win_focused = ctx.input(|i| i.focused);
            let want_focus = win_focused
                && (self.prefs.interaction != InteractionMode::Terminal
                    || ctx.memory(|m| m.has_focus(self.term_focus_id)));
            if self.last_focus_sent != Some((id, want_focus)) {
                self.last_focus_sent = Some((id, want_focus));
                if snap
                    .screens
                    .get(&id)
                    .is_some_and(|s| s.styled.focus_reporting)
                {
                    self.rpc.send(RpcReq::Focus {
                        id,
                        focused: want_focus,
                    });
                }
            }
        }

        if let Some(paste_id) = self.pending_paste {
            let pasted = ctx.input(|i| {
                i.events.iter().find_map(|e| match e {
                    egui::Event::Paste(s) if !s.is_empty() => Some(s.clone()),
                    _ => None,
                })
            });
            if let Some(text) = pasted {
                self.pending_paste = None;
                self.rpc.send(RpcReq::Paste { id: paste_id, text });
            }
        }

        if let Some(act) = draw_command_palette(
            ctx,
            &mut self.show_palette,
            &mut self.palette_query,
            &mut self.palette_selected,
            &snap,
            &self.prefs,
            &theme,
        ) {
            self.apply_palette_action(ctx, &snap, act);
        }

        draw_help_window(ctx, &mut self.show_help, &theme);

        if let Some(act) =
            chrome::draw_daemon_confirm(ctx, &mut self.pending_daemon, snap.sessions.len(), &theme)
        {
            self.send_daemon_action(act);
        }
    }
}
