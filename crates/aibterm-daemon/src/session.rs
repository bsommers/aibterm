//! Per-session PTY + VT worker thread.

use aibterm_core::{
    AgentMeta, AgentStatus, HarnessKind, KeyAction, ScreenMode, ScreenSlot, ScrollAction,
    SessionId, SessionInfo, StyledScreen, TerminalKeyEvent, TerminalMouseEvent,
};
use aibterm_pty::{PtyKiller, PtySession};
use aibterm_shim::{
    encode_nonce_hex, parse_nonce_hex, ShimClient, ShimConfig, ShimConn, ShimMsg,
    DEFAULT_RING_BYTES,
};
use aibterm_vt::VtEmulator;
use chrono::Utc;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const WORKER_QUEUE_CAP: usize = 512;
const MAX_PTY_IN_FLIGHT: usize = 256;
/// Input accepted for a session and not yet written to its program. A program
/// that stops reading must not block the session or grow the daemon, so more
/// input than this is refused.
const INPUT_BACKLOG_MAX_BYTES: usize = 4 * 1024 * 1024;
/// How long `kill` and `detach` wait for the session worker before leaving it behind.
const WORKER_EXIT_TIMEOUT: Duration = Duration::from_secs(3);

/// Room kept for one key, mouse or focus encoding, which the worker produces.
const SMALL_INPUT_BYTES: usize = 256;

/// The most bytes a key can encode to. Its text has no length limit, and an
/// encoding that reports the text as code points takes up to four bytes for
/// each byte of it.
fn key_input_bytes(event: &TerminalKeyEvent) -> usize {
    let text = event.utf8.as_ref().map_or(0, String::len);
    text.saturating_mul(4).saturating_add(SMALL_INPUT_BYTES)
}
/// Most bytes that bracketing adds to a paste.
const PASTE_FRAMING_BYTES: usize = 64;

#[derive(Default)]
struct InputState {
    /// Bytes accepted and not yet written.
    used: AtomicUsize,
    /// Set when the writer thread has stopped: nothing more reaches the program.
    closed: AtomicBool,
}

/// Counts the input bytes accepted for one session and not yet written.
#[derive(Clone, Default)]
struct InputBudget(Arc<InputState>);

impl InputBudget {
    /// Reserves `len` bytes, or returns false when the backlog would exceed its cap.
    fn try_reserve(&self, len: usize) -> bool {
        self.0
            .used
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |used| {
                used.checked_add(len)
                    .filter(|total| *total <= INPUT_BACKLOG_MAX_BYTES)
            })
            .is_ok()
    }

    fn release(&self, len: usize) {
        let _ = self
            .0
            .used
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |used| {
                Some(used.saturating_sub(len))
            });
    }

    /// Why `len` more bytes cannot be accepted right now, if they cannot.
    fn refusal(&self, len: usize) -> Option<anyhow::Error> {
        if self.0.closed.load(Ordering::SeqCst) {
            return Some(anyhow::anyhow!(
                "session input is closed: the program no longer accepts input"
            ));
        }
        let used = self.0.used.load(Ordering::SeqCst);
        (used.saturating_add(len) > INPUT_BACKLOG_MAX_BYTES).then(input_backlog_full)
    }

    fn close(&self) {
        self.0.closed.store(true, Ordering::SeqCst);
    }
}

/// Starts the thread that writes queued input to a PTY.
///
/// Writing blocks while the program is not reading, so it happens here and
/// never in the session worker, which must keep draining output and handling
/// control messages. The thread ends when the worker drops the sender or the
/// PTY refuses a write.
fn spawn_input_writer(
    id: SessionId,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    budget: InputBudget,
) -> std::io::Result<mpsc::Sender<Vec<u8>>> {
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    thread::Builder::new()
        .name(format!("sess-w-{id}"))
        .spawn(move || {
            for chunk in &rx {
                let written = match writer.lock() {
                    Ok(mut w) => w.write_all(&chunk).and_then(|()| w.flush()).is_ok(),
                    Err(_) => false,
                };
                budget.release(chunk.len());
                if !written {
                    break;
                }
            }
            budget.close();
            for chunk in rx.try_iter() {
                budget.release(chunk.len());
            }
        })?;
    Ok(tx)
}

/// PTY ownership backend for newly spawned sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum PtyBackendKind {
    #[default]
    Direct,
    Shim,
}

#[derive(Debug, Clone)]
pub struct ShimMeta {
    pub sock_path: PathBuf,
    pub shim_pid: u32,
    pub nonce: [u8; 16],
}

enum PtyHandle {
    Direct {
        pty: PtySession,
        /// Queue of the input writer thread (see `spawn_input_writer`).
        input: mpsc::Sender<Vec<u8>>,
        budget: InputBudget,
    },
    Shim {
        conn: ShimConn,
        alive: Arc<AtomicBool>,
        /// Set by the reader thread before it clears `alive`.
        exit: Arc<Mutex<Option<ExitInfo>>>,
        budget: InputBudget,
    },
}

impl PtyHandle {
    /// Sends bytes the worker produced itself (key encodings, terminal
    /// replies). They are dropped when the input backlog is full.
    fn write_all(&mut self, data: &[u8]) {
        let budget = match self {
            Self::Direct { budget, .. } | Self::Shim { budget, .. } => budget,
        };
        if budget.try_reserve(data.len()) {
            self.write_reserved(data.to_vec());
        }
    }

    /// Sends bytes for which the caller reserved `reserved` bytes before
    /// their exact length was known.
    fn write_with_reservation(&mut self, data: Vec<u8>, reserved: usize) {
        let budget = match self {
            Self::Direct { budget, .. } | Self::Shim { budget, .. } => budget.clone(),
        };
        if data.is_empty() {
            budget.release(reserved);
        } else if data.len() <= reserved {
            budget.release(reserved - data.len());
            self.write_reserved(data);
        } else {
            budget.release(reserved);
            self.write_all(&data);
        }
    }

    /// Sends bytes whose length is already reserved in the input budget.
    fn write_reserved(&mut self, data: Vec<u8>) {
        match self {
            Self::Direct { input, budget, .. } => {
                let len = data.len();
                if input.send(data).is_err() {
                    budget.release(len);
                }
            }
            // The shim queues input itself and keeps reading its socket.
            Self::Shim { conn, budget, .. } => {
                let _ = conn.send_input(&data);
                budget.release(data.len());
            }
        }
    }

    fn resize_px(&mut self, cols: u16, rows: u16, pw: u16, ph: u16) {
        match self {
            Self::Direct { pty, .. } => {
                let _ = pty.resize_px(cols, rows, pw, ph);
            }
            Self::Shim { conn, .. } => {
                let _ = conn.resize(cols, rows);
            }
        }
    }

    fn alive(&mut self) -> bool {
        match self {
            Self::Direct { pty, .. } => pty.alive(),
            Self::Shim { alive, .. } => alive.load(Ordering::Relaxed),
        }
    }

    /// How the program ended, when that is known.
    fn exit_info(&mut self) -> Option<ExitInfo> {
        match self {
            Self::Direct { pty, .. } => pty.try_exit().map(|e| ExitInfo {
                code: e.code,
                success: e.success,
            }),
            Self::Shim { exit, .. } => *exit.lock().unwrap_or_else(|e| e.into_inner()),
        }
    }

    fn kill(&mut self) {
        match self {
            Self::Direct { pty, .. } => {
                let _ = pty.kill();
            }
            Self::Shim { conn, alive, .. } => {
                alive.store(false, Ordering::Relaxed);
                let _ = conn.kill();
            }
        }
    }

    fn detach(self) {
        match self {
            Self::Direct { mut pty, .. } => {
                let _ = pty.kill();
            }
            Self::Shim { conn, .. } => {
                conn.detach();
            }
        }
    }
}

pub struct SharedScreen {
    pub text: String,
    pub styled: StyledScreen,
    pub generation: u64,
    pub cols: u16,
    pub rows: u16,
    pub title: String,
    pub pwd: Option<String>,
    pub alive: bool,
    /// Set when the program ended by itself, never by a kill request.
    pub ended: Option<Ended>,
    pub last_snapshot: Option<Vec<u8>>,
    pub cursor_col: u16,
    pub cursor_row: u16,
    pub cursor_visible: bool,
}

/// Exit status of a session's program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExitInfo {
    /// The exit code as the backend reports it, for logs; `None` when the
    /// status was lost.
    pub code: Option<i32>,
    /// True only for a normal exit with code 0. A signal is a failure.
    pub success: bool,
}

impl ExitInfo {
    /// A program that ended in a way that left no exit code.
    const LOST: Self = Self {
        code: None,
        success: false,
    };

    fn from_shim(code: Option<i32>) -> Self {
        Self {
            code,
            success: code == Some(0),
        }
    }
}

/// When a session's program ended by itself, and how.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ended {
    pub at: Instant,
    /// `None` until the exit status is known: a terminal can close before
    /// its program has been reaped.
    pub exit: Option<ExitInfo>,
}

/// How long the worker waits for the exit status after the terminal closed.
const EXIT_STATUS_WAIT: Duration = Duration::from_millis(200);

/// Records that the program ended by itself, with its exit status if known.
fn note_ended(screen: &Arc<Mutex<SharedScreen>>, pty: &mut PtyHandle) {
    let exit = pty.exit_info();
    if let Ok(mut g) = screen.lock() {
        g.alive = false;
        match g.ended.as_mut() {
            Some(ended) => {
                if ended.exit.is_none() {
                    ended.exit = exit;
                }
            }
            None => {
                g.ended = Some(Ended {
                    at: Instant::now(),
                    exit,
                });
            }
        }
    }
}

enum WorkerMsg {
    PtyData(Vec<u8>),
    Write(Vec<u8>),
    Key(TerminalKeyEvent),
    Mouse(TerminalMouseEvent),
    Paste(String),
    Focus(bool),
    Resize {
        cols: u16,
        rows: u16,
        cell_width_px: u32,
        cell_height_px: u32,
    },
    Scroll(ScrollAction),
    Snapshot(tokio::sync::oneshot::Sender<Option<Vec<u8>>>),
    ChildExited,
    EndShim,
    Kill,
    Detach,
}

pub struct SpawnSpec<'a> {
    pub id: SessionId,
    pub cwd: &'a Path,
    pub program: &'a str,
    pub args: &'a [&'a str],
    pub cols: u16,
    pub rows: u16,
    pub env: &'a [(String, String)],
    pub agent_meta: AgentMeta,
    pub created_at: Option<String>,
    pub vt_snapshot: Option<Vec<u8>>,
    pub backend: PtyBackendKind,
}

/// The program as the shim takes it: found as the direct backend finds it, and as text.
fn shim_program_path(
    program: &str,
    cwd: &Path,
    env: &[(String, String)],
) -> anyhow::Result<String> {
    let path = aibterm_pty::resolve_program(program, cwd, env)?;
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("cannot execute `{program}`: its path is not valid UTF-8"))
}

/// Fails if `backend` would refuse to start this program. Nothing is started.
pub fn check_program(
    program: &str,
    cwd: &Path,
    env: &[(String, String)],
    backend: PtyBackendKind,
) -> anyhow::Result<()> {
    match backend {
        PtyBackendKind::Direct => {
            aibterm_pty::resolve_program(program, cwd, env)?;
        }
        PtyBackendKind::Shim => {
            resolve_shim_bin()?;
            shim_program_path(program, cwd, env)?;
        }
    }
    Ok(())
}

pub struct Session {
    pub id: SessionId,
    pub cwd: String,
    pub cols: u16,
    pub rows: u16,
    pub agent_meta: AgentMeta,
    pub created_at: String,
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
    pub last_checkpoint_gen: u64,
    pub restart_timestamps: Vec<std::time::Instant>,
    /// Identifies the supervisor restart that is in flight for this session
    /// (0: none). A respawned program replaces the session only while this
    /// still matches.
    pub restart_attempt: u64,
    /// What the supervisor last saw of this session's end, so that the
    /// journal is rewritten once per change.
    pub end_noted: Option<Option<ExitInfo>>,
    pub shim_meta: Option<ShimMeta>,
    /// The program's process, and a time not after its start.
    pub pid: Option<u32>,
    pub started: std::time::SystemTime,
    screen: Arc<Mutex<SharedScreen>>,
    tx: SyncSender<WorkerMsg>,
    cancelled: Arc<AtomicBool>,
    pty_gate: Arc<(Mutex<usize>, Condvar)>,
    input: InputBudget,
    /// Signals the child when the worker cannot (direct PTYs only).
    killer: Option<PtyKiller>,
    /// Disconnects when the worker thread has finished. (The mutex only
    /// keeps `Session` shareable between threads.)
    worker_done: Mutex<Receiver<()>>,
    join: Option<JoinHandle<()>>,
}

impl Session {
    #[allow(dead_code)]
    pub fn spawn(
        cwd: &Path,
        program: &str,
        args: &[&str],
        cols: u16,
        rows: u16,
        env: &[(String, String)],
        harness: Option<HarnessKind>,
    ) -> anyhow::Result<Self> {
        Self::spawn_with_id(
            SessionId::new(),
            cwd,
            program,
            args,
            cols,
            rows,
            env,
            AgentMeta {
                harness,
                ..Default::default()
            },
            None,
        )
    }

    #[allow(dead_code, clippy::too_many_arguments)]
    pub fn spawn_with_id(
        id: SessionId,
        cwd: &Path,
        program: &str,
        args: &[&str],
        cols: u16,
        rows: u16,
        env: &[(String, String)],
        agent_meta: AgentMeta,
        created_at: Option<String>,
    ) -> anyhow::Result<Self> {
        Self::spawn_spec(SpawnSpec {
            id,
            cwd,
            program,
            args,
            cols,
            rows,
            env,
            agent_meta,
            created_at,
            vt_snapshot: None,
            backend: PtyBackendKind::Direct,
        })
    }

    pub fn spawn_spec(spec: SpawnSpec<'_>) -> anyhow::Result<Self> {
        aibterm_core::validate_size(spec.cols, spec.rows)?;
        let SpawnSpec {
            id,
            cwd,
            program,
            args,
            cols,
            rows,
            env,
            agent_meta,
            created_at,
            vt_snapshot,
            backend,
        } = spec;
        if backend == PtyBackendKind::Shim {
            return Self::spawn_via_shim(
                id,
                cwd,
                program,
                args,
                cols,
                rows,
                env,
                agent_meta,
                created_at,
                vt_snapshot,
            );
        }
        let started = std::time::SystemTime::now();
        let unset = unset_vars(env);
        let pty = PtySession::spawn_without(cwd, program, args, cols, rows, env, &unset)?;
        let pid = pty.pid();
        let argv = pty.argv.clone();
        let cwd_s = pty.cwd.clone();

        let screen = Arc::new(Mutex::new(SharedScreen {
            text: String::new(),
            styled: StyledScreen::default(),
            generation: 0,
            cols,
            rows,
            title: format!("session-{id}"),
            pwd: None,
            alive: true,
            ended: None,
            last_snapshot: None,
            cursor_col: 0,
            cursor_row: 0,
            cursor_visible: true,
        }));
        let (tx, rx) = mpsc::sync_channel::<WorkerMsg>(WORKER_QUEUE_CAP);
        let screen_w = screen.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let pty_gate = Arc::new((Mutex::new(0usize), Condvar::new()));

        // Reader thread: blocking PTY read → worker (capped at MAX_PTY_IN_FLIGHT so
        // control messages always have headroom in the SyncSender queue).
        let reader = pty.reader_handle();
        let tx_r = tx.clone();
        let cancelled_r = cancelled.clone();
        let pty_gate_r = pty_gate.clone();
        thread::Builder::new()
            .name(format!("sess-r-{id}"))
            .spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    let n = {
                        let mut r = match reader.lock() {
                            Ok(g) => g,
                            Err(_) => break,
                        };
                        match r.read(&mut buf) {
                            Ok(0) => 0,
                            Ok(n) => n,
                            Err(_) => break,
                        }
                    };
                    if n == 0 {
                        let _ = tx_r.try_send(WorkerMsg::ChildExited);
                        break;
                    }
                    {
                        let mut in_flight = pty_gate_r.0.lock().unwrap_or_else(|e| e.into_inner());
                        while *in_flight >= MAX_PTY_IN_FLIGHT
                            && !cancelled_r.load(Ordering::Relaxed)
                        {
                            in_flight = pty_gate_r
                                .1
                                .wait(in_flight)
                                .unwrap_or_else(|e| e.into_inner());
                        }
                        if cancelled_r.load(Ordering::Relaxed) {
                            break;
                        }
                        *in_flight += 1;
                    }
                    if tx_r.send(WorkerMsg::PtyData(buf[..n].to_vec())).is_err() {
                        release_pty_slot(&pty_gate_r);
                        break;
                    }
                }
            })?;

        let cancelled_w = cancelled.clone();
        let pty_gate_w = pty_gate.clone();
        let input = InputBudget::default();
        let killer = pty.killer();
        let handle = PtyHandle::Direct {
            input: spawn_input_writer(id, pty.writer_handle(), input.clone())?,
            budget: input.clone(),
            pty,
        };
        let (done_tx, worker_done) = mpsc::channel::<()>();
        let join = thread::Builder::new()
            .name(format!("sess-{id}"))
            .spawn(move || {
                let _done = done_tx;
                worker_loop(
                    handle,
                    rx,
                    screen_w,
                    cols,
                    rows,
                    cancelled_w,
                    pty_gate_w,
                    vt_snapshot,
                    None,
                )
            })?;

        Ok(Self {
            id,
            cwd: cwd_s,
            cols,
            rows,
            agent_meta,
            created_at: created_at.unwrap_or_else(|| Utc::now().to_rfc3339()),
            argv,
            env: env.to_vec(),
            last_checkpoint_gen: 0,
            restart_timestamps: Vec::new(),
            restart_attempt: 0,
            end_noted: None,
            shim_meta: None,
            pid,
            started,
            screen,
            tx,
            cancelled,
            pty_gate,
            input,
            killer: Some(killer),
            worker_done: Mutex::new(worker_done),
            join: Some(join),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_via_shim(
        id: SessionId,
        cwd: &Path,
        program: &str,
        args: &[&str],
        cols: u16,
        rows: u16,
        env: &[(String, String)],
        agent_meta: AgentMeta,
        created_at: Option<String>,
        vt_snapshot: Option<Vec<u8>>,
    ) -> anyhow::Result<Self> {
        let shim_bin = resolve_shim_bin()?;
        let program_path = shim_program_path(program, cwd, env)?;
        let shims = aibterm_core::shims_dir();
        aibterm_core::ensure_private_dir(&shims)?;
        let short_id = short_session_stem(id);
        let sock_path = shims.join(format!("{short_id}.sock"));
        let lock_path = shims.join(format!("{short_id}.lock"));
        let nonce: [u8; 16] = *uuid::Uuid::new_v4().as_bytes();
        let ring_bytes = std::env::var("AIBTERM_SHIM_RING_BYTES")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|n| *n >= 1024)
            .unwrap_or(DEFAULT_RING_BYTES);

        let mut shim_env = vec![
            ("TERM".to_string(), "xterm-256color".to_string()),
            ("COLORTERM".to_string(), "truecolor".to_string()),
            ("TERM_PROGRAM".to_string(), "aibterm".to_string()),
            (
                "TERM_PROGRAM_VERSION".to_string(),
                env!("CARGO_PKG_VERSION").to_string(),
            ),
        ];
        let unset = unset_vars(env);
        shim_env.extend(
            env.iter()
                .filter(|(k, _)| !unset.contains(&k.as_str()))
                .cloned(),
        );
        let mut strip_env = aibterm_pty::scrubbed_inherited_marker_names();
        strip_env.extend(unset.iter().map(|name| (*name).to_string()));

        let cfg = ShimConfig {
            session_id: id.to_string(),
            sock_path: sock_path.clone(),
            lock_path,
            nonce,
            program: program_path,
            args: args.iter().map(|s| (*s).to_string()).collect(),
            cwd: cwd.to_path_buf(),
            env: shim_env,
            strip_env,
            cols,
            rows,
            ring_bytes,
            startup_timeout_ms: aibterm_shim::DEFAULT_STARTUP_TIMEOUT_MS,
            post_exit_grace_ms: aibterm_shim::DEFAULT_POST_EXIT_GRACE_MS,
        };

        let spawned = ShimClient::spawn_detached(&shim_bin, &cfg)
            .map_err(|e| anyhow::anyhow!("spawn shim: {e}"))?;
        let (info, conn) = match ShimClient::attach(&sock_path, nonce, 0) {
            Ok(v) => v,
            Err(e) => {
                // Best-effort cleanup of a newly spawned shim if initial attach fails.
                #[cfg(unix)]
                unsafe {
                    libc::kill(spawned.shim_pid as libc::pid_t, libc::SIGTERM);
                }
                return Err(anyhow::anyhow!("attach shim: {e}"));
            }
        };

        let mut argv = vec![program.to_string()];
        argv.extend(args.iter().map(|s| (*s).to_string()));
        let shim_meta = ShimMeta {
            sock_path,
            shim_pid: spawned.shim_pid,
            nonce,
        };
        Self::from_shim_conn(
            id,
            cwd.display().to_string(),
            argv,
            env.to_vec(),
            agent_meta,
            created_at.unwrap_or_else(|| Utc::now().to_rfc3339()),
            shim_meta,
            info,
            conn,
            vt_snapshot,
        )
    }

    /// Re-adopt a live `aibterm-shim` referenced by a journal `SessionRecord`.
    pub fn adopt_shim(rec: &crate::journal::SessionRecord) -> anyhow::Result<Self> {
        let sock_str = rec
            .shim_sock
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("journal record missing shim_sock"))?;
        let shim_pid = rec
            .shim_pid
            .ok_or_else(|| anyhow::anyhow!("journal record missing shim_pid"))?;
        let nonce_hex = rec
            .shim_nonce
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("journal record missing shim_nonce"))?;
        let nonce = parse_nonce_hex(nonce_hex).map_err(|e| anyhow::anyhow!("shim nonce: {e}"))?;
        let sock_path = PathBuf::from(sock_str);
        let (info, conn) = ShimClient::attach(&sock_path, nonce, 0)
            .map_err(|e| anyhow::anyhow!("attach shim {}: {e}", sock_path.display()))?;
        let shim_meta = ShimMeta {
            sock_path,
            shim_pid,
            nonce,
        };
        Self::from_shim_conn(
            rec.id,
            rec.cwd.clone(),
            rec.argv.clone(),
            rec.env.clone(),
            rec.agent_meta.clone(),
            rec.created_at.clone(),
            shim_meta,
            info,
            conn,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn from_shim_conn(
        id: SessionId,
        cwd_s: String,
        argv: Vec<String>,
        env: Vec<(String, String)>,
        agent_meta: AgentMeta,
        created_at: String,
        shim_meta: ShimMeta,
        info: aibterm_shim::AttachedInfo,
        conn: ShimConn,
        vt_snapshot: Option<Vec<u8>>,
    ) -> anyhow::Result<Self> {
        let (cols, rows) = aibterm_core::clamp_size(info.cols, info.rows);
        let pid = (info.alive && info.pid > 0).then_some(info.pid);
        let started = chrono::DateTime::parse_from_rfc3339(&created_at)
            .map_or_else(|_| std::time::SystemTime::now(), Into::into);
        let mut conn = conn;
        if (cols, rows) != (info.cols, info.rows) {
            let _ = conn.resize(cols, rows);
        }
        let reader_conn = conn
            .try_clone()
            .map_err(|e| anyhow::anyhow!("clone shim socket: {e}"))?;
        let shim_alive = Arc::new(AtomicBool::new(info.alive));
        // A shim can outlive its program: it then reports the exit on attach.
        let ended_exit = (!info.alive).then(|| ExitInfo::from_shim(info.exit_code));
        let shim_exit = Arc::new(Mutex::new(ended_exit));
        let screen = Arc::new(Mutex::new(SharedScreen {
            text: String::new(),
            styled: StyledScreen::default(),
            generation: 0,
            cols,
            rows,
            title: format!("session-{id}"),
            pwd: None,
            alive: info.alive,
            ended: ended_exit.map(|exit| Ended {
                at: Instant::now(),
                exit: Some(exit),
            }),
            last_snapshot: None,
            cursor_col: 0,
            cursor_row: 0,
            cursor_visible: true,
        }));
        let (tx, rx) = mpsc::sync_channel::<WorkerMsg>(WORKER_QUEUE_CAP);
        let screen_w = screen.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let pty_gate = Arc::new((Mutex::new(0usize), Condvar::new()));

        let tx_r = tx.clone();
        let cancelled_r = cancelled.clone();
        let pty_gate_r = pty_gate.clone();
        let alive_r = shim_alive.clone();
        let exit_r = shim_exit.clone();
        thread::Builder::new()
            .name(format!("sess-sr-{id}"))
            .spawn(move || {
                let mut reader = reader_conn;
                loop {
                    match reader.recv_msg() {
                        Ok(ShimMsg::Output { data, .. }) => {
                            if data.is_empty() {
                                continue;
                            }
                            {
                                let mut in_flight =
                                    pty_gate_r.0.lock().unwrap_or_else(|e| e.into_inner());
                                while *in_flight >= MAX_PTY_IN_FLIGHT
                                    && !cancelled_r.load(Ordering::Relaxed)
                                {
                                    in_flight = pty_gate_r
                                        .1
                                        .wait(in_flight)
                                        .unwrap_or_else(|e| e.into_inner());
                                }
                                if cancelled_r.load(Ordering::Relaxed) {
                                    break;
                                }
                                *in_flight += 1;
                            }
                            if tx_r.send(WorkerMsg::PtyData(data)).is_err() {
                                release_pty_slot(&pty_gate_r);
                                break;
                            }
                        }
                        Ok(ShimMsg::Exited { code }) => {
                            *exit_r.lock().unwrap_or_else(|e| e.into_inner()) =
                                Some(ExitInfo::from_shim(code));
                            alive_r.store(false, Ordering::Relaxed);
                            let _ = tx_r.try_send(WorkerMsg::ChildExited);
                            break;
                        }
                        Ok(ShimMsg::Error(e)) => {
                            tracing::warn!(session_id = %id, error = %e, "shim error");
                        }
                        Ok(ShimMsg::Attached { .. }) => {}
                        Err(_) => {
                            if !cancelled_r.load(Ordering::Relaxed) {
                                // The shim is gone and its program's status with it.
                                exit_r
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .get_or_insert(ExitInfo::LOST);
                                alive_r.store(false, Ordering::Relaxed);
                                let _ = tx_r.try_send(WorkerMsg::ChildExited);
                            }
                            break;
                        }
                    }
                }
            })?;

        let gap_notice = (info.dropped_bytes > 0).then(|| {
            format!(
                "\r\n[aibterm: {} bytes of output truncated while daemon was offline]\r\n",
                info.dropped_bytes
            )
            .into_bytes()
        });

        let cancelled_w = cancelled.clone();
        let pty_gate_w = pty_gate.clone();
        let input = InputBudget::default();
        let handle = PtyHandle::Shim {
            conn,
            alive: shim_alive,
            exit: shim_exit,
            budget: input.clone(),
        };
        let (done_tx, worker_done) = mpsc::channel::<()>();
        let join = thread::Builder::new()
            .name(format!("sess-{id}"))
            .spawn(move || {
                let _done = done_tx;
                worker_loop(
                    handle,
                    rx,
                    screen_w,
                    cols,
                    rows,
                    cancelled_w,
                    pty_gate_w,
                    vt_snapshot,
                    gap_notice,
                )
            })?;

        Ok(Self {
            id,
            cwd: cwd_s,
            cols,
            rows,
            agent_meta,
            created_at,
            argv,
            env,
            last_checkpoint_gen: 0,
            restart_timestamps: Vec::new(),
            restart_attempt: 0,
            end_noted: None,
            shim_meta: Some(shim_meta),
            pid,
            started,
            screen,
            tx,
            cancelled,
            pty_gate,
            input,
            killer: None,
            worker_done: Mutex::new(worker_done),
            join: Some(join),
        })
    }

    pub fn is_alive(&self) -> bool {
        self.screen.lock().unwrap_or_else(|e| e.into_inner()).alive
    }

    /// When and how the program ended by itself; `None` while it runs and
    /// after a kill request.
    pub fn ended(&self) -> Option<Ended> {
        self.screen.lock().unwrap_or_else(|e| e.into_inner()).ended
    }

    pub fn screen_generation(&self) -> u64 {
        self.screen
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .generation
    }

    /// `ends_before`: when set, a program that ended at or after this moment
    /// is recorded as still running. The daemon sets it while shutting down,
    /// because whatever stops the daemon often stops its sessions with it,
    /// and those must come back on the next start.
    pub fn to_journal_record(&self, ends_before: Option<Instant>) -> crate::journal::SessionRecord {
        let g = self.screen.lock().unwrap_or_else(|e| e.into_inner());
        let ended = g
            .ended
            .filter(|ended| ends_before.is_none_or(|limit| ended.at < limit))
            .map(|ended| crate::journal::EndedRecord {
                code: ended.exit.and_then(|e| e.code),
                success: ended.exit.map(|e| e.success),
            });
        crate::journal::SessionRecord {
            id: self.id,
            cwd: self.cwd.clone(),
            pwd: g.pwd.clone(),
            argv: self.argv.clone(),
            env: crate::checkpoint::scrub_env(self.env.clone()),
            cols: self.cols,
            rows: self.rows,
            agent_meta: self.agent_meta.clone(),
            created_at: self.created_at.clone(),
            shim_sock: self
                .shim_meta
                .as_ref()
                .map(|m| m.sock_path.display().to_string()),
            shim_pid: self.shim_meta.as_ref().map(|m| m.shim_pid),
            shim_nonce: self.shim_meta.as_ref().map(|m| encode_nonce_hex(&m.nonce)),
            ended,
        }
    }

    pub fn info(&self) -> SessionInfo {
        let g = self.screen.lock().unwrap_or_else(|e| e.into_inner());
        let mut agent_meta = self.agent_meta.clone();
        if !g.alive && agent_meta.status == AgentStatus::Running {
            agent_meta.status = AgentStatus::Exited;
        }
        SessionInfo {
            id: self.id,
            title: g.title.clone(),
            cwd: self.cwd.clone(),
            pwd: g.pwd.clone(),
            cols: g.cols,
            rows: g.rows,
            alive: g.alive,
            harness: agent_meta.harness.clone(),
            created_at: self.created_at.clone(),
            agent_meta,
        }
    }

    fn send_ctrl(&self, msg: WorkerMsg) -> anyhow::Result<()> {
        self.tx.try_send(msg).map_err(|e| match e {
            TrySendError::Full(_) => anyhow::anyhow!("session queue full"),
            TrySendError::Disconnected(_) => anyhow::anyhow!("session worker dead"),
        })
    }

    /// Reserves `len` bytes of input budget and sends `msg`, which carries them.
    fn send_input(&self, len: usize, msg: WorkerMsg) -> anyhow::Result<()> {
        if let Some(refused) = self.input.refusal(len) {
            return Err(refused);
        }
        if !self.input.try_reserve(len) {
            return Err(input_backlog_full());
        }
        self.send_ctrl(msg).inspect_err(|_| self.input.release(len))
    }

    /// Sends `msg` (a mouse or focus report), whose few bytes the worker
    /// encodes, unless input is refused.
    fn send_small_input(&self, msg: WorkerMsg) -> anyhow::Result<()> {
        match self.input.refusal(SMALL_INPUT_BYTES) {
            Some(refused) => Err(refused),
            None => self.send_ctrl(msg),
        }
    }

    pub fn write_bytes(&self, data: &[u8]) -> anyhow::Result<()> {
        self.send_input(data.len(), WorkerMsg::Write(data.to_vec()))
    }

    pub fn send_key(&self, event: TerminalKeyEvent) -> anyhow::Result<()> {
        self.send_input(key_input_bytes(&event), WorkerMsg::Key(event))
    }

    pub fn send_mouse(&self, event: TerminalMouseEvent) -> anyhow::Result<()> {
        self.send_small_input(WorkerMsg::Mouse(event))
    }

    pub fn send_paste(&self, text: String) -> anyhow::Result<()> {
        let reserved = text.len().saturating_add(PASTE_FRAMING_BYTES);
        self.send_input(reserved, WorkerMsg::Paste(text))
    }

    pub fn send_focus(&self, focused: bool) -> anyhow::Result<()> {
        self.send_small_input(WorkerMsg::Focus(focused))
    }

    pub fn resize_px(
        &mut self,
        cols: u16,
        rows: u16,
        cell_width_px: u32,
        cell_height_px: u32,
    ) -> anyhow::Result<()> {
        aibterm_core::validate_size(cols, rows)?;
        self.send_ctrl(WorkerMsg::Resize {
            cols,
            rows,
            cell_width_px,
            cell_height_px,
        })?;
        self.cols = cols;
        self.rows = rows;
        Ok(())
    }

    pub fn scroll(&self, action: ScrollAction) -> anyhow::Result<()> {
        self.send_ctrl(WorkerMsg::Scroll(action))
    }

    pub fn screen_text(&self) -> (String, u16, u16) {
        let g = self.screen.lock().unwrap_or_else(|e| e.into_inner());
        (g.text.clone(), g.cols, g.rows)
    }

    pub fn screen_handle(&self) -> Arc<Mutex<SharedScreen>> {
        self.screen.clone()
    }

    pub fn read_screen_slot(
        id: SessionId,
        screen: &Mutex<SharedScreen>,
        mode: ScreenMode,
        since: Option<u64>,
    ) -> ScreenSlot {
        let g = screen.lock().unwrap_or_else(|e| e.into_inner());
        if since == Some(g.generation) {
            return ScreenSlot::Unchanged {
                id,
                generation: g.generation,
            };
        }
        ScreenSlot::Screen {
            id,
            text: g.text.clone(),
            cols: g.cols,
            rows: g.rows,
            cursor_col: g.cursor_col,
            cursor_row: g.cursor_row,
            cursor_visible: g.cursor_visible,
            styled: (mode == ScreenMode::Styled).then(|| g.styled.clone()),
            generation: g.generation,
        }
    }

    /// Read the screen, short-circuiting when `since` equals the current generation.
    #[allow(dead_code)]
    pub fn screen_slot(&self, mode: ScreenMode, since: Option<u64>) -> ScreenSlot {
        Self::read_screen_slot(self.id, &self.screen, mode, since)
    }

    pub fn request_snapshot(
        &self,
    ) -> anyhow::Result<tokio::sync::oneshot::Receiver<Option<Vec<u8>>>> {
        let (resp_tx, resp_rx) = tokio::sync::oneshot::channel();
        self.send_ctrl(WorkerMsg::Snapshot(resp_tx))?;
        Ok(resp_rx)
    }

    pub fn kill(&mut self) {
        self.begin_kill();
        self.finish_stop(Instant::now() + WORKER_EXIT_TIMEOUT, true);
    }

    /// Asks the shim of a program that has ended to go. It would otherwise keep
    /// the session's lock, and with it the place of a program started again
    /// under the same id. The screen stays readable. Returns the socket to pass
    /// to [`wait_for_shim_end`].
    pub fn end_shim(&self) -> Option<PathBuf> {
        let sock_path = self.shim_meta.as_ref()?.sock_path.clone();
        let _ = self.tx.try_send(WorkerMsg::EndShim);
        Some(sock_path)
    }

    fn begin_kill(&mut self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.pty_gate.1.notify_all();
        let _ = self.tx.try_send(WorkerMsg::Kill);
    }

    fn begin_detach(&mut self) {
        if self.shim_meta.is_none() {
            self.begin_kill();
            return;
        }
        self.cancelled.store(true, Ordering::SeqCst);
        self.pty_gate.1.notify_all();
        let _ = self.tx.try_send(WorkerMsg::Detach);
    }

    /// Waits for the worker thread until `deadline`, leaving it behind on timeout
    /// so that one session cannot hang the daemon.
    fn finish_stop(&mut self, deadline: Instant, kill_if_stuck: bool) {
        if let Some(handle) = self.join.take() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let done = self
                .worker_done
                .get_mut()
                .unwrap_or_else(|e| e.into_inner());
            if matches!(done.recv_timeout(remaining), Err(RecvTimeoutError::Timeout)) {
                tracing::error!(
                    session = %self.id,
                    "session worker did not stop within {WORKER_EXIT_TIMEOUT:?}; leaving it behind"
                );
                if kill_if_stuck {
                    // The worker would have killed the child; do what can be done from here.
                    if let Some(killer) = self.killer.as_mut() {
                        let _ = killer.kill();
                    }
                }
            } else {
                let _ = handle.join();
            }
        }
        if kill_if_stuck {
            if let Ok(mut g) = self.screen.lock() {
                g.alive = false;
            }
        }
    }
}

/// Signals all sessions to stop first, then waits for their workers against a
/// shared deadline so teardown time does not grow linearly with session count.
pub fn stop_sessions(mut sessions: Vec<Session>, kill_on_exit: bool) {
    for s in &mut sessions {
        if kill_on_exit {
            s.begin_kill();
        } else {
            s.begin_detach();
        }
    }
    let deadline = Instant::now() + WORKER_EXIT_TIMEOUT;
    for s in &mut sessions {
        let kill_if_stuck = kill_on_exit || s.shim_meta.is_none();
        s.finish_stop(deadline, kill_if_stuck);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.join.is_some() {
            self.kill();
        }
    }
}

/// The variables a saved session was started without, see `STATE_DIR_VARS`.
fn unset_vars(env: &[(String, String)]) -> Vec<&str> {
    env.iter()
        .filter(|(k, v)| v.is_empty() && aibterm_harness::STATE_DIR_VARS.contains(&k.as_str()))
        .map(|(k, _)| k.as_str())
        .collect()
}

fn short_session_stem(id: SessionId) -> String {
    let hex: String = id
        .to_string()
        .chars()
        .filter(|c| c.is_ascii_hexdigit())
        .take(12)
        .collect();
    if hex.is_empty() {
        "sess".into()
    } else {
        hex
    }
}

fn resolve_shim_bin() -> anyhow::Result<PathBuf> {
    if let Ok(explicit) = std::env::var("AIBTERM_SHIM_BIN") {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Ok(p);
        }
        anyhow::bail!("AIBTERM_SHIM_BIN points to missing file: {}", p.display());
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("aibterm-shim");
            if sibling.is_file() {
                return Ok(sibling);
            }
        }
    }
    which::which("aibterm-shim")
        .map_err(|e| anyhow::anyhow!("aibterm-shim binary not found (build or install it): {e}"))
}

/// Waits until the shim at `sock_path` has let go of its lock, or `limit` passes.
pub fn wait_for_shim_end(sock_path: &Path, limit: Duration) {
    let lock_path = sock_path.with_extension("lock");
    let deadline = Instant::now() + limit;
    loop {
        // A shim that ends removes the lock file last.
        cleanup_stale_shim_files(sock_path);
        if !lock_path.exists() || Instant::now() >= deadline {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// Remove a stale shim socket and lock file ONLY if the `.lock` is unheld.
pub fn cleanup_stale_shim_files(sock_path: &Path) {
    let lock_path = sock_path.with_extension("lock");
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        if lock_path.exists() {
            let Ok(f) = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&lock_path)
            else {
                return;
            };
            let rc = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc != 0 {
                // Held by a live shim; leave untouched.
                return;
            }
            let _ = std::fs::remove_file(sock_path);
            let _ = std::fs::remove_file(&lock_path);
            drop(f);
            return;
        }
    }
    let _ = std::fs::remove_file(sock_path);
    let _ = std::fs::remove_file(&lock_path);
}

fn input_backlog_full() -> anyhow::Error {
    anyhow::anyhow!(
        "session input backlog is full ({INPUT_BACKLOG_MAX_BYTES} bytes): the program is not reading its input"
    )
}

fn release_pty_slot(pty_gate: &(Mutex<usize>, Condvar)) {
    let mut in_flight = pty_gate.0.lock().unwrap_or_else(|e| e.into_inner());
    *in_flight = in_flight.saturating_sub(1);
    pty_gate.1.notify_one();
}

struct CancelOnExit {
    cancelled: Arc<AtomicBool>,
    pty_gate: Arc<(Mutex<usize>, Condvar)>,
}

impl Drop for CancelOnExit {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.pty_gate.1.notify_all();
    }
}

#[allow(clippy::too_many_arguments)]
fn worker_loop(
    mut pty: PtyHandle,
    rx: Receiver<WorkerMsg>,
    screen: Arc<Mutex<SharedScreen>>,
    cols: u16,
    rows: u16,
    cancelled: Arc<AtomicBool>,
    pty_gate: Arc<(Mutex<usize>, Condvar)>,
    vt_snapshot: Option<Vec<u8>>,
    gap_notice: Option<Vec<u8>>,
) {
    let _exit_guard = CancelOnExit {
        cancelled: cancelled.clone(),
        pty_gate: pty_gate.clone(),
    };
    let mut vt = match vt_snapshot.filter(|b| !b.is_empty()) {
        Some(bytes) => match VtEmulator::restore_snapshot(&bytes) {
            Ok(mut restored) => {
                if (restored.cols, restored.rows) != (cols, rows) {
                    let _ = restored.resize(cols, rows);
                }
                refresh_screen(&mut restored, &screen);
                restored
            }
            Err(e) => {
                tracing::warn!("vt snapshot restore failed, starting fresh VT: {e}");
                match VtEmulator::new(cols, rows, 10_000_000) {
                    Ok(v) => v,
                    Err(e2) => {
                        tracing::error!("vt init: {e2}");
                        return;
                    }
                }
            }
        },
        None => match VtEmulator::new(cols, rows, 10_000_000) {
            Ok(v) => v,
            Err(e) => {
                tracing::error!("vt init: {e}");
                return;
            }
        },
    };
    if let Some(notice) = gap_notice {
        vt.feed(&notice);
        refresh_screen(&mut vt, &screen);
    }

    loop {
        if cancelled.load(Ordering::Relaxed) {
            let mut detach = false;
            while let Ok(pending) = rx.try_recv() {
                if matches!(pending, WorkerMsg::Detach) {
                    detach = true;
                }
            }
            if detach {
                pty.detach();
                return;
            }
            pty.kill();
            if let Ok(mut g) = screen.lock() {
                g.alive = false;
            }
            return;
        }
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(msg) => {
                match handle_msg(msg, &mut pty, &mut vt, &rx, &screen, &cancelled, &pty_gate) {
                    WorkerFlow::Continue => {}
                    WorkerFlow::Kill => return,
                    WorkerFlow::Detach => {
                        pty.detach();
                        return;
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                let status_known = screen
                    .lock()
                    .map(|g| g.ended.is_some_and(|ended| ended.exit.is_some()))
                    .unwrap_or(true);
                if !status_known && !pty.alive() {
                    note_ended(&screen, &mut pty);
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                pty.detach();
                return;
            }
        }
    }
}

enum WorkerFlow {
    Continue,
    Kill,
    Detach,
}

fn handle_msg(
    msg: WorkerMsg,
    pty: &mut PtyHandle,
    vt: &mut VtEmulator,
    rx: &Receiver<WorkerMsg>,
    screen: &Arc<Mutex<SharedScreen>>,
    cancelled: &AtomicBool,
    pty_gate: &(Mutex<usize>, Condvar),
) -> WorkerFlow {
    match msg {
        WorkerMsg::PtyData(data) => {
            release_pty_slot(pty_gate);
            vt.feed(&data);
            let mut deferred = None;
            for _ in 0..64 {
                if cancelled.load(Ordering::Relaxed) {
                    // Leave final kill/detach decision to worker_loop so Detach is honored.
                    return WorkerFlow::Continue;
                }
                match rx.try_recv() {
                    Ok(WorkerMsg::PtyData(more)) => {
                        release_pty_slot(pty_gate);
                        vt.feed(&more);
                    }
                    Ok(other) => {
                        deferred = Some(other);
                        break;
                    }
                    Err(_) => break,
                }
            }
            let reply = vt.take_pty_write();
            if !reply.is_empty() {
                pty.write_all(&reply);
            }
            refresh_screen(vt, screen);
            if let Some(next_msg) = deferred {
                return handle_msg(next_msg, pty, vt, rx, screen, cancelled, pty_gate);
            }
            WorkerFlow::Continue
        }
        WorkerMsg::Write(data) => {
            if !vt.is_viewport_active() {
                vt.scroll_viewport(ScrollAction::Bottom);
                refresh_screen(vt, screen);
            }
            pty.write_reserved(data);
            WorkerFlow::Continue
        }
        WorkerMsg::Key(ev) => {
            if ev.action != KeyAction::Release && !vt.is_viewport_active() {
                vt.scroll_viewport(ScrollAction::Bottom);
                refresh_screen(vt, screen);
            }
            let reserved = key_input_bytes(&ev);
            let bytes = vt.encode_key(&ev).unwrap_or_default();
            pty.write_with_reservation(bytes, reserved);
            WorkerFlow::Continue
        }
        WorkerMsg::Mouse(ev) => {
            if let Ok(bytes) = vt.encode_mouse(&ev) {
                if !bytes.is_empty() {
                    pty.write_all(&bytes);
                }
            }
            WorkerFlow::Continue
        }
        WorkerMsg::Paste(text) => {
            if !vt.is_viewport_active() {
                vt.scroll_viewport(ScrollAction::Bottom);
                refresh_screen(vt, screen);
            }
            let reserved = text.len().saturating_add(PASTE_FRAMING_BYTES);
            let bytes = vt.encode_paste(&text);
            pty.write_with_reservation(bytes, reserved);
            WorkerFlow::Continue
        }
        WorkerMsg::Focus(focused) => {
            let bytes = vt.encode_focus(focused);
            if !bytes.is_empty() {
                pty.write_all(&bytes);
            }
            WorkerFlow::Continue
        }
        WorkerMsg::Resize {
            cols,
            rows,
            cell_width_px,
            cell_height_px,
        } => {
            let pw = (u32::from(cols) * cell_width_px).min(u32::from(u16::MAX)) as u16;
            let ph = (u32::from(rows) * cell_height_px).min(u32::from(u16::MAX)) as u16;
            pty.resize_px(cols, rows, pw, ph);
            let _ = vt.resize_px(cols, rows, cell_width_px, cell_height_px);
            let reply = vt.take_pty_write();
            if !reply.is_empty() {
                pty.write_all(&reply);
            }
            refresh_screen(vt, screen);
            WorkerFlow::Continue
        }
        WorkerMsg::Scroll(action) => {
            vt.scroll_viewport(action);
            refresh_screen(vt, screen);
            WorkerFlow::Continue
        }
        WorkerMsg::Snapshot(resp) => {
            let snap = vt.snapshot().ok();
            if let Ok(mut g) = screen.lock() {
                g.last_snapshot = snap.clone();
            }
            let _ = resp.send(snap);
            WorkerFlow::Continue
        }
        WorkerMsg::ChildExited => {
            // The terminal closes a moment before the program can be reaped.
            let deadline = Instant::now() + EXIT_STATUS_WAIT;
            while pty.alive() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            note_ended(screen, pty);
            WorkerFlow::Continue
        }
        WorkerMsg::EndShim => {
            if matches!(pty, PtyHandle::Shim { .. }) {
                pty.kill();
            }
            WorkerFlow::Continue
        }
        WorkerMsg::Kill => {
            pty.kill();
            if let Ok(mut g) = screen.lock() {
                g.alive = false;
            }
            WorkerFlow::Kill
        }
        WorkerMsg::Detach => WorkerFlow::Detach,
    }
}

fn refresh_screen(vt: &mut VtEmulator, screen: &Arc<Mutex<SharedScreen>>) {
    let styled = vt.styled_screen().ok();
    let text = styled
        .as_ref()
        .map(StyledScreen::plain_text)
        .or_else(|| vt.screen_text().ok());
    let title = vt.current_title();
    let pwd = vt.pwd();
    let cursor = vt.cursor().ok();
    if let Ok(mut g) = screen.lock() {
        if let Some(text) = text {
            g.text = text;
        }
        if let Some(s) = styled {
            g.styled = s;
        }
        g.cols = vt.cols;
        g.rows = vt.rows;
        if let Some(t) = title {
            g.title = t;
        }
        if pwd.is_some() {
            g.pwd = pwd;
        }
        if let Some((cx, cy, vis)) = cursor {
            g.cursor_col = cx;
            g.cursor_row = cy;
            g.cursor_visible = vis;
        }
        g.generation = g.generation.wrapping_add(1);
    }
}
