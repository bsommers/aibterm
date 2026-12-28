use crate::state::{DaemonState, Unconfirmed};
use aibterm_core::{
    decode_line, encode_line, AibError, Command, CommandResult, Request, Response, MAX_LINE_BYTES,
    PROTOCOL_VERSION,
};
use anyhow::{bail, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, UnixListener};
use tokio::sync::{Mutex, Semaphore};

/// Authorization scope attached to a daemon auth token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthScope {
    Admin,
    Agent,
    Readonly,
}

impl AuthScope {
    pub fn parse(s: &str) -> Result<Self> {
        match s.to_ascii_lowercase().as_str() {
            "admin" => Ok(Self::Admin),
            "agent" => Ok(Self::Agent),
            "readonly" | "read-only" | "ro" => Ok(Self::Readonly),
            other => bail!("unknown auth scope `{other}` (expected admin, agent, or readonly)"),
        }
    }

    pub fn allows(&self, cmd: &Command) -> bool {
        match self {
            Self::Admin => true,
            Self::Readonly => matches!(
                cmd,
                Command::DaemonStatus
                    | Command::DaemonHealth
                    | Command::Hello { .. }
                    | Command::Help
                    | Command::SessionList
                    | Command::SessionReadScreen { .. }
                    | Command::ScreensRead { .. }
                    | Command::LayoutGet
                    | Command::CheckpointList { .. }
                    | Command::HarnessList
                    | Command::AgentList { .. }
                    | Command::MailboxDeadLetters { .. }
                    | Command::MailboxDeadLetterReplay { dry_run: true, .. }
            ),
            Self::Agent => {
                Self::Readonly.allows(cmd)
                    || matches!(
                        cmd,
                        Command::SessionCreate { .. }
                            | Command::SessionAttach { .. }
                            | Command::SessionWrite { .. }
                            | Command::SessionWriteBytes { .. }
                            | Command::SessionResize { .. }
                            | Command::SessionScroll { .. }
                            | Command::SessionKey { .. }
                            | Command::SessionMouse { .. }
                            | Command::SessionPaste { .. }
                            | Command::SessionFocus { .. }
                            | Command::CheckpointCreate { .. }
                            | Command::MailboxSend { .. }
                            | Command::MailboxRecv { .. }
                            | Command::MailboxAck { .. }
                            | Command::MailboxNack { .. }
                            | Command::AgentMetaUpdate { .. }
                            | Command::Ui { .. }
                    )
            }
        }
    }
}

pub fn parse_scoped_token_entry(raw: &str) -> Result<(AuthScope, String)> {
    let Some((scope_s, token)) = raw.split_once(':') else {
        bail!("invalid scoped token `{raw}` (expected SCOPE:TOKEN)");
    };
    let token = token.trim();
    if token.is_empty() {
        bail!("scoped token for `{scope_s}` must not be empty");
    }
    Ok((AuthScope::parse(scope_s.trim())?, token.to_string()))
}

/// Maximum simultaneous client connections per listener.
pub const MAX_CONNECTIONS: usize = 256;

/// How long a TCP connection may take to send a request with a valid token.
/// Clients send one as soon as they connect, so this only has to cover a few
/// round trips of a slow SSH tunnel, while idle peers lose their slot quickly.
pub const TCP_AUTH_DEADLINE: Duration = Duration::from_secs(10);

/// Connection permits. The Unix socket and TCP each have their own, so TCP
/// peers cannot use up the slots of local clients.
#[derive(Clone)]
pub struct Conns {
    unix: Arc<Semaphore>,
    tcp: Arc<Semaphore>,
    max: usize,
}

impl Conns {
    pub fn from_env() -> Self {
        // Overridable for tests / constrained hosts.
        let max = std::env::var("AIBTERM_MAX_CONNECTIONS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|n| *n > 0)
            .unwrap_or(MAX_CONNECTIONS);
        Self {
            unix: Arc::new(Semaphore::new(max)),
            tcp: Arc::new(Semaphore::new(max)),
            max,
        }
    }

    /// Active connections and their limit, over the listeners in use.
    pub fn usage(&self, tcp: bool) -> (usize, usize) {
        let used = |s: &Semaphore| self.max.saturating_sub(s.available_permits());
        if tcp {
            (used(&self.unix) + used(&self.tcp), self.max * 2)
        } else {
            (used(&self.unix), self.max)
        }
    }
}

/// Take an exclusive advisory lock next to the socket so only one daemon runs
/// per socket path. The returned file must be kept alive for the process life.
#[cfg(unix)]
pub fn acquire_singleton(sock: &std::path::Path) -> Result<std::fs::File> {
    use std::os::unix::io::AsRawFd;
    if let Some(parent) = sock.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut name = sock.as_os_str().to_owned();
    name.push(".lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(std::path::PathBuf::from(name))?;
    // SAFETY: flock on a valid, owned fd.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        bail!(
            "another aibtermd already holds the lock for {} (refusing to steal its socket)",
            sock.display()
        );
    }
    Ok(file)
}

#[cfg(not(unix))]
pub fn acquire_singleton(_sock: &std::path::Path) -> Result<std::fs::File> {
    bail!("unix sockets are not supported on this platform")
}

/// Bind the Unix socket synchronously under a restrictive `umask(0o177)`.
/// Must be called before spawning any worker threads (process-global umask).
#[cfg(unix)]
pub fn bind_unix_sync(path: &std::path::Path) -> Result<std::os::unix::net::UnixListener> {
    // Caller holds the singleton lock, so any existing socket file is stale.
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let old_umask = unsafe { libc::umask(0o177) };
    let bound = std::os::unix::net::UnixListener::bind(path);
    unsafe {
        libc::umask(old_umask);
    }
    let listener = bound?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

#[cfg(unix)]
pub async fn serve_unix(
    listener: UnixListener,
    path: &std::path::Path,
    state: Arc<Mutex<DaemonState>>,
    conns: Conns,
) -> Result<()> {
    tracing::info!("listening on unix {}", path.display());
    loop {
        let (mut stream, _) = listener.accept().await?;
        let Ok(permit) = conns.unix.clone().try_acquire_owned() else {
            tracing::warn!("connection limit reached; shedding unix client");
            tokio::spawn(async move { shed_busy(&mut stream).await });
            continue;
        };
        let state = state.clone();
        tokio::spawn(async move {
            let (r, w) = stream.into_split();
            // No authentication deadline: only the daemon's own user can open
            // the socket, and TCP cannot take these slots.
            let authed = AtomicBool::new(false);
            if let Err(e) = serve_conn(r, w, state, &authed).await {
                tracing::debug!("client ended: {e:#}");
            }
            drop(permit);
        });
    }
}

pub async fn serve_tcp(addr: &str, state: Arc<Mutex<DaemonState>>, conns: Conns) -> Result<()> {
    let listener = TcpListener::bind(addr).await?;
    tracing::info!("listening on tcp {addr}");
    loop {
        let (mut stream, peer) = listener.accept().await?;
        let Ok(permit) = conns.tcp.clone().try_acquire_owned() else {
            tracing::warn!("connection limit reached; shedding tcp client {peer}");
            tokio::spawn(async move { shed_busy(&mut stream).await });
            continue;
        };
        tracing::info!("tcp accept from {peer}");
        let state = state.clone();
        tokio::spawn(async move {
            let (r, w) = stream.into_split();
            let authed = AtomicBool::new(false);
            let conn = serve_conn(r, w, state, &authed);
            if let Err(e) = with_auth_deadline(conn, &authed).await {
                tracing::debug!("tcp client ended: {e:#}");
            }
            drop(permit);
        });
    }
}

/// Run a connection, dropping it if `authed` is still unset at the deadline.
/// That covers a silent peer, a half-sent line, repeated bad tokens and a peer
/// that does not read its replies.
async fn with_auth_deadline(
    conn: impl std::future::Future<Output = Result<()>>,
    authed: &AtomicBool,
) -> Result<()> {
    tokio::pin!(conn);
    match tokio::time::timeout(TCP_AUTH_DEADLINE, &mut conn).await {
        Ok(done) => done,
        Err(_) if authed.load(Ordering::Relaxed) => conn.await,
        Err(_) => bail!("no authenticated request within {TCP_AUTH_DEADLINE:?}"),
    }
}

/// Tell an over-limit client to come back later (jittered) instead of hanging up silently.
async fn shed_busy<W: AsyncWrite + Unpin>(w: &mut W) {
    let jitter = u64::from(
        std::process::id()
            ^ (std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)),
    ) % 500;
    let resp = Response::ok(
        0,
        CommandResult::Busy {
            retry_ms: 500 + jitter,
        },
    );
    if let Ok(bytes) = encode_line(&resp) {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), w.write_all(&bytes)).await;
    }
}

/// Read one NDJSON line of at most `MAX_LINE_BYTES`. `Ok(false)` = clean EOF.
async fn read_capped_line<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
) -> Result<bool> {
    buf.clear();
    let n = (&mut *reader)
        .take(MAX_LINE_BYTES as u64 + 1)
        .read_until(b'\n', buf)
        .await?;
    if n == 0 {
        return Ok(false);
    }
    if buf.len() > MAX_LINE_BYTES && buf.last() != Some(&b'\n') {
        bail!("request line exceeds {MAX_LINE_BYTES} bytes");
    }
    while matches!(buf.last(), Some(b'\n' | b'\r')) {
        buf.pop();
    }
    Ok(true)
}

async fn serve_conn<R, W>(
    r: R,
    mut w: W,
    state: Arc<Mutex<DaemonState>>,
    authed: &AtomicBool,
) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut reader = BufReader::new(r);
    let mut line = Vec::new();
    while read_capped_line(&mut reader, &mut line).await? {
        let gone = peer_closed(&mut reader);
        let (resp, unconfirmed) = process_line(&line, &state, authed, gone).await;
        let write = async {
            let bytes = encode_line(&resp).map_err(|e| anyhow::anyhow!(e.to_string()))?;
            w.write_all(&bytes).await?;
            anyhow::Ok(())
        };
        // A peer that stops reading must not keep a message that is neither
        // queued nor delivered.
        let written = match unconfirmed {
            Some(_) => tokio::time::timeout(MAIL_REPLY_WRITE_LIMIT, write)
                .await
                .unwrap_or_else(|_| bail!("peer did not read a mail reply")),
            None => write.await,
        };
        if let Some(msg) = unconfirmed {
            crate::state::settle_delivery(&state, msg, written.is_ok()).await;
        }
        written?;
    }
    Ok(())
}

/// How long a peer may take to read a reply that hands it a message without
/// a lease.
const MAIL_REPLY_WRITE_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Resolves when the peer closes its side. A peer that already sent its next
/// request cannot be watched. Then only a reply write that fails puts the
/// message back: a Unix socket reports a peer that has gone at once, TCP may
/// accept one more write.
async fn peer_closed<R: AsyncBufReadExt + Unpin>(reader: &mut R) {
    if matches!(reader.fill_buf().await, Ok(buffered) if !buffered.is_empty()) {
        std::future::pending::<()>().await;
    }
}

async fn process_line(
    line: &[u8],
    state: &Arc<Mutex<DaemonState>>,
    authed: &AtomicBool,
    gone: impl std::future::Future<Output = ()>,
) -> (Response, Option<Unconfirmed>) {
    let req: Request = match decode_line(line) {
        Ok(r) => r,
        Err(e) => {
            return (Response::err(0, e), None);
        }
    };
    if req.v != PROTOCOL_VERSION {
        let e = AibError::msg(format!(
            "unsupported protocol version {} (daemon speaks {PROTOCOL_VERSION})",
            req.v
        ));
        return (Response::err(req.id, e), None);
    }
    {
        let st = state.lock().await;
        let scope = match st.check_auth(&req.auth) {
            Ok(s) => s,
            Err(e) => {
                drop(st);
                return (auth_failure(req.id, e).await, None);
            }
        };
        authed.store(true, Ordering::Relaxed);
        if !scope.allows(&req.cmd) {
            drop(st);
            let e = AibError::msg(format!(
                "auth scope `{scope:?}` is not permitted to run this command"
            ));
            return (Response::err(req.id, e), None);
        }
    }
    let (result, unconfirmed) = match req.cmd {
        Command::MailboxRecv {
            agent,
            wait_ms,
            lease_ms,
        } => crate::state::mailbox_recv(state, agent, wait_ms, lease_ms, gone).await,
        cmd => (crate::state::dispatch(state, cmd).await, None),
    };
    (Response::ok(req.id, result), unconfirmed)
}

/// Slow down credential guessing without holding the state lock.
async fn auth_failure(id: u64, e: AibError) -> Response {
    tokio::time::sleep(Duration::from_millis(250)).await;
    Response::err(id, e)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aibterm_core::{AgentAddr, MailMessage, SessionId};

    #[test]
    fn auth_scope_permissions_match_tiers() {
        let sid = SessionId::new();
        assert!(AuthScope::Admin.allows(&Command::DaemonShutdown));
        assert!(AuthScope::Readonly.allows(&Command::DaemonHealth));
        assert!(AuthScope::Readonly.allows(&Command::SessionList));
        assert!(AuthScope::Readonly.allows(&Command::AgentList { group: None }));
        assert!(!AuthScope::Readonly.allows(&Command::SessionCreate {
            cwd: "/tmp".into(),
            cols: 80,
            rows: 24,
            shell: None,
        }));
        assert!(!AuthScope::Readonly.allows(&Command::DaemonShutdown));
        assert!(
            AuthScope::Readonly.allows(&Command::MailboxDeadLetterReplay {
                id: "dl-1".into(),
                dry_run: true,
            })
        );
        assert!(
            !AuthScope::Readonly.allows(&Command::MailboxDeadLetterReplay {
                id: "dl-1".into(),
                dry_run: false,
            })
        );
        assert!(AuthScope::Agent.allows(&Command::MailboxDeadLetterReplay {
            id: "dl-1".into(),
            dry_run: true,
        }));
        assert!(!AuthScope::Agent.allows(&Command::MailboxDeadLetterReplay {
            id: "dl-1".into(),
            dry_run: false,
        }));
        assert!(AuthScope::Admin.allows(&Command::MailboxDeadLetterReplay {
            id: "dl-1".into(),
            dry_run: false,
        }));

        assert!(AuthScope::Agent.allows(&Command::SessionCreate {
            cwd: "/tmp".into(),
            cols: 80,
            rows: 24,
            shell: None,
        }));
        assert!(AuthScope::Agent.allows(&Command::MailboxSend {
            to: AgentAddr::session(sid),
            msg: MailMessage {
                subject: "s".into(),
                body: "b".into(),
                from: None,
                ttl_secs: None,
                max_deliveries: None,
            },
        }));
        assert!(!AuthScope::Agent.allows(&Command::SessionKill { id: sid }));
        assert!(!AuthScope::Agent.allows(&Command::DaemonShutdown));

        let (sc, tok) = parse_scoped_token_entry("readonly:abc-123").unwrap();
        assert_eq!(sc, AuthScope::Readonly);
        assert_eq!(tok, "abc-123");
        assert!(parse_scoped_token_entry("badentry").is_err());
        assert!(parse_scoped_token_entry("agent:").is_err());
    }
}
