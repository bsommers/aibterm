//! Phase 1.5 egui+wgpu GUI: panes, write bar, menus, DnD, help, reconnect.

use aibterm_client::{Client, ConnectOpts};
use aibterm_core::*;
use eframe::egui;
use std::sync::{Arc, Mutex};

fn main() -> eframe::Result<()> {
    let rt = tokio::runtime::Runtime::new().expect("tokio");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1200.0, 760.0])
            .with_title("aibterm"),
        ..Default::default()
    };

    let mut app = GuiApp {
        rt,
        client: None,
        sessions: vec![],
        screens: vec![],
        focus: 0,
        show_help: false,
        status: "connecting…".into(),
        context_session: None,
        frame_count: 0,
        input: String::new(),
        connect_error: None,
    };
    app.try_connect();

    eframe::run_native(
        "aibterm",
        options,
        Box::new(|cc| {
            apply_theme(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
}

fn apply_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = egui::Color32::from_rgb(5, 8, 17);
    visuals.panel_fill = egui::Color32::from_rgb(11, 20, 40);
    visuals.override_text_color = Some(egui::Color32::from_rgb(240, 246, 252));
    visuals.widgets.inactive.bg_stroke =
        egui::Stroke::new(1.0, egui::Color32::from_rgb(0, 229, 255));
    visuals.selection.bg_fill = egui::Color32::from_rgb(2, 132, 199);
    ctx.set_visuals(visuals);
}

struct GuiApp {
    rt: tokio::runtime::Runtime,
    client: Option<Arc<Mutex<Client>>>,
    sessions: Vec<SessionInfo>,
    screens: Vec<String>,
    focus: usize,
    show_help: bool,
    status: String,
    context_session: Option<SessionId>,
    frame_count: u64,
    input: String,
    connect_error: Option<String>,
}

impl GuiApp {
    fn try_connect(&mut self) {
        match self.rt.block_on(Client::connect(ConnectOpts::default())) {
            Ok(c) => {
                self.client = Some(Arc::new(Mutex::new(c)));
                self.connect_error = None;
                self.status = "connected".into();
                self.refresh();
            }
            Err(e) => {
                self.client = None;
                self.connect_error = Some(e.to_string());
                self.status = "disconnected".into();
            }
        }
    }

    #[allow(clippy::await_holding_lock)]
    fn call(&self, cmd: Command) -> anyhow::Result<CommandResult> {
        let client = self
            .client
            .clone()
            .ok_or_else(|| anyhow::anyhow!("not connected to aibtermd"))?;
        self.rt.block_on(async move {
            let mut c = client.lock().unwrap();
            c.call(cmd).await
        })
    }

    fn refresh(&mut self) {
        if self.client.is_none() {
            return;
        }
        match self.call(Command::SessionList) {
            Ok(CommandResult::SessionList { sessions }) => {
                self.sessions = sessions;
                if self.focus >= self.sessions.len() {
                    self.focus = self.sessions.len().saturating_sub(1);
                }
                self.screens = self
                    .sessions
                    .iter()
                    .map(|s| {
                        self.call(Command::SessionReadScreen {
                            id: s.id,
                            mode: ScreenMode::Plain,
                        })
                        .ok()
                        .and_then(|r| match r {
                            CommandResult::Screen { text, .. } => Some(text),
                            _ => None,
                        })
                        .unwrap_or_default()
                    })
                    .collect();
                self.status = format!("{} session(s)", self.sessions.len());
            }
            Ok(CommandResult::Error { message }) => self.status = message,
            Err(e) => {
                self.status = e.to_string();
                self.client = None;
                self.connect_error = Some(e.to_string());
            }
            _ => {}
        }
    }

    fn new_shell(&mut self) {
        let cwd = std::env::current_dir()
            .unwrap_or_default()
            .display()
            .to_string();
        match self.call(Command::SessionCreate {
            cwd,
            cols: 100,
            rows: 30,
            shell: None,
        }) {
            Ok(_) => {
                self.status = "session created".into();
                self.refresh();
            }
            Err(e) => self.status = e.to_string(),
        }
    }

    fn focused_id(&self) -> Option<SessionId> {
        self.sessions.get(self.focus).map(|s| s.id)
    }

    fn send_input(&mut self) {
        let Some(id) = self.focused_id() else {
            self.status = "no focused session".into();
            return;
        };
        if self.input.is_empty() {
            return;
        }
        let mut data = self.input.clone();
        if !data.ends_with('\n') {
            data.push('\n');
        }
        match self.call(Command::SessionWrite { id, data }) {
            Ok(_) => {
                self.input.clear();
                self.status = "wrote to session".into();
                self.refresh();
            }
            Err(e) => self.status = e.to_string(),
        }
    }
}

impl eframe::App for GuiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ctx.request_repaint_after(std::time::Duration::from_millis(250));

        // Global keys
        if ctx.input(|i| i.key_pressed(egui::Key::F1) || (i.key_pressed(egui::Key::Slash) && i.modifiers.shift))
            || ctx.input(|i| i.key_pressed(egui::Key::Questionmark))
        {
            self.show_help = true;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::N) && i.modifiers.command) {
            self.new_shell();
        }

        egui::TopBottomPanel::top("menu").show(ctx, |ui| {
            egui::menu::bar(ui, |ui| {
                ui.menu_button("Session", |ui| {
                    if ui.button("New shell  (⌘N)").clicked() {
                        self.new_shell();
                        ui.close_menu();
                    }
                    if ui.button("Refresh").clicked() {
                        self.refresh();
                        ui.close_menu();
                    }
                    if ui.button("Reconnect").clicked() {
                        self.try_connect();
                        ui.close_menu();
                    }
                });
                ui.menu_button("Layout", |ui| {
                    for (label, mode) in [
                        ("Tile", AutoLayoutMode::Tile),
                        ("Stack", AutoLayoutMode::Stack),
                        ("Grid", AutoLayoutMode::Grid),
                    ] {
                        if ui.button(label).clicked() {
                            let _ = self.call(Command::LayoutAuto { mode });
                            ui.close_menu();
                        }
                    }
                    ui.separator();
                    if ui.button("Save default").clicked() {
                        let _ = self.call(Command::LayoutSave {
                            name: "default".into(),
                        });
                        self.status = "layout saved: default".into();
                        ui.close_menu();
                    }
                    if ui.button("Load default").clicked() {
                        let _ = self.call(Command::LayoutLoad {
                            name: "default".into(),
                        });
                        self.status = "layout loaded: default".into();
                        ui.close_menu();
                    }
                });
                ui.menu_button("Help", |ui| {
                    if ui.button("Help screen…  (?)").clicked() {
                        self.show_help = true;
                        ui.close_menu();
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let color = if self.client.is_some() {
                        egui::Color32::from_rgb(0, 255, 157)
                    } else {
                        egui::Color32::from_rgb(255, 184, 0)
                    };
                    ui.colored_label(color, &self.status);
                });
            });
        });

        egui::TopBottomPanel::bottom("input_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("write ▶");
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.input)
                        .desired_width(ui.available_width() - 80.0)
                        .hint_text("type then Enter → focused session"),
                );
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    self.send_input();
                    resp.request_focus();
                }
                if ui.button("Send").clicked() {
                    self.send_input();
                }
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            if self.client.is_none() {
                ui.vertical_centered(|ui| {
                    ui.add_space(80.0);
                    ui.heading("Not connected to aibtermd");
                    if let Some(err) = &self.connect_error {
                        ui.colored_label(egui::Color32::LIGHT_RED, err);
                    }
                    ui.label("Start the daemon, then reconnect.");
                    ui.monospace("aibtermd   # or: aibterm daemon start");
                    ui.add_space(12.0);
                    if ui.button("Reconnect").clicked() {
                        self.try_connect();
                    }
                });
                return;
            }

            if self.sessions.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(60.0);
                    ui.heading("No sessions");
                    ui.label("Create a shell, or drop files after creating one.");
                    if ui.button("New shell").clicked() {
                        self.new_shell();
                    }
                });
                return;
            }

            let session_ids: Vec<SessionId> = self.sessions.iter().map(|s| s.id).collect();
            ui.horizontal_wrapped(|ui| {
                for (i, sid) in session_ids.iter().copied().enumerate() {
                    let selected = i == self.focus;
                    let harness = self
                        .sessions
                        .get(i)
                        .and_then(|s| s.harness.as_ref().map(|h| h.as_str()))
                        .unwrap_or("shell");
                    let alive = self.sessions.get(i).map(|s| s.alive).unwrap_or(false);
                    let mark = if alive { "●" } else { "○" };
                    let label = format!(
                        "{} {}{} {}",
                        mark,
                        if selected { "▶ " } else { "" },
                        &sid.to_string()[..8],
                        harness
                    );
                    let resp = ui.selectable_label(selected, label);
                    if resp.clicked() {
                        self.focus = i;
                    }
                    resp.dnd_set_drag_payload(i);
                    if let Some(src) = resp.dnd_release_payload::<usize>() {
                        if let Some(session) = self.sessions.get(*src) {
                            let _ = self.call(Command::Ui {
                                action: UiAction::DragSession {
                                    session_id: session.id,
                                    target_index: i,
                                },
                            });
                            self.status = format!("moved pane to {i}");
                            self.refresh();
                        }
                    }
                    resp.context_menu(|ui| {
                        for item in context_menu_items() {
                            if ui.button(*item).clicked() {
                                self.context_session = Some(sid);
                                match *item {
                                    "Checkpoint" => {
                                        let _ = self.call(Command::CheckpointCreate {
                                            session_id: sid,
                                            label: "gui".into(),
                                            agent_meta: AgentMeta::default(),
                                        });
                                        self.status = "checkpoint created".into();
                                    }
                                    "Kill session" => {
                                        let _ = self.call(Command::SessionKill { id: sid });
                                        self.refresh();
                                    }
                                    "Restart harness" => {
                                        let _ = self.call(Command::HarnessSignal {
                                            id: sid,
                                            signal: HarnessSignal::Restart,
                                        });
                                        self.refresh();
                                    }
                                    "Help" => self.show_help = true,
                                    "Copy screen" => {
                                        if let Some(text) = self.screens.get(i) {
                                            ui.ctx().copy_text(text.clone());
                                            self.status = "copied screen".into();
                                        }
                                    }
                                    "Split vertical" => {
                                        let _ = self.call(Command::LayoutAuto {
                                            mode: AutoLayoutMode::Tile,
                                        });
                                    }
                                    "Split horizontal" => {
                                        let _ = self.call(Command::LayoutAuto {
                                            mode: AutoLayoutMode::Grid,
                                        });
                                    }
                                    _ => {}
                                }
                                ui.close_menu();
                            }
                        }
                    });
                }
            });

            ui.separator();

            if let Some(id) = self.focused_id() {
                let dropped = ctx.input(|i| {
                    if i.raw.dropped_files.is_empty() {
                        return None;
                    }
                    let paths: Vec<String> = i
                        .raw
                        .dropped_files
                        .iter()
                        .filter_map(|f| f.path.as_ref().map(|p| p.display().to_string()))
                        .collect();
                    if paths.is_empty() {
                        None
                    } else {
                        Some(paths)
                    }
                });
                if let Some(paths) = dropped {
                    let n = paths.len();
                    let _ = self.call(Command::Ui {
                        action: UiAction::DropPaths {
                            session_id: id,
                            paths,
                        },
                    });
                    self.status = format!("dropped {n} path(s)");
                }
            }

            let n = self.sessions.len().max(1);
            ui.columns(n, |cols| {
                for (i, col) in cols.iter_mut().enumerate() {
                    let (title, alive) = self
                        .sessions
                        .get(i)
                        .map(|s| (s.title.clone(), s.alive))
                        .unwrap_or_else(|| ("—".into(), false));
                    let focused = i == self.focus;
                    egui::Frame::NONE
                        .stroke(egui::Stroke::new(
                            if focused { 2.0 } else { 1.0 },
                            if focused {
                                egui::Color32::from_rgb(0, 229, 255)
                            } else {
                                egui::Color32::from_rgb(56, 189, 248)
                            },
                        ))
                        .fill(egui::Color32::from_rgb(8, 14, 30))
                        .inner_margin(8.0)
                        .show(col, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(&title).strong());
                                ui.label(if alive { "alive" } else { "dead" });
                                if ui.small_button("Focus").clicked() {
                                    self.focus = i;
                                }
                            });
                            let text = self.screens.get(i).cloned().unwrap_or_default();
                            egui::ScrollArea::vertical()
                                .id_salt(format!("screen-{i}"))
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&text)
                                                .monospace()
                                                .color(egui::Color32::from_rgb(94, 234, 212)),
                                        )
                                        .wrap(),
                                    );
                                });
                        });
                }
            });
        });

        if self.show_help {
            egui::Window::new("Help")
                .collapsible(false)
                .resizable(true)
                .default_size([680.0, 520.0])
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.monospace(help_text());
                        ui.separator();
                        ui.label("GUI: ⌘N new · ?/F1 help · Enter sends write bar · drag chips · drop files · right-click");
                    });
                    if ui.button("Close").clicked() {
                        self.show_help = false;
                    }
                });
        }

        self.frame_count = self.frame_count.wrapping_add(1);
        if self.client.is_some() && self.frame_count.is_multiple_of(12) {
            self.refresh();
        }
    }
}
