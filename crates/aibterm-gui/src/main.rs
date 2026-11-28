//! egui GUI with help screen, right-click context menus, and file drag/drop.

use aibterm_client::{Client, ConnectOpts};
use aibterm_core::*;
use eframe::egui;
use std::sync::{Arc, Mutex};

fn main() -> eframe::Result<()> {
    let rt = tokio::runtime::Runtime::new().expect("tokio");
    let client = rt.block_on(Client::connect(ConnectOpts::default()));
    let client = match client {
        Ok(c) => Arc::new(Mutex::new(c)),
        Err(e) => {
            eprintln!("failed to connect to aibtermd: {e:#}");
            eprintln!("start the daemon: cargo run -p aibterm-daemon");
            std::process::exit(1);
        }
    };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 700.0])
            .with_title("aibterm"),
        ..Default::default()
    };

    let app = GuiApp {
        rt,
        client,
        sessions: vec![],
        screens: vec![],
        focus: 0,
        show_help: false,
        status: "connected".into(),
        context_session: None,
        frame_count: 0,
    };

    eframe::run_native(
        "aibterm",
        options,
        Box::new(|_cc| Ok(Box::new(app))),
    )
}

struct GuiApp {
    rt: tokio::runtime::Runtime,
    client: Arc<Mutex<Client>>,
    sessions: Vec<SessionInfo>,
    screens: Vec<String>,
    focus: usize,
    show_help: bool,
    status: String,
    context_session: Option<SessionId>,
    frame_count: u64,
}

impl GuiApp {
    #[allow(clippy::await_holding_lock)] // single-threaded egui + dedicated runtime
    fn call(&self, cmd: Command) -> anyhow::Result<CommandResult> {
        let client = self.client.clone();
        self.rt.block_on(async move {
            let mut c = client.lock().unwrap();
            c.call(cmd).await
        })
    }

    fn refresh(&mut self) {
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
            }
            Ok(CommandResult::Error { message }) => self.status = message,
            Err(e) => self.status = e.to_string(),
            _ => {}
        }
    }
}

impl eframe::App for GuiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Periodic refresh
        ctx.request_repaint_after(std::time::Duration::from_millis(300));

        egui::TopBottomPanel::top("menu").show(ctx, |ui| {
            egui::menu::bar(ui, |ui| {
                ui.menu_button("Session", |ui| {
                    if ui.button("New shell").clicked() {
                        let cwd = std::env::current_dir()
                            .unwrap_or_default()
                            .display()
                            .to_string();
                        let _ = self.call(Command::SessionCreate {
                            cwd,
                            cols: 100,
                            rows: 30,
                            shell: None,
                        });
                        ui.close_menu();
                        self.refresh();
                    }
                    if ui.button("Refresh").clicked() {
                        self.refresh();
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
                    if ui.button("Save default").clicked() {
                        let _ = self.call(Command::LayoutSave {
                            name: "default".into(),
                        });
                        ui.close_menu();
                    }
                });
                ui.menu_button("Help", |ui| {
                    if ui.button("Help screen…").clicked() {
                        self.show_help = true;
                        ui.close_menu();
                    }
                });
                ui.label(format!("  {}", self.status));
            });
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            if self.sessions.is_empty() {
                ui.heading("No sessions");
                ui.label("Session → New shell, or drop files after creating a session.");
                if ui.button("New shell").clicked() {
                    let cwd = std::env::current_dir()
                        .unwrap_or_default()
                        .display()
                        .to_string();
                    let _ = self.call(Command::SessionCreate {
                        cwd,
                        cols: 100,
                        rows: 30,
                        shell: None,
                    });
                    self.refresh();
                }
                return;
            }

            // Collect ids first so context_menu can mutably borrow self.
            let session_ids: Vec<SessionId> = self.sessions.iter().map(|s| s.id).collect();
            ui.horizontal_wrapped(|ui| {
                for (i, sid) in session_ids.iter().copied().enumerate() {
                    let selected = i == self.focus;
                    let label = format!(
                        "{}{}",
                        if selected { "▶ " } else { "" },
                        &sid.to_string()[..8]
                    );
                    let resp = ui.selectable_label(selected, label);
                    if resp.clicked() {
                        self.focus = i;
                    }
                    // Drag panes by title chips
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

            // Drop files onto focused session
            ui.interact(
                ui.max_rect(),
                ui.id().with("drop_zone"),
                egui::Sense::hover(),
            );
            if let Some(s) = self.sessions.get(self.focus) {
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
                        Some((s.id, paths))
                    }
                });
                if let Some((id, paths)) = dropped {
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

            // Screen panes
            let n = self.sessions.len().max(1);
            ui.columns(n, |cols| {
                for (i, col) in cols.iter_mut().enumerate() {
                    let title = self
                        .sessions
                        .get(i)
                        .map(|s| s.title.clone())
                        .unwrap_or_default();
                    egui::Frame::NONE
                        .stroke(egui::Stroke::new(
                            1.0,
                            if i == self.focus {
                                egui::Color32::from_rgb(80, 180, 200)
                            } else {
                                egui::Color32::DARK_GRAY
                            },
                        ))
                        .inner_margin(6.0)
                        .show(col, |ui| {
                            ui.label(egui::RichText::new(title).strong());
                            let text = self.screens.get(i).cloned().unwrap_or_default();
                            egui::ScrollArea::vertical().show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&text).monospace(),
                                    )
                                    .wrap(),
                                );
                            });
                            // Click to focus + right-click already on chips
                            if ui.button("Focus").clicked() {
                                self.focus = i;
                            }
                        });
                }
            });
        });

        if self.show_help {
            egui::Window::new("Help")
                .collapsible(false)
                .resizable(true)
                .default_size([640.0, 480.0])
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.monospace(help_text());
                    });
                    if ui.button("Close").clicked() {
                        self.show_help = false;
                    }
                });
        }

        // Refresh screens lightly each frame budget
        self.frame_count = self.frame_count.wrapping_add(1);
        if self.frame_count.is_multiple_of(10) {
            self.refresh();
        }
    }
}
