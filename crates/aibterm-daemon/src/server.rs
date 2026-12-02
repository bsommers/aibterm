use crate::state::DaemonState;
use aibterm_core::{
    decode_line, encode_line, AibError, Command, CommandResult, Request, Response, MAX_LINE_BYTES,
    PROTOCOL_VERSION,
};
use anyhow::{bail, Result};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, UnixListener};
use tokio::sync::{Mutex, Semaphore};

/// Maximum simultaneous client connections (unix + tcp combined).
pub const MAX_CONNECTIONS: usize = 256;

pub type Conns = Arc<Semaphore>;

pub fn new_conns() -> Conns {
    // Overridable for tests / constrained hosts.
    let max = std::env::var("AIBTERM_MAX_CONNECTIONS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(MAX_CONNECTIONS);
    Arc::new(Semaphore::new(max))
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

pub async fn serve_unix(
    path: &std::path::Path,
    state: Arc<Mutex<DaemonState>>,
    conns: Conns,
) -> Result<()> {
    // Caller holds the singleton lock, so any existing socket file is stale.
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Bind under a restrictive umask so the socket is never briefly world-accessible.
    #[cfg(unix)]
    let old_umask = unsafe { libc::umask(0o177) };
    let bound = UnixListener::bind(path);
    #[cfg(unix)]
    unsafe {
        libc::umask(old_umask);
    }
    let listener = bound?;
    tracing::info!("listening on unix {}", path.display());
    loop {
        let (mut stream, _) = listener.accept().await?;
        let Ok(permit) = conns.clone().try_acquire_owned() else {
            tracing::warn!("connection limit reached; shedding unix client");
            tokio::spawn(async move { shed_busy(&mut stream).await });
            continue;
        };
        let state = state.clone();
        tokio::spawn(async move {
            let (r, w) = stream.into_split();
            if let Err(e) = serve_conn(r, w, state).await {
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
        let Ok(permit) = conns.clone().try_acquire_owned() else {
            tracing::warn!("connection limit reached; shedding tcp client {peer}");
            tokio::spawn(async move { shed_busy(&mut stream).await });
            continue;
        };
        tracing::info!("tcp accept from {peer}");
        let state = state.clone();
        tokio::spawn(async move {
            let (r, w) = stream.into_split();
            if let Err(e) = serve_conn(r, w, state).await {
                tracing::debug!("tcp client ended: {e:#}");
            }
            drop(permit);
        });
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

async fn serve_conn<R, W>(r: R, mut w: W, state: Arc<Mutex<DaemonState>>) -> Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut reader = BufReader::new(r);
    let mut line = Vec::new();
    while read_capped_line(&mut reader, &mut line).await? {
        let resp = process_line(&line, &state).await;
        let bytes = encode_line(&resp).map_err(|e| anyhow::anyhow!(e.to_string()))?;
        w.write_all(&bytes).await?;
    }
    Ok(())
}

async fn process_line(line: &[u8], state: &Arc<Mutex<DaemonState>>) -> Response {
    let req: Request = match decode_line(line) {
        Ok(r) => r,
        Err(e) => {
            return Response::err(0, e);
        }
    };
    if req.v != PROTOCOL_VERSION {
        return Response::err(
            req.id,
            AibError::msg(format!(
                "unsupported protocol version {} (daemon speaks {PROTOCOL_VERSION})",
                req.v
            )),
        );
    }
    if let Command::MailboxRecv { agent, wait_ms } = &req.cmd {
        let max_wait = (*wait_ms).unwrap_or(0).min(500);
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(max_wait);
        loop {
            {
                let mut st = state.lock().await;
                if let Err(e) = st.check_auth(&req.auth) {
                    drop(st);
                    return auth_failure(req.id, e).await;
                }
                if let Some(msg) = st.mailbox.recv(agent) {
                    return Response::ok(req.id, CommandResult::Mail(msg));
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Response::ok(req.id, CommandResult::MailEmpty);
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }
    let mut st = state.lock().await;
    if let Err(e) = st.check_auth(&req.auth) {
        drop(st);
        return auth_failure(req.id, e).await;
    }
    let result = st.dispatch(req.cmd);
    Response::ok(req.id, result)
}

/// Slow down credential guessing without holding the state lock.
async fn auth_failure(id: u64, e: AibError) -> Response {
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    Response::err(id, e)
}
