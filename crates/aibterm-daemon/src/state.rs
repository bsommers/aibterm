use crate::checkpoint::{base64_decode, CheckpointOrigin, CheckpointStore, StoreFull, TooLarge};
use crate::journal::{
    JournalLoad, JournalStore, SessionJournal, SessionRecord, JOURNAL_SCHEMA_VERSION,
};
use crate::mailbox::{MailDiskOp, Mailbox};
use crate::server::AuthScope;
use crate::server::Conns;
use crate::session::{
    cleanup_stale_shim_files, wait_for_shim_end, PtyBackendKind, Session, SpawnSpec,
};
use aibterm_core::*;
use aibterm_harness::{Pane, Recovery, RecoveryMode, Registry};
use chrono::Utc;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, Notify};

pub struct DaemonState {
    pub sessions: HashMap<SessionId, Session>,
    /// See `reserve_sessions`.
    pub max_sessions: usize,
    pending_sessions: Arc<AtomicUsize>,
    /// Sessions already warned about: their checkpoints are over the size limit.
    oversized: HashSet<SessionId>,
    pub layout: LayoutSpec,
    pub mailbox: Mailbox,
    pub mailbox_notify: Arc<Notify>,
    /// Serializes mailbox disk operations across concurrent handlers.
    /// Lock order: always acquire `mailbox_io_lock` before `state.lock()`.
    pub mailbox_io_lock: Arc<Mutex<()>>,
    pub checkpoints: CheckpointStore,
    pub journal: JournalStore,
    pub journal_seq: u64,
    pub journal_write_lock: Arc<Mutex<u64>>,
    pub last_journal_error: Option<String>,
    // A successful write does not mean startup recovery succeeded.
    journal_startup_error: Option<String>,
    journal_writes_blocked: bool,
    unrestored_sessions: Vec<SessionRecord>,
    /// Source of `Session::restart_attempt` values.
    restart_attempts: u64,
    /// Set when shutdown begins: programs that end from then on (or just
    /// before) are journalled as still running, see `begin_shutdown`.
    ends_before: Option<Instant>,
    pub restored_sessions: usize,
    pub harnesses: Registry,
    /// Held while a checkpoint is restored, so that two restores cannot both find
    /// its conversation free.
    restore_lock: Arc<Mutex<()>>,
    pub started: Instant,
    pub socket_display: String,
    pub tcp_listen: Option<String>,
    pub auth_token: Option<String>,
    pub scoped_tokens: Vec<(AuthScope, String)>,
    pub autocheckpoint_keep: usize,
    pub pty_backend: PtyBackendKind,
    pub conns: Conns,
    pub log_file: Option<String>,
    /// Names only of inherited session-marker env vars scrubbed from child PTYs.
    pub scrubbed_env_markers: Vec<String>,
    /// Signalled by `DaemonShutdown`; `main` exits gracefully when notified.
    pub shutdown: Arc<Notify>,
    /// True only on explicit `DaemonShutdown` (`aibterm daemon stop`).
    /// On `SIGTERM`/`SIGINT`, stays false so shim-backed PTYs stay alive.
    pub kill_on_exit: Arc<AtomicBool>,
}

impl DaemonState {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        socket_display: String,
        tcp_listen: Option<String>,
        auth_token: Option<String>,
        scoped_tokens: Vec<(AuthScope, String)>,
        autocheckpoint_keep: usize,
        pty_backend: PtyBackendKind,
        conns: Conns,
        log_file: Option<String>,
    ) -> anyhow::Result<Self> {
        ensure_data_dirs()?;
        let mut checkpoints = CheckpointStore::new()?;
        if let Err(e) = checkpoints.recover_staged() {
            tracing::warn!("could not recover an interrupted checkpoint: {e}");
        }
        checkpoints.automatic_keep = autocheckpoint_keep;
        Ok(Self {
            sessions: HashMap::new(),
            max_sessions: MAX_SESSIONS,
            pending_sessions: Arc::default(),
            oversized: HashSet::new(),
            layout: LayoutSpec::default(),
            mailbox: Mailbox::new()?,
            mailbox_notify: Arc::new(Notify::new()),
            mailbox_io_lock: Arc::new(Mutex::new(())),
            checkpoints,
            journal: JournalStore::new(),
            journal_seq: 0,
            journal_write_lock: Arc::new(Mutex::new(0)),
            last_journal_error: None,
            journal_startup_error: None,
            journal_writes_blocked: false,
            unrestored_sessions: Vec::new(),
            restart_attempts: 0,
            ends_before: None,
            restored_sessions: 0,
            harnesses: Registry::new(),
            restore_lock: Arc::new(Mutex::new(())),
            started: Instant::now(),
            socket_display,
            tcp_listen,
            auth_token,
            scoped_tokens,
            autocheckpoint_keep,
            pty_backend,
            conns,
            log_file,
            scrubbed_env_markers: aibterm_pty::scrubbed_inherited_marker_names(),
            shutdown: Arc::new(Notify::new()),
            kill_on_exit: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Takes `n` places for programs about to be started, or refuses. Checking
    /// and taking happen under the state lock, so concurrent requests cannot
    /// pass the limit together. Drop the slots once the sessions are inserted
    /// (under the same lock) or the start has failed.
    fn reserve_sessions(&self, n: usize) -> AibResult<Slots> {
        // An ended session stays in memory until it is killed, so it counts.
        let held = self.sessions.len();
        let starting = self.pending_sessions.load(Ordering::SeqCst);
        let used = held + starting;
        if used.saturating_add(n) > self.max_sessions {
            let ended = self.sessions.values().filter(|s| !s.is_alive()).count();
            return Err(AibError::msg(format!(
                "session limit reached: at most {} sessions ({held} held, {ended} of them ended, \
                 {starting} starting, {n} more requested); free a place with \
                 `aibterm session kill <id>`, or set AIBTERM_MAX_SESSIONS and restart the daemon",
                self.max_sessions
            )));
        }
        Ok(self.hold_sessions(n))
    }

    /// As `reserve_sessions` without the check, for a program that replaces one.
    fn hold_sessions(&self, n: usize) -> Slots {
        self.pending_sessions.fetch_add(n, Ordering::SeqCst);
        Slots {
            pending: self.pending_sessions.clone(),
            n,
        }
    }

    /// Marks the start of shutdown; call it before the last journal write.
    /// Whatever stops the daemon often stops its sessions at the same moment
    /// (a service manager signals the whole group), so a program that ends
    /// from `SHUTDOWN_END_GRACE` before this call onwards is journalled as
    /// running and comes back on the next start.
    pub fn begin_shutdown(&mut self) {
        let now = Instant::now();
        self.ends_before
            .get_or_insert(now.checked_sub(SHUTDOWN_END_GRACE).unwrap_or(now));
    }

    /// Hands over every session for the exit and ends journal writes; call it
    /// after the last journal write. Tasks that are still running must not
    /// replace the journal with one that lists no sessions.
    pub fn take_sessions_for_exit(&mut self) -> Vec<Session> {
        self.journal_writes_blocked = true;
        self.sessions.drain().map(|(_, s)| s).collect()
    }

    pub fn check_auth(&self, auth: &Option<String>) -> Result<AuthScope, AibError> {
        if self.auth_token.is_none() && self.scoped_tokens.is_empty() {
            return Ok(AuthScope::Admin);
        }
        let provided = auth.as_deref().unwrap_or("");
        if let Some(expected) = &self.auth_token {
            if !provided.is_empty() && ct_eq(provided.as_bytes(), expected.as_bytes()) {
                return Ok(AuthScope::Admin);
            }
        }
        for (scope, expected) in &self.scoped_tokens {
            if !provided.is_empty() && ct_eq(provided.as_bytes(), expected.as_bytes()) {
                return Ok(*scope);
            }
        }
        Err(AibError::AuthFailed)
    }
}

/// Places held under the session limit for programs that are being started.
struct Slots {
    pending: Arc<AtomicUsize>,
    n: usize,
}

impl Slots {
    /// Splits off one place.
    fn one(&mut self) -> Slots {
        debug_assert!(self.n > 0);
        self.n -= 1;
        Slots {
            pending: self.pending.clone(),
            n: 1,
        }
    }
}

impl Drop for Slots {
    fn drop(&mut self) {
        self.pending.fetch_sub(self.n, Ordering::SeqCst);
    }
}

pub enum AutoCheckpoint {
    Saved,
    NoSession,
    /// Skipped: the store holds its limit of checkpoints.
    StoreFull,
    /// Skipped: the record is over the size limit (already logged).
    TooLarge,
}

/// Snapshot a single session into `CheckpointStore` off-lock.
pub async fn autocheckpoint_one(
    state: &Arc<Mutex<DaemonState>>,
    session_id: SessionId,
    label: &str,
    timeout: Duration,
) -> Result<AutoCheckpoint, AibError> {
    let (snap_rx, text, cols, rows, cwd, argv, env, agent_meta, checkpoints, current_gen) = {
        let st = state.lock().await;
        let Some(s) = st.sessions.get(&session_id) else {
            return Ok(AutoCheckpoint::NoSession);
        };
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
            s.agent_meta.clone(),
            st.checkpoints.clone(),
            s.screen_generation(),
        )
    };
    let snap = tokio::time::timeout(timeout, snap_rx)
        .await
        .map_err(|_| AibError::msg("snapshot timeout"))?
        .map_err(|_| AibError::msg("session worker dead"))?
        .ok_or_else(|| AibError::msg("snapshot failed"))?;
    let label_s = label.to_string();
    let (outcome, oversize) = run_blocking(move || {
        match checkpoints.create(
            CheckpointOrigin::Automatic,
            session_id,
            label_s,
            agent_meta,
            cwd,
            argv,
            env,
            cols,
            rows,
            text,
            snap,
        ) {
            Ok(_) => Ok((AutoCheckpoint::Saved, None)),
            Err(e) if e.is::<StoreFull>() => Ok((AutoCheckpoint::StoreFull, None)),
            Err(e) if e.is::<TooLarge>() => Ok((AutoCheckpoint::TooLarge, Some(e.to_string()))),
            Err(e) => Err(AibError::msg(e.to_string())),
        }
    })
    .await?;
    let mut st = state.lock().await;
    // It happens on every pass while the screen keeps changing: say it once.
    if let Some(error) = oversize {
        if st.oversized.insert(session_id) {
            tracing::warn!(
                session_id = %session_id,
                %error,
                "no automatic checkpoints for this session while its record is too large"
            );
        }
    }
    if matches!(outcome, AutoCheckpoint::Saved) {
        if let Some(s) = st.sessions.get_mut(&session_id) {
            s.last_checkpoint_gen = current_gen;
        }
    }
    Ok(outcome)
}

/// Checkpoint every session whose screen generation changed since its last
/// checkpoint, then run retention: the per-session count and the age limit.
/// Without `retain_when_idle` a pass that saved nothing leaves retention out.
pub async fn autocheckpoint_changed_sessions(
    state: &Arc<Mutex<DaemonState>>,
    label: &str,
    timeout_per_session: Duration,
    retain_when_idle: bool,
) -> usize {
    let (dirty_ids, checkpoints, keep) = {
        let st = state.lock().await;
        let ids: Vec<SessionId> = st
            .sessions
            .iter()
            .filter(|(_, s)| s.screen_generation() > s.last_checkpoint_gen)
            .map(|(id, _)| *id)
            .collect();
        (ids, st.checkpoints.clone(), st.autocheckpoint_keep)
    };
    let mut count = 0usize;
    let mut skipped = 0usize;
    for id in dirty_ids {
        match autocheckpoint_one(state, id, label, timeout_per_session).await {
            Ok(AutoCheckpoint::Saved) => count += 1,
            Ok(AutoCheckpoint::NoSession | AutoCheckpoint::TooLarge) => {}
            Ok(AutoCheckpoint::StoreFull) => skipped += 1,
            Err(e) => {
                tracing::warn!(session_id = %id, label, error = %e, "autocheckpoint failed");
            }
        }
    }
    // Also when idle, so that checkpoints expire. Not at shutdown, where reading
    // the store would only delay the exit.
    if count > 0 || retain_when_idle {
        let retention = run_blocking(move || {
            checkpoints
                .gc_automatic(keep)
                .map_err(|e| AibError::msg(e.to_string()))
        })
        .await;
        if let Err(e) = retention {
            tracing::warn!(error = %e, "checkpoint retention failed");
        }
    }
    if skipped > 0 {
        tracing::warn!(
            skipped,
            limit = MAX_CHECKPOINTS,
            "checkpoint store is full, automatic checkpoints skipped; see `aibterm checkpoint gc`"
        );
    }
    count
}

/// The directory named by a client request. Nothing may be spawned when it is
/// refused: a relative path would be resolved against the daemon's directory.
fn requested_cwd(cwd: &Path) -> AibResult<PathBuf> {
    let refuse = |why: String| {
        Err(AibError::msg(format!(
            "working directory `{}` {why}",
            cwd.display()
        )))
    };
    if !cwd.is_absolute() {
        return refuse("must be an absolute path".into());
    }
    match std::fs::metadata(cwd) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return refuse("is not a directory".into()),
        Err(e) => return refuse(format!("cannot be used: {e}")),
    }
    // A directory that cannot be entered would only fail when the program
    // starts, after earlier agents of the same launch are already running.
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c_path) = std::ffi::CString::new(cwd.as_os_str().as_bytes()) else {
            return refuse("contains a NUL byte".into());
        };
        // SAFETY: `c_path` is a valid NUL-terminated string for the call.
        if unsafe { libc::access(c_path.as_ptr(), libc::X_OK) } != 0 {
            return refuse(format!(
                "cannot be entered: {}",
                std::io::Error::last_os_error()
            ));
        }
    }
    Ok(cwd.to_path_buf())
}

/// As [`requested_cwd`], for requests where the directory is optional: a client
/// that names none gets the user's home directory, never the daemon's own.
fn requested_cwd_or_home(cwd: Option<PathBuf>) -> AibResult<PathBuf> {
    // An empty path also means that the client named none.
    let cwd = cwd.filter(|dir| !dir.as_os_str().is_empty()).or_else(|| {
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
    });
    requested_cwd(&cwd.ok_or_else(|| AibError::msg("no working directory was given"))?)
}

/// The saved directory of a session being started again. A session must not be
/// lost because its directory was removed, so it then starts in the data dir.
fn respawn_dir(saved: &str) -> PathBuf {
    let saved = Path::new(saved);
    if saved.is_dir() {
        return saved.to_path_buf();
    }
    tracing::warn!(
        cwd = %saved.display(),
        "saved session directory missing; falling back to data_dir"
    );
    data_dir()
}

/// How often running agents are asked which conversation they have open.
pub const CONVERSATION_POLL: Duration = Duration::from_secs(5);

/// Keep the `resume_id` of every running agent at the conversation it has open.
/// It has to be known before the program ends: most agents say it only while
/// they run.
pub async fn track_conversations(state: &Arc<Mutex<DaemonState>>) {
    let panes: Vec<(SessionId, Option<String>, Pane)> = {
        let st = state.lock().await;
        st.sessions
            .iter()
            .filter(|(_, s)| s.is_alive())
            .filter_map(|(id, s)| {
                let kind = s.agent_meta.harness.clone()?;
                let pane = Registry::has_conversations(&kind).then(|| Pane {
                    kind,
                    args: s.argv.iter().skip(1).cloned().collect(),
                    env: s.env.clone(),
                    pid: s.pid,
                    started: s.started,
                })?;
                Some((*id, s.agent_meta.resume_id.clone(), pane))
            })
            .collect()
    };
    if panes.is_empty() {
        return;
    }
    let found = run_blocking(move || {
        Ok(panes
            .into_iter()
            .filter_map(|(id, before, pane)| {
                let now = aibterm_harness::discover(&pane);
                (now.is_some() && now != before).then_some((id, pane.pid, before, now))
            })
            .collect::<Vec<_>>())
    })
    .await
    .unwrap_or_default();
    let mut changed = false;
    {
        let mut st = state.lock().await;
        for (id, pid, before, conversation) in found {
            if let Some(s) = st.sessions.get_mut(&id) {
                // Not if the program or the id was replaced in the meantime.
                if s.pid == pid && s.agent_meta.resume_id == before {
                    s.agent_meta.resume_id = conversation;
                    changed = true;
                }
            }
        }
    }
    if changed {
        persist_journal(state).await;
    }
}

/// The session, other than `except`, that has this conversation open or may open it
/// again by itself.
fn conversation_holder(
    sessions: &HashMap<SessionId, Session>,
    conversation: Option<&str>,
    except: Option<SessionId>,
) -> Option<SessionId> {
    let conversation = conversation?;
    sessions
        .iter()
        .find(|(id, s)| {
            Some(**id) != except
                && s.agent_meta.resume_id.as_deref() == Some(conversation)
                && (s.is_alive()
                    || (s.agent_meta.status != AgentStatus::Exited
                        && s.agent_meta.restart_policy != AgentRestartPolicy::Never))
        })
        .map(|(id, _)| *id)
}

/// The command that starts a saved session's program again in its conversation.
/// Runs the program's `--help`, so not under the state lock.
fn restart_command(
    id: SessionId,
    agent_meta: &mut AgentMeta,
    argv: Vec<String>,
    env: &[(String, String)],
    cwd: &str,
    mode: RecoveryMode,
) -> Result<Vec<String>, AibError> {
    if argv.is_empty() {
        return Ok(argv);
    }
    let Recovery { plan, resume_id } = Registry::new()
        .directory_gone(!Path::new(cwd).is_dir())
        .recover(
            agent_meta.harness.as_ref(),
            &argv,
            env,
            agent_meta.resume_id.as_deref(),
            mode,
        )
        .map_err(AibError::msg)?;
    if let Some(warning) = &plan.warning {
        tracing::warn!(session_id = %id, strategy = %plan.strategy, "{warning}");
    }
    agent_meta.resume_id = resume_id;
    Ok(std::iter::once(plan.program).chain(plan.args).collect())
}

fn conversation_open(other: SessionId) -> AibError {
    AibError::msg(format!(
        "session {other} has this conversation open; end that session first"
    ))
}

/// See `DaemonState::begin_shutdown`.
const SHUTDOWN_END_GRACE: Duration = Duration::from_secs(1);

/// How long a restart waits for the shim of the ended program to go.
const SHIM_END_WAIT: Duration = Duration::from_secs(5);

struct RestartJob {
    id: SessionId,
    /// `Session::restart_attempt` of the session this job was made for.
    attempt: u64,
    cwd: String,
    argv: Vec<String>,
    cols: u16,
    rows: u16,
    env: Vec<(String, String)>,
    agent_meta: AgentMeta,
    created_at: String,
    timestamps: Vec<Instant>,
    ended_shim: Option<PathBuf>,
}

/// Supervise sessions whose program ended by itself. `never` marks them
/// `Exited`; `always` restarts them; `on_failure` restarts them only after a
/// known failure (a non-zero exit code or a signal) and otherwise marks them
/// `Exited`. A restart keeps the `SessionId` and happens at most
/// `max_restarts` times within `window_secs` before the session is set to
/// `AgentStatus::CrashLoop`.
pub async fn supervise_agents(
    state: &Arc<Mutex<DaemonState>>,
    max_restarts: usize,
    window_secs: u64,
) {
    let window = Duration::from_secs(window_secs.max(1));
    let now = Instant::now();
    // The journal records which programs have ended and how.
    let mut journal_stale = false;
    let (to_restart, backend): (Vec<RestartJob>, _) = {
        let mut guard = state.lock().await;
        // A program that ends during shutdown was stopped with the daemon. It
        // is neither restarted now nor marked as finished.
        if guard.ends_before.is_some() {
            return;
        }
        let DaemonState {
            sessions,
            restart_attempts,
            pty_backend,
            ..
        } = &mut *guard;
        let mut jobs = Vec::new();
        let mut open: HashSet<String> = sessions
            .values()
            .filter(|s| s.is_alive())
            .filter_map(|s| s.agent_meta.resume_id.clone())
            .collect();
        for (id, s) in sessions.iter_mut() {
            if s.is_alive() {
                continue;
            }
            let exit = s.ended().and_then(|ended| ended.exit);
            if s.end_noted != Some(exit) {
                s.end_noted = Some(exit);
                journal_stale = true;
            }
            if matches!(
                s.agent_meta.status,
                AgentStatus::CrashLoop | AgentStatus::Paused
            ) {
                continue;
            }
            let restart = match s.agent_meta.restart_policy {
                AgentRestartPolicy::Never => false,
                AgentRestartPolicy::Always => true,
                AgentRestartPolicy::OnFailure => match exit {
                    Some(exit) => !exit.success,
                    // The exit status is not known yet: decide on a later pass.
                    None => continue,
                },
            };
            // A checkpoint of an ended session can have been restored meanwhile.
            let taken = s
                .agent_meta
                .resume_id
                .as_ref()
                .is_some_and(|conversation| open.contains(conversation));
            if restart && taken && s.agent_meta.status != AgentStatus::Exited {
                tracing::warn!(session_id = %id, "not restarted: another session has its conversation open");
            }
            if !restart || taken {
                if s.agent_meta.status != AgentStatus::Exited {
                    s.agent_meta.status = AgentStatus::Exited;
                    journal_stale = true;
                }
                continue;
            }
            s.restart_timestamps
                .retain(|t| now.duration_since(*t) <= window);
            if s.restart_timestamps.len() >= max_restarts {
                tracing::warn!(
                    session_id = %id,
                    restarts = s.restart_timestamps.len(),
                    window_secs,
                    "agent tripped crash-loop breaker"
                );
                s.agent_meta.status = AgentStatus::CrashLoop;
                journal_stale = true;
                continue;
            }
            s.restart_timestamps.push(now);
            open.extend(s.agent_meta.resume_id.clone());
            s.agent_meta.restart_count = s.agent_meta.restart_count.saturating_add(1);
            s.agent_meta.status = AgentStatus::Running;
            *restart_attempts = restart_attempts.wrapping_add(1).max(1);
            s.restart_attempt = *restart_attempts;
            jobs.push(RestartJob {
                id: *id,
                attempt: s.restart_attempt,
                cwd: s.cwd.clone(),
                argv: s.argv.clone(),
                cols: s.cols,
                rows: s.rows,
                env: s.env.clone(),
                agent_meta: s.agent_meta.clone(),
                created_at: s.created_at.clone(),
                timestamps: s.restart_timestamps.clone(),
                ended_shim: s.end_shim(),
            });
        }
        (jobs, *pty_backend)
    };

    if to_restart.is_empty() {
        if journal_stale {
            persist_journal(state).await;
        }
        return;
    }

    for job in to_restart {
        let id = job.id;
        let attempt = job.attempt;
        let timestamps = job.timestamps;
        let conversation = job.agent_meta.resume_id.clone();
        let res = run_blocking(move || {
            if let Some(sock_path) = &job.ended_shim {
                wait_for_shim_end(sock_path, SHIM_END_WAIT);
            }
            let mut agent_meta = job.agent_meta;
            let argv = restart_command(
                job.id,
                &mut agent_meta,
                job.argv,
                &job.env,
                &job.cwd,
                RecoveryMode::Restart,
            )?;
            let program = argv.first().cloned().unwrap_or_else(|| "/bin/sh".into());
            let args: Vec<&str> = argv.iter().skip(1).map(|a| a.as_str()).collect();
            Session::spawn_spec(SpawnSpec {
                id: job.id,
                cwd: &respawn_dir(&job.cwd),
                program: &program,
                args: &args,
                cols: job.cols,
                rows: job.rows,
                env: &job.env,
                agent_meta,
                created_at: Some(job.created_at),
                vt_snapshot: None,
                backend,
            })
            .map_err(|e| AibError::msg(e.to_string()))
        })
        .await;

        // The lock was released while the program started. The session may
        // have been killed, restarted by request or replaced since then: the
        // new program takes its place only if this restart is still the
        // session's current one.
        match res {
            Ok(mut new_sess) => {
                new_sess.restart_timestamps = timestamps;
                let stale = {
                    let mut st = state.lock().await;
                    match st.sessions.get_mut(&id) {
                        Some(current)
                            if current.restart_attempt == attempt
                                && current.agent_meta.restart_policy
                                    == AgentRestartPolicy::Never =>
                        {
                            // The policy was changed while the program started.
                            current.agent_meta.status = AgentStatus::Exited;
                            new_sess
                        }
                        Some(current) if current.restart_attempt == attempt => {
                            // Keep the metadata and the size that changed
                            // during the restart. The new program is running,
                            // whatever was asked of the one that had ended.
                            let resumed = new_sess.agent_meta.resume_id.take();
                            new_sess.agent_meta = current.agent_meta.clone();
                            if current.agent_meta.resume_id == conversation {
                                new_sess.agent_meta.resume_id = resumed;
                            }
                            new_sess.agent_meta.status = AgentStatus::Running;
                            if (current.cols, current.rows) != (new_sess.cols, new_sess.rows) {
                                let _ = new_sess.resize_px(current.cols, current.rows, 0, 0);
                            }
                            std::mem::replace(current, new_sess)
                        }
                        _ => new_sess,
                    }
                };
                // The ended session, or the new program nobody wants any more.
                let _ = tokio::task::spawn_blocking(move || drop(stale)).await;
            }
            Err(e) => {
                tracing::warn!(session_id = %id, error = %e, "supervisor respawn failed");
                if let Some(s) = state.lock().await.sessions.get_mut(&id) {
                    if s.restart_attempt == attempt {
                        s.agent_meta.status = AgentStatus::CrashLoop;
                    }
                }
            }
        }
    }
    persist_journal(state).await;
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

/// A message handed out without a lease. Its file stays on disk until
/// [`settle_delivery`] learns whether the reply reached the peer.
pub struct Unconfirmed {
    original: MailEnvelope,
    delete: MailDiskOp,
}

/// Apply mailbox disk ops off the state lock. The caller holds
/// `mailbox_io_lock`.
async fn apply_mail_ops(
    state: &Arc<Mutex<DaemonState>>,
    ops: Vec<MailDiskOp>,
) -> Result<(), AibError> {
    if ops.is_empty() {
        return Ok(());
    }
    let (mail_dir, dl_dir) = {
        let st = state.lock().await;
        (
            st.mailbox.dir().to_path_buf(),
            st.mailbox.dead_letter_dir().to_path_buf(),
        )
    };
    let res = run_blocking(move || Mailbox::apply_disk_ops_in(&mail_dir, &dl_dir, ops)).await;
    if res.is_err() {
        state.lock().await.mailbox.record_persistence_failure();
    }
    res
}

/// Move expired mail out of the queues before acting on them. The caller holds
/// `mailbox_io_lock`.
async fn reclaim_mail(state: &Arc<Mutex<DaemonState>>) -> Result<(), AibError> {
    let ops = state.lock().await.mailbox.reclaim_expired();
    apply_mail_ops(state, ops).await
}

/// Receive for `agent`, waiting up to `wait_ms`. When `gone` resolves the wait
/// ends and nothing is taken. `gone` is only raced against the wait, never
/// against disk work, so disk operations cannot be abandoned half way.
pub async fn mailbox_recv(
    state: &Arc<Mutex<DaemonState>>,
    agent: AgentAddr,
    wait_ms: Option<u64>,
    lease_ms: Option<u64>,
    gone: impl std::future::Future<Output = ()>,
) -> (CommandResult, Option<Unconfirmed>) {
    match mailbox_recv_inner(state, agent, wait_ms, lease_ms, gone).await {
        Ok(r) => r,
        Err(e) => (
            CommandResult::Error {
                message: e.to_string(),
            },
            None,
        ),
    }
}

async fn mailbox_recv_inner(
    state: &Arc<Mutex<DaemonState>>,
    agent: AgentAddr,
    wait_ms: Option<u64>,
    lease_ms: Option<u64>,
    gone: impl std::future::Future<Output = ()>,
) -> Result<(CommandResult, Option<Unconfirmed>), AibError> {
    tokio::pin!(gone);
    let (notify, mail_io) = {
        let st = state.lock().await;
        (st.mailbox_notify.clone(), st.mailbox_io_lock.clone())
    };
    let max_wait = wait_ms.unwrap_or(0).min(30_000);
    let deadline = tokio::time::Instant::now() + Duration::from_millis(max_wait);
    loop {
        let notified = notify.notified();
        tokio::pin!(notified);
        // Register interest before checking the queue so a send right after
        // unlocking cannot be missed.
        notified.as_mut().enable();
        let next_expiry = {
            let _io_guard = mail_io.lock().await;
            let (owed, mail_dir, dl_dir) = {
                let st = state.lock().await;
                (
                    st.mailbox.owed_deletes(&agent),
                    st.mailbox.dir().to_path_buf(),
                    st.mailbox.dead_letter_dir().to_path_buf(),
                )
            };
            if !owed.is_empty() {
                let (mail_dir, dl_dir) = (mail_dir.clone(), dl_dir.clone());
                let res =
                    run_blocking(move || Mailbox::apply_disk_ops_in(&mail_dir, &dl_dir, owed))
                        .await;
                let mut st = state.lock().await;
                if let Err(e) = res {
                    st.mailbox.record_persistence_failure();
                    return Err(e);
                }
                st.mailbox.clear_owed_deletes(&agent);
            }
            let (staged, next_exp) = {
                let mut st = state.lock().await;
                let staged = st.mailbox.take_next_or_lease_staged(&agent, lease_ms)?;
                (staged, st.mailbox.next_lease_expiry(&agent))
            };
            if !staged.reclaim_ops.is_empty() {
                let mail_dir_r = mail_dir.clone();
                let dl_dir_r = dl_dir.clone();
                let reclaim_ops = staged.reclaim_ops;
                let res = run_blocking(move || {
                    Mailbox::apply_disk_ops_in(&mail_dir_r, &dl_dir_r, reclaim_ops)
                })
                .await;
                if let Err(e) = res {
                    let mut st = state.lock().await;
                    st.mailbox.record_persistence_failure();
                    if let Some(delivery) = staged.delivery {
                        st.mailbox.rollback_take(delivery.original);
                    }
                    return Err(e);
                }
            }
            if let Some(delivery) = staged.delivery {
                let orig = delivery.original;
                let delivered = delivery.delivered;
                let op = delivery.op;
                if lease_ms.is_none() {
                    let unconfirmed = Unconfirmed {
                        original: orig,
                        delete: op,
                    };
                    return Ok((CommandResult::Mail(delivered), Some(unconfirmed)));
                }
                let res =
                    run_blocking(move || Mailbox::apply_disk_ops_in(&mail_dir, &dl_dir, vec![op]))
                        .await;
                if let Err(e) = res {
                    let mut st = state.lock().await;
                    st.mailbox.record_persistence_failure();
                    st.mailbox.rollback_take(orig);
                    return Err(e);
                }
                return Ok((CommandResult::Mail(delivered), None));
            }
            next_exp
        };
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Ok((CommandResult::MailEmpty, None));
        }
        let sleep_until = next_expiry
            .map(|dt| {
                let delta = dt.signed_duration_since(Utc::now()).num_milliseconds();
                if delta <= 0 {
                    now
                } else {
                    (now + Duration::from_millis(delta as u64)).min(deadline)
                }
            })
            .unwrap_or(deadline);
        tokio::select! {
            biased;
            _ = &mut gone => return Ok((CommandResult::MailEmpty, None)),
            _ = tokio::time::timeout_at(sleep_until, notified) => {}
        }
    }
}

/// Finish a receive without a lease: delete the message once the reply was
/// written, otherwise put it back for the next receiver.
pub async fn settle_delivery(state: &Arc<Mutex<DaemonState>>, msg: Unconfirmed, written: bool) {
    let mail_io = state.lock().await.mailbox_io_lock.clone();
    let _io_guard = mail_io.lock().await;
    let to = msg.original.to.clone();
    let (mail_dir, dl_dir) = {
        let mut st = state.lock().await;
        if !written {
            st.mailbox.rollback_take(msg.original);
            st.mailbox_notify.notify_waiters();
            return;
        }
        (
            st.mailbox.dir().to_path_buf(),
            st.mailbox.dead_letter_dir().to_path_buf(),
        )
    };
    let MailDiskOp::Delete(path) = &msg.delete else {
        return;
    };
    let path = path.clone();
    let op = msg.delete;
    // The reply is already sent, so the recipient's next receive reports a failure.
    if run_blocking(move || Mailbox::apply_disk_ops_in(&mail_dir, &dl_dir, vec![op]))
        .await
        .is_err()
    {
        let mut st = state.lock().await;
        st.mailbox.record_persistence_failure();
        st.mailbox.owe_delete(&to, path);
    }
}

/// Snapshot live sessions and layout and persist `sessions.json` off-lock.
/// Serialized by `journal_write_lock` with monotonic sequence numbers so an
/// older concurrent snapshot can never overwrite a newer one.
pub async fn persist_journal(state: &Arc<Mutex<DaemonState>>) {
    let (seq, journal, store, write_lock) = {
        let mut st = state.lock().await;
        if st.journal_writes_blocked {
            return;
        }
        st.journal_seq = st.journal_seq.wrapping_add(1);
        let seq = st.journal_seq;
        let mut sessions: Vec<_> = st
            .sessions
            .values()
            .map(|s| s.to_journal_record(st.ends_before))
            .collect();
        // Retry failed spawns on next startup, without exposing ghost sessions in the UI.
        sessions.extend(
            st.unrestored_sessions
                .iter()
                .filter(|rec| !st.sessions.contains_key(&rec.id))
                .cloned(),
        );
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
    let (store, backend) = {
        let st = state.lock().await;
        (st.journal.clone(), st.pty_backend)
    };
    let loaded =
        match run_blocking(move || store.load().map_err(|e| AibError::msg(e.to_string()))).await {
            Ok(JournalLoad::Restored(j)) => j,
            Ok(JournalLoad::Missing) => return 0,
            Ok(JournalLoad::Quarantined(reason, recovered)) => {
                tracing::warn!(%reason, "rejected sessions journal");
                state.lock().await.journal_startup_error = Some(reason);
                let Some(journal) = recovered else { return 0 };
                journal
            }
            Err(e) => {
                // Unreadable or unable to quarantine. Even the shutdown flush must
                // leave the only copy alone.
                tracing::warn!(error = %e, "could not load sessions journal, writes disabled");
                let mut st = state.lock().await;
                st.journal_writes_blocked = true;
                st.journal_startup_error = Some(format!("journal writes disabled: {e}"));
                return 0;
            }
        };

    let mut restored = Vec::new();
    let mut failed = Vec::new();
    // Two sessions can have been in one conversation, by a switch inside an agent.
    let mut open: HashSet<String> = HashSet::new();

    for mut rec in loaded.sessions {
        // An agent finds its conversation by the directory it was started in, and
        // the one its terminal last reported may be another.
        if rec
            .agent_meta
            .harness
            .as_ref()
            .is_some_and(Registry::has_conversations)
            && Path::new(&rec.cwd).is_dir()
        {
            rec.pwd = None;
        }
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

        let original = rec.clone();
        let id = rec.id;

        // If the journal record references a live aibterm-shim, re-adopt it first.
        if rec.shim_sock.is_some() && rec.shim_pid.is_some() && rec.shim_nonce.is_some() {
            let rec_for_adopt = rec.clone();
            match run_blocking(move || {
                Session::adopt_shim(&rec_for_adopt).map_err(|e| AibError::msg(e.to_string()))
            })
            .await
            {
                Ok(mut sess) => {
                    tracing::info!(session_id = %id, "re-adopted live shim session");
                    // A status from before the daemon stopped does not
                    // describe a program that is still running.
                    if sess.is_alive()
                        && matches!(
                            sess.agent_meta.status,
                            AgentStatus::Exited | AgentStatus::CrashLoop
                        )
                    {
                        sess.agent_meta.status = AgentStatus::Running;
                    }
                    if sess.is_alive() {
                        open.extend(sess.agent_meta.resume_id.clone());
                    }
                    restored.push((id, sess));
                    continue;
                }
                Err(e) => {
                    tracing::warn!(
                        session_id = %id,
                        error = %e,
                        "failed to re-adopt shim; cleaning stale files if unheld and falling back to respawn"
                    );
                    if let Some(ref sock_s) = rec.shim_sock {
                        cleanup_stale_shim_files(Path::new(sock_s));
                    }
                }
            }
        }

        if !rec.runs_again() {
            tracing::info!(
                session_id = %id,
                exit_code = ?rec.ended.and_then(|ended| ended.code),
                "session's program had ended before the daemon stopped; not run again"
            );
            continue;
        }

        let argv = if rec.argv.is_empty() {
            vec![std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into())]
        } else {
            rec.argv
        };
        let (cols, rows) = aibterm_core::clamp_size(rec.cols, rec.rows);
        let env = rec.env;
        // The program starts afresh: it is neither paused nor finished, and a
        // crash-loop stop from the last run does not hold for this one.
        let mut agent_meta = rec.agent_meta;
        agent_meta.status = AgentStatus::Running;
        let created_at = rec.created_at;
        let saved_cwd = rec.cwd;
        let taken = agent_meta
            .resume_id
            .as_ref()
            .is_some_and(|conversation| open.contains(conversation));
        let mode = if taken {
            RecoveryMode::Restore { in_use: true }
        } else {
            RecoveryMode::Restart
        };

        match run_blocking(move || {
            let argv = restart_command(id, &mut agent_meta, argv, &env, &saved_cwd, mode)?;
            let program = &argv[0];
            let args: Vec<&str> = argv.iter().skip(1).map(|s| s.as_str()).collect();
            Session::spawn_spec(SpawnSpec {
                id,
                cwd: &dir,
                program,
                args: &args,
                cols,
                rows,
                env: &env,
                agent_meta,
                created_at: Some(created_at),
                vt_snapshot: None,
                backend,
            })
            .map_err(|e| AibError::msg(e.to_string()))
        })
        .await
        {
            Ok(sess) => {
                open.extend(sess.agent_meta.resume_id.clone());
                restored.push((id, sess));
            }
            Err(e) => {
                failed.push(original);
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
        if let Err(error) = layout.validate() {
            tracing::warn!(%error, "rebuilding invalid journal layout from restored sessions");
            layout = LayoutSpec::default();
        }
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
        if !failed.is_empty() {
            st.journal_startup_error = Some(format!(
                "{} session(s) failed to restore, retained for next startup",
                failed.len()
            ));
            st.unrestored_sessions = failed;
        }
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
            let (connections_active, connections_limit) = st.conns.usage(st.tcp_listen.is_some());
            let journal_error = st
                .last_journal_error
                .clone()
                .or_else(|| st.journal_startup_error.clone());
            let journal_ok = journal_error.is_none();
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
                connections_limit,
                journal_path: st.journal.path().display().to_string(),
                journal_ok,
                journal_error,
                log_file: st.log_file.clone(),
                mailbox: st.mailbox.health(),
                scrubbed_env_markers: st.scrubbed_env_markers.clone(),
            })
        }
        Command::DaemonShutdown => {
            tracing::info!("shutdown requested by client");
            let st = state.lock().await;
            st.kill_on_exit.store(true, Ordering::SeqCst);
            st.shutdown.notify_one();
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
            let program = shell
                .or_else(|| std::env::var("SHELL").ok())
                .unwrap_or_else(|| "/bin/zsh".into());
            let (slot, backend) = {
                let st = state.lock().await;
                (st.reserve_sessions(1)?, st.pty_backend)
            };
            let sess = run_blocking(move || {
                // An empty directory means that the client named none: a
                // client on another machine has no directory to offer.
                let cwd_path = if cwd.is_empty() {
                    requested_cwd_or_home(None)?
                } else {
                    requested_cwd(Path::new(&cwd))?
                };
                Session::spawn_spec(SpawnSpec {
                    id: SessionId::new(),
                    cwd: &cwd_path,
                    program: &program,
                    args: &["-l"],
                    cols,
                    rows,
                    env: &[],
                    agent_meta: AgentMeta {
                        harness: Some(HarnessKind::Shell),
                        ..Default::default()
                    },
                    created_at: None,
                    vt_snapshot: None,
                    backend,
                })
                .map_err(|e| AibError::msg(e.to_string()))
            })
            .await?;
            let info = sess.info();
            let id = sess.id;
            {
                let mut st = state.lock().await;
                st.sessions.insert(id, sess);
                st.layout.add_session(id);
                drop(slot);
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
            let changed = {
                let mut st = state.lock().await;
                let s = st
                    .sessions
                    .get_mut(&id)
                    .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
                let changed = (s.cols, s.rows) != (cols, rows);
                s.resize_px(cols, rows, cell_width_px, cell_height_px)
                    .map_err(|e| AibError::msg(e.to_string()))?;
                changed
            };
            if changed {
                persist_journal(state).await;
            }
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
            layout.validate()?;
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
            layout.validate()?;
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
            track_conversations(state).await;
            let (snap_rx, text, cols, rows, cwd, argv, env, merged_meta, checkpoints, current_gen) = {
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
                    agent_id: agent_meta
                        .agent_id
                        .or_else(|| s.agent_meta.agent_id.clone()),
                    parent: agent_meta.parent.or_else(|| s.agent_meta.parent.clone()),
                    group: agent_meta.group.or_else(|| s.agent_meta.group.clone()),
                    role: agent_meta.role.or_else(|| s.agent_meta.role.clone()),
                    status: s.agent_meta.status,
                    restart_policy: if agent_meta.restart_policy != AgentRestartPolicy::Never {
                        agent_meta.restart_policy
                    } else {
                        s.agent_meta.restart_policy
                    },
                    resume_id: agent_meta
                        .resume_id
                        .or_else(|| s.agent_meta.resume_id.clone()),
                    restart_count: s.agent_meta.restart_count,
                };
                let current_gen = s.screen_generation();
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
                    current_gen,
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
                        CheckpointOrigin::Manual,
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
            if let Some(s) = state.lock().await.sessions.get_mut(&session_id) {
                s.last_checkpoint_gen = current_gen;
            }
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
        Command::CheckpointGc {
            max_per_session,
            max_age_secs,
        } => {
            let checkpoints = state.lock().await.checkpoints.clone();
            let res = run_blocking(move || {
                checkpoints
                    .gc(max_per_session, max_age_secs)
                    .map_err(|e| AibError::msg(e.to_string()))
            })
            .await?;
            CommandResult::CheckpointGc(res)
        }
        Command::CheckpointRestore { checkpoint_id } => {
            let (checkpoints, backend) = {
                let st = state.lock().await;
                (st.checkpoints.clone(), st.pty_backend)
            };
            let rec = run_blocking(move || checkpoints.load(checkpoint_id)).await?;
            let restore_lock = state.lock().await.restore_lock.clone();
            let _restoring = restore_lock.lock().await;
            track_conversations(state).await;
            let (slot, in_use) = {
                let st = state.lock().await;
                let id = rec.info.agent_meta.resume_id.as_deref();
                let in_use = conversation_holder(&st.sessions, id, None).is_some();
                (st.reserve_sessions(1)?, in_use)
            };
            let sess = run_blocking(move || {
                let registry =
                    aibterm_harness::Registry::new().directory_gone(!Path::new(&rec.cwd).is_dir());
                let Recovery { plan, resume_id } = registry
                    .recover(
                        rec.info.agent_meta.harness.as_ref(),
                        &rec.argv,
                        &rec.env,
                        rec.info.agent_meta.resume_id.as_deref(),
                        RecoveryMode::Restore { in_use },
                    )
                    .map_err(AibError::msg)?;
                if let Some(ref warning) = plan.warning {
                    tracing::warn!(
                        checkpoint_id = %checkpoint_id,
                        strategy = %plan.strategy,
                        "{warning}"
                    );
                }
                let vt_bytes = base64_decode(&rec.vt_snapshot_b64)
                    .map_err(|e| AibError::msg(e.to_string()))?;
                let args: Vec<&str> = plan.args.iter().map(|s| s.as_str()).collect();
                let mut agent_meta = rec.info.agent_meta;
                agent_meta.resume_id = resume_id;
                agent_meta.status = AgentStatus::Running;
                Session::spawn_spec(SpawnSpec {
                    id: SessionId::new(),
                    cwd: &respawn_dir(&rec.cwd),
                    program: &plan.program,
                    args: &args,
                    cols: aibterm_core::clamp_size(rec.cols, rec.rows).0,
                    rows: aibterm_core::clamp_size(rec.cols, rec.rows).1,
                    env: &rec.env,
                    agent_meta,
                    created_at: None,
                    vt_snapshot: (!vt_bytes.is_empty()).then_some(vt_bytes),
                    backend,
                })
                .map_err(|e| AibError::msg(e.to_string()))
            })
            .await?;
            let info = sess.info();
            let id = sess.id;
            {
                let mut st = state.lock().await;
                st.sessions.insert(id, sess);
                st.layout.add_session(id);
                drop(slot);
            }
            persist_journal(state).await;
            CommandResult::Session(info)
        }
        Command::MailboxSend { to, msg } => {
            let env = Mailbox::make_envelope(to, msg)?;
            let (mail_io, dir) = {
                let st = state.lock().await;
                (st.mailbox_io_lock.clone(), st.mailbox.dir().to_path_buf())
            };
            let _io_guard = mail_io.lock().await;
            reclaim_mail(state).await?;
            state.lock().await.mailbox.check_capacity(&env)?;
            let env_fs = env.clone();
            if let Err(e) = run_blocking(move || {
                Mailbox::persist_envelope(&dir, &env_fs).map_err(|e| AibError::msg(e.to_string()))
            })
            .await
            {
                state.lock().await.mailbox.record_persistence_failure();
                return Err(e);
            }
            let mut st = state.lock().await;
            st.mailbox.enqueue(env.clone());
            st.mailbox_notify.notify_waiters();
            CommandResult::Mail(env)
        }
        // Needs to watch the connection and confirm delivery, see `mailbox_recv`.
        Command::MailboxRecv { .. } => {
            return Err(AibError::msg("mailbox_recv needs a client connection"))
        }
        Command::MailboxAck { id, lease_token } => {
            let mail_io = state.lock().await.mailbox_io_lock.clone();
            let _io_guard = mail_io.lock().await;
            let (op, mail_dir, dl_dir) = {
                let st = state.lock().await;
                let op = st.mailbox.prepare_ack(&id, lease_token.as_deref())?;
                (
                    op,
                    st.mailbox.dir().to_path_buf(),
                    st.mailbox.dead_letter_dir().to_path_buf(),
                )
            };
            if let Err(e) =
                run_blocking(move || Mailbox::apply_disk_ops_in(&mail_dir, &dl_dir, vec![op])).await
            {
                state.lock().await.mailbox.record_persistence_failure();
                return Err(e);
            }
            state.lock().await.mailbox.commit_ack(&id);
            CommandResult::Empty
        }
        Command::MailboxNack {
            id,
            lease_token,
            requeue,
        } => {
            let mail_io = state.lock().await.mailbox_io_lock.clone();
            let _io_guard = mail_io.lock().await;
            let (op, mail_dir, dl_dir, notify) = {
                let st = state.lock().await;
                let (_will_requeue, op) =
                    st.mailbox
                        .prepare_nack(&id, lease_token.as_deref(), requeue)?;
                (
                    op,
                    st.mailbox.dir().to_path_buf(),
                    st.mailbox.dead_letter_dir().to_path_buf(),
                    st.mailbox_notify.clone(),
                )
            };
            let committed = op.clone();
            if let Err(e) =
                run_blocking(move || Mailbox::apply_disk_ops_in(&mail_dir, &dl_dir, vec![op])).await
            {
                state.lock().await.mailbox.record_persistence_failure();
                return Err(e);
            }
            let (requeued, prune) = state.lock().await.mailbox.commit_nack(committed);
            apply_mail_ops(state, prune).await?;
            drop(_io_guard);
            if requeued {
                notify.notify_waiters();
            }
            CommandResult::UiAck {
                detail: if requeued {
                    "requeued".into()
                } else {
                    "dead-lettered".into()
                },
            }
        }
        Command::MailboxDeadLetters {
            agent,
            limit,
            after,
        } => {
            let mail_io = state.lock().await.mailbox_io_lock.clone();
            let _io_guard = mail_io.lock().await;
            let (messages, next_cursor, ops) =
                state
                    .lock()
                    .await
                    .mailbox
                    .dead_letters(agent.as_ref(), limit, after.as_deref())?;
            apply_mail_ops(state, ops).await?;
            CommandResult::MailList {
                messages,
                next_cursor,
            }
        }
        Command::MailboxDeadLetterPurge { agent } => {
            let mail_io = state.lock().await.mailbox_io_lock.clone();
            let _io_guard = mail_io.lock().await;
            reclaim_mail(state).await?;
            let targets = state.lock().await.mailbox.prepare_purge(agent.as_ref())?;
            let wanted = targets.len();
            let ids = run_blocking(move || Ok(Mailbox::delete_purged(targets))).await?;
            let (removed, failed) = (ids.len(), wanted - ids.len());
            {
                let mut st = state.lock().await;
                st.mailbox.commit_purge(&ids);
                if failed > 0 {
                    st.mailbox.record_persistence_failure();
                }
            }
            if failed > 0 {
                tracing::warn!(removed, failed, "dead-letter purge could not delete files");
                return Err(AibError::msg(format!(
                    "mailbox persistence failed: removed {removed} dead letters; {failed} could \
                     not be deleted and are still listed"
                )));
            }
            CommandResult::MailPurged {
                removed: removed as u64,
            }
        }
        Command::MailboxDeadLetterReplay { id, dry_run } => {
            let mail_io = state.lock().await.mailbox_io_lock.clone();
            let _io_guard = mail_io.lock().await;
            // Also before a preview, so that it answers as a live replay would.
            reclaim_mail(state).await?;
            if dry_run {
                let preview = state.lock().await.mailbox.preview_dead_letter_replay(&id)?;
                return Ok(CommandResult::MailReplay(preview));
            }
            let (prepared, mail_dir, dl_dir, replayed_dir, notify) = {
                let st = state.lock().await;
                let prepared = st.mailbox.prepare_dead_letter_replay(&id)?;
                (
                    prepared,
                    st.mailbox.dir().to_path_buf(),
                    st.mailbox.dead_letter_dir().to_path_buf(),
                    st.mailbox.replayed_dir().to_path_buf(),
                    st.mailbox_notify.clone(),
                )
            };

            // Write-before-archive: persist the new pending envelope FIRST.
            let replayed_fs = prepared.replayed.clone();
            if let Err(e) = run_blocking(move || {
                Mailbox::persist_envelope(&mail_dir, &replayed_fs)
                    .map_err(|e| AibError::msg(e.to_string()))
            })
            .await
            {
                state.lock().await.mailbox.record_persistence_failure();
                return Err(e);
            }

            // Only after the pending write succeeds, archive the original.
            let archived_fs = prepared.archived.clone();
            let source_id_warn = prepared.source_id.clone();
            let replayed_id_warn = prepared.replayed.id.clone();
            if let Err(e) = run_blocking(move || {
                ensure_private_dir(&replayed_dir).map_err(|e| AibError::msg(e.to_string()))?;
                Mailbox::persist_envelope(&replayed_dir, &archived_fs)
                    .map_err(|e| AibError::msg(e.to_string()))
            })
            .await
            {
                tracing::warn!(
                    source_id = %source_id_warn,
                    replayed_id = %replayed_id_warn,
                    error = %e,
                    "replayed mail persisted but archiving original dead-letter failed"
                );
                state.lock().await.mailbox.record_persistence_failure();
                return Err(e);
            }

            // Remove the active dead-letter file (tolerate NotFound).
            let old_dl_path = dl_dir.join(format!("{}.json", prepared.source_id));
            let source_id_rm = prepared.source_id.clone();
            let removed = run_blocking(move || {
                if let Err(e) = std::fs::remove_file(&old_dl_path) {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        tracing::warn!(
                            source_id = %source_id_rm,
                            path = %old_dl_path.display(),
                            error = %e,
                            "failed to remove original dead-letter after replay archive"
                        );
                        return Err(AibError::msg(format!(
                            "mailbox persistence failed: delete {}: {e}",
                            old_dl_path.display()
                        )));
                    }
                }
                Ok(())
            })
            .await;

            let prune = {
                let mut st = state.lock().await;
                if removed.is_err() {
                    st.mailbox.record_persistence_failure();
                }
                st.mailbox.commit_dead_letter_replay(&prepared)
            };
            let pruned = apply_mail_ops(state, prune).await;
            drop(_io_guard);
            notify.notify_waiters();
            // The replay itself stands; name the new message so it is not retried.
            if let Err(e) = removed.and(pruned) {
                return Err(AibError::msg(format!(
                    "replayed as {}, but {e}",
                    prepared.replayed.id
                )));
            }
            CommandResult::MailReplay(prepared.result)
        }
        Command::HarnessSpawn { kind, opts } => {
            let (slot, backend) = {
                let st = state.lock().await;
                st.harnesses
                    .resolve_spawn(&kind, &opts)
                    .map_err(AibError::HarnessUnavailable)?;
                (st.reserve_sessions(1)?, st.pty_backend)
            };
            let cols = opts.cols.unwrap_or(80);
            let rows = opts.rows.unwrap_or(24);
            let (cwd, launch, kind, opts) = run_blocking(move || {
                let cwd = requested_cwd_or_home(opts.cwd.as_ref().map(PathBuf::from))?;
                let launch = Registry::new()
                    .prepare_launch(&kind, &opts)
                    .map_err(AibError::HarnessUnavailable)?;
                Ok((cwd, launch, kind, opts))
            })
            .await?;
            let restore_lock = state.lock().await.restore_lock.clone();
            let _opening = restore_lock.lock().await;
            if launch.resume_id.is_some() {
                track_conversations(state).await;
                let st = state.lock().await;
                let conversation = launch.resume_id.as_deref();
                if let Some(other) = conversation_holder(&st.sessions, conversation, None) {
                    return Err(conversation_open(other));
                }
            }
            let sess = run_blocking(move || {
                let (program, env) = (launch.program, launch.env);
                let mut agent_meta = opts.agent_meta;
                agent_meta.harness = Some(kind);
                agent_meta.status = AgentStatus::Running;
                agent_meta.resume_id = launch.resume_id;
                let arg_refs: Vec<&str> = launch.args.iter().map(|s| s.as_str()).collect();
                Session::spawn_spec(SpawnSpec {
                    id: SessionId::new(),
                    cwd: &cwd,
                    program: &program.display().to_string(),
                    args: &arg_refs,
                    cols,
                    rows,
                    env: &env,
                    agent_meta,
                    created_at: None,
                    vt_snapshot: None,
                    backend,
                })
                .map_err(|e| AibError::msg(e.to_string()))
            })
            .await?;
            let info = sess.info();
            let id = sess.id;
            {
                let mut st = state.lock().await;
                st.sessions.insert(id, sess);
                st.layout.add_session(id);
                drop(slot);
            }
            persist_journal(state).await;
            CommandResult::Session(info)
        }
        Command::AgentList { group } => {
            let st = state.lock().await;
            let mut sessions: Vec<_> = st
                .sessions
                .values()
                .map(|s| s.info())
                .filter(|s| match group.as_deref() {
                    Some(g) => s.agent_meta.group.as_deref() == Some(g),
                    None => true,
                })
                .collect();
            sessions.sort_by(|a, b| a.created_at.cmp(&b.created_at));
            CommandResult::SessionList { sessions }
        }
        Command::AgentMetaUpdate { id, agent_meta } => {
            let info = {
                let mut st = state.lock().await;
                let s = st
                    .sessions
                    .get_mut(&id)
                    .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
                if let Some(h) = agent_meta.harness {
                    s.agent_meta.harness = Some(h);
                }
                if let Some(l) = agent_meta.label {
                    s.agent_meta.label = Some(l);
                }
                if let Some(n) = agent_meta.notes {
                    s.agent_meta.notes = Some(n);
                }
                if let Some(aid) = agent_meta.agent_id {
                    s.agent_meta.agent_id = Some(aid);
                }
                if let Some(p) = agent_meta.parent {
                    s.agent_meta.parent = Some(p);
                }
                if let Some(g) = agent_meta.group {
                    s.agent_meta.group = Some(g);
                }
                if let Some(r) = agent_meta.role {
                    s.agent_meta.role = Some(r);
                }
                if let Some(ref rid) = agent_meta.resume_id {
                    if !rid.is_empty() && !aibterm_harness::is_valid_resume_id(rid) {
                        return Err(AibError::msg(
                            "invalid resume_id (must not start with '-', contain whitespace/control chars, or exceed 128 bytes)",
                        ));
                    }
                }
                if let Some(rid) = agent_meta.resume_id {
                    s.agent_meta.resume_id = (!rid.is_empty()).then_some(rid);
                }
                if let Some(policy) = agent_meta.restart_policy {
                    s.agent_meta.restart_policy = policy;
                }
                s.info()
            };
            persist_journal(state).await;
            CommandResult::Session(info)
        }
        Command::SwarmLaunch { spec } => {
            let expanded = spec.expand_agents()?;
            // Refuse the whole launch before any agent is started.
            // Every refusal names its agent: a swarm can have 64 of them.
            fn named(id: &str, e: impl std::fmt::Display) -> AibError {
                AibError::msg(format!("swarm agent `{id}`: {e}"))
            }
            for agent in &expanded {
                aibterm_core::validate_size(agent.cols.unwrap_or(80), agent.rows.unwrap_or(24))
                    .map_err(|e| named(&agent.id, e))?;
            }
            let stagger = Duration::from_millis(spec.stagger_ms);
            let backend = state.lock().await.pty_backend;
            // Every directory, harness and program is checked before the first agent is
            // started. The checks read the file system, so they run without the state lock.
            let launches = run_blocking(move || {
                for agent in &expanded {
                    requested_cwd_or_home(agent.cwd.as_ref().map(PathBuf::from))
                        .map_err(|e| named(&agent.id, e))?;
                }
                let harnesses = aibterm_harness::Registry::new();
                expanded
                    .into_iter()
                    .map(|agent| {
                        let mut opts = HarnessOpts {
                            cwd: agent.cwd,
                            args: agent.args,
                            env: agent.env,
                            cols: agent.cols,
                            rows: agent.rows,
                            agent_meta: AgentMeta {
                                harness: Some(agent.harness.clone()),
                                label: Some(agent.id.clone()),
                                notes: None,
                                agent_id: Some(agent.id.clone()),
                                parent: agent.parent,
                                group: agent.group,
                                role: agent.role,
                                status: AgentStatus::Running,
                                restart_policy: agent.restart_policy,
                                resume_id: None,
                                restart_count: 0,
                            },
                        };
                        let launch =
                            harnesses
                                .prepare_launch(&agent.harness, &opts)
                                .map_err(|e| {
                                    AibError::HarnessUnavailable(format!(
                                        "swarm agent `{}`: {e}",
                                        agent.id
                                    ))
                                })?;
                        let dir = requested_cwd_or_home(launch.cwd.clone())
                            .map_err(|e| named(&agent.id, e))?;
                        let program = launch.program.display().to_string();
                        opts.env = launch.env;
                        opts.agent_meta.resume_id = launch.resume_id;
                        aibterm_pty::resolve_program(&program, &dir, &opts.env)
                            .map_err(|e| named(&agent.id, e))?;
                        Ok((agent.id, (launch.program, launch.args, launch.cwd), opts))
                    })
                    .collect::<AibResult<Vec<_>>>()
            })
            .await?;
            let restore_lock = state.lock().await.restore_lock.clone();
            let _opening = restore_lock.lock().await;
            track_conversations(state).await;
            {
                let st = state.lock().await;
                let mut named_ids = HashSet::new();
                for (name, _, opts) in &launches {
                    let Some(conversation) = opts.agent_meta.resume_id.as_deref() else {
                        continue;
                    };
                    if let Some(other) = conversation_holder(&st.sessions, Some(conversation), None)
                    {
                        return Err(named(name, conversation_open(other)));
                    }
                    if !named_ids.insert(conversation) {
                        return Err(AibError::msg(format!(
                            "swarm agent `{name}`: another agent of this swarm opens the same \
                             conversation"
                        )));
                    }
                }
            }
            // All agents or none: their places are taken before the first starts.
            let mut slots = state.lock().await.reserve_sessions(launches.len())?;
            let names: Vec<String> = launches.iter().map(|(name, ..)| name.clone()).collect();
            let mut spawned_ids = Vec::with_capacity(names.len());
            let mut spawned_infos = Vec::with_capacity(names.len());
            let mut failure = None;

            for (idx, (_, (program, args, cwd), opts)) in launches.into_iter().enumerate() {
                if idx > 0 && !stagger.is_zero() {
                    tokio::time::sleep(stagger).await;
                }
                let cols = opts.cols.unwrap_or(80);
                let rows = opts.rows.unwrap_or(24);
                let env = opts.env;
                let agent_meta = opts.agent_meta;
                let spawned = run_blocking(move || {
                    let cwd = requested_cwd_or_home(cwd)?;
                    let arg_refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
                    Session::spawn_spec(SpawnSpec {
                        id: SessionId::new(),
                        cwd: &cwd,
                        program: &program.display().to_string(),
                        args: &arg_refs,
                        cols,
                        rows,
                        env: &env,
                        agent_meta,
                        created_at: None,
                        vt_snapshot: None,
                        backend,
                    })
                    .map_err(|e| AibError::msg(e.to_string()))
                })
                .await;
                let sess = match spawned {
                    Ok(sess) => sess,
                    Err(e) => {
                        failure = Some(e);
                        break;
                    }
                };
                let info = sess.info();
                let id = sess.id;
                {
                    let mut st = state.lock().await;
                    st.sessions.insert(id, sess);
                    st.layout.add_session(id);
                    drop(slots.one());
                }
                spawned_ids.push(id);
                spawned_infos.push(info);
            }

            if let Some(mode) = spec.layout {
                if !spawned_ids.is_empty() {
                    let mut st = state.lock().await;
                    st.layout = auto_layout(mode, &spawned_ids);
                }
            }
            persist_journal(state).await;
            // Agents that did start keep running, so the error has to name them.
            if let Some(e) = failure {
                let started: Vec<String> = names
                    .iter()
                    .zip(&spawned_ids)
                    .map(|(name, id)| format!("{name} (session {id})"))
                    .collect();
                let started = if started.is_empty() {
                    "none".to_string()
                } else {
                    started.join(", ")
                };
                return Err(AibError::msg(format!(
                    "swarm agent `{}` failed to start: {e}; already started and still running: \
                     {started}; not started: {}",
                    names[spawned_ids.len()],
                    names[spawned_ids.len()..].join(", ")
                )));
            }
            CommandResult::SessionList {
                sessions: spawned_infos,
            }
        }
        Command::HarnessSignal { id, signal } => match signal {
            HarnessSignal::Pause => {
                let mut st = state.lock().await;
                let s = st
                    .sessions
                    .get_mut(&id)
                    .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
                // Soft pause: send Ctrl-Z
                s.write_bytes(&[0x1a])
                    .map_err(|e| AibError::msg(e.to_string()))?;
                s.agent_meta.status = AgentStatus::Paused;
                CommandResult::Empty
            }
            HarnessSignal::Resume => {
                let mut st = state.lock().await;
                let s = st
                    .sessions
                    .get_mut(&id)
                    .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
                s.write_bytes(b"fg\r")
                    .map_err(|e| AibError::msg(e.to_string()))?;
                s.agent_meta.status = AgentStatus::Running;
                CommandResult::Empty
            }
            HarnessSignal::Restart => {
                // Checked first, with the session left where it is: a restart that cannot
                // work must not touch the running program, nor add a checkpoint.
                let (program, dir, env, backend) = {
                    let st = state.lock().await;
                    let s = st
                        .sessions
                        .get(&id)
                        .ok_or_else(|| AibError::SessionNotFound(id.to_string()))?;
                    let program = s.argv.first().cloned().unwrap_or_else(|| "/bin/zsh".into());
                    (program, s.cwd.clone(), s.env.clone(), st.pty_backend)
                };
                run_blocking(move || {
                    crate::session::check_program(&program, &respawn_dir(&dir), &env, backend)
                        .map_err(|e| AibError::msg(e.to_string()))
                })
                .await?;
                // No checkpoint of this session is restored while it is in between.
                let restore_lock = state.lock().await.restore_lock.clone();
                let _restoring = restore_lock.lock().await;
                track_conversations(state).await;
                {
                    let st = state.lock().await;
                    let conversation = st
                        .sessions
                        .get(&id)
                        .and_then(|s| s.agent_meta.resume_id.as_deref());
                    if let Some(other) = conversation_holder(&st.sessions, conversation, Some(id)) {
                        return Err(AibError::msg(format!(
                            "session {other} has the conversation of session {id} open; end one of \
                             them first"
                        )));
                    }
                }
                let keep = state.lock().await.autocheckpoint_keep;
                if keep > 0 {
                    match autocheckpoint_one(state, id, "pre-restart", Duration::from_secs(2)).await
                    {
                        Ok(AutoCheckpoint::StoreFull) => tracing::warn!(
                            session_id = %id,
                            limit = MAX_CHECKPOINTS,
                            "checkpoint store is full, pre-restart checkpoint skipped"
                        ),
                        Ok(AutoCheckpoint::TooLarge) => tracing::warn!(
                            session_id = %id,
                            "checkpoint is over the size limit, pre-restart checkpoint skipped"
                        ),
                        Ok(AutoCheckpoint::Saved | AutoCheckpoint::NoSession) => {}
                        Err(e) => {
                            tracing::warn!(session_id = %id, error = %e, "pre-restart checkpoint failed")
                        }
                    }
                }
                let (mut old, slot, agent_meta, cwd, cols, rows, argv, env) = {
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
                    // The place stays taken while the new program starts.
                    let slot = st.hold_sessions(1);
                    (s, slot, agent_meta, cwd, cols, rows, argv, env)
                };
                let res = run_blocking(move || {
                    old.kill();
                    let mut meta = agent_meta;
                    // After the kill: the agent saves its conversation as it ends.
                    let argv =
                        restart_command(id, &mut meta, argv, &env, &cwd, RecoveryMode::Restart)?;
                    let program = argv.first().cloned().unwrap_or_else(|| "/bin/zsh".into());
                    let args: Vec<&str> = argv.iter().skip(1).map(|a| a.as_str()).collect();
                    meta.status = AgentStatus::Running;
                    Session::spawn_spec(SpawnSpec {
                        id: SessionId::new(),
                        cwd: &respawn_dir(&cwd),
                        program: &program,
                        args: &args,
                        cols,
                        rows,
                        env: &env,
                        agent_meta: meta,
                        created_at: None,
                        vt_snapshot: None,
                        backend,
                    })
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
                            drop(slot);
                            if !st.layout.replace_session(id, new_id) {
                                st.layout.add_session(new_id);
                            }
                        }
                        persist_journal(state).await;
                        return Ok(CommandResult::Session(info));
                    }
                    Err(e) => {
                        // The old program is stopped and no new one runs: the session is
                        // gone, as after a kill. Its checkpoints remain.
                        state.lock().await.layout.remove_session(id);
                        persist_journal(state).await;
                        return Err(AibError::msg(format!(
                            "restart failed after the running program was stopped, and \
                             session {id} is gone (its checkpoints remain): {e}"
                        )));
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
                if paths.iter().any(|p| p.chars().any(char::is_control)) {
                    return Err(AibError::msg("dropped path contains control characters"));
                }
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
