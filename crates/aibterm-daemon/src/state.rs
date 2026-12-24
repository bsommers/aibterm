use crate::checkpoint::{base64_decode, CheckpointStore};
use crate::journal::{JournalStore, SessionJournal, JOURNAL_SCHEMA_VERSION};
use crate::mailbox::Mailbox;
use crate::session::Session;
use aibterm_core::*;
use aibterm_harness::Registry;
use chrono::Utc;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, Notify, Semaphore};

pub struct DaemonState {
    pub sessions: HashMap<SessionId, Session>,
    pub layout: LayoutSpec,
    pub mailbox: Mailbox,
    pub mailbox_notify: Arc<Notify>,
    pub checkpoints: CheckpointStore,
    pub journal: JournalStore,
    pub journal_seq: u64,
    pub journal_write_lock: Arc<Mutex<u64>>,
    pub last_journal_error: Option<String>,
    pub restored_sessions: usize,
    pub harnesses: Registry,
    pub started: Instant,
    pub socket_display: String,
    pub tcp_listen: Option<String>,
    pub auth_token: Option<String>,
    pub conns: Arc<Semaphore>,
    pub max_connections: usize,
    pub log_file: Option<String>,
    /// Signalled by `DaemonShutdown`; `main` exits gracefully when notified.
    pub shutdown: Arc<Notify>,
}

impl DaemonState {
    pub fn new(
        socket_display: String,
        tcp_listen: Option<String>,
        auth_token: Option<String>,
        conns: Arc<Semaphore>,
        max_connections: usize,
        log_file: Option<String>,
    ) -> anyhow::Result<Self> {
        ensure_data_dirs()?;
        Ok(Self {
            sessions: HashMap::new(),
            layout: LayoutSpec::default(),
            mailbox: Mailbox::new()?,
            mailbox_notify: Arc::new(Notify::new()),
            checkpoints: CheckpointStore::new()?,
            journal: JournalStore::new(),
            journal_seq: 0,
            journal_write_lock: Arc::new(Mutex::new(0)),
            last_journal_error: None,
            restored_sessions: 0,
            harnesses: Registry::new(),
            started: Instant::now(),
            socket_display,
            tcp_listen,
            auth_token,
            conns,
            max_connections,
            log_file,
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

/// Snapshot live sessions and layout and persist `sessions.json` off-lock.
/// Serialized by `journal_write_lock` with monotonic sequence numbers so an
/// older concurrent snapshot can never overwrite a newer one.
pub async fn persist_journal(state: &Arc<Mutex<DaemonState>>) {
    let (seq, journal, store, write_lock) = {
        let mut st = state.lock().await;
        st.journal_seq = st.journal_seq.wrapping_add(1);
        let seq = st.journal_seq;
        let mut sessions: Vec<_> = st
            .sessions
            .values()
            .map(|s| s.to_journal_record())
            .collect();
        sessions.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        let journal = SessionJournal {
            schema_version: JOURNAL_SCHEMA_VERSION,
            saved_at: Utc::now().to_rfc3339(),
            sessions,
            layout: st.layout.clone(),
        };
        (
            seq,
            journal,
            st.journal.clone(),
            st.journal_write_lock.clone(),
        )
    };

    let mut last_written = write_lock.lock().await;
    if seq <= *last_written {
        return;
    }
    match run_blocking(move || {
        store
            .save(&journal)
            .map_err(|e| AibError::msg(e.to_string()))
    })
    .await
    {
        Ok(()) => {
            *last_written = seq;
            state.lock().await.last_journal_error = None;
        }
        Err(e) => {
            tracing::warn!(error = %e, "failed to persist sessions journal");
            state.lock().await.last_journal_error = Some(e.to_string());
        }
    }
}

/// Restore persisted sessions and layout from `sessions.json`, preserving
/// `SessionId`s and `AgentMeta`. Returns the number of restored sessions.
pub async fn restore_from_journal(state: &Arc<Mutex<DaemonState>>) -> usize {
    let store = state.lock().await.journal.clone();
    let loaded =
        match run_blocking(move || store.load().map_err(|e| AibError::msg(e.to_string()))).await {
            Ok(Some(j)) => j,
            Ok(None) => return 0,
            Err(e) => {
                tracing::warn!(error = %e, "could not load sessions journal");
                state.lock().await.last_journal_error = Some(e.to_string());
                return 0;
            }
        };

    let mut restored = Vec::new();
    let mut any_failed = false;

    for rec in loaded.sessions {
        let dir = if let Some(ref pwd) = rec.pwd {
            if Path::new(pwd).is_dir() {
                PathBuf::from(pwd)
            } else if Path::new(&rec.cwd).is_dir() {
                PathBuf::from(&rec.cwd)
            } else {
                tracing::warn!(
                    session_id = %rec.id,
                    pwd = %pwd,
                    cwd = %rec.cwd,
                    "restored session directories missing; falling back to data_dir"
                );
                data_dir()
            }
        } else if Path::new(&rec.cwd).is_dir() {
            PathBuf::from(&rec.cwd)
        } else {
            tracing::warn!(
                session_id = %rec.id,
                cwd = %rec.cwd,
                "restored session directory missing; falling back to data_dir"
            );
            data_dir()
        };

        let argv = if rec.argv.is_empty() {
            vec![std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into())]
        } else {
            rec.argv
        };
        let cols = rec.cols.max(1);
        let rows = rec.rows.max(1);
        let id = rec.id;
        let env = rec.env;
        let agent_meta = rec.agent_meta;
        let created_at = rec.created_at;

        match run_blocking(move || {
            let program = &argv[0];
            let args: Vec<&str> = argv.iter().skip(1).map(|s| s.as_str()).collect();
            Session::spawn_with_id(
                id,
                &dir,
                program,
                &args,
                cols,
                rows,
                &env,
                agent_meta,
                Some(created_at),
            )
            .map_err(|e| AibError::msg(e.to_string()))
        })
        .await
        {
            Ok(sess) => restored.push((id, sess)),
            Err(e) => {
                any_failed = true;
                tracing::warn!(session_id = %id, error = %e, "failed to restore session from journal");
            }
        }
    }

    let restored_count = restored.len();
    {
        let mut st = state.lock().await;
        for (id, sess) in restored {
            st.sessions.insert(id, sess);
        }
        let mut layout = loaded.layout;
        let live_ids: HashSet<SessionId> = st.sessions.keys().copied().collect();
        for id in layout.session_ids() {
            if !live_ids.contains(&id) {
                layout.remove_session(id);
            }
        }
        let mut present: HashSet<SessionId> = layout.session_ids().into_iter().collect();
        let mut missing_ids: Vec<SessionId> = st
            .sessions
            .keys()
            .copied()
            .filter(|id| !present.contains(id))
            .collect();
        missing_ids.sort_by_key(|id| st.sessions[id].created_at.clone());
        for id in missing_ids {
            layout.add_session(id);
            present.insert(id);
        }
        st.layout = layout;
        st.restored_sessions = restored_count;
    }

    if any_failed {
        persist_journal(state).await;
    }
    restored_count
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
        Command::DaemonHealth => {
            let st = state.lock().await;
            let sessions_total = st.sessions.len();
            let sessions_alive = st.sessions.values().filter(|s| s.is_alive()).count();
            let sessions_exited = sessions_total.saturating_sub(sessions_alive);
            let connections_active = st
                .max_connections
                .saturating_sub(st.conns.available_permits());
            let journal_ok = st.last_journal_error.is_none();
            CommandResult::DaemonHealth(DaemonHealth {
                healthy: journal_ok,
                version: VERSION.to_string(),
                protocol: PROTOCOL_VERSION,
                pid: std::process::id(),
                uptime_secs: st.started.elapsed().as_secs(),
                socket: st.socket_display.clone(),
                tcp_listen: st.tcp_listen.clone(),
                sessions_total,
                sessions_alive,
                sessions_exited,
                restored_sessions: st.restored_sessions,
                connections_active,
                connections_limit: st.max_connections,
                journal_path: st.journal.path().display().to_string(),
                journal_ok,
                journal_error: st.last_journal_error.clone(),
                log_file: st.log_file.clone(),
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
            {
                let mut st = state.lock().await;
                st.sessions.insert(id, sess);
                st.layout.add_session(id);
            }
            persist_journal(state).await;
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
            persist_journal(state).await;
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
            persist_journal(state).await;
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
            persist_journal(state).await;
            CommandResult::Layout(layout)
        }
        Command::LayoutAuto { mode } => {
            let layout = {
                let mut st = state.lock().await;
                let ids: Vec<_> = st.sessions.keys().copied().collect();
                let layout = auto_layout(mode, &ids);
                st.layout = layout.clone();
                layout
            };
            persist_journal(state).await;
            CommandResult::Layout(layout)
        }
        Command::LayoutGet => CommandResult::Layout(state.lock().await.layout.clone()),
        Command::CheckpointCreate {
            session_id,
            label,
            agent_meta,
        } => {
            let (snap_rx, text, cols, rows, cwd, argv, env, merged_meta, checkpoints) = {
                let st = state.lock().await;
                let s = st
                    .sessions
                    .get(&session_id)
                    .ok_or_else(|| AibError::SessionNotFound(session_id.to_string()))?;
                let snap_rx = s
                    .request_snapshot()
                    .map_err(|e| AibError::msg(e.to_string()))?;
                let (text, cols, rows) = s.screen_text();
                let merged_meta = AgentMeta {
                    harness: agent_meta.harness.or_else(|| s.agent_meta.harness.clone()),
                    label: agent_meta.label.or_else(|| s.agent_meta.label.clone()),
                    notes: agent_meta.notes.or_else(|| s.agent_meta.notes.clone()),
                };
                (
                    snap_rx,
                    text,
                    cols,
                    rows,
                    s.cwd.clone(),
                    s.argv.clone(),
                    s.env.clone(),
                    merged_meta,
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
                        session_id,
                        label,
                        merged_meta,
                        cwd,
                        argv,
                        env,
                        cols,
                        rows,
                        text,
                        snap,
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
                Session::spawn_with_id(
                    SessionId::new(),
                    PathBuf::from(&rec.cwd).as_path(),
                    &program,
                    &args,
                    rec.cols,
                    rec.rows,
                    &rec.env,
                    rec.info.agent_meta,
                    None,
                )
                .map_err(|e| AibError::msg(e.to_string()))
            })
            .await?;
            let info = sess.info();
            let id = sess.id;
            {
                let mut st = state.lock().await;
                st.sessions.insert(id, sess);
                st.layout.add_session(id);
            }
            persist_journal(state).await;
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
            {
                let mut st = state.lock().await;
                st.sessions.insert(id, sess);
                st.layout.add_session(id);
            }
            persist_journal(state).await;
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
                let (mut old, agent_meta, cwd, cols, rows, argv, env) = {
                    let mut st = state.lock().await;
                    let s = st
                        .sessions
                        .remove(&id)
                        .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
                    let agent_meta = s.agent_meta.clone();
                    let cwd = s.cwd.clone();
                    let (cols, rows) = (s.cols, s.rows);
                    let argv = s.argv.clone();
                    let env = s.env.clone();
                    (s, agent_meta, cwd, cols, rows, argv, env)
                };
                let res = run_blocking(move || {
                    old.kill();
                    let program = argv.first().cloned().unwrap_or_else(|| "/bin/zsh".into());
                    let args: Vec<&str> = argv.iter().skip(1).map(|a| a.as_str()).collect();
                    Session::spawn_with_id(
                        SessionId::new(),
                        PathBuf::from(&cwd).as_path(),
                        &program,
                        &args,
                        cols,
                        rows,
                        &env,
                        agent_meta,
                        None,
                    )
                    .map_err(|e| AibError::msg(e.to_string()))
                })
                .await;
                match res {
                    Ok(sess) => {
                        let info = sess.info();
                        let new_id = sess.id;
                        {
                            let mut st = state.lock().await;
                            st.sessions.insert(new_id, sess);
                            if !st.layout.replace_session(id, new_id) {
                                st.layout.add_session(new_id);
                            }
                        }
                        persist_journal(state).await;
                        return Ok(CommandResult::Session(info));
                    }
                    Err(e) => {
                        state.lock().await.layout.remove_session(id);
                        persist_journal(state).await;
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
                let layout = {
                    let mut st = state.lock().await;
                    let mut ids: Vec<_> = st.sessions.keys().copied().collect();
                    if let Some(pos) = ids.iter().position(|x| *x == session_id) {
                        let id = ids.remove(pos);
                        let idx = target_index.min(ids.len());
                        ids.insert(idx, id);
                        st.layout = auto_layout(AutoLayoutMode::Stack, &ids);
                        st.layout.focused = Some(session_id);
                    }
                    st.layout.clone()
                };
                persist_journal(state).await;
                CommandResult::Layout(layout)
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
