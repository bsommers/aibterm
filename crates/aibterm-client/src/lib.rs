//! Client for talking to `aibtermd` over Unix socket or TCP.

pub mod daemon;

use aibterm_core::{
    decode_line, encode_line, socket_path, Command, CommandResult, Request, Response,
    MAX_RESPONSE_LINE_BYTES, PROTOCOL_VERSION,
};
use anyhow::{bail, Context, Result};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpStream, UnixStream};

pub const DEFAULT_IO_TIMEOUT: Duration = Duration::from_secs(30);

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct ConnectOpts {
    pub unix: Option<PathBuf>,
    pub tcp: Option<String>,
    pub auth_token: Option<String>,
}

impl Default for ConnectOpts {
    fn default() -> Self {
        Self {
            unix: None,
            tcp: std::env::var("AIBTERM_TCP").ok(),
            auth_token: std::env::var("AIBTERM_TOKEN").ok(),
        }
    }
}

enum Stream {
    Unix(UnixStream),
    Tcp(TcpStream),
}

impl Stream {
    async fn split(
        self,
    ) -> (
        Box<dyn tokio::io::AsyncRead + Unpin + Send>,
        Box<dyn tokio::io::AsyncWrite + Unpin + Send>,
    ) {
        match self {
            Stream::Unix(s) => {
                let (r, w) = s.into_split();
                (Box::new(r), Box::new(w))
            }
            Stream::Tcp(s) => {
                let (r, w) = s.into_split();
                (Box::new(r), Box::new(w))
            }
        }
    }
}

pub struct Client {
    reader: BufReader<Box<dyn tokio::io::AsyncRead + Unpin + Send>>,
    writer: Box<dyn tokio::io::AsyncWrite + Unpin + Send>,
    auth: Option<String>,
    io_timeout: Duration,
}

impl Client {
    pub async fn connect(opts: ConnectOpts) -> Result<Self> {
        let stream = if let Some(addr) = opts.tcp.clone() {
            let s = TcpStream::connect(&addr)
                .await
                .with_context(|| format!("connect tcp {addr}"))?;
            Stream::Tcp(s)
        } else {
            let path = opts.unix.clone().unwrap_or_else(socket_path);
            let s = UnixStream::connect(&path)
                .await
                .with_context(|| format!("connect unix {}", path.display()))?;
            Stream::Unix(s)
        };
        let (r, w) = stream.split().await;
        Ok(Self::from_io(r, w, opts.auth_token))
    }

    pub fn from_io(
        reader: Box<dyn tokio::io::AsyncRead + Unpin + Send>,
        writer: Box<dyn tokio::io::AsyncWrite + Unpin + Send>,
        auth: Option<String>,
    ) -> Self {
        Self {
            reader: BufReader::new(reader),
            writer,
            auth,
            io_timeout: DEFAULT_IO_TIMEOUT,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.io_timeout = timeout;
        self
    }

    pub async fn call(&mut self, cmd: Command) -> Result<CommandResult> {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let req = Request {
            v: PROTOCOL_VERSION,
            id,
            auth: self.auth.clone(),
            cmd,
        };
        let bytes = encode_line(&req).map_err(|e| anyhow::anyhow!(e.to_string()))?;
        tokio::time::timeout(self.io_timeout, async {
            self.writer.write_all(&bytes).await?;
            self.writer.flush().await
        })
        .await
        .context("timed out writing request to daemon")??;

        let Some(line) = tokio::time::timeout(
            self.io_timeout,
            read_capped_line(&mut self.reader, MAX_RESPONSE_LINE_BYTES),
        )
        .await
        .context("timed out reading response from daemon")??
        else {
            bail!("daemon closed connection");
        };
        let resp: Response = decode_line(&line).map_err(|e| anyhow::anyhow!(e.to_string()))?;
        if let CommandResult::Busy { retry_ms } = resp.result {
            return Err(Busy { retry_ms }.into());
        }
        if resp.id != id {
            bail!("response id mismatch: expected {id}, got {}", resp.id);
        }
        Ok(resp.result)
    }
}

/// Read one NDJSON line of at most `max_bytes`. `Ok(None)` = clean EOF.
async fn read_capped_line<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>> {
    let mut buf = Vec::new();
    let n = (&mut *reader)
        .take(max_bytes as u64 + 1)
        .read_until(b'\n', &mut buf)
        .await?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > max_bytes && buf.last() != Some(&b'\n') {
        bail!("response line exceeds {max_bytes} bytes");
    }
    while matches!(buf.last(), Some(b'\n' | b'\r')) {
        buf.pop();
    }
    Ok(Some(buf))
}

/// The daemon is shedding load; callers should wait `retry_ms` (plus jitter) and retry.
#[derive(Debug, Clone, Copy)]
pub struct Busy {
    pub retry_ms: u64,
}

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "daemon busy, retry in {} ms", self.retry_ms)
    }
}

impl std::error::Error for Busy {}

/// Cheap jitter in `0..max` without a RNG dependency (per-process counter mixed with the clock).
fn jitter_ms(max: u64) -> u64 {
    static CTR: AtomicU64 = AtomicU64::new(0x9E37_79B9);
    let n = CTR.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    let mut x = n ^ t.rotate_left(17) ^ u64::from(std::process::id());
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    if max == 0 {
        0
    } else {
        x % max
    }
}

/// Exponential backoff with full jitter (half fixed, half random) so a fleet of
/// clients that lost the daemon together does not reconnect in lockstep.
#[derive(Debug, Clone)]
pub struct Backoff {
    base: std::time::Duration,
    max: std::time::Duration,
    attempt: u32,
}

impl Backoff {
    pub fn new(base: std::time::Duration, max: std::time::Duration) -> Self {
        Self {
            base,
            max,
            attempt: 0,
        }
    }

    /// Defaults suited to interactive clients: 100 ms doubling to 5 s.
    pub fn interactive() -> Self {
        Self::new(
            std::time::Duration::from_millis(100),
            std::time::Duration::from_secs(5),
        )
    }

    pub fn reset(&mut self) {
        self.attempt = 0;
    }

    pub fn attempts(&self) -> u32 {
        self.attempt
    }

    /// Next delay: `min(max, base * 2^attempt)`, jittered into `[d/2, d)`.
    pub fn next_delay(&mut self) -> std::time::Duration {
        let exp = self.base.saturating_mul(1u32 << self.attempt.min(16));
        let d = exp.min(self.max);
        self.attempt = self.attempt.saturating_add(1);
        let half = (d.as_millis() as u64) / 2;
        std::time::Duration::from_millis(half + jitter_ms(half.max(1)))
    }

    /// Delay honouring a server `Busy` hint (never shorter than the hint).
    pub fn busy_delay(&mut self, busy: Busy) -> std::time::Duration {
        self.next_delay()
            .max(std::time::Duration::from_millis(busy.retry_ms))
    }
}

impl Client {
    /// Connect, retrying with jittered exponential backoff until `deadline` elapses.
    pub async fn connect_retry(opts: ConnectOpts, deadline: Duration) -> Result<Self> {
        Self::connect_retry_as(opts, deadline, "client").await
    }

    /// Connect and identify as `client`, retrying with jittered backoff until `deadline` elapses.
    pub async fn connect_retry_as(
        opts: ConnectOpts,
        deadline: Duration,
        client: &str,
    ) -> Result<Self> {
        let start = std::time::Instant::now();
        let mut backoff = Backoff::interactive();
        loop {
            let err = match Self::connect(opts.clone()).await {
                Ok(mut c) => match c.hello(client).await {
                    Ok(_) => return Ok(c),
                    Err(e) => e,
                },
                Err(e) => e,
            };
            let wait = match err.downcast_ref::<Busy>() {
                Some(b) => backoff.busy_delay(*b),
                None => backoff.next_delay(),
            };
            if start.elapsed() + wait >= deadline {
                return Err(err.context(format!("gave up after {:?}", start.elapsed())));
            }
            tokio::time::sleep(wait).await;
        }
    }

    /// Handshake. Fails with `Busy` if the daemon shed this connection.
    pub async fn hello(&mut self, client: &str) -> Result<(u32, String, u32)> {
        match self
            .call(Command::Hello {
                client: client.into(),
            })
            .await?
        {
            CommandResult::Hello {
                protocol,
                daemon_version,
                pid,
                ready: true,
            } => Ok((protocol, daemon_version, pid)),
            CommandResult::Hello { ready: false, .. } => bail!("daemon not ready"),
            CommandResult::Error { message } => bail!("{message}"),
            other => bail!("unexpected hello reply: {other:?}"),
        }
    }
}

/// Run `ssh` with a remote local-forward helper and print connection hints.
pub fn ssh_tunnel_command(
    user_host: &str,
    local_port: u16,
    remote_port: u16,
) -> std::process::Command {
    let mut cmd = std::process::Command::new("ssh");
    cmd.arg("-N")
        .arg("-L")
        .arg(format!("{local_port}:127.0.0.1:{remote_port}"))
        .arg(user_host);
    cmd
}

#[cfg(test)]
mod backoff_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn backoff_grows_is_jittered_and_capped() {
        let mut b = Backoff::new(Duration::from_millis(100), Duration::from_secs(2));
        let ds: Vec<_> = (0..8).map(|_| b.next_delay()).collect();
        assert!(ds[0] >= Duration::from_millis(50) && ds[0] < Duration::from_millis(100));
        assert!(ds.iter().all(|d| *d < Duration::from_secs(2)));
        assert!(ds[7] >= Duration::from_secs(1));
        b.reset();
        assert_eq!(b.attempts(), 0);
    }

    #[test]
    fn busy_hint_is_a_floor() {
        let mut b = Backoff::interactive();
        assert!(b.busy_delay(Busy { retry_ms: 700 }) >= Duration::from_millis(700));
    }

    #[tokio::test]
    async fn read_capped_line_rejects_oversized_response() {
        let (mut writer, reader) = tokio::io::duplex(256);
        tokio::spawn(async move {
            let _ = writer.write_all(&[b'x'; 128]).await;
            let _ = writer.write_all(b"\n").await;
        });
        let mut br = BufReader::new(reader);
        let err = read_capped_line(&mut br, 64).await.unwrap_err();
        assert!(err.to_string().contains("exceeds 64 bytes"), "{err:#}");
    }

    #[tokio::test]
    async fn client_call_times_out_on_stalled_peer() {
        let (client_io, _peer_io) = tokio::io::duplex(256);
        let (r, w) = tokio::io::split(client_io);
        let mut client = Client {
            reader: BufReader::new(Box::new(r)),
            writer: Box::new(w),
            auth: None,
            io_timeout: Duration::from_millis(50),
        };
        let err = client.call(Command::DaemonStatus).await.unwrap_err();
        assert!(err.to_string().contains("timed out"), "{err:#}");
    }
}
