//! Non-blocking background Tokio RPC worker for `aibterm-gui`.

use aibterm_client::{Client, ConnectOpts};
use aibterm_core::{
    auto_layout, AgentMeta, AutoLayoutMode, CheckpointId, CheckpointInfo, Command, CommandResult,
    HarnessKind, HarnessListEntry, HarnessOpts, LayoutSpec, ScreenMode, ScreenRead, ScreenSlot,
    ScrollAction, SessionId, SessionInfo, SplitDir, StyledScreen, TerminalKeyEvent,
    TerminalMouseEvent,
};
use eframe::egui;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

#[derive(Debug, Clone, Default)]
pub struct PaneScreen {
    pub text: String,
    pub cols: u16,
    pub rows: u16,
    pub cursor_col: u16,
    pub cursor_row: u16,
    pub cursor_visible: bool,
    pub styled: StyledScreen,
    pub generation: u64,
}

#[derive(Debug, Clone, Default)]
pub struct RpcSnapshot {
    pub connected: bool,
    pub connect_error: Option<String>,
    pub sessions: Vec<SessionInfo>,
    pub screens: HashMap<SessionId, Arc<PaneScreen>>,
    pub layout: LayoutSpec,
    pub harnesses: Vec<HarnessListEntry>,
    pub checkpoints: Vec<CheckpointInfo>,
    pub status: String,
    pub last_created_session: Option<SessionId>,
    pub initial_check_done: bool,
}

pub enum RpcReq {
    Connect,
    StartDaemon,
    StopDaemon,
    RestartDaemon,
    CreateSession {
        cwd: String,
        cols: u16,
        rows: u16,
        shell: Option<String>,
    },
    SplitSession {
        target: SessionId,
        dir: SplitDir,
        cwd: String,
        cols: u16,
        rows: u16,
    },
    KillSession {
        id: SessionId,
    },
    RestartSession {
        id: SessionId,
    },
    Write {
        id: SessionId,
        data: String,
    },
    Key {
        id: SessionId,
        event: TerminalKeyEvent,
    },
    Mouse {
        id: SessionId,
        event: TerminalMouseEvent,
    },
    Paste {
        id: SessionId,
        text: String,
    },
    Focus {
        id: SessionId,
        focused: bool,
    },
    Resize {
        id: SessionId,
        cols: u16,
        rows: u16,
        cell_width_px: u32,
        cell_height_px: u32,
    },
    Scroll {
        id: SessionId,
        action: ScrollAction,
    },
    LayoutAuto {
        mode: AutoLayoutMode,
    },
    LayoutApply {
        layout: LayoutSpec,
    },
    LayoutSave {
        name: String,
    },
    LayoutLoad {
        name: String,
    },
    CheckpointCreate {
        session_id: SessionId,
        label: String,
    },
    CheckpointList,
    CheckpointRestore {
        checkpoint_id: CheckpointId,
    },
    HarnessSpawn {
        kind: HarnessKind,
        cwd: String,
        cols: u16,
        rows: u16,
    },
    DropPaths {
        session_id: SessionId,
        paths: Vec<String>,
    },
}

pub struct RpcHandle {
    _rt: tokio::runtime::Runtime,
    tx: UnboundedSender<RpcReq>,
    pub state: Arc<Mutex<RpcSnapshot>>,
}

fn lock_snap(state: &Mutex<RpcSnapshot>) -> MutexGuard<'_, RpcSnapshot> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

impl RpcHandle {
    pub fn start(ctx: egui::Context) -> Self {
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        let state = Arc::new(Mutex::new(RpcSnapshot::default()));
        let (tx, rx) = mpsc::unbounded_channel();
        let state_bg = state.clone();
        rt.spawn(async move {
            worker(ctx, rx, state_bg).await;
        });
        Self { _rt: rt, tx, state }
    }

    pub fn send(&self, req: RpcReq) {
        let _ = self.tx.send(req);
    }

    pub fn snapshot(&self) -> RpcSnapshot {
        lock_snap(&self.state).clone()
    }

    pub fn take_last_created(&self) -> Option<SessionId> {
        lock_snap(&self.state).last_created_session.take()
    }
}

fn next_retry_delay(
    backoff: &mut aibterm_client::Backoff,
    busy: Option<aibterm_client::Busy>,
) -> Duration {
    busy.map(|b| backoff.busy_delay(b))
        .unwrap_or_else(|| backoff.next_delay())
}

async fn worker(
    ctx: egui::Context,
    mut rx: UnboundedReceiver<RpcReq>,
    state: Arc<Mutex<RpcSnapshot>>,
) {
    #[cfg(target_os = "macos")]
    if crate::bundle::launched_from_app()
        && crate::bundle::can_start_local(|key| std::env::var_os(key).is_some())
    {
        // Probe once on launch. Reconnects must respect an explicit stop.
        if let Err(err) =
            aibterm_client::daemon::ensure(&ConnectOpts::default(), Duration::from_secs(8)).await
        {
            eprintln!("aibtermd startup: {err}");
        }
    }
    let mut backoff = aibterm_client::Backoff::interactive();
    let mut next_connect = Instant::now();
    let mut client = match try_connect_inner(&state).await {
        Ok(c) => Some(c),
        Err(busy) => {
            next_connect = Instant::now() + next_retry_delay(&mut backoff, busy);
            None
        }
    };
    if client.is_some() {
        sync_metadata(&mut client, &state).await;
        sync_screens(&mut client, &state).await;
    }
    lock_snap(&state).initial_check_done = true;
    ctx.request_repaint();

    let mut last_meta = Instant::now();
    let mut was_connected = client.is_some();
    // Consecutive polls with no change: poll fast while things move, slow when idle.
    let mut idle: u32 = 0;

    loop {
        let delay = if client.is_none() {
            next_connect
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(50))
        } else {
            match idle {
                0..=40 => Duration::from_millis(35),
                41..=120 => Duration::from_millis(80),
                _ => Duration::from_millis(150),
            }
        };
        tokio::select! {
            maybe_req = rx.recv() => {
                let Some(req) = maybe_req else { break };
                idle = 0;
                let mut fast_poll = false;
                handle_req(req, &mut client, &state, &mut fast_poll).await;
                while let Ok(more) = rx.try_recv() {
                    handle_req(more, &mut client, &state, &mut fast_poll).await;
                }
                if client.is_some() {
                    backoff.reset();
                    was_connected = true;
                }
                if fast_poll && client.is_some() {
                    tokio::time::sleep(Duration::from_millis(8)).await;
                    sync_screens(&mut client, &state).await;
                }
                ctx.request_repaint();
            }
            _ = tokio::time::sleep(delay) => {
                if client.is_none() {
                    // Lost (or never had) the daemon: retry quietly with jittered backoff so a
                    // fleet of GUIs does not hammer a restarting daemon in lockstep.
                    if was_connected {
                        was_connected = false;
                        next_connect = Instant::now() + backoff.next_delay();
                    }
                    if Instant::now() >= next_connect {
                        match try_connect_inner(&state).await {
                            Ok(c) => {
                                client = Some(c);
                                backoff.reset();
                                was_connected = true;
                                idle = 0;
                                sync_metadata(&mut client, &state).await;
                                sync_screens(&mut client, &state).await;
                            }
                            Err(busy) => {
                                next_connect =
                                    Instant::now() + next_retry_delay(&mut backoff, busy);
                            }
                        }
                        ctx.request_repaint();
                    }
                } else {
                    let mut changed = false;
                    if last_meta.elapsed() >= Duration::from_millis(800) {
                        changed |= sync_metadata(&mut client, &state).await;
                        last_meta = Instant::now();
                    }
                    changed |= sync_screens(&mut client, &state).await;
                    if changed {
                        idle = 0;
                        ctx.request_repaint();
                    } else {
                        idle = idle.saturating_add(1);
                    }
                    if client.is_none() {
                        ctx.request_repaint();
                    }
                }
            }
        }
    }
}

async fn try_connect_inner(
    state: &Arc<Mutex<RpcSnapshot>>,
) -> std::result::Result<Client, Option<aibterm_client::Busy>> {
    let attempt = async {
        let mut c = Client::connect(ConnectOpts::default()).await?;
        c.hello("gui").await?;
        anyhow::Ok(c)
    };
    match attempt.await {
        Ok(c) => {
            let mut g = lock_snap(state);
            g.connected = true;
            g.connect_error = None;
            g.status = "connected".into();
            Ok(c)
        }
        Err(e) => {
            let busy = e.downcast_ref::<aibterm_client::Busy>().copied();
            let mut g = lock_snap(state);
            g.connected = false;
            g.connect_error = Some(e.to_string());
            g.status = if busy.is_some() {
                "daemon busy — backing off".into()
            } else {
                "offline".into()
            };
            Err(busy)
        }
    }
}

async fn call_client(
    client: &mut Option<Client>,
    state: &Arc<Mutex<RpcSnapshot>>,
    cmd: Command,
) -> Option<CommandResult> {
    let Some(c) = client.as_mut() else {
        lock_snap(state).status = "offline — request skipped (reconnecting…)".into();
        return None;
    };
    match c.call(cmd).await {
        Ok(res) => {
            if let CommandResult::Error { ref message } = res {
                lock_snap(state).status = format!("error: {message}");
            }
            Some(res)
        }
        Err(e) => {
            let mut g = lock_snap(state);
            g.connected = false;
            g.connect_error = Some(e.to_string());
            g.status = format!("disconnected: {e}");
            *client = None;
            None
        }
    }
}

async fn sync_metadata(client: &mut Option<Client>, state: &Arc<Mutex<RpcSnapshot>>) -> bool {
    let mut changed = false;
    if let Some(CommandResult::SessionList { sessions }) =
        call_client(client, state, Command::SessionList).await
    {
        let mut g = lock_snap(state);
        if g.sessions != sessions {
            changed = true;
            g.sessions = sessions;
            let live: Vec<SessionId> = g.sessions.iter().map(|s| s.id).collect();
            g.screens.retain(|id, _| live.contains(id));
        }
    }
    if let Some(CommandResult::Layout(layout)) =
        call_client(client, state, Command::LayoutGet).await
    {
        let mut g = lock_snap(state);
        if g.layout != layout {
            g.layout = layout;
            changed = true;
        }
    }
    let need_harnesses = lock_snap(state).harnesses.is_empty();
    if need_harnesses {
        if let Some(CommandResult::HarnessList { harnesses }) =
            call_client(client, state, Command::HarnessList).await
        {
            lock_snap(state).harnesses = harnesses;
            changed = true;
        }
    }
    changed
}

async fn sync_screens(client: &mut Option<Client>, state: &Arc<Mutex<RpcSnapshot>>) -> bool {
    // One batched round trip; unchanged sessions come back as tiny `Unchanged` slots.
    let reads: Vec<ScreenRead> = {
        let g = lock_snap(state);
        g.sessions
            .iter()
            .map(|s| ScreenRead {
                id: s.id,
                mode: ScreenMode::Styled,
                since_generation: g.screens.get(&s.id).map(|p| p.generation),
            })
            .collect()
    };
    if reads.is_empty() {
        return false;
    }
    let Some(CommandResult::Screens { items }) =
        call_client(client, state, Command::ScreensRead { reads }).await
    else {
        return false;
    };
    let mut changed = false;
    let mut g = lock_snap(state);
    for it in items {
        match it {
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
            } => {
                changed = true;
                g.screens.insert(
                    id,
                    Arc::new(PaneScreen {
                        text,
                        cols,
                        rows,
                        cursor_col,
                        cursor_row,
                        cursor_visible,
                        styled: styled.unwrap_or_default(),
                        generation,
                    }),
                );
            }
            ScreenSlot::Gone { id } => {
                changed |= g.screens.remove(&id).is_some();
            }
            ScreenSlot::Unchanged { .. } => {}
        }
    }
    changed
}

async fn handle_req(
    req: RpcReq,
    client: &mut Option<Client>,
    state: &Arc<Mutex<RpcSnapshot>>,
    fast_poll: &mut bool,
) {
    match req {
        RpcReq::Connect => {
            *client = try_connect_inner(state).await.ok();
            if client.is_some() {
                sync_metadata(client, state).await;
                sync_screens(client, state).await;
            }
        }
        RpcReq::StartDaemon => {
            let opts = ConnectOpts::default();
            lock_snap(state).status = "starting daemon…".into();
            match aibterm_client::daemon::start(&opts, None, Duration::from_secs(8)).await {
                Ok(pid) => {
                    *client = try_connect_inner(state).await.ok();
                    lock_snap(state).status = format!("daemon started (pid {pid})");
                    if client.is_some() {
                        sync_metadata(client, state).await;
                        sync_screens(client, state).await;
                    }
                }
                Err(e) => {
                    let mut g = lock_snap(state);
                    g.connect_error = Some(e.to_string());
                    g.status = "daemon start failed".into();
                }
            }
        }
        RpcReq::StopDaemon => {
            let opts = ConnectOpts::default();
            *client = None; // release our own connection first
            lock_snap(state).status = "stopping daemon…".into();
            let res = aibterm_client::daemon::stop(&opts, Duration::from_secs(8)).await;
            *client = try_connect_inner(state).await.ok();
            let mut g = lock_snap(state);
            g.status = match res {
                Ok(Some(_)) => "daemon stopped".into(),
                Ok(None) => "daemon was not running".into(),
                Err(e) => format!("daemon stop failed: {e}"),
            };
        }
        RpcReq::RestartDaemon => {
            let opts = ConnectOpts::default();
            *client = None;
            lock_snap(state).status = "restarting daemon…".into();
            let res = aibterm_client::daemon::restart(&opts, None, Duration::from_secs(8)).await;
            *client = try_connect_inner(state).await.ok();
            lock_snap(state).status = match &res {
                Ok((_, pid)) => format!("daemon restarted (pid {pid})"),
                Err(e) => format!("daemon restart failed: {e}"),
            };
            if client.is_some() {
                sync_metadata(client, state).await;
                sync_screens(client, state).await;
            }
        }
        RpcReq::CreateSession {
            cwd,
            cols,
            rows,
            shell,
        } => {
            if let Some(CommandResult::Session(info)) = call_client(
                client,
                state,
                Command::SessionCreate {
                    cwd,
                    cols,
                    rows,
                    shell,
                },
            )
            .await
            {
                lock_snap(state).last_created_session = Some(info.id);
                sync_metadata(client, state).await;
                *fast_poll = true;
            }
        }
        RpcReq::SplitSession {
            target,
            dir,
            cwd,
            cols,
            rows,
        } => {
            let mut base_layout = match call_client(client, state, Command::LayoutGet).await {
                Some(CommandResult::Layout(l)) => l,
                _ => lock_snap(state).layout.clone(),
            };
            if let Some(CommandResult::Session(info)) = call_client(
                client,
                state,
                Command::SessionCreate {
                    cwd,
                    cols,
                    rows,
                    shell: None,
                },
            )
            .await
            {
                if !base_layout.split_session(target, dir, info.id) {
                    let ids: Vec<SessionId> = lock_snap(state)
                        .sessions
                        .iter()
                        .map(|s| s.id)
                        .chain(std::iter::once(info.id))
                        .collect();
                    base_layout = auto_layout(AutoLayoutMode::Tile, &ids);
                    base_layout.focused = Some(info.id);
                }
                let _ = call_client(
                    client,
                    state,
                    Command::LayoutApply {
                        layout: base_layout,
                    },
                )
                .await;
                lock_snap(state).last_created_session = Some(info.id);
                sync_metadata(client, state).await;
                *fast_poll = true;
            }
        }
        RpcReq::KillSession { id } => {
            let _ = call_client(client, state, Command::SessionKill { id }).await;
            sync_metadata(client, state).await;
            sync_screens(client, state).await;
        }
        RpcReq::RestartSession { id } => {
            // Daemon relaunches with the original argv/env/harness and keeps
            // the pane's layout slot.
            if let Some(CommandResult::Session(info)) = call_client(
                client,
                state,
                Command::HarnessSignal {
                    id,
                    signal: aibterm_core::HarnessSignal::Restart,
                },
            )
            .await
            {
                lock_snap(state).last_created_session = Some(info.id);
                sync_metadata(client, state).await;
                *fast_poll = true;
            }
        }
        RpcReq::Write { id, data } => {
            if !data.is_empty() {
                let _ = call_client(client, state, Command::SessionWrite { id, data }).await;
                *fast_poll = true;
            }
        }
        RpcReq::Key { id, event } => {
            let _ = call_client(client, state, Command::SessionKey { id, event }).await;
            *fast_poll = true;
        }
        RpcReq::Mouse { id, event } => {
            let _ = call_client(client, state, Command::SessionMouse { id, event }).await;
            *fast_poll = true;
        }
        RpcReq::Paste { id, text } => {
            if !text.is_empty() {
                let _ = call_client(client, state, Command::SessionPaste { id, text }).await;
                *fast_poll = true;
            }
        }
        RpcReq::Focus { id, focused } => {
            let _ = call_client(client, state, Command::SessionFocus { id, focused }).await;
        }
        RpcReq::Resize {
            id,
            cols,
            rows,
            cell_width_px,
            cell_height_px,
        } => {
            let _ = call_client(
                client,
                state,
                Command::SessionResize {
                    id,
                    cols,
                    rows,
                    cell_width_px,
                    cell_height_px,
                },
            )
            .await;
            *fast_poll = true;
        }
        RpcReq::Scroll { id, action } => {
            let _ = call_client(client, state, Command::SessionScroll { id, action }).await;
            *fast_poll = true;
        }
        RpcReq::LayoutAuto { mode } => {
            let _ = call_client(client, state, Command::LayoutAuto { mode }).await;
            sync_metadata(client, state).await;
        }
        RpcReq::LayoutApply { layout } => {
            let _ = call_client(client, state, Command::LayoutApply { layout }).await;
            sync_metadata(client, state).await;
        }
        RpcReq::LayoutSave { name } => {
            if matches!(
                call_client(client, state, Command::LayoutSave { name }).await,
                Some(CommandResult::Layout(_))
            ) {
                lock_snap(state).status = "layout saved".into();
            }
        }
        RpcReq::LayoutLoad { name } => {
            let _ = call_client(client, state, Command::LayoutLoad { name }).await;
            sync_metadata(client, state).await;
        }
        RpcReq::CheckpointCreate { session_id, label } => {
            if let Some(CommandResult::Checkpoint(cp)) = call_client(
                client,
                state,
                Command::CheckpointCreate {
                    session_id,
                    label,
                    agent_meta: AgentMeta::default(),
                },
            )
            .await
            {
                lock_snap(state).status = format!("checkpoint {} saved", &cp.id.to_string()[..8]);
                if let Some(CommandResult::CheckpointList { checkpoints }) =
                    call_client(client, state, Command::CheckpointList { session_id: None }).await
                {
                    lock_snap(state).checkpoints = checkpoints;
                }
            }
        }
        RpcReq::CheckpointList => {
            if let Some(CommandResult::CheckpointList { checkpoints }) =
                call_client(client, state, Command::CheckpointList { session_id: None }).await
            {
                lock_snap(state).checkpoints = checkpoints;
            }
        }
        RpcReq::CheckpointRestore { checkpoint_id } => {
            if let Some(CommandResult::Session(info)) =
                call_client(client, state, Command::CheckpointRestore { checkpoint_id }).await
            {
                lock_snap(state).last_created_session = Some(info.id);
                sync_metadata(client, state).await;
                *fast_poll = true;
            }
        }
        RpcReq::HarnessSpawn {
            kind,
            cwd,
            cols,
            rows,
        } => {
            if let Some(CommandResult::Session(info)) = call_client(
                client,
                state,
                Command::HarnessSpawn {
                    kind: kind.clone(),
                    opts: HarnessOpts {
                        cwd: Some(cwd),
                        cols: Some(cols),
                        rows: Some(rows),
                        ..Default::default()
                    },
                },
            )
            .await
            {
                lock_snap(state).last_created_session = Some(info.id);
                sync_metadata(client, state).await;
                *fast_poll = true;
            }
        }
        RpcReq::DropPaths { session_id, paths } => {
            let n = paths.len();
            if matches!(
                call_client(
                    client,
                    state,
                    Command::Ui {
                        action: aibterm_core::UiAction::DropPaths { session_id, paths },
                    },
                )
                .await,
                Some(CommandResult::UiAck { .. })
            ) {
                lock_snap(state).status = format!("dropped {n} path(s)");
            }
            *fast_poll = true;
        }
    }
}
