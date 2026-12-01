use crate::state::DaemonState;
use aibterm_core::{decode_line, encode_line, Command, CommandResult, Request, Response};
use anyhow::Result;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, UnixListener};
use tokio::sync::Mutex;

pub async fn serve_unix(path: &std::path::Path, state: Arc<Mutex<DaemonState>>) -> Result<()> {
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let listener = UnixListener::bind(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    tracing::info!("listening on unix {}", path.display());
    loop {
        let (stream, _) = listener.accept().await?;
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(e) = handle_unix(stream, state).await {
                tracing::debug!("client ended: {e:#}");
            }
        });
    }
}

pub async fn serve_tcp(addr: &str, state: Arc<Mutex<DaemonState>>) -> Result<()> {
    let listener = TcpListener::bind(addr).await?;
    tracing::info!("listening on tcp {addr}");
    loop {
        let (stream, peer) = listener.accept().await?;
        tracing::info!("tcp accept from {peer}");
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(e) = handle_tcp(stream, state).await {
                tracing::debug!("tcp client ended: {e:#}");
            }
        });
    }
}

async fn handle_unix(
    stream: tokio::net::UnixStream,
    state: Arc<Mutex<DaemonState>>,
) -> Result<()> {
    let (r, mut w) = stream.into_split();
    let mut reader = BufReader::new(r);
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).await?;
        if n == 0 {
            break;
        }
        let resp = process_line(line.trim_end().as_bytes(), &state).await;
        let bytes = encode_line(&resp).map_err(|e| anyhow::anyhow!(e.to_string()))?;
        w.write_all(&bytes).await?;
    }
    Ok(())
}

async fn handle_tcp(stream: tokio::net::TcpStream, state: Arc<Mutex<DaemonState>>) -> Result<()> {
    let (r, mut w) = stream.into_split();
    let mut reader = BufReader::new(r);
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).await?;
        if n == 0 {
            break;
        }
        let resp = process_line(line.trim_end().as_bytes(), &state).await;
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
    if let Command::MailboxRecv { agent, wait_ms } = &req.cmd {
        let max_wait = (*wait_ms).unwrap_or(0).min(500);
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(max_wait);
        loop {
            {
                let mut st = state.lock().await;
                if let Err(e) = st.check_auth(&req.auth) {
                    return Response::err(req.id, e);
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
        return Response::err(req.id, e);
    }
    let result = st.dispatch(req.cmd);
    Response::ok(req.id, result)
}
