use crate::checkpoint::{base64_decode, CheckpointStore};
use crate::mailbox::Mailbox;
use crate::session::Session;
use aibterm_core::*;
use aibterm_harness::Registry;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

pub struct DaemonState {
    pub sessions: HashMap<SessionId, Session>,
    pub layout: LayoutSpec,
    pub mailbox: Mailbox,
    pub checkpoints: CheckpointStore,
    pub harnesses: Registry,
    pub started: Instant,
    pub socket_display: String,
    pub tcp_listen: Option<String>,
    pub auth_token: Option<String>,
    /// Signalled by `DaemonShutdown`; `main` exits gracefully when notified.
    pub shutdown: std::sync::Arc<tokio::sync::Notify>,
}

impl DaemonState {
    pub fn new(
        socket_display: String,
        tcp_listen: Option<String>,
        auth_token: Option<String>,
    ) -> anyhow::Result<Self> {
        ensure_data_dirs()?;
        Ok(Self {
            sessions: HashMap::new(),
            layout: LayoutSpec::default(),
            mailbox: Mailbox::new()?,
            checkpoints: CheckpointStore::new()?,
            harnesses: Registry::new(),
            started: Instant::now(),
            socket_display,
            tcp_listen,
            auth_token,
            shutdown: std::sync::Arc::new(tokio::sync::Notify::new()),
        })
    }

    pub fn check_auth(&self, auth: &Option<String>) -> Result<(), AibError> {
        match &self.auth_token {
            None => Ok(()),
            Some(expected) => {
                if auth
                    .as_deref()
                    .map(|a| ct_eq(a.as_bytes(), expected.as_bytes()))
                    .unwrap_or(false)
                {
                    Ok(())
                } else {
                    Err(AibError::AuthFailed)
                }
            }
        }
    }

    pub fn dispatch(&mut self, cmd: Command) -> CommandResult {
        match self.dispatch_inner(cmd) {
            Ok(r) => r,
            Err(e) => CommandResult::Error {
                message: e.to_string(),
            },
        }
    }

    fn dispatch_inner(&mut self, cmd: Command) -> Result<CommandResult, AibError> {
        Ok(match cmd {
            Command::DaemonStatus => CommandResult::DaemonStatus(DaemonStatus {
                version: VERSION.to_string(),
                pid: std::process::id(),
                socket: self.socket_display.clone(),
                tcp_listen: self.tcp_listen.clone(),
                session_count: self.sessions.len(),
                uptime_secs: self.started.elapsed().as_secs(),
            }),
            Command::DaemonShutdown => {
                tracing::info!("shutdown requested by client");
                self.shutdown.notify_one();
                CommandResult::UiAck {
                    detail: "daemon shutting down".into(),
                }
            }
            Command::Help => CommandResult::Help { text: help_text() },
            Command::SessionCreate {
                cwd,
                cols,
                rows,
                shell,
            } => {
                let cwd_path = PathBuf::from(&cwd);
                let shell_name = shell.as_deref();
                let program = shell_name
                    .map(str::to_string)
                    .or_else(|| std::env::var("SHELL").ok())
                    .unwrap_or_else(|| "/bin/zsh".into());
                let sess = Session::spawn(
                    &cwd_path,
                    &program,
                    &["-l"],
                    cols,
                    rows,
                    &[],
                    Some(HarnessKind::Shell),
                )
                .map_err(|e| AibError::msg(e.to_string()))?;
                let info = sess.info();
                let id = sess.id;
                self.sessions.insert(id, sess);
                self.layout.add_session(id);
                CommandResult::Session(info)
            }
            Command::SessionList => {
                let mut sessions: Vec<_> = self.sessions.values().map(|s| s.info()).collect();
                sessions.sort_by(|a, b| a.created_at.cmp(&b.created_at));
                CommandResult::SessionList { sessions }
            }
            Command::SessionAttach { id } => {
                let s = self
                    .sessions
                    .get(&id)
                    .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
                CommandResult::Session(s.info())
            }
            Command::SessionKill { id } => {
                let mut s = self
                    .sessions
                    .remove(&id)
                    .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
                s.kill();
                self.layout.remove_session(id);
                CommandResult::Empty
            }
            Command::SessionWrite { id, data } => {
                let s = self
                    .sessions
                    .get(&id)
                    .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
                s.write_bytes(data.as_bytes())
                    .map_err(|e| AibError::msg(e.to_string()))?;
                CommandResult::Empty
            }
            Command::SessionWriteBytes { id, data_b64 } => {
                use base64::Engine;
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(data_b64)
                    .map_err(|e| AibError::msg(e.to_string()))?;
                let s = self
                    .sessions
                    .get(&id)
                    .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
                s.write_bytes(&bytes)
                    .map_err(|e| AibError::msg(e.to_string()))?;
                CommandResult::Empty
            }
            Command::SessionReadScreen {
                id,
                mode,
                since_generation,
            } => {
                let s = self
                    .sessions
                    .get(&id)
                    .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
                match s.screen_slot(mode, since_generation) {
                    ScreenSlot::Screen {
                        id,
                        text,
                        cols,
                        rows,
                        cursor_col,
                        cursor_row,
                        cursor_visible,
                        styled,
                        generation,
                    } => CommandResult::Screen {
                        id,
                        text,
                        cols,
                        rows,
                        cursor_col,
                        cursor_row,
                        cursor_visible,
                        styled,
                        generation,
                    },
                    ScreenSlot::Unchanged { id, generation } => {
                        CommandResult::ScreenUnchanged { id, generation }
                    }
                    ScreenSlot::Gone { id } => {
                        return Err(AibError::SessionNotFound(id.to_string()))
                    }
                }
            }
            Command::ScreensRead { reads } => CommandResult::Screens {
                items: reads
                    .into_iter()
                    .map(|r| match self.sessions.get(&r.id) {
                        Some(s) => s.screen_slot(r.mode, r.since_generation),
                        None => ScreenSlot::Gone { id: r.id },
                    })
                    .collect(),
            },
            Command::Hello { .. } => CommandResult::Hello {
                protocol: PROTOCOL_VERSION,
                daemon_version: VERSION.to_string(),
                pid: std::process::id(),
                ready: true,
            },
            Command::SessionResize {
                id,
                cols,
                rows,
                cell_width_px,
                cell_height_px,
            } => {
                let s = self
                    .sessions
                    .get_mut(&id)
                    .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
                s.resize_px(cols, rows, cell_width_px, cell_height_px)
                    .map_err(|e| AibError::msg(e.to_string()))?;
                CommandResult::Empty
            }
            Command::SessionScroll { id, action } => {
                let s = self
                    .sessions
                    .get(&id)
                    .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
                s.scroll(action).map_err(|e| AibError::msg(e.to_string()))?;
                CommandResult::Empty
            }
            Command::SessionKey { id, event } => {
                let s = self
                    .sessions
                    .get(&id)
                    .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
                s.send_key(event)
                    .map_err(|e| AibError::msg(e.to_string()))?;
                CommandResult::Empty
            }
            Command::SessionMouse { id, event } => {
                let s = self
                    .sessions
                    .get(&id)
                    .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
                s.send_mouse(event)
                    .map_err(|e| AibError::msg(e.to_string()))?;
                CommandResult::Empty
            }
            Command::SessionPaste { id, text } => {
                let s = self
                    .sessions
                    .get(&id)
                    .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
                s.send_paste(text)
                    .map_err(|e| AibError::msg(e.to_string()))?;
                CommandResult::Empty
            }
            Command::SessionFocus { id, focused } => {
                let s = self
                    .sessions
                    .get(&id)
                    .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
                s.send_focus(focused)
                    .map_err(|e| AibError::msg(e.to_string()))?;
                CommandResult::Empty
            }
            Command::LayoutApply { layout } => {
                self.layout = layout.clone();
                CommandResult::Layout(layout)
            }
            Command::LayoutSave { name } => {
                if !is_valid_name(&name) {
                    return Err(AibError::msg(format!("invalid layout name: {name:?}")));
                }
                let mut layout = self.layout.clone();
                layout.name = Some(name.clone());
                let path = layouts_dir().join(format!("{name}.json"));
                std::fs::create_dir_all(layouts_dir()).map_err(|e| AibError::msg(e.to_string()))?;
                atomic_write(
                    &path,
                    &serde_json::to_vec_pretty(&layout)
                        .map_err(|e| AibError::msg(e.to_string()))?,
                )
                .map_err(|e| AibError::msg(e.to_string()))?;
                self.layout = layout.clone();
                CommandResult::Layout(layout)
            }
            Command::LayoutLoad { name } => {
                if !is_valid_name(&name) {
                    return Err(AibError::msg(format!("invalid layout name: {name:?}")));
                }
                let path = layouts_dir().join(format!("{name}.json"));
                let data = std::fs::read(&path).map_err(|_| AibError::LayoutNotFound(name))?;
                let layout: LayoutSpec =
                    serde_json::from_slice(&data).map_err(|e| AibError::msg(e.to_string()))?;
                self.layout = layout.clone();
                CommandResult::Layout(layout)
            }
            Command::LayoutAuto { mode } => {
                let ids: Vec<_> = self.sessions.keys().copied().collect();
                let layout = auto_layout(mode, &ids);
                self.layout = layout.clone();
                CommandResult::Layout(layout)
            }
            Command::LayoutGet => CommandResult::Layout(self.layout.clone()),
            Command::CheckpointCreate {
                session_id,
                label,
                agent_meta,
            } => {
                let s = self
                    .sessions
                    .get(&session_id)
                    .ok_or_else(|| AibError::SessionNotFound(session_id.to_string()))?;
                let snap = s
                    .snapshot_bytes()
                    .map_err(|e| AibError::msg(e.to_string()))?;
                let (text, cols, rows) = s.screen_text();
                let info = self
                    .checkpoints
                    .create(
                        session_id,
                        label,
                        agent_meta,
                        s.cwd.clone(),
                        s.argv.clone(),
                        s.env.clone(),
                        cols,
                        rows,
                        text,
                        snap,
                    )
                    .map_err(|e| AibError::msg(e.to_string()))?;
                CommandResult::Checkpoint(info)
            }
            Command::CheckpointList { session_id } => {
                let checkpoints = self
                    .checkpoints
                    .list(session_id)
                    .map_err(|e| AibError::msg(e.to_string()))?;
                CommandResult::CheckpointList { checkpoints }
            }
            Command::CheckpointRestore { checkpoint_id } => {
                let rec = self
                    .checkpoints
                    .load(checkpoint_id)
                    .map_err(|_| AibError::CheckpointNotFound(checkpoint_id.to_string()))?;
                let _vt_bytes = base64_decode(&rec.vt_snapshot_b64)
                    .map_err(|e| AibError::msg(e.to_string()))?;
                // Relaunch process; VT snapshot is retained on disk for future
                // cold-attach viewers. Fresh PTY gets a banner with screen dump.
                let program = rec
                    .argv
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "/bin/zsh".into());
                let args: Vec<&str> = rec.argv.iter().skip(1).map(|s| s.as_str()).collect();
                let sess = Session::spawn(
                    PathBuf::from(&rec.cwd).as_path(),
                    &program,
                    &args,
                    rec.cols,
                    rec.rows,
                    &rec.env,
                    rec.info.agent_meta.harness.clone(),
                )
                .map_err(|e| AibError::msg(e.to_string()))?;
                let info = sess.info();
                let id = sess.id;
                self.sessions.insert(id, sess);
                self.layout.add_session(id);
                CommandResult::Session(info)
            }
            Command::MailboxSend { to, msg } => {
                let env = self
                    .mailbox
                    .send(to, msg)
                    .map_err(|e| AibError::msg(e.to_string()))?;
                CommandResult::Mail(env)
            }
            Command::MailboxRecv { agent, wait_ms: _ } => {
                if let Some(msg) = self.mailbox.recv(&agent) {
                    return Ok(CommandResult::Mail(msg));
                }
                CommandResult::MailEmpty
            }
            Command::HarnessSpawn { kind, opts } => {
                let (program, args, cwd) = self
                    .harnesses
                    .resolve_spawn(&kind, &opts)
                    .map_err(AibError::HarnessUnavailable)?;
                let arg_refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
                let cols = opts.cols.unwrap_or(80);
                let rows = opts.rows.unwrap_or(24);
                let sess = Session::spawn(
                    &cwd,
                    &program.display().to_string(),
                    &arg_refs,
                    cols,
                    rows,
                    &opts.env,
                    Some(kind),
                )
                .map_err(|e| AibError::msg(e.to_string()))?;
                let info = sess.info();
                let id = sess.id;
                self.sessions.insert(id, sess);
                self.layout.add_session(id);
                CommandResult::Session(info)
            }
            Command::HarnessSignal { id, signal } => {
                let s = self
                    .sessions
                    .get_mut(&id)
                    .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
                match signal {
                    HarnessSignal::Pause => {
                        // Soft pause: send Ctrl-Z
                        let _ = s.write_bytes(&[0x1a]);
                    }
                    HarnessSignal::Resume => {
                        let _ = s.write_bytes(b"fg\r");
                    }
                    HarnessSignal::Restart => {
                        // Relaunch with the original argv/env/cwd/size, keeping the
                        // pane's slot in the layout.
                        let harness = s.harness.clone();
                        let cwd = s.cwd.clone();
                        let (cols, rows) = (s.cols, s.rows);
                        let argv = s.argv.clone();
                        let env = s.env.clone();
                        s.kill();
                        self.sessions.remove(&id);
                        let program = argv.first().cloned().unwrap_or_else(|| "/bin/zsh".into());
                        let args: Vec<&str> = argv.iter().skip(1).map(|a| a.as_str()).collect();
                        let sess = Session::spawn(
                            PathBuf::from(&cwd).as_path(),
                            &program,
                            &args,
                            cols,
                            rows,
                            &env,
                            harness,
                        )
                        .map_err(|e| AibError::msg(e.to_string()))?;
                        let info = sess.info();
                        let new_id = sess.id;
                        self.sessions.insert(new_id, sess);
                        if !self.layout.replace_session(id, new_id) {
                            self.layout.add_session(new_id);
                        }
                        return Ok(CommandResult::Session(info));
                    }
                }
                CommandResult::Empty
            }
            Command::HarnessList => CommandResult::HarnessList {
                harnesses: self.harnesses.list(),
            },
            Command::Ui { action } => match action {
                UiAction::ShowHelp => CommandResult::Help { text: help_text() },
                UiAction::ContextMenu { .. } => CommandResult::UiAck {
                    detail: context_menu_items().join("|"),
                },
                UiAction::DragSession {
                    session_id,
                    target_index,
                } => {
                    // Reorder session list into a stack layout with focus.
                    let mut ids: Vec<_> = self.sessions.keys().copied().collect();
                    if let Some(pos) = ids.iter().position(|x| *x == session_id) {
                        let id = ids.remove(pos);
                        let idx = target_index.min(ids.len());
                        ids.insert(idx, id);
                        self.layout = auto_layout(AutoLayoutMode::Stack, &ids);
                        self.layout.focused = Some(session_id);
                    }
                    CommandResult::Layout(self.layout.clone())
                }
                UiAction::DropPaths { session_id, paths } => {
                    let s = self
                        .sessions
                        .get(&session_id)
                        .ok_or_else(|| AibError::SessionNotFound(session_id.to_string()))?;
                    let mut joined = paths
                        .iter()
                        .map(|p| shell_quote_path(p))
                        .collect::<Vec<_>>()
                        .join(" ");
                    if !joined.is_empty() {
                        joined.push(' ');
                    }
                    s.write_bytes(joined.as_bytes())
                        .map_err(|e| AibError::msg(e.to_string()))?;
                    CommandResult::UiAck {
                        detail: format!("dropped {} path(s)", paths.len()),
                    }
                }
            },
        })
    }
}

/// Constant-time byte comparison (length leak only).
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn shell_quote_path(path: &str) -> String {
    if !path.is_empty()
        && path.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-' | b'+' | b':')
        })
    {
        return path.to_string();
    }
    let escaped = path.replace('\'', "'\\''");
    format!("'{escaped}'")
}
