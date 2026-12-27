//! QA: the client against a misbehaving fake daemon on a temporary socket.

use aibterm_client::{Backoff, Busy, Client, ConnectOpts};
use aibterm_core::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

struct Sock(PathBuf);

impl Sock {
    fn new() -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("aqc{}-{n}.sock", std::process::id()));
        let _ = std::fs::remove_file(&p);
        Self(p)
    }
    fn opts(&self) -> ConnectOpts {
        ConnectOpts {
            unix: Some(self.0.clone()),
            tcp: None,
            auth_token: Some("tok".into()),
        }
    }
    fn listen(&self) -> UnixListener {
        UnixListener::bind(&self.0).unwrap()
    }
}

impl Drop for Sock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

struct Peer(BufReader<UnixStream>);

impl Peer {
    async fn accept(l: &UnixListener) -> Self {
        Self(BufReader::new(l.accept().await.unwrap().0))
    }
    async fn request(&mut self) -> Request {
        let mut line = String::new();
        self.0.read_line(&mut line).await.unwrap();
        decode_line(line.trim_end().as_bytes()).unwrap()
    }
    async fn send(&mut self, bytes: &[u8]) {
        let _ = self.0.get_mut().write_all(bytes).await;
    }
    async fn reply(&mut self, id: u64, result: CommandResult) {
        let line = encode_line(&Response::ok(id, result)).unwrap();
        self.send(&line).await;
    }
}

/// One-shot server: read a request, then send `make(id)` and close.
async fn against(
    make: impl FnOnce(u64) -> Vec<u8> + Send + 'static,
) -> anyhow::Result<CommandResult> {
    let sock = Sock::new();
    let listener = sock.listen();
    let server = tokio::spawn(async move {
        let mut peer = Peer::accept(&listener).await;
        let req = peer.request().await;
        assert_eq!(
            (req.v, req.auth.as_deref()),
            (PROTOCOL_VERSION, Some("tok"))
        );
        let bytes = make(req.id);
        peer.send(&bytes).await;
    });
    let mut client = Client::connect(sock.opts())
        .await
        .unwrap()
        .with_timeout(Duration::from_secs(10));
    let out = client.call(Command::DaemonStatus).await;
    drop(client);
    server.await.unwrap();
    out
}

fn line(id: u64, result: CommandResult) -> Vec<u8> {
    encode_line(&Response::ok(id, result)).unwrap()
}

#[tokio::test]
async fn bad_replies_become_errors_with_a_cause() {
    let err = against(|_| Vec::new()).await.unwrap_err();
    assert!(err.to_string().contains("closed"), "{err:#}");
    let err = against(|id| line(id, CommandResult::Empty)[..10].to_vec())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("decode"), "{err:#}");
    assert!(against(|_| b"\n".to_vec()).await.is_err());
    assert!(against(|_| b"HTTP/1.1 400\r\n".to_vec()).await.is_err());
    let err = against(|id| line(id + 1, CommandResult::Empty))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("mismatch"), "{err:#}");
    let err = against(|_| line(0, CommandResult::Busy { retry_ms: 9 }))
        .await
        .unwrap_err();
    assert_eq!(err.downcast_ref::<Busy>().map(|b| b.retry_ms), Some(9));
}

#[tokio::test]
async fn reply_line_cap_is_enforced() {
    let err = against(|_| vec![b'x'; MAX_RESPONSE_LINE_BYTES + 2])
        .await
        .unwrap_err();
    assert!(err.to_string().contains("exceeds"), "{err:#}");
    // A large reply under the cap still arrives.
    let text = "y".repeat(8 * 1024 * 1024);
    let got = against(move |id| line(id, CommandResult::Help { text }))
        .await
        .unwrap();
    assert!(matches!(got, CommandResult::Help { text } if text.len() == 8 * 1024 * 1024));
}

fn hello(protocol: u32) -> CommandResult {
    CommandResult::Hello {
        protocol,
        daemon_version: "fake".into(),
        pid: 1,
        ready: true,
    }
}

#[tokio::test]
async fn connect_retry_waits_for_a_late_server_and_rides_out_busy() {
    let sock = Sock::new();
    let path = sock.0.clone();
    let server = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        let listener = UnixListener::bind(path).unwrap();
        let mut peer = Peer::accept(&listener).await;
        peer.request().await;
        peer.reply(0, CommandResult::Busy { retry_ms: 100 }).await;
        let mut peer = Peer::accept(&listener).await;
        let req = peer.request().await;
        assert!(matches!(req.cmd, Command::Hello { .. }));
        peer.reply(req.id, hello(PROTOCOL_VERSION)).await;
    });
    let got = Client::connect_retry(sock.opts(), Duration::from_secs(10)).await;
    assert!(got.is_ok(), "{:#}", got.err().unwrap());
    server.await.unwrap();
}

#[tokio::test]
async fn connect_retry_gives_up_near_its_deadline() {
    let sock = Sock::new();
    let start = Instant::now();
    let err = Client::connect_retry(sock.opts(), Duration::from_millis(600))
        .await
        .err()
        .expect("no server");
    assert!(err.to_string().contains("gave up"), "{err:#}");
    assert!(start.elapsed() < Duration::from_secs(3));
}

#[test]
fn backoff_delays_stay_within_bounds() {
    let (base, max) = (Duration::from_millis(10), Duration::from_millis(500));
    let mut b = Backoff::new(base, max);
    for attempt in 0..200u32 {
        let want = base.saturating_mul(1 << attempt.min(16)).min(max);
        let d = b.next_delay();
        assert!(d >= want / 2 && d < want, "attempt {attempt}: {d:?}");
    }
    assert_eq!(b.attempts(), 200);
    b.reset();
    assert!(b.next_delay() < base);
    for (base, max) in [
        (Duration::ZERO, Duration::ZERO),
        (Duration::MAX, Duration::MAX),
        (Duration::from_secs(10), Duration::from_secs(1)),
    ] {
        let mut b = Backoff::new(base, max);
        for _ in 0..40 {
            assert!(b.next_delay() <= max);
        }
    }
    let mut b = Backoff::new(base, max);
    let hint = Busy { retry_ms: u64::MAX };
    assert_eq!(b.busy_delay(hint), Duration::from_millis(u64::MAX));
}
