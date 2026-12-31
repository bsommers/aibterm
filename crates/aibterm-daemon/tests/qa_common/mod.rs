//! Shared harness for the `qa_*` daemon tests: isolated daemon, typed and raw clients.
#![allow(dead_code)]

use aibterm_client::{Client, ConnectOpts};
use aibterm_core::*;
use std::path::{Path, PathBuf};
use std::process::{Child, Command as ProcessCommand, Stdio};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

pub const LIMIT: Duration = Duration::from_secs(20);

pub struct Daemon {
    pub child: Child,
    pub sock: PathBuf,
    pub home: tempfile::TempDir,
    env: Vec<(String, String)>,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.sigkill();
    }
}

fn launch(home: &Path, sock: &Path, env: &[(String, String)], args: &[&str]) -> Child {
    let mut cmd = ProcessCommand::new(env!("CARGO_BIN_EXE_aibtermd"));
    for k in [
        "AIBTERM_LISTEN",
        "AIBTERM_TOKEN",
        "AIBTERM_TOKEN_FILE",
        "AIBTERM_SCOPED_TOKENS",
        "AIBTERM_SCOPED_TOKENS_FILE",
        "AIBTERM_NO_RESTORE",
        "AIBTERM_LOG_FILE",
        "AIBTERM_MAX_CONNECTIONS",
    ] {
        cmd.env_remove(k);
    }
    let mut child = cmd
        .env("AIBTERM_HOME", home)
        .env("AIBTERM_SOCK", sock)
        .env("SHELL", "/bin/sh")
        .env("RUST_LOG", "error")
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn aibtermd");
    let deadline = Instant::now() + LIMIT;
    // Connect, not `exists()`: a stale socket file survives SIGKILL.
    while std::os::unix::net::UnixStream::connect(sock).is_err() {
        if let Some(status) = child.try_wait().expect("check daemon") {
            panic!("daemon exited during startup: {status}");
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("daemon startup timed out");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child
}

impl Daemon {
    pub fn start() -> Self {
        Self::start_with(&[])
    }

    pub fn start_with(env: &[(&str, &str)]) -> Self {
        Self::start_in(tempfile::tempdir().expect("tmpdir"), env)
    }

    /// Start on a pre-seeded home directory.
    pub fn start_in(home: tempfile::TempDir, env: &[(&str, &str)]) -> Self {
        let sock = home.path().join("d.sock");
        let env: Vec<(String, String)> = env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let child = launch(home.path(), &sock, &env, &[]);
        Self {
            child,
            sock,
            home,
            env,
        }
    }

    pub fn path(&self) -> &Path {
        self.home.path()
    }

    pub fn sigkill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// SIGTERM and wait for exit; `false` if it did not exit in `within`.
    pub fn sigterm(&mut self, within: Duration) -> bool {
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        let deadline = Instant::now() + within;
        while Instant::now() < deadline {
            if self.child.try_wait().expect("try_wait").is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// Sends `signal` to the daemon process.
    pub fn signal(&self, signal: i32) {
        unsafe { libc::kill(self.child.id() as i32, signal) };
    }

    /// For the next start.
    pub fn set_env(&mut self, name: &str, value: &str) {
        self.env.push((name.into(), value.into()));
    }

    pub fn restart(&mut self, args: &[&str]) {
        self.sigkill();
        self.child = launch(self.home.path(), &self.sock, &self.env, args);
    }

    pub async fn client(&self) -> Client {
        self.client_as(None).await
    }

    pub async fn client_as(&self, token: Option<&str>) -> Client {
        Client::connect(ConnectOpts {
            unix: Some(self.sock.clone()),
            tcp: None,
            auth_token: token.map(str::to_string),
        })
        .await
        .expect("connect")
    }

    pub async fn raw(&self) -> Raw {
        let s = tokio::net::UnixStream::connect(&self.sock)
            .await
            .expect("raw connect");
        let (r, w) = s.into_split();
        Raw {
            r: BufReader::new(r),
            w,
        }
    }

    pub async fn assert_healthy(&self) {
        let mut c = self.client().await;
        let r = call(&mut c, Command::DaemonHealth).await;
        assert!(matches!(r, CommandResult::DaemonHealth(_)), "{r:?}");
    }
}

pub struct Raw {
    pub r: BufReader<OwnedReadHalf>,
    pub w: OwnedWriteHalf,
}

impl Raw {
    pub async fn send(&mut self, bytes: &[u8]) {
        tokio::time::timeout(LIMIT, self.w.write_all(bytes))
            .await
            .expect("raw write timed out")
            .expect("raw write");
    }

    /// Next response line; `None` on EOF or reset.
    pub async fn line(&mut self) -> Option<Response> {
        let mut line = String::new();
        let n = tokio::time::timeout(LIMIT, self.r.read_line(&mut line))
            .await
            .expect("raw read timed out");
        match n {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(serde_json::from_str(&line).expect("well-formed response")),
        }
    }
}

pub async fn call(c: &mut Client, cmd: Command) -> CommandResult {
    tokio::time::timeout(LIMIT, c.call(cmd))
        .await
        .expect("call timed out")
        .expect("transport")
}

pub fn is_error(r: &CommandResult) -> bool {
    matches!(r, CommandResult::Error { .. })
}

pub fn tmp() -> String {
    std::env::temp_dir().display().to_string()
}

pub fn create_cmd(shell: &str, cols: u16, rows: u16) -> Command {
    Command::SessionCreate {
        cwd: tmp(),
        cols,
        rows,
        shell: Some(shell.into()),
    }
}

pub async fn shell(c: &mut Client) -> SessionId {
    match call(c, create_cmd("/bin/sh", 80, 24)).await {
        CommandResult::Session(s) => s.id,
        other => panic!("create: {other:?}"),
    }
}

pub async fn sessions(c: &mut Client) -> Vec<SessionInfo> {
    match call(c, Command::SessionList).await {
        CommandResult::SessionList { sessions } => sessions,
        other => panic!("{other:?}"),
    }
}

pub async fn screen_text(c: &mut Client, id: SessionId) -> String {
    match call(
        c,
        Command::SessionReadScreen {
            id,
            mode: ScreenMode::Plain,
            since_generation: None,
        },
    )
    .await
    {
        CommandResult::Screen { text, .. } => text,
        other => panic!("{other:?}"),
    }
}

pub async fn wait_screen(c: &mut Client, id: SessionId, needle: &str) {
    let deadline = Instant::now() + LIMIT;
    loop {
        let text = screen_text(c, id).await;
        if text.contains(needle) {
            return;
        }
        assert!(Instant::now() < deadline, "no {needle:?} in {text:?}");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

pub async fn write(c: &mut Client, id: SessionId, data: &str) -> CommandResult {
    call(
        c,
        Command::SessionWrite {
            id,
            data: data.into(),
        },
    )
    .await
}

/// Write an executable `#!/bin/sh` script (usable as `SessionCreate.shell`).
pub fn script(dir: &Path, name: &str, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).expect("script");
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    p.display().to_string()
}

pub fn msg(subject: &str, body: &str) -> MailMessage {
    MailMessage {
        subject: subject.into(),
        body: body.into(),
        from: None,
        ttl_secs: None,
        max_deliveries: None,
    }
}

pub async fn checkpoint(c: &mut Client, id: SessionId, label: &str) -> CheckpointId {
    match call(
        c,
        Command::CheckpointCreate {
            session_id: id,
            label: label.into(),
            agent_meta: AgentMeta::default(),
        },
    )
    .await
    {
        CommandResult::Checkpoint(i) => i.id,
        other => panic!("{other:?}"),
    }
}

pub async fn list(c: &mut Client, session_id: Option<SessionId>) -> Vec<CheckpointInfo> {
    match call(c, Command::CheckpointList { session_id }).await {
        CommandResult::CheckpointList { checkpoints } => checkpoints,
        other => panic!("{other:?}"),
    }
}

pub async fn gc(c: &mut Client, keep: usize, max_age_secs: Option<u64>) -> CheckpointGcResult {
    match call(
        c,
        Command::CheckpointGc {
            max_per_session: keep,
            max_age_secs,
        },
    )
    .await
    {
        CommandResult::CheckpointGc(r) => r,
        other => panic!("{other:?}"),
    }
}

pub fn seeded(journal: &str) -> Daemon {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("sessions.json"), journal).unwrap();
    Daemon::start_in(home, &[])
}

pub const TRUNCATED: &str = r#"{"schema_version":1,"saved_at":"x","sessions":[{"id":"#;

pub const FUTURE: &str = r#"{"schema_version":99,"saved_at":"x","sessions":[]}"#;

pub fn to(name: &str) -> AgentAddr {
    AgentAddr::named(name)
}

pub async fn send_msg(c: &mut Client, agent: &str, m: MailMessage) -> MailEnvelope {
    match call(
        c,
        Command::MailboxSend {
            to: to(agent),
            msg: m,
        },
    )
    .await
    {
        CommandResult::Mail(e) => e,
        other => panic!("send: {other:?}"),
    }
}

pub async fn send(c: &mut Client, agent: &str, subject: &str) -> MailEnvelope {
    send_msg(c, agent, msg(subject, "body")).await
}

pub async fn recv(c: &mut Client, agent: &str, lease_ms: Option<u64>) -> Option<MailEnvelope> {
    recv_wait(c, agent, 0, lease_ms).await
}

pub async fn recv_wait(
    c: &mut Client,
    agent: &str,
    wait_ms: u64,
    lease_ms: Option<u64>,
) -> Option<MailEnvelope> {
    match call(
        c,
        Command::MailboxRecv {
            agent: to(agent),
            wait_ms: Some(wait_ms),
            lease_ms,
        },
    )
    .await
    {
        CommandResult::Mail(e) => Some(e),
        CommandResult::MailEmpty => None,
        other => panic!("recv: {other:?}"),
    }
}

pub async fn ack(c: &mut Client, e: &MailEnvelope) -> CommandResult {
    call(
        c,
        Command::MailboxAck {
            id: e.id.clone(),
            lease_token: e.lease_token.clone(),
        },
    )
    .await
}

pub fn resize(id: SessionId, cols: u16, rows: u16) -> Command {
    Command::SessionResize {
        id,
        cols,
        rows,
        cell_width_px: 0,
        cell_height_px: 0,
    }
}

pub async fn info(c: &mut aibterm_client::Client, id: SessionId) -> SessionInfo {
    sessions(c)
        .await
        .into_iter()
        .find(|s| s.id == id)
        .expect("session listed")
}

pub async fn wait_dead(c: &mut aibterm_client::Client, id: SessionId) {
    let deadline = Instant::now() + LIMIT;
    while info(c, id).await.alive {
        assert!(Instant::now() < deadline, "session never marked dead");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

/// Session running `body`, returned once the script has printed `READY`.
pub async fn scripted(d: &Daemon, c: &mut aibterm_client::Client, body: &str) -> SessionId {
    let path = script(d.path(), "child.sh", body);
    match call(c, create_cmd(&path, 80, 24)).await {
        CommandResult::Session(s) => {
            wait_screen(c, s.id, "READY").await;
            s.id
        }
        other => panic!("{other:?}"),
    }
}

pub const DEAF: &str = "stty raw -echo; echo READY; exec sleep 15";

pub async fn spawn_agent(
    c: &mut aibterm_client::Client,
    policy: AgentRestartPolicy,
    command: String,
) -> SessionId {
    let r = call(
        c,
        Command::HarnessSpawn {
            kind: HarnessKind::Shell,
            opts: HarnessOpts {
                cwd: Some(tmp()),
                args: vec!["-c".into(), command],
                agent_meta: AgentMeta {
                    restart_policy: policy,
                    ..Default::default()
                },
                ..Default::default()
            },
        },
    )
    .await;
    match r {
        CommandResult::Session(s) => s.id,
        other => panic!("{other:?}"),
    }
}

pub fn runs(log: &Path) -> usize {
    std::fs::read_to_string(log).map_or(0, |s| s.lines().count())
}
