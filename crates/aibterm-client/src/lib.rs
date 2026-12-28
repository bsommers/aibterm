//! Client for talking to `aibtermd` over Unix socket or TCP.

pub mod daemon;
mod token;

use aibterm_core::{
    auth_token_path, decode_line, encode_line, socket_path, Command, CommandResult, Request,
    Response, MAX_LINE_BYTES, MAX_RESPONSE_LINE_BYTES, MAX_SWARM_AGENTS, PROTOCOL_VERSION,
};
use anyhow::{bail, Context, Result};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpStream, UnixStream};

/// Time allowed for a reply, on top of any wait the request itself asks for.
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
    /// How to reconnect; `None` for a client built from raw streams.
    opts: Option<ConnectOpts>,
    /// Set while a call is in flight and left set unless its own reply arrived:
    /// whatever the stream holds afterwards belongs to no later request.
    broken: bool,
}

impl Client {
    /// Connect over TCP if `opts.tcp` is set, else over the Unix socket.
    ///
    /// On the Unix socket only, and only when `opts` carries no token, the
    /// daemon's token file is used. A TCP peer never sees that file's content.
    pub async fn connect(opts: ConnectOpts) -> Result<Self> {
        let mut auth = opts.auth_token.clone();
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
            // Another user's process behind the socket must not get our token.
            // SAFETY: geteuid has no preconditions and cannot fail.
            if auth.is_none() && s.peer_cred()?.uid() == unsafe { libc::geteuid() } {
                // A daemon without `--listen` needs no token, so a token file
                // that cannot be trusted is ignored, not fatal. A daemon that
                // does need one refuses the request, and the caller sees that.
                auth = token::read(&auth_token_path()).unwrap_or(None);
            }
            Stream::Unix(s)
        };
        let (r, w) = stream.split().await;
        let mut client = Self::from_io(r, w, auth);
        client.opts = Some(opts);
        Ok(client)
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
            opts: None,
            broken: false,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.io_timeout = timeout;
        self
    }

    /// Replace a connection that can no longer be trusted.
    async fn reconnect(&mut self) -> Result<()> {
        let Some(opts) = self.opts.clone() else {
            bail!("connection to the daemon is unusable after a failed call");
        };
        let fresh = tokio::time::timeout(self.io_timeout, Self::connect(opts))
            .await
            .context("timed out reconnecting to the daemon")??;
        *self = fresh.with_timeout(self.io_timeout);
        Ok(())
    }

    /// Send one command and wait for its reply.
    ///
    /// The reply is allowed the base timeout plus the wait the command asks for.
    /// After a timeout or any other failed exchange the connection is dropped,
    /// and the next call opens a new one. The command is never replayed.
    pub async fn call(&mut self, cmd: Command) -> Result<CommandResult> {
        if self.broken {
            self.reconnect().await?;
        }
        let reply_timeout = self.io_timeout.saturating_add(requested_wait(&cmd));
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let req = Request {
            v: PROTOCOL_VERSION,
            id,
            auth: self.auth.clone(),
            cmd,
        };
        let bytes = encode_line(&req).map_err(|e| anyhow::anyhow!(e.to_string()))?;
        // The daemon drops the connection on a longer line, which would hide
        // the reason. Its limit does not count the newline.
        let size = bytes.len() - 1;
        if size > MAX_LINE_BYTES {
            bail!("request is {size} bytes once encoded; the limit is {MAX_LINE_BYTES} bytes");
        }
        self.broken = true;
        let sent = tokio::time::timeout(self.io_timeout, async {
            self.writer.write_all(&bytes).await?;
            self.writer.flush().await
        })
        .await
        .map_err(|_| timed_out("sending the request to", self.io_timeout))?;
        if let Err(write_err) = sent {
            // A daemon that sheds a connection says so and closes it, which
            // can happen before the request is written. Its answer, if one
            // is waiting, explains the failed write.
            let waiting = tokio::time::timeout(
                Duration::from_secs(1),
                read_capped_line(&mut self.reader, MAX_RESPONSE_LINE_BYTES),
            )
            .await;
            if let Ok(Ok(Some(line))) = waiting {
                let shed: Result<Response, _> = decode_line(&line);
                if let Ok(Response {
                    result: CommandResult::Busy { retry_ms },
                    ..
                }) = shed
                {
                    return Err(Busy { retry_ms }.into());
                }
            }
            return Err(write_err.into());
        }

        let Some(line) = tokio::time::timeout(
            reply_timeout,
            read_capped_line(&mut self.reader, MAX_RESPONSE_LINE_BYTES),
        )
        .await
        .map_err(|_| timed_out("waiting for a reply from", reply_timeout))??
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
        self.broken = false;
        Ok(resp.result)
    }
}

fn timed_out(doing: &str, after: Duration) -> anyhow::Error {
    anyhow::anyhow!(
        "timed out after {after:?} {doing} the daemon; the request may still have been carried out"
    )
}

/// How long the daemon is asked to wait before it answers `cmd`.
fn requested_wait(cmd: &Command) -> Duration {
    let ms = match cmd {
        Command::MailboxRecv { wait_ms, .. } => wait_ms.unwrap_or(0),
        // The daemon pauses `stagger_ms` between one agent and the next.
        Command::SwarmLaunch { spec } => {
            let agents = spec
                .agents
                .iter()
                .fold(0usize, |n, a| n.saturating_add(a.count.max(1)))
                .min(MAX_SWARM_AGENTS);
            spec.stagger_ms
                .saturating_mul(agents.saturating_sub(1) as u64)
        }
        _ => 0,
    };
    Duration::from_millis(ms)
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
            // A daemon that accepts and then stays silent must not outlast `deadline`.
            let left = deadline
                .saturating_sub(start.elapsed())
                .max(Duration::from_millis(100));
            let attempt = async {
                let mut c = Self::connect(opts.clone()).await?;
                c.hello(client).await?;
                anyhow::Ok(c)
            };
            let err = match tokio::time::timeout(left, attempt).await {
                Ok(Ok(c)) => return Ok(c),
                Ok(Err(e)) => e,
                Err(_) => timed_out("connecting to", left),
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
            opts: None,
            broken: false,
        };
        let err = client.call(Command::DaemonStatus).await.unwrap_err();
        assert!(err.to_string().contains("timed out"), "{err:#}");
        assert!(err.to_string().contains("may still have been"), "{err:#}");
        // With no way to reconnect, the old stream is refused, not reused.
        let err = client.call(Command::DaemonStatus).await.unwrap_err();
        assert!(err.to_string().contains("unusable"), "{err:#}");
    }

    #[tokio::test]
    async fn oversized_request_is_refused_before_it_is_sent() {
        let (client_io, mut peer_io) = tokio::io::duplex(4 * MAX_LINE_BYTES);
        let (r, w) = tokio::io::split(client_io);
        let mut client =
            Client::from_io(Box::new(r), Box::new(w), None).with_timeout(Duration::from_millis(50));
        let send = |body: String| Command::MailboxSend {
            to: aibterm_core::AgentAddr::named("a"),
            msg: aibterm_core::MailMessage {
                from: None,
                subject: "s".into(),
                body,
                ttl_secs: None,
                max_deliveries: None,
            },
        };
        // Within the body limit, but every line break takes two bytes.
        let err = client
            .call(send("\n".repeat(512 * 1024)))
            .await
            .unwrap_err();
        let text = err.to_string();
        assert!(text.contains("the limit is 1048576 bytes"), "{text}");
        // The connection is still usable, and only the next request reaches it.
        let err = client.call(Command::DaemonStatus).await.unwrap_err();
        assert!(err.to_string().contains("timed out"), "{err:#}");
        drop(client);
        let mut sent = Vec::new();
        peer_io.read_to_end(&mut sent).await.unwrap();
        assert!(sent.len() < 200, "{} bytes were sent", sent.len());
        assert!(String::from_utf8(sent).unwrap().contains("daemon_status"));
    }

    #[test]
    fn requested_wait_follows_the_command() {
        let recv = |wait_ms| Command::MailboxRecv {
            agent: aibterm_core::AgentAddr::named("a"),
            wait_ms,
            lease_ms: Some(90_000),
        };
        assert_eq!(requested_wait(&recv(None)), Duration::ZERO);
        assert_eq!(requested_wait(&recv(Some(30_000))), Duration::from_secs(30));
        let spec = aibterm_core::SwarmSpec::from_toml_str(
            "[swarm]\nstagger_ms = 2000\n[[agents]]\nid = \"a\"\ncount = 3\n[[agents]]\nid = \"b\"\n",
        )
        .unwrap();
        assert_eq!(
            requested_wait(&Command::SwarmLaunch { spec }),
            Duration::from_secs(6)
        );
        assert_eq!(requested_wait(&Command::DaemonStatus), Duration::ZERO);
    }
}
