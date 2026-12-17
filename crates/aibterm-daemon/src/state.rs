use crate::checkpoint::{base64_decode, CheckpointStore};
use crate::mailbox::Mailbox;
use crate::session::Session;
use aibterm_core::*;
use aibterm_harness::Registry;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, Notify};

pub struct DaemonState {
    pub sessions: HashMap<SessionId, Session>,
    pub layout: LayoutSpec,
    pub mailbox: Mailbox,
    pub mailbox_notify: Arc<Notify>,
    pub checkpoints: CheckpointStore,
    pub harnesses: Registry,
    pub started: Instant,
    pub socket_display: String,
    pub tcp_listen: Option<String>,
    pub auth_token: Option<String>,
    /// Signalled by `DaemonShutdown`; `main` exits gracefully when notified.
    pub shutdown: Arc<Notify>,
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
            mailbox_notify: Arc::new(Notify::new()),
            checkpoints: CheckpointStore::new()?,
            harnesses: Registry::new(),
            started: Instant::now(),
            socket_display,
            tcp_listen,
            auth_token,
            shutdown: Arc::new(Notify::new()),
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
}

pub async fn dispatch(state: &Arc<Mutex<DaemonState>>, cmd: Command) -> CommandResult {
    match dispatch_inner(state, cmd).await {
        Ok(r) => r,
        Err(e) => CommandResult::Error {
            message: e.to_string(),
        },
    }
}

async fn run_blocking<F, T>(f: F) -> Result<T, AibError>
where
    F: FnOnce() -> Result<T, AibError> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| AibError::msg(format!("blocking task failed: {e}")))?
}

async fn dispatch_inner(
    state: &Arc<Mutex<DaemonState>>,
    cmd: Command,
) -> Result<CommandResult, AibError> {
    Ok(match cmd {
        Command::DaemonStatus => {
            let st = state.lock().await;
            CommandResult::DaemonStatus(DaemonStatus {
                version: VERSION.to_string(),
                pid: std::process::id(),
                socket: st.socket_display.clone(),
                tcp_listen: st.tcp_listen.clone(),
                session_count: st.sessions.len(),
                uptime_secs: st.started.elapsed().as_secs(),
            })
        }
        Command::DaemonShutdown => {
            tracing::info!("shutdown requested by client");
            state.lock().await.shutdown.notify_one();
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
            let program = shell
                .or_else(|| std::env::var("SHELL").ok())
                .unwrap_or_else(|| "/bin/zsh".into());
            let sess = run_blocking(move || {
                Session::spawn(
                    &cwd_path,
                    &program,
                    &["-l"],
                    cols,
                    rows,
                    &[],
                    Some(HarnessKind::Shell),
                )
                .map_err(|e| AibError::msg(e.to_string()))
            })
            .await?;
            let info = sess.info();
            let id = sess.id;
            let mut st = state.lock().await;
            st.sessions.insert(id, sess);
            st.layout.add_session(id);
            CommandResult::Session(info)
        }
        Command::SessionList => {
            let st = state.lock().await;
            let mut sessions: Vec<_> = st.sessions.values().map(|s| s.info()).collect();
            sessions.sort_by(|a, b| a.created_at.cmp(&b.created_at));
            CommandResult::SessionList { sessions }
        }
        Command::SessionAttach { id } => {
            let st = state.lock().await;
            let s = st
                .sessions
                .get(&id)
                .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
            CommandResult::Session(s.info())
        }
        Command::SessionKill { id } => {
            let mut s = {
                let mut st = state.lock().await;
                let s = st
                    .sessions
                    .remove(&id)
                    .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
                st.layout.remove_session(id);
                s
            };
            run_blocking(move || {
                s.kill();
                Ok(())
            })
            .await?;
            CommandResult::Empty
        }
        Command::SessionWrite { id, data } => {
            let st = state.lock().await;
            let s = st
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
            let st = state.lock().await;
            let s = st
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
            let screen = {
                let st = state.lock().await;
                st.sessions
                    .get(&id)
                    .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?
                    .screen_handle()
            };
            match Session::read_screen_slot(id, &screen, mode, since_generation) {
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
                ScreenSlot::Gone { id } => return Err(AibError::SessionNotFound(id.to_string())),
            }
        }
        Command::ScreensRead { reads } => {
            if reads.len() > MAX_SCREENS_READ {
                return Err(AibError::msg(format!(
                    "screens_read batch exceeds {MAX_SCREENS_READ} items"
                )));
            }
            let targets: Vec<_> = {
                let st = state.lock().await;
                reads
                    .into_iter()
                    .map(|r| {
                        let h = st.sessions.get(&r.id).map(|s| s.screen_handle());
                        (r, h)
                    })
                    .collect()
            };
            CommandResult::Screens {
                items: targets
                    .into_iter()
                    .map(|(r, handle)| match handle {
                        Some(screen) => {
                            Session::read_screen_slot(r.id, &screen, r.mode, r.since_generation)
                        }
                        None => ScreenSlot::Gone { id: r.id },
                    })
                    .collect(),
            }
        }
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
            let mut st = state.lock().await;
            let s = st
                .sessions
                .get_mut(&id)
                .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
            s.resize_px(cols, rows, cell_width_px, cell_height_px)
                .map_err(|e| AibError::msg(e.to_string()))?;
            CommandResult::Empty
        }
        Command::SessionScroll { id, action } => {
            let st = state.lock().await;
            let s = st
                .sessions
                .get(&id)
                .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
            s.scroll(action).map_err(|e| AibError::msg(e.to_string()))?;
            CommandResult::Empty
        }
        Command::SessionKey { id, event } => {
            let st = state.lock().await;
            let s = st
                .sessions
                .get(&id)
                .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
            s.send_key(event)
                .map_err(|e| AibError::msg(e.to_string()))?;
            CommandResult::Empty
        }
        Command::SessionMouse { id, event } => {
            let st = state.lock().await;
            let s = st
                .sessions
                .get(&id)
                .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
            s.send_mouse(event)
                .map_err(|e| AibError::msg(e.to_string()))?;
            CommandResult::Empty
        }
        Command::SessionPaste { id, text } => {
            let st = state.lock().await;
            let s = st
                .sessions
                .get(&id)
                .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
            s.send_paste(text)
                .map_err(|e| AibError::msg(e.to_string()))?;
            CommandResult::Empty
        }
        Command::SessionFocus { id, focused } => {
            let st = state.lock().await;
            let s = st
                .sessions
                .get(&id)
                .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
            s.send_focus(focused)
                .map_err(|e| AibError::msg(e.to_string()))?;
            CommandResult::Empty
        }
        Command::LayoutApply { layout } => {
            state.lock().await.layout = layout.clone();
            CommandResult::Layout(layout)
        }
        Command::LayoutSave { name } => {
            if !is_valid_name(&name) {
                return Err(AibError::msg(format!("invalid layout name: {name:?}")));
            }
            let mut layout = state.lock().await.layout.clone();
            layout.name = Some(name.clone());
            let layout_for_fs = layout.clone();
            let name_for_fs = name.clone();
            run_blocking(move || {
                let dir = layouts_dir();
                ensure_private_dir(&dir).map_err(|e| AibError::msg(e.to_string()))?;
                let path = dir.join(format!("{name_for_fs}.json"));
                let data = serde_json::to_vec_pretty(&layout_for_fs)
                    .map_err(|e| AibError::msg(e.to_string()))?;
                atomic_write(&path, &data).map_err(|e| AibError::msg(e.to_string()))?;
                Ok(())
            })
            .await?;
            state.lock().await.layout.name = Some(name);
            CommandResult::Layout(layout)
        }
        Command::LayoutLoad { name } => {
            if !is_valid_name(&name) {
                return Err(AibError::msg(format!("invalid layout name: {name:?}")));
            }
            let layout = run_blocking(move || {
                let path = layouts_dir().join(format!("{name}.json"));
                let data = std::fs::read(&path).map_err(|_| AibError::LayoutNotFound(name))?;
                serde_json::from_slice::<LayoutSpec>(&data)
                    .map_err(|e| AibError::msg(e.to_string()))
            })
            .await?;
            state.lock().await.layout = layout.clone();
            CommandResult::Layout(layout)
        }
        Command::LayoutAuto { mode } => {
            let mut st = state.lock().await;
            let ids: Vec<_> = st.sessions.keys().copied().collect();
            let layout = auto_layout(mode, &ids);
            st.layout = layout.clone();
            CommandResult::Layout(layout)
        }
        Command::LayoutGet => CommandResult::Layout(state.lock().await.layout.clone()),
        Command::CheckpointCreate {
            session_id,
            label,
            agent_meta,
        } => {
            let (snap_rx, text, cols, rows, cwd, argv, env, checkpoints) = {
                let st = state.lock().await;
                let s = st
                    .sessions
                    .get(&session_id)
                    .ok_or_else(|| AibError::SessionNotFound(session_id.to_string()))?;
                let snap_rx = s
                    .request_snapshot()
                    .map_err(|e| AibError::msg(e.to_string()))?;
                let (text, cols, rows) = s.screen_text();
                (
                    snap_rx,
                    text,
                    cols,
                    rows,
                    s.cwd.clone(),
                    s.argv.clone(),
                    s.env.clone(),
                    st.checkpoints.clone(),
                )
            };
            let snap = tokio::time::timeout(Duration::from_secs(5), snap_rx)
                .await
                .map_err(|_| AibError::msg("snapshot timeout"))?
                .map_err(|_| AibError::msg("session worker dead"))?
                .ok_or_else(|| AibError::msg("snapshot failed"))?;
            let info = run_blocking(move || {
                checkpoints
                    .create(
                        session_id, label, agent_meta, cwd, argv, env, cols, rows, text, snap,
                    )
                    .map_err(|e| AibError::msg(e.to_string()))
            })
            .await?;
            CommandResult::Checkpoint(info)
        }
        Command::CheckpointList { session_id } => {
            let checkpoints = state.lock().await.checkpoints.clone();
            let list = run_blocking(move || {
                checkpoints
                    .list(session_id)
                    .map_err(|e| AibError::msg(e.to_string()))
            })
            .await?;
            CommandResult::CheckpointList { checkpoints: list }
        }
        Command::CheckpointRestore { checkpoint_id } => {
            let checkpoints = state.lock().await.checkpoints.clone();
            let sess = run_blocking(move || {
                let rec = checkpoints.load(checkpoint_id)?;
                let _vt_bytes = base64_decode(&rec.vt_snapshot_b64)
                    .map_err(|e| AibError::msg(e.to_string()))?;
                let program = rec
                    .argv
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "/bin/zsh".into());
                let args: Vec<&str> = rec.argv.iter().skip(1).map(|s| s.as_str()).collect();
                Session::spawn(
                    PathBuf::from(&rec.cwd).as_path(),
                    &program,
                    &args,
                    rec.cols,
                    rec.rows,
                    &rec.env,
                    rec.info.agent_meta.harness.clone(),
                )
                .map_err(|e| AibError::msg(e.to_string()))
            })
            .await?;
            let info = sess.info();
            let id = sess.id;
            let mut st = state.lock().await;
            st.sessions.insert(id, sess);
            st.layout.add_session(id);
            CommandResult::Session(info)
        }
        Command::MailboxSend { to, msg } => {
            let dir = state.lock().await.mailbox.dir().to_path_buf();
            let env = Mailbox::make_envelope(to, msg);
            let env_fs = env.clone();
            run_blocking(move || {
                Mailbox::persist_envelope(&dir, &env_fs).map_err(|e| AibError::msg(e.to_string()))
            })
            .await?;
            let mut st = state.lock().await;
            st.mailbox.enqueue(env.clone());
            st.mailbox_notify.notify_waiters();
            CommandResult::Mail(env)
        }
        Command::MailboxRecv { agent, wait_ms } => {
            let notify = state.lock().await.mailbox_notify.clone();
            let max_wait = wait_ms.unwrap_or(0).min(500);
            let deadline = tokio::time::Instant::now() + Duration::from_millis(max_wait);
            loop {
                let notified = notify.notified();
                tokio::pin!(notified);
                // Register interest before checking the queue so a send right after
                // unlocking cannot be missed.
                notified.as_mut().enable();
                let taken = {
                    let mut st = state.lock().await;
                    st.mailbox.take_next(&agent)
                };
                if let Some((msg, path)) = taken {
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = std::fs::remove_file(path);
                    })
                    .await;
                    return Ok(CommandResult::Mail(msg));
                }
                if tokio::time::Instant::now() >= deadline {
                    return Ok(CommandResult::MailEmpty);
                }
                let _ = tokio::time::timeout_at(deadline, notified).await;
            }
        }
        Command::HarnessSpawn { kind, opts } => {
            let (program, args, cwd) = {
                let st = state.lock().await;
                st.harnesses
                    .resolve_spawn(&kind, &opts)
                    .map_err(AibError::HarnessUnavailable)?
            };
            let cols = opts.cols.unwrap_or(80);
            let rows = opts.rows.unwrap_or(24);
            let env = opts.env;
            let sess = run_blocking(move || {
                let arg_refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
                Session::spawn(
                    &cwd,
                    &program.display().to_string(),
                    &arg_refs,
                    cols,
                    rows,
                    &env,
                    Some(kind),
                )
                .map_err(|e| AibError::msg(e.to_string()))
            })
            .await?;
            let info = sess.info();
            let id = sess.id;
            let mut st = state.lock().await;
            st.sessions.insert(id, sess);
            st.layout.add_session(id);
            CommandResult::Session(info)
        }
        Command::HarnessSignal { id, signal } => match signal {
            HarnessSignal::Pause => {
                let st = state.lock().await;
                let s = st
                    .sessions
                    .get(&id)
                    .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
                // Soft pause: send Ctrl-Z
                let _ = s.write_bytes(&[0x1a]);
                CommandResult::Empty
            }
            HarnessSignal::Resume => {
                let st = state.lock().await;
                let s = st
                    .sessions
                    .get(&id)
                    .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
                let _ = s.write_bytes(b"fg\r");
                CommandResult::Empty
            }
            HarnessSignal::Restart => {
                let (mut old, harness, cwd, cols, rows, argv, env) = {
                    let mut st = state.lock().await;
                    let s = st
                        .sessions
                        .remove(&id)
                        .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
                    let harness = s.harness.clone();
                    let cwd = s.cwd.clone();
                    let (cols, rows) = (s.cols, s.rows);
                    let argv = s.argv.clone();
                    let env = s.env.clone();
                    (s, harness, cwd, cols, rows, argv, env)
                };
                let res = run_blocking(move || {
                    old.kill();
                    let program = argv.first().cloned().unwrap_or_else(|| "/bin/zsh".into());
                    let args: Vec<&str> = argv.iter().skip(1).map(|a| a.as_str()).collect();
                    Session::spawn(
                        PathBuf::from(&cwd).as_path(),
                        &program,
                        &args,
                        cols,
                        rows,
                        &env,
                        harness,
                    )
                    .map_err(|e| AibError::msg(e.to_string()))
                })
                .await;
                match res {
                    Ok(sess) => {
                        let info = sess.info();
                        let new_id = sess.id;
                        let mut st = state.lock().await;
                        st.sessions.insert(new_id, sess);
                        if !st.layout.replace_session(id, new_id) {
                            st.layout.add_session(new_id);
                        }
                        return Ok(CommandResult::Session(info));
                    }
                    Err(e) => {
                        state.lock().await.layout.remove_session(id);
                        return Err(e);
                    }
                }
            }
        },
        Command::HarnessList => CommandResult::HarnessList {
            harnesses: state.lock().await.harnesses.list(),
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
                let mut st = state.lock().await;
                let mut ids: Vec<_> = st.sessions.keys().copied().collect();
                if let Some(pos) = ids.iter().position(|x| *x == session_id) {
                    let id = ids.remove(pos);
                    let idx = target_index.min(ids.len());
                    ids.insert(idx, id);
                    st.layout = auto_layout(AutoLayoutMode::Stack, &ids);
                    st.layout.focused = Some(session_id);
                }
                CommandResult::Layout(st.layout.clone())
            }
            UiAction::DropPaths { session_id, paths } => {
                let st = state.lock().await;
                let s = st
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
