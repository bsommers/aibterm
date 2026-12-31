//! Integration: spawn daemon on temp socket, create session, write, read, kill.

use aibterm_client::{Client, ConnectOpts};
use aibterm_core::*;
use std::path::PathBuf;
use std::process::{Child, Command as ProcessCommand, Stdio};
use std::time::Duration;

struct DaemonGuard {
    child: Child,
    sock: PathBuf,
    _home: tempfile::TempDir,
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.sock);
    }
}

// A freshly linked binary can take several seconds to start when the
// entire suite launches daemons concurrently. Fail fast on process exit.
fn wait_for_socket(child: &mut Child, sock: &std::path::Path) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !sock.exists() {
        if let Some(status) = child.try_wait().expect("check daemon startup") {
            panic!("daemon exited before creating {}: {status}", sock.display());
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("daemon startup timed out waiting for {}", sock.display());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn start_daemon() -> DaemonGuard {
    start_daemon_env(&[])
}

fn start_daemon_env(extra: &[(&str, &str)]) -> DaemonGuard {
    let home = tempfile::tempdir().expect("tmpdir");
    let sock = home.path().join("aibtermd.sock");
    let bin = env!("CARGO_BIN_EXE_aibtermd");
    let mut child = ProcessCommand::new(bin)
        .env("AIBTERM_HOME", home.path())
        .env("AIBTERM_SOCK", &sock)
        .env("RUST_LOG", "error")
        .envs(extra.iter().copied())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn aibtermd");

    // Wait for socket
    wait_for_socket(&mut child, &sock);

    DaemonGuard {
        child,
        sock,
        _home: home,
    }
}

#[tokio::test]
async fn create_write_screen_kill() {
    let guard = start_daemon();
    let mut client = connect(&guard).await;

    let status = client.call(Command::DaemonStatus).await.unwrap();
    assert!(matches!(status, CommandResult::DaemonStatus(_)));

    let help = client.call(Command::Help).await.unwrap();
    match help {
        CommandResult::Help { text } => assert!(text.contains("SSH")),
        other => panic!("expected help, got {other:?}"),
    }

    let cwd = std::env::temp_dir().display().to_string();
    let created = client
        .call(Command::SessionCreate {
            cwd,
            cols: 60,
            rows: 20,
            shell: Some("/bin/sh".into()),
        })
        .await
        .unwrap();
    let id = match created {
        CommandResult::Session(s) => s.id,
        CommandResult::Error { message } => panic!("{message}"),
        other => panic!("unexpected {other:?}"),
    };

    client
        .call(Command::SessionWrite {
            id,
            data: "printf '\\033[32maibterm-ok\\033[0m\\n'\n".into(),
        })
        .await
        .unwrap();

    tokio::time::sleep(Duration::from_millis(400)).await;

    let screen = client
        .call(Command::SessionReadScreen {
            id,
            mode: ScreenMode::Styled,
            since_generation: None,
        })
        .await
        .unwrap();
    match screen {
        CommandResult::Screen {
            text,
            styled,
            generation,
            ..
        } => {
            assert!(
                text.contains("aibterm-ok") || text.contains("printf"),
                "screen was: {text:?}"
            );
            let styled = styled.expect("styled screen expected");
            assert!(!styled.rows.is_empty());
            assert!(generation > 0);
            let has_colored_span = styled
                .rows
                .iter()
                .flat_map(|r| r.spans.iter())
                .any(|s| s.fg.is_some());
            assert!(has_colored_span, "expected at least one ANSI-colored span");
        }
        other => panic!("unexpected {other:?}"),
    }

    client
        .call(Command::SessionScroll {
            id,
            action: ScrollAction::Top,
        })
        .await
        .unwrap();
    client
        .call(Command::SessionScroll {
            id,
            action: ScrollAction::Bottom,
        })
        .await
        .unwrap();

    // mailbox
    client
        .call(Command::MailboxSend {
            to: AgentAddr::session(id),
            msg: MailMessage {
                subject: "ping".into(),
                body: "hello".into(),
                from: None,
                ttl_secs: None,
                max_deliveries: None,
            },
        })
        .await
        .unwrap();
    let mail = client
        .call(Command::MailboxRecv {
            agent: AgentAddr::session(id),
            wait_ms: Some(100),
            lease_ms: None,
        })
        .await
        .unwrap();
    assert!(matches!(mail, CommandResult::Mail(_)));

    // checkpoint create + restore
    let cp = client
        .call(Command::CheckpointCreate {
            session_id: id,
            label: "itest".into(),
            agent_meta: AgentMeta::default(),
        })
        .await
        .unwrap();
    let cp_id = match cp {
        CommandResult::Checkpoint(info) => info.id,
        other => panic!("unexpected {other:?}"),
    };
    let restored = client
        .call(Command::CheckpointRestore {
            checkpoint_id: cp_id,
        })
        .await
        .unwrap();
    let restored_id = match restored {
        CommandResult::Session(s) => s.id,
        other => panic!("unexpected restore {other:?}"),
    };

    // layout save/load
    let layout = client
        .call(Command::LayoutAuto {
            mode: AutoLayoutMode::Tile,
        })
        .await
        .unwrap();
    assert!(matches!(layout, CommandResult::Layout(_)));
    client
        .call(Command::LayoutSave {
            name: "itest".into(),
        })
        .await
        .unwrap();
    let loaded = client
        .call(Command::LayoutLoad {
            name: "itest".into(),
        })
        .await
        .unwrap();
    assert!(matches!(loaded, CommandResult::Layout(_)));

    // harness spawn (shell always available)
    let harnessed = client
        .call(Command::HarnessSpawn {
            kind: HarnessKind::Shell,
            opts: HarnessOpts {
                cwd: Some(std::env::temp_dir().display().to_string()),
                cols: Some(40),
                rows: Some(12),
                ..Default::default()
            },
        })
        .await
        .unwrap();
    assert!(matches!(harnessed, CommandResult::Session(_)));

    client.call(Command::SessionKill { id }).await.unwrap();
    let _ = client.call(Command::SessionKill { id: restored_id }).await;
}

#[tokio::test]
async fn vim_escape_and_exit() {
    if !matches!(
        ProcessCommand::new("vim").arg("--version").output(),
        Ok(out) if out.status.success()
    ) {
        return;
    }
    let guard = start_daemon();
    let mut client = connect(&guard).await;

    let cwd = std::env::temp_dir().display().to_string();
    let created = client
        .call(Command::SessionCreate {
            cwd,
            cols: 80,
            rows: 24,
            shell: Some("/bin/sh".into()),
        })
        .await
        .unwrap();
    let id = match created {
        CommandResult::Session(s) => s.id,
        other => panic!("unexpected {other:?}"),
    };

    client
        .call(Command::SessionWrite {
            id,
            data: "vim -Nu NONE -i NONE\r".into(),
        })
        .await
        .unwrap();

    // Wait until vim enters alternate screen.
    let mut in_alt = false;
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if let CommandResult::Screen {
            styled: Some(s), ..
        } = client
            .call(Command::SessionReadScreen {
                id,
                mode: ScreenMode::Styled,
                since_generation: None,
            })
            .await
            .unwrap()
        {
            if s.alt_screen {
                in_alt = true;
                break;
            }
        }
    }
    assert!(in_alt, "vim did not enter alternate screen");

    // Enter Insert mode (`i`), type text, press Escape via SessionKey, then `:q!` + Enter.
    let send_key = |key: TermKey, utf8: Option<&str>| TerminalKeyEvent {
        key,
        action: KeyAction::Press,
        mods: KeyMods::default(),
        utf8: utf8.map(str::to_string),
        unshifted_codepoint: utf8.and_then(|s| s.chars().next()),
        option_as_alt: true,
    };

    client
        .call(Command::SessionKey {
            id,
            event: send_key(TermKey::I, Some("i")),
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    client
        .call(Command::SessionWrite {
            id,
            data: "hello-vim".into(),
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;

    let screen = client
        .call(Command::SessionReadScreen {
            id,
            mode: ScreenMode::Plain,
            since_generation: None,
        })
        .await
        .unwrap();
    match screen {
        CommandResult::Screen { text, .. } => {
            assert!(text.contains("hello-vim"), "vim insert failed: {text:?}");
        }
        other => panic!("unexpected {other:?}"),
    }

    client
        .call(Command::SessionKey {
            id,
            event: send_key(TermKey::Escape, None),
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;
    client
        .call(Command::SessionWrite {
            id,
            data: ":q!".into(),
        })
        .await
        .unwrap();
    client
        .call(Command::SessionKey {
            id,
            event: send_key(TermKey::Enter, None),
        })
        .await
        .unwrap();

    // Wait until vim exits alternate screen back to /bin/sh.
    let mut exited_alt = false;
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if let CommandResult::Screen {
            styled: Some(s), ..
        } = client
            .call(Command::SessionReadScreen {
                id,
                mode: ScreenMode::Styled,
                since_generation: None,
            })
            .await
            .unwrap()
        {
            if !s.alt_screen {
                exited_alt = true;
                break;
            }
        }
    }
    assert!(exited_alt, "vim did not exit on Esc -> :q!");

    client
        .call(Command::SessionWrite {
            id,
            data: "echo VIM_EXITED_OK\r".into(),
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;

    let final_screen = client
        .call(Command::SessionReadScreen {
            id,
            mode: ScreenMode::Plain,
            since_generation: None,
        })
        .await
        .unwrap();
    match final_screen {
        CommandResult::Screen { text, .. } => {
            assert!(
                text.contains("VIM_EXITED_OK"),
                "shell prompt did not receive echo after vim exit: {text:?}"
            );
        }
        other => panic!("unexpected {other:?}"),
    }

    let _ = client.call(Command::SessionKill { id }).await;
}

// ---- Phase 0 hardening tests ----

// The socket path can appear between bind and listen. Retry only this
// transport race, without sending Hello before auth and overload tests.
async fn connect_raw(options: ConnectOpts) -> anyhow::Result<Client> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        match Client::connect(options.clone()).await {
            Err(err)
                if tokio::time::Instant::now() < deadline
                    && err
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::ConnectionRefused) =>
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            result => return result,
        }
    }
}

async fn connect(g: &DaemonGuard) -> Client {
    connect_raw(opts(g)).await.expect("connect")
}

#[tokio::test]
async fn layout_names_reject_traversal() {
    let guard = start_daemon();
    let mut client = connect(&guard).await;
    for bad in ["../../evil", "/abs/path", "a/b", ".hidden", ""] {
        let r = client
            .call(Command::LayoutSave { name: bad.into() })
            .await
            .unwrap();
        assert!(
            matches!(r, CommandResult::Error { .. }),
            "save {bad:?}: {r:?}"
        );
        let r = client
            .call(Command::LayoutLoad { name: bad.into() })
            .await
            .unwrap();
        assert!(
            matches!(r, CommandResult::Error { .. }),
            "load {bad:?}: {r:?}"
        );
    }
    let r = client
        .call(Command::LayoutSave {
            name: "good-1".into(),
        })
        .await
        .unwrap();
    assert!(matches!(r, CommandResult::Layout(_)), "{r:?}");
}

#[tokio::test]
async fn oversized_line_closes_connection_but_daemon_survives() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let guard = start_daemon();
    let mut raw = tokio::net::UnixStream::connect(&guard.sock).await.unwrap();
    let chunk = vec![b'x'; 256 * 1024];
    // 2 MiB with no newline: exceeds MAX_LINE_BYTES.
    let mut write_failed = false;
    for _ in 0..8 {
        if raw.write_all(&chunk).await.is_err() {
            write_failed = true;
            break;
        }
    }
    if !write_failed {
        let mut buf = [0u8; 64];
        let read = tokio::time::timeout(Duration::from_secs(5), raw.read(&mut buf))
            .await
            .expect("daemon must close connection after oversized line");
        assert!(
            matches!(read, Ok(0) | Err(_)),
            "expected EOF or reset after oversized line, got {read:?}"
        );
    }
    drop(raw);
    let mut client = connect(&guard).await;
    let r = client.call(Command::DaemonStatus).await.unwrap();
    assert!(matches!(r, CommandResult::DaemonStatus(_)));
}

#[test]
fn second_daemon_on_same_socket_refuses_and_first_survives() {
    let guard = start_daemon();
    let bin = env!("CARGO_BIN_EXE_aibtermd");
    let status = ProcessCommand::new(bin)
        .env("AIBTERM_HOME", guard._home.path())
        .env("AIBTERM_SOCK", &guard.sock)
        .env("RUST_LOG", "error")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("run second daemon");
    assert!(!status.success(), "second daemon must exit non-zero");
    assert!(guard.sock.exists(), "first daemon's socket must remain");
}

#[tokio::test]
async fn corrupt_checkpoint_does_not_break_listing() {
    let guard = start_daemon();
    let mut client = connect(&guard).await;
    std::fs::write(
        guard._home.path().join("checkpoints/junk.json"),
        b"{truncated",
    )
    .unwrap();
    let r = client
        .call(Command::CheckpointList { session_id: None })
        .await
        .unwrap();
    assert!(matches!(r, CommandResult::CheckpointList { .. }), "{r:?}");
}

#[tokio::test]
async fn wrong_protocol_version_is_rejected() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let guard = start_daemon();
    let raw = tokio::net::UnixStream::connect(&guard.sock).await.unwrap();
    let (r, mut w) = raw.into_split();
    let req = Request {
        v: 999,
        id: 7,
        auth: None,
        cmd: Command::DaemonStatus,
    };
    w.write_all(&encode_line(&req).unwrap()).await.unwrap();
    let mut line = String::new();
    BufReader::new(r).read_line(&mut line).await.unwrap();
    assert!(line.contains("unsupported protocol version"), "{line}");
}

#[tokio::test]
async fn sigterm_removes_socket() {
    let mut guard = start_daemon();
    // The socket file exists before the daemon handles signals: wait for an answer.
    let mut client = connect(&guard).await;
    client.call(Command::DaemonStatus).await.unwrap();
    drop(client);
    let pid = guard.child.id() as i32;
    unsafe { libc::kill(pid, libc::SIGTERM) };
    for _ in 0..50 {
        if !guard.sock.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!guard.sock.exists(), "socket should be removed on SIGTERM");
    let status = guard.child.wait().expect("wait for the daemon");
    assert!(
        status.success(),
        "daemon exit status after SIGTERM: {status}"
    );
}

#[tokio::test]
async fn shutdown_command_stops_daemon_and_removes_socket() {
    let mut guard = start_daemon();
    let opts = ConnectOpts {
        unix: Some(guard.sock.clone()),
        tcp: None,
        auth_token: None,
    };
    let before = aibterm_client::daemon::stop(&opts, Duration::from_secs(8))
        .await
        .expect("stop")
        .expect("daemon was running");
    assert_eq!(before.pid, guard.child.id());
    assert!(!guard.sock.exists(), "socket removed after shutdown");
    // Stopping again is a no-op.
    assert!(aibterm_client::daemon::stop(&opts, Duration::from_secs(1))
        .await
        .unwrap()
        .is_none());
    let _ = guard.child.wait();
}

fn opts(g: &DaemonGuard) -> ConnectOpts {
    ConnectOpts {
        unix: Some(g.sock.clone()),
        tcp: None,
        auth_token: None,
    }
}

async fn new_shell(c: &mut Client) -> SessionId {
    match c
        .call(Command::SessionCreate {
            cwd: std::env::temp_dir().display().to_string(),
            cols: 40,
            rows: 10,
            shell: Some("/bin/sh".into()),
        })
        .await
        .unwrap()
    {
        CommandResult::Session(s) => s.id,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn hello_reports_protocol_and_ready() {
    let g = start_daemon();
    let mut c = connect(&g).await;
    let (proto, ver, pid) = c.hello("test").await.unwrap();
    assert_eq!(proto, PROTOCOL_VERSION);
    assert!(!ver.is_empty() && pid > 0);
}

#[tokio::test]
async fn since_generation_returns_unchanged_and_batch_reports_gone() {
    let g = start_daemon();
    let mut c = connect(&g).await;
    let id = new_shell(&mut c).await;
    c.call(Command::SessionWrite {
        id,
        data: "echo gen-test\n".into(),
    })
    .await
    .unwrap();
    // Wait for output to settle, then the same generation must come back as Unchanged.
    let mut generation = 0;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if let CommandResult::Screen {
            generation: gn,
            text,
            ..
        } = c
            .call(Command::SessionReadScreen {
                id,
                mode: ScreenMode::Plain,
                since_generation: None,
            })
            .await
            .unwrap()
        {
            if text.contains("gen-test") {
                generation = gn;
                break;
            }
        }
    }
    assert!(generation > 0, "output never appeared");
    let mut unchanged = false;
    for _ in 0..20 {
        let r = c
            .call(Command::SessionReadScreen {
                id,
                mode: ScreenMode::Styled,
                since_generation: Some(generation),
            })
            .await
            .unwrap();
        match r {
            CommandResult::ScreenUnchanged { generation: gn, .. } => {
                assert_eq!(gn, generation);
                unchanged = true;
                break;
            }
            // trailing text flush may bump the generation once; follow it
            CommandResult::Screen { generation: gn, .. } => generation = gn,
            other => panic!("{other:?}"),
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(unchanged, "never reached a stable generation");

    let ghost = SessionId::new();
    let r = c
        .call(Command::ScreensRead {
            reads: vec![
                ScreenRead {
                    id,
                    mode: ScreenMode::Plain,
                    since_generation: Some(generation),
                },
                ScreenRead {
                    id: ghost,
                    mode: ScreenMode::Plain,
                    since_generation: None,
                },
            ],
        })
        .await
        .unwrap();
    match r {
        CommandResult::Screens { items } => {
            assert!(matches!(items[0], ScreenSlot::Unchanged { .. }));
            assert_eq!(items[1], ScreenSlot::Gone { id: ghost });
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn over_limit_connections_get_busy_not_silence() {
    let g = start_daemon_env(&[("AIBTERM_MAX_CONNECTIONS", "3")]);
    let mut held = Vec::new();
    for _ in 0..3 {
        let mut c = connect(&g).await;
        c.hello("holder").await.unwrap();
        held.push(c);
    }
    let mut extra = Client::connect(opts(&g)).await.unwrap();
    let err = extra.hello("extra").await.unwrap_err();
    assert!(
        err.downcast_ref::<aibterm_client::Busy>().is_some(),
        "{err:#}"
    );
    // Freeing a slot lets connect_retry succeed.
    drop(held.pop());
    let c = Client::connect_retry(opts(&g), Duration::from_secs(5)).await;
    assert!(c.is_ok(), "{:?}", c.err());
}

#[tokio::test]
async fn reconnect_storm_of_150_clients_all_succeed() {
    let g = start_daemon();
    let mut c = connect(&g).await;
    let _ = new_shell(&mut c).await;
    let mut tasks = Vec::new();
    for _ in 0..150 {
        let o = opts(&g);
        tasks.push(tokio::spawn(async move {
            let mut c = Client::connect_retry(o, Duration::from_secs(10)).await?;
            for _ in 0..5 {
                c.call(Command::SessionList).await?;
            }
            anyhow::Ok(())
        }));
    }
    for t in tasks {
        t.await.unwrap().unwrap();
    }
    // Daemon still healthy afterwards.
    assert!(matches!(
        c.call(Command::DaemonStatus).await.unwrap(),
        CommandResult::DaemonStatus(_)
    ));
}

#[tokio::test]
async fn connect_retry_waits_for_a_daemon_that_starts_late() {
    let home = tempfile::tempdir().unwrap();
    let sock = home.path().join("late.sock");
    let o = ConnectOpts {
        unix: Some(sock.clone()),
        tcp: None,
        auth_token: None,
    };
    let waiter = tokio::spawn(Client::connect_retry(o, Duration::from_secs(10)));
    tokio::time::sleep(Duration::from_millis(700)).await;
    let mut child = ProcessCommand::new(env!("CARGO_BIN_EXE_aibtermd"))
        .env("AIBTERM_HOME", home.path())
        .env("AIBTERM_SOCK", &sock)
        .env("RUST_LOG", "error")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let res = waiter.await.unwrap();
    let _ = child.kill();
    let _ = child.wait();
    assert!(res.is_ok(), "{:?}", res.err());
}

#[tokio::test]
async fn auth_token_rejects_missing_or_wrong_and_accepts_valid() {
    let g = start_daemon_env(&[("AIBTERM_TOKEN", "secret-test-token")]);

    let mut no_auth = connect_raw(ConnectOpts {
        unix: Some(g.sock.clone()),
        tcp: None,
        auth_token: None,
    })
    .await
    .unwrap();
    match no_auth.call(Command::DaemonStatus).await.unwrap() {
        CommandResult::Error { message } => {
            assert!(message.to_lowercase().contains("auth"), "{message}");
        }
        other => panic!("expected auth error, got {other:?}"),
    }

    let mut wrong_auth = connect_raw(ConnectOpts {
        unix: Some(g.sock.clone()),
        tcp: None,
        auth_token: Some("wrong-token".into()),
    })
    .await
    .unwrap();
    match wrong_auth.call(Command::DaemonStatus).await.unwrap() {
        CommandResult::Error { message } => {
            assert!(message.to_lowercase().contains("auth"), "{message}");
        }
        other => panic!("expected auth error, got {other:?}"),
    }

    let mut valid_auth = connect_raw(ConnectOpts {
        unix: Some(g.sock.clone()),
        tcp: None,
        auth_token: Some("secret-test-token".into()),
    })
    .await
    .unwrap();
    assert!(matches!(
        valid_auth.call(Command::DaemonStatus).await.unwrap(),
        CommandResult::DaemonStatus(_)
    ));
}

#[tokio::test]
async fn journal_restores_sessions_and_layout_after_sigkill() {
    let home = tempfile::tempdir().expect("tmpdir");
    let sock = home.path().join("aibtermd.sock");
    let bin = env!("CARGO_BIN_EXE_aibtermd");
    let spawn_daemon = |extra: &[&str]| {
        let mut child = ProcessCommand::new(bin)
            .env("AIBTERM_HOME", home.path())
            .env("AIBTERM_SOCK", &sock)
            .env("RUST_LOG", "error")
            .args(extra)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn aibtermd");
        wait_for_socket(&mut child, &sock);
        child
    };

    let mut child1 = spawn_daemon(&[]);
    let opts = ConnectOpts {
        unix: Some(sock.clone()),
        tcp: None,
        auth_token: None,
    };
    let mut c1 = Client::connect_retry(opts.clone(), Duration::from_secs(5))
        .await
        .expect("connect first daemon");

    let id1 = new_shell(&mut c1).await;
    let id2 = new_shell(&mut c1).await;
    c1.call(Command::LayoutAuto {
        mode: AutoLayoutMode::Tile,
    })
    .await
    .unwrap();
    drop(c1);

    let journal_path = home.path().join("sessions.json");
    assert!(journal_path.is_file(), "sessions.json should be persisted");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&journal_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    // Hard crash (SIGKILL) — daemon cannot run shutdown handlers.
    unsafe { libc::kill(child1.id() as i32, libc::SIGKILL) };
    let _ = child1.wait();

    // Restart daemon in the same AIBTERM_HOME; it must restore both sessions with stable IDs.
    let mut child2 = spawn_daemon(&[]);
    let mut c2 = Client::connect_retry(opts, Duration::from_secs(5))
        .await
        .expect("connect restarted daemon");

    let sessions = match c2.call(Command::SessionList).await.unwrap() {
        CommandResult::SessionList { sessions } => sessions,
        other => panic!("expected SessionList, got {other:?}"),
    };
    assert_eq!(sessions.len(), 2, "expected 2 restored sessions");
    assert!(sessions.iter().any(|s| s.id == id1), "missing id1 {id1}");
    assert!(sessions.iter().any(|s| s.id == id2), "missing id2 {id2}");

    let layout = match c2.call(Command::LayoutGet).await.unwrap() {
        CommandResult::Layout(l) => l,
        other => panic!("expected Layout, got {other:?}"),
    };
    assert!(
        matches!(layout.root, LayoutNode::Split { .. }),
        "expected restored Split layout, got {:?}",
        layout.root
    );
    let layout_ids = layout.session_ids();
    assert!(layout_ids.contains(&id1) && layout_ids.contains(&id2));

    let health = match c2.call(Command::DaemonHealth).await.unwrap() {
        CommandResult::DaemonHealth(h) => h,
        other => panic!("expected DaemonHealth, got {other:?}"),
    };
    assert!(health.healthy, "health not ok: {health:?}");
    assert_eq!(health.restored_sessions, 2);
    assert_eq!(health.sessions_total, 2);
    assert!(health.journal_ok);

    // Restored session PTY must be interactive.
    c2.call(Command::SessionWrite {
        id: id1,
        data: "echo RESTORED_OK\n".into(),
    })
    .await
    .unwrap();
    let mut saw_marker = false;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if let CommandResult::Screen { text, .. } = c2
            .call(Command::SessionReadScreen {
                id: id1,
                mode: ScreenMode::Plain,
                since_generation: None,
            })
            .await
            .unwrap()
        {
            if text.contains("RESTORED_OK") {
                saw_marker = true;
                break;
            }
        }
    }
    assert!(saw_marker, "restored session did not echo RESTORED_OK");

    let _ = child2.kill();
    let _ = child2.wait();
    let _ = std::fs::remove_file(&sock);
}

#[tokio::test]
async fn no_restore_flag_skips_journal_restore() {
    let home = tempfile::tempdir().expect("tmpdir");
    let sock = home.path().join("aibtermd.sock");
    let bin = env!("CARGO_BIN_EXE_aibtermd");
    let opts = ConnectOpts {
        unix: Some(sock.clone()),
        tcp: None,
        auth_token: None,
    };

    let mut child1 = ProcessCommand::new(bin)
        .env("AIBTERM_HOME", home.path())
        .env("AIBTERM_SOCK", &sock)
        .env("RUST_LOG", "error")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn daemon 1");
    wait_for_socket(&mut child1, &sock);
    let mut c1 = Client::connect_retry(opts.clone(), Duration::from_secs(5))
        .await
        .unwrap();
    let _ = new_shell(&mut c1).await;
    drop(c1);
    aibterm_client::daemon::stop(&opts, Duration::from_secs(5))
        .await
        .unwrap();
    let _ = child1.wait();

    assert!(home.path().join("sessions.json").is_file());

    let mut child2 = ProcessCommand::new(bin)
        .env("AIBTERM_HOME", home.path())
        .env("AIBTERM_SOCK", &sock)
        .env("RUST_LOG", "error")
        .arg("--no-restore")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn daemon 2");
    wait_for_socket(&mut child2, &sock);
    let mut c2 = Client::connect_retry(opts, Duration::from_secs(5))
        .await
        .unwrap();
    let sessions = match c2.call(Command::SessionList).await.unwrap() {
        CommandResult::SessionList { sessions } => sessions,
        other => panic!("expected SessionList, got {other:?}"),
    };
    assert!(sessions.is_empty(), "expected no restored sessions");
    let health = match c2.call(Command::DaemonHealth).await.unwrap() {
        CommandResult::DaemonHealth(h) => h,
        other => panic!("expected DaemonHealth, got {other:?}"),
    };
    assert_eq!(health.restored_sessions, 0);

    let _ = child2.kill();
    let _ = child2.wait();
    let _ = std::fs::remove_file(&sock);
}

#[tokio::test]
async fn daemon_health_and_structured_json_log_file() {
    let home = tempfile::tempdir().expect("tmpdir");
    let sock = home.path().join("aibtermd.sock");
    let log_path = home.path().join("aibtermd.log");
    let bin = env!("CARGO_BIN_EXE_aibtermd");
    let mut child = ProcessCommand::new(bin)
        .env("AIBTERM_HOME", home.path())
        .env("AIBTERM_SOCK", &sock)
        .env("RUST_LOG", "info")
        .arg("--log-file")
        .arg(&log_path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn aibtermd");
    wait_for_socket(&mut child, &sock);
    let opts = ConnectOpts {
        unix: Some(sock.clone()),
        tcp: None,
        auth_token: None,
    };
    let mut client = Client::connect_retry(opts, Duration::from_secs(5))
        .await
        .unwrap();
    let health = match client.call(Command::DaemonHealth).await.unwrap() {
        CommandResult::DaemonHealth(h) => h,
        other => panic!("expected DaemonHealth, got {other:?}"),
    };
    assert!(health.healthy);
    assert_eq!(health.protocol, PROTOCOL_VERSION);
    assert!(health.connections_active >= 1);
    assert!(health.connections_limit >= 1);
    assert_eq!(
        health.log_file.as_deref(),
        Some(log_path.to_string_lossy().as_ref())
    );

    assert!(log_path.is_file(), "expected log file to exist");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&log_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let content = std::fs::read_to_string(&log_path).unwrap();
    assert!(!content.trim().is_empty(), "log file should be non-empty");
    for line in content.lines() {
        let parsed: serde_json::Value =
            serde_json::from_str(line).unwrap_or_else(|e| panic!("bad json log {line:?}: {e}"));
        assert!(parsed.get("ts").is_some(), "{line}");
        assert!(parsed.get("level").is_some(), "{line}");
        assert!(parsed.get("target").is_some(), "{line}");
        assert!(parsed.get("message").is_some(), "{line}");
    }

    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_file(&sock);
}

#[tokio::test]
async fn screens_read_rejects_over_cap_batch() {
    let g = start_daemon();
    let mut c = connect(&g).await;
    let reads = (0..=MAX_SCREENS_READ)
        .map(|_| ScreenRead {
            id: SessionId::new(),
            mode: ScreenMode::Plain,
            since_generation: None,
        })
        .collect();
    match c.call(Command::ScreensRead { reads }).await.unwrap() {
        CommandResult::Error { message } => {
            assert!(message.contains("exceeds"), "{message}");
        }
        other => panic!("expected batch cap error, got {other:?}"),
    }
}

#[tokio::test]
async fn mailbox_recv_wakes_on_send_via_notify() {
    let g = start_daemon();
    let mut rx_client = connect(&g).await;
    let mut tx_client = connect(&g).await;
    let addr = AgentAddr::named("notify-target");

    let recv_task = tokio::spawn(async move {
        let start = std::time::Instant::now();
        let res = rx_client
            .call(Command::MailboxRecv {
                agent: AgentAddr::named("notify-target"),
                wait_ms: Some(500),
                lease_ms: None,
            })
            .await
            .unwrap();
        (start.elapsed(), res)
    });

    tokio::time::sleep(Duration::from_millis(50)).await;
    tx_client
        .call(Command::MailboxSend {
            to: addr,
            msg: MailMessage {
                from: None,
                subject: "wake".into(),
                body: "now".into(),
                ttl_secs: None,
                max_deliveries: None,
            },
        })
        .await
        .unwrap();

    let (elapsed, res) = recv_task.await.unwrap();
    match res {
        CommandResult::Mail(env) => assert_eq!(env.subject, "wake"),
        other => panic!("expected mail, got {other:?}"),
    }
    assert!(
        elapsed < Duration::from_millis(400),
        "mailbox_recv took {elapsed:?}, expected Notify wakeup well before 500 ms"
    );
}

#[tokio::test]
async fn checkpoint_restore_replays_vt_snapshot_and_records_git_ref() {
    let g = start_daemon();
    let mut c = connect(&g).await;
    let repo_dir = tempfile::tempdir().unwrap();
    let git_dir = repo_dir.path().join(".git");
    std::fs::create_dir_all(git_dir.join("refs/heads")).unwrap();
    std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(
        git_dir.join("refs/heads/main"),
        "0123456789abcdef0123456789abcdef01234567\n",
    )
    .unwrap();
    let cwd = repo_dir.path().to_string_lossy().into_owned();
    let id = match c
        .call(Command::SessionCreate {
            cwd,
            cols: 60,
            rows: 20,
            shell: Some("/bin/sh".into()),
        })
        .await
        .unwrap()
    {
        CommandResult::Session(s) => s.id,
        other => panic!("expected session, got {other:?}"),
    };

    let sentinel = "VT_REPLAY_SENTINEL_7741";
    c.call(Command::SessionWrite {
        id,
        data: format!("echo {sentinel}\n"),
    })
    .await
    .unwrap();

    let mut saw = false;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if let CommandResult::Screen { text, .. } = c
            .call(Command::SessionReadScreen {
                id,
                mode: ScreenMode::Plain,
                since_generation: None,
            })
            .await
            .unwrap()
        {
            if text.contains(sentinel) {
                saw = true;
                break;
            }
        }
    }
    assert!(saw, "original session did not echo {sentinel}");

    let cp1 = match c
        .call(Command::CheckpointCreate {
            session_id: id,
            label: "cp-1".into(),
            agent_meta: AgentMeta::default(),
        })
        .await
        .unwrap()
    {
        CommandResult::Checkpoint(info) => info,
        other => panic!("expected checkpoint, got {other:?}"),
    };
    assert!(cp1.git_ref.is_some(), "expected git_ref inside repo");

    // Second checkpoint so GC has something to trim.
    let _cp2 = match c
        .call(Command::CheckpointCreate {
            session_id: id,
            label: "cp-2".into(),
            agent_meta: AgentMeta::default(),
        })
        .await
        .unwrap()
    {
        CommandResult::Checkpoint(info) => info,
        other => panic!("expected checkpoint 2, got {other:?}"),
    };

    let restored_id = match c
        .call(Command::CheckpointRestore {
            checkpoint_id: cp1.id,
        })
        .await
        .unwrap()
    {
        CommandResult::Session(s) => s.id,
        other => panic!("expected restored session, got {other:?}"),
    };

    // Immediately verify VT snapshot replay without writing to the restored shell.
    let mut replayed = false;
    for _ in 0..20 {
        if let CommandResult::Screen { text, .. } = c
            .call(Command::SessionReadScreen {
                id: restored_id,
                mode: ScreenMode::Plain,
                since_generation: None,
            })
            .await
            .unwrap()
        {
            if text.contains(sentinel) {
                replayed = true;
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(replayed, "restored session did not replay VT snapshot");

    match c
        .call(Command::CheckpointGc {
            max_per_session: 1,
            max_age_secs: None,
        })
        .await
        .unwrap()
    {
        CommandResult::CheckpointGc(res) => {
            assert_eq!(res.kept, 1);
            assert_eq!(res.removed, 1);
        }
        other => panic!("expected CheckpointGc, got {other:?}"),
    }

    let _ = c.call(Command::SessionKill { id }).await;
    let _ = c.call(Command::SessionKill { id: restored_id }).await;
}

#[tokio::test]
async fn mailbox_v2_lease_expiry_redelivery_ack_and_dead_letter() {
    let g = start_daemon();
    let mut c = connect(&g).await;
    let agent = AgentAddr::named("lease-worker");

    c.call(Command::MailboxSend {
        to: agent.clone(),
        msg: MailMessage {
            subject: "retry-job".into(),
            body: "payload".into(),
            from: None,
            ttl_secs: None,
            max_deliveries: Some(2),
        },
    })
    .await
    .unwrap();

    let first = match c
        .call(Command::MailboxRecv {
            agent: agent.clone(),
            wait_ms: Some(100),
            lease_ms: Some(120),
        })
        .await
        .unwrap()
    {
        CommandResult::Mail(m) => m,
        other => panic!("expected first leased mail, got {other:?}"),
    };
    assert_eq!(first.delivery_count, 1);
    assert!(first.lease_token.is_some());

    // Wait for lease to expire and confirm redelivery via long-poll expiry wakeup.
    let second = match c
        .call(Command::MailboxRecv {
            agent: agent.clone(),
            wait_ms: Some(1000),
            lease_ms: Some(5000),
        })
        .await
        .unwrap()
    {
        CommandResult::Mail(m) => m,
        other => panic!("expected redelivered mail, got {other:?}"),
    };
    assert_eq!(second.id, first.id);
    assert_eq!(second.delivery_count, 2);

    c.call(Command::MailboxAck {
        id: second.id,
        lease_token: second.lease_token,
    })
    .await
    .unwrap();

    assert!(matches!(
        c.call(Command::MailboxRecv {
            agent: agent.clone(),
            wait_ms: Some(50),
            lease_ms: Some(1000),
        })
        .await
        .unwrap(),
        CommandResult::MailEmpty
    ));

    // Poison message with max_deliveries=1 moves to dead-letter on lease expiry.
    let poison = match c
        .call(Command::MailboxSend {
            to: agent.clone(),
            msg: MailMessage {
                subject: "poison".into(),
                body: "boom".into(),
                from: None,
                ttl_secs: None,
                max_deliveries: Some(1),
            },
        })
        .await
        .unwrap()
    {
        CommandResult::Mail(m) => m,
        other => panic!("expected Mail, got {other:?}"),
    };
    assert!(matches!(
        c.call(Command::MailboxRecv {
            agent: agent.clone(),
            wait_ms: Some(100),
            lease_ms: Some(80),
        })
        .await
        .unwrap(),
        CommandResult::Mail(_)
    ));
    tokio::time::sleep(Duration::from_millis(140)).await;

    match c
        .call(Command::MailboxDeadLetters {
            agent: Some(agent),
            limit: None,
            after: None,
        })
        .await
        .unwrap()
    {
        CommandResult::MailList { messages, .. } => {
            assert_eq!(messages.len(), 1);
            assert_eq!(messages[0].id, poison.id);
            assert_eq!(
                messages[0].dead_letter_reason.as_deref(),
                Some("max_deliveries_exceeded")
            );
        }
        other => panic!("expected MailList, got {other:?}"),
    }
}

#[tokio::test]
async fn swarm_launch_staggers_group_and_agent_list_filters() {
    let g = start_daemon();
    let mut c = connect(&g).await;
    let toml = r#"
[swarm]
name = "beta"
stagger_ms = 20
layout = "tile"

[[agents]]
id = "coord"
harness = "shell"
role = "coordinator"

[[agents]]
id = "worker"
harness = "shell"
role = "worker"
parent = "coord"
count = 2
"#;
    let spec = SwarmSpec::from_toml_str(toml).expect("valid swarm.toml");
    let launched = match c.call(Command::SwarmLaunch { spec }).await.unwrap() {
        CommandResult::SessionList { sessions } => sessions,
        other => panic!("expected SessionList, got {other:?}"),
    };
    assert_eq!(launched.len(), 3);

    let filtered = match c
        .call(Command::AgentList {
            group: Some("beta".into()),
        })
        .await
        .unwrap()
    {
        CommandResult::SessionList { sessions } => sessions,
        other => panic!("expected SessionList, got {other:?}"),
    };
    assert_eq!(filtered.len(), 3);
    let ids: Vec<_> = filtered
        .iter()
        .filter_map(|s| s.agent_meta.agent_id.as_deref())
        .collect();
    assert!(ids.contains(&"coord"));
    assert!(ids.contains(&"worker-1"));
    assert!(ids.contains(&"worker-2"));

    match c.call(Command::LayoutGet).await.unwrap() {
        CommandResult::Layout(l) => assert!(matches!(l.root, LayoutNode::Split { .. })),
        other => panic!("expected Split layout, got {other:?}"),
    }

    for s in filtered {
        let _ = c.call(Command::SessionKill { id: s.id }).await;
    }
}

#[tokio::test]
async fn agent_crash_loop_breaker_restarts_then_trips() {
    let g = start_daemon_env(&[
        ("AIBTERM_CRASH_LOOP_MAX", "2"),
        ("AIBTERM_CRASH_LOOP_WINDOW_SECS", "60"),
    ]);
    let mut c = connect(&g).await;
    let sid = match c
        .call(Command::HarnessSpawn {
            kind: HarnessKind::Custom("/bin/sh".into()),
            opts: HarnessOpts {
                cwd: Some(std::env::temp_dir().display().to_string()),
                args: vec!["-c".into(), "exit 1".into()],
                env: vec![],
                cols: Some(40),
                rows: Some(12),
                agent_meta: AgentMeta {
                    agent_id: Some("crashy".into()),
                    restart_policy: AgentRestartPolicy::Always,
                    ..Default::default()
                },
            },
        })
        .await
        .unwrap()
    {
        CommandResult::Session(s) => s.id,
        other => panic!("expected session, got {other:?}"),
    };

    let mut tripped = false;
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        if let CommandResult::SessionList { sessions } = c.call(Command::SessionList).await.unwrap()
        {
            if let Some(s) = sessions.iter().find(|s| s.id == sid) {
                if s.agent_meta.status == AgentStatus::CrashLoop {
                    assert_eq!(s.agent_meta.restart_count, 2);
                    tripped = true;
                    break;
                }
            }
        }
    }
    assert!(tripped, "agent did not trip crash-loop breaker");
}

#[tokio::test]
async fn scoped_tokens_enforce_readonly_and_agent_boundaries() {
    let g = start_daemon_env(&[
        ("AIBTERM_TOKEN", "admin-tok"),
        ("AIBTERM_SCOPED_TOKENS", "readonly:ro-tok,agent:ag-tok"),
    ]);

    let mut ro = connect_raw(ConnectOpts {
        unix: Some(g.sock.clone()),
        tcp: None,
        auth_token: Some("ro-tok".into()),
    })
    .await
    .unwrap();
    assert!(matches!(
        ro.call(Command::DaemonHealth).await.unwrap(),
        CommandResult::DaemonHealth(_)
    ));
    assert!(matches!(
        ro.call(Command::SessionList).await.unwrap(),
        CommandResult::SessionList { .. }
    ));
    match ro
        .call(Command::SessionCreate {
            cwd: std::env::temp_dir().display().to_string(),
            cols: 40,
            rows: 10,
            shell: Some("/bin/sh".into()),
        })
        .await
        .unwrap()
    {
        CommandResult::Error { message } => assert!(message.contains("scope"), "{message}"),
        other => panic!("expected scope error for readonly create, got {other:?}"),
    }
    match ro.call(Command::DaemonShutdown).await.unwrap() {
        CommandResult::Error { message } => assert!(message.contains("scope"), "{message}"),
        other => panic!("expected scope error for readonly shutdown, got {other:?}"),
    }

    let mut ag = connect_raw(ConnectOpts {
        unix: Some(g.sock.clone()),
        tcp: None,
        auth_token: Some("ag-tok".into()),
    })
    .await
    .unwrap();
    let ag_sid = match ag
        .call(Command::SessionCreate {
            cwd: std::env::temp_dir().display().to_string(),
            cols: 40,
            rows: 10,
            shell: Some("/bin/sh".into()),
        })
        .await
        .unwrap()
    {
        CommandResult::Session(s) => s.id,
        other => panic!("expected agent SessionCreate to succeed, got {other:?}"),
    };
    assert!(matches!(
        ag.call(Command::MailboxSend {
            to: AgentAddr::named("coord"),
            msg: MailMessage {
                subject: "hi".into(),
                body: "ok".into(),
                from: None,
                ttl_secs: None,
                max_deliveries: None,
            },
        })
        .await
        .unwrap(),
        CommandResult::Mail(_)
    ));
    match ag.call(Command::DaemonShutdown).await.unwrap() {
        CommandResult::Error { message } => assert!(message.contains("scope"), "{message}"),
        other => panic!("expected scope error for agent shutdown, got {other:?}"),
    }

    let mut admin = connect_raw(ConnectOpts {
        unix: Some(g.sock.clone()),
        tcp: None,
        auth_token: Some("admin-tok".into()),
    })
    .await
    .unwrap();
    admin
        .call(Command::SessionKill { id: ag_sid })
        .await
        .unwrap();
    assert!(matches!(
        admin.call(Command::DaemonHealth).await.unwrap(),
        CommandResult::DaemonHealth(_)
    ));
}

#[tokio::test]
async fn child_shell_drops_launching_hook_identity_but_keeps_config() {
    let guard = start_daemon_env(&[
        ("HERDR_ENV", "1"),
        ("HERDR_SOCKET_PATH", "/tmp/example.sock"),
        ("HERDR_PANE_ID", "parent-pane"),
        ("CODEX_THREAD_ID", "parent-thread"),
        ("CODEX_HOME", "/tmp/example-config"),
    ]);
    let mut client = connect(&guard).await;
    let id = match client
        .call(Command::SessionCreate {
            cwd: guard._home.path().display().to_string(),
            cols: 100,
            rows: 10,
            shell: Some("/bin/sh".into()),
        })
        .await
        .unwrap()
    {
        CommandResult::Session(session) => session.id,
        other => panic!("unexpected {other:?}"),
    };
    // The expected line cannot match the echoed command.
    client.call(Command::SessionWrite {
        id,
        data: concat!(
            "printf 'markers=%s%s%s%s,config=%s!\\n' ",
            r#""${HERDR_ENV+x}" "${HERDR_SOCKET_PATH+x}" "${HERDR_PANE_ID+x}" "${CODEX_THREAD_ID+x}" "$CODEX_HOME""#, "\n"
        ).into(),
    }).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let result = client
            .call(Command::SessionReadScreen {
                id,
                mode: ScreenMode::Plain,
                since_generation: None,
            })
            .await
            .unwrap();
        let CommandResult::Screen { text, .. } = result else {
            panic!("unexpected screen result");
        };
        if text.contains("markers=,config=/tmp/example-config!") {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "screen: {text:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    client.call(Command::SessionKill { id }).await.unwrap();
}

#[tokio::test]
async fn invalid_layouts_leave_journal_intact_and_legacy_sessions_recover_on_restart() {
    for invalid_ratio in [false, true] {
        restore_legacy_layout(invalid_ratio).await;
    }
}

async fn restore_legacy_layout(invalid_ratio: bool) {
    let mut guard = start_daemon();
    let mut client = connect(&guard).await;
    let id = new_shell(&mut client).await;
    let home = guard._home.path();
    let journal_path = home.join("sessions.json");
    let original = std::fs::read(&journal_path).unwrap();
    let mut deep = LayoutSpec::single_pane(id);
    for _ in 0..33 {
        deep.root = LayoutNode::Stack {
            panes: vec![deep.root],
            active: 0,
        };
    }
    let result = client
        .call(Command::LayoutApply {
            layout: deep.clone(),
        })
        .await
        .unwrap();
    assert!(matches!(result, CommandResult::Error { message } if message.contains("depth")));

    let path = home.join("layouts/invalid.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    for bytes in [
        serde_json::to_vec(&deep).unwrap(),
        br#"{"root":{"type":"split","dir":"vertical","ratio":1e39,"children":[{"type":"pane"},{"type":"pane"}]}}"#.to_vec(),
    ] {
        std::fs::write(&path, bytes).unwrap();
        let result = client
            .call(Command::LayoutLoad {
                name: "invalid".into(),
            })
            .await
            .unwrap();
        assert!(matches!(result, CommandResult::Error { .. }));
    }
    assert_eq!(std::fs::read(&journal_path).unwrap(), original);
    assert!(matches!(client.call(Command::LayoutGet).await.unwrap(),
        CommandResult::Layout(l) if l == LayoutSpec::single_pane(id)));
    drop(client);
    guard.child.kill().unwrap();
    guard.child.wait().unwrap();

    // Simulate a journal written before the daemon imposed a depth limit.
    let mut journal: serde_json::Value = serde_json::from_slice(&original).unwrap();
    journal["layout"] = if invalid_ratio {
        let pane = serde_json::json!({"type":"pane","session_id":id});
        serde_json::json!({"root":{"type":"split","dir":"vertical","ratio":0.0,
            "children":[pane,{"type":"pane","session_id":null}]}})
    } else {
        serde_json::to_value(deep).unwrap()
    };
    std::fs::write(&journal_path, serde_json::to_vec(&journal).unwrap()).unwrap();
    guard.child = ProcessCommand::new(env!("CARGO_BIN_EXE_aibtermd"))
        .env("AIBTERM_HOME", home)
        .env("AIBTERM_SOCK", &guard.sock)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut restarted = Client::connect_retry(opts(&guard), Duration::from_secs(5))
        .await
        .unwrap();
    assert!(matches!(restarted.call(Command::LayoutGet).await.unwrap(),
        CommandResult::Layout(l) if l == LayoutSpec::single_pane(id)));
    assert!(
        matches!(restarted.call(Command::SessionList).await.unwrap(),
        CommandResult::SessionList { sessions } if sessions.len() == 1 && sessions[0].id == id)
    );
}

#[tokio::test]
async fn mailbox_fault_injection_surfaces_errors_and_recovers() {
    let g = start_daemon_env(&[]);
    let mut c = connect(&g).await;
    let agent = AgentAddr::named("fault-worker");

    // Invalid TTL and lease wire values must return errors without breaking subsequent calls.
    for bad_ttl in [u64::MAX, 300_000_000_000_000] {
        match c
            .call(Command::MailboxSend {
                to: agent.clone(),
                msg: MailMessage {
                    subject: "bad-ttl".into(),
                    body: "x".into(),
                    from: None,
                    ttl_secs: Some(bad_ttl),
                    max_deliveries: None,
                },
            })
            .await
            .unwrap()
        {
            CommandResult::Error { message } => assert!(message.contains("ttl_secs"), "{message}"),
            other => panic!("expected ttl_secs error, got {other:?}"),
        }
    }

    let sent = match c
        .call(Command::MailboxSend {
            to: agent.clone(),
            msg: MailMessage {
                subject: "ok".into(),
                body: "body".into(),
                from: None,
                ttl_secs: None,
                max_deliveries: None,
            },
        })
        .await
        .unwrap()
    {
        CommandResult::Mail(env) => env,
        other => panic!("expected Mail, got {other:?}"),
    };

    for bad_lease in [u64::MAX, 300_000_000_000_000] {
        match c
            .call(Command::MailboxRecv {
                agent: agent.clone(),
                wait_ms: Some(0),
                lease_ms: Some(bad_lease),
            })
            .await
            .unwrap()
        {
            CommandResult::Error { message } => assert!(message.contains("lease_ms"), "{message}"),
            other => panic!("expected lease_ms error, got {other:?}"),
        }
    }

    let leased = match c
        .call(Command::MailboxRecv {
            agent: agent.clone(),
            wait_ms: Some(0),
            lease_ms: Some(5_000),
        })
        .await
        .unwrap()
    {
        CommandResult::Mail(env) => env,
        other => panic!("expected leased Mail, got {other:?}"),
    };
    assert_eq!(leased.id, sent.id);
    let tok = leased.lease_token.clone().expect("lease token");

    // Replace dead-letter dir with a regular file so dead-letter persistence fails even as root.
    let mail_dir = g._home.path().join("mail");
    let dl_dir = mail_dir.join("dead-letter");
    let dl_bak = mail_dir.join("dead-letter.bak");
    std::fs::rename(&dl_dir, &dl_bak).unwrap();
    std::fs::write(&dl_dir, b"blocker").unwrap();

    match c
        .call(Command::MailboxNack {
            id: leased.id.clone(),
            lease_token: Some(tok.clone()),
            requeue: false,
        })
        .await
        .unwrap()
    {
        CommandResult::Error { message } => {
            assert!(message.contains("mailbox persistence failed"), "{message}")
        }
        other => panic!("expected persistence error on dead-letter nack, got {other:?}"),
    }
    assert!(
        mail_dir.join(format!("{}.json", leased.id)).is_file(),
        "original mail file must remain after failed dead-letter write"
    );

    // Restore dead-letter dir; because the nack was not committed, ack still succeeds.
    std::fs::remove_file(&dl_dir).unwrap();
    std::fs::rename(&dl_bak, &dl_dir).unwrap();

    assert!(matches!(
        c.call(Command::MailboxAck {
            id: leased.id.clone(),
            lease_token: Some(tok),
        })
        .await
        .unwrap(),
        CommandResult::Empty
    ));
    assert!(!mail_dir.join(format!("{}.json", leased.id)).exists());
}

#[tokio::test]
async fn mailbox_concurrent_requeue_recv_ack_restart_consistency() {
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex as StdMutex};

    let home = tempfile::tempdir().expect("tmpdir");
    let sock = home.path().join("aibtermd.sock");
    let bin = env!("CARGO_BIN_EXE_aibtermd");
    let spawn_daemon = || {
        let mut child = ProcessCommand::new(bin)
            .env("AIBTERM_HOME", home.path())
            .env("AIBTERM_SOCK", &sock)
            .env("RUST_LOG", "error")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn aibtermd");
        wait_for_socket(&mut child, &sock);
        child
    };

    let mut child1 = spawn_daemon();
    let opts = ConnectOpts {
        unix: Some(sock.clone()),
        tcp: None,
        auth_token: None,
    };
    let mut seed = Client::connect_retry(opts.clone(), Duration::from_secs(5))
        .await
        .unwrap();
    let agent = AgentAddr::named("race-worker");

    let mut ack_targets = HashSet::new();
    let mut pending_targets = HashSet::new();
    for i in 0..16 {
        let env = match seed
            .call(Command::MailboxSend {
                to: agent.clone(),
                msg: MailMessage {
                    subject: format!("msg-{i}"),
                    body: "payload".into(),
                    from: None,
                    ttl_secs: None,
                    max_deliveries: Some(10),
                },
            })
            .await
            .unwrap()
        {
            CommandResult::Mail(env) => env,
            other => panic!("expected Mail, got {other:?}"),
        };
        if i < 8 {
            ack_targets.insert(env.id);
        } else {
            pending_targets.insert(env.id);
        }
    }
    drop(seed);

    let ack_targets = Arc::new(ack_targets);
    let requeued_once = Arc::new(StdMutex::new(HashSet::<String>::new()));
    let acked = Arc::new(StdMutex::new(HashSet::<String>::new()));

    let mut tasks = Vec::new();
    for _ in 0..4 {
        let opts_t = opts.clone();
        let agent_t = agent.clone();
        let ack_targets_t = ack_targets.clone();
        let requeued_t = requeued_once.clone();
        let acked_t = acked.clone();
        tasks.push(tokio::spawn(async move {
            let mut c = Client::connect_retry(opts_t, Duration::from_secs(5))
                .await
                .unwrap();
            loop {
                if acked_t.lock().unwrap().len() == ack_targets_t.len() {
                    break;
                }
                let env = match c
                    .call(Command::MailboxRecv {
                        agent: agent_t.clone(),
                        wait_ms: Some(20),
                        lease_ms: Some(250),
                    })
                    .await
                    .unwrap()
                {
                    CommandResult::Mail(env) => env,
                    CommandResult::MailEmpty => {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        continue;
                    }
                    other => panic!("unexpected recv result: {other:?}"),
                };
                if ack_targets_t.contains(&env.id) {
                    let first_time = requeued_t.lock().unwrap().insert(env.id.clone());
                    if first_time {
                        let _ = c
                            .call(Command::MailboxNack {
                                id: env.id,
                                lease_token: env.lease_token,
                                requeue: true,
                            })
                            .await
                            .unwrap();
                    } else {
                        assert!(matches!(
                            c.call(Command::MailboxAck {
                                id: env.id.clone(),
                                lease_token: env.lease_token,
                            })
                            .await
                            .unwrap(),
                            CommandResult::Empty
                        ));
                        acked_t.lock().unwrap().insert(env.id);
                    }
                }
                // Pending targets stay leased until expiry/restart so workers advance to ack targets.
            }
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }

    // Let any short leases on pending targets expire before restart.
    tokio::time::sleep(Duration::from_millis(320)).await;
    unsafe { libc::kill(child1.id() as i32, libc::SIGKILL) };
    let _ = child1.wait();

    let mut child2 = spawn_daemon();
    let mut c2 = Client::connect_retry(opts, Duration::from_secs(5))
        .await
        .unwrap();

    let mail_dir = home.path().join("mail");
    let dl_dir = mail_dir.join("dead-letter");
    for id in ack_targets.iter() {
        assert!(!mail_dir.join(format!("{id}.json")).exists());
        assert!(!dl_dir.join(format!("{id}.json")).exists());
    }
    for id in &pending_targets {
        assert!(
            mail_dir.join(format!("{id}.json")).is_file(),
            "pending mail {id} missing on disk after restart"
        );
        assert!(!dl_dir.join(format!("{id}.json")).exists());
    }

    let mut recovered = Vec::new();
    while let CommandResult::Mail(env) = c2
        .call(Command::MailboxRecv {
            agent: agent.clone(),
            wait_ms: Some(0),
            lease_ms: Some(5_000),
        })
        .await
        .unwrap()
    {
        recovered.push(env.id);
    }
    let recovered_set: HashSet<String> = recovered.iter().cloned().collect();
    assert_eq!(recovered.len(), pending_targets.len());
    assert_eq!(recovered_set, pending_targets);

    unsafe { libc::kill(child2.id() as i32, libc::SIGKILL) };
    let _ = child2.wait();
}

#[tokio::test]
async fn drop_paths_rejects_control_characters() {
    let g = start_daemon();
    let mut c = Client::connect_retry(
        ConnectOpts {
            unix: Some(g.sock.clone()),
            tcp: None,
            auth_token: None,
        },
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    let sid = match c
        .call(Command::SessionCreate {
            cwd: "/tmp".into(),
            cols: 80,
            rows: 24,
            shell: Some("/bin/sh".into()),
        })
        .await
        .unwrap()
    {
        CommandResult::Session(s) => s.id,
        other => panic!("expected Session, got {other:?}"),
    };

    for bad in [
        "/tmp/a\nb",
        "/tmp/a\rb",
        "/tmp/a\0b",
        "/tmp/a\x1b[31mb",
        "/tmp/a\x7fb",
        "/tmp/a\x01b",
        "/tmp/a\u{009b}b",
    ] {
        let reply = c
            .call(Command::Ui {
                action: UiAction::DropPaths {
                    session_id: sid,
                    paths: vec![bad.to_string()],
                },
            })
            .await
            .unwrap();
        assert!(
            matches!(reply, CommandResult::Error { .. }),
            "expected error for {bad:?}, got {reply:?}"
        );
    }

    let ok = c
        .call(Command::Ui {
            action: UiAction::DropPaths {
                session_id: sid,
                paths: vec!["/tmp/normal file.txt".into()],
            },
        })
        .await
        .unwrap();
    assert!(matches!(ok, CommandResult::UiAck { .. }), "got {ok:?}");
}

#[tokio::test]
async fn agent_meta_update_rejects_invalid_resume_id() {
    let g = start_daemon();
    let mut c = Client::connect_retry(
        ConnectOpts {
            unix: Some(g.sock.clone()),
            tcp: None,
            auth_token: None,
        },
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    let sid = match c
        .call(Command::SessionCreate {
            cwd: "/tmp".into(),
            cols: 80,
            rows: 24,
            shell: Some("/bin/sh".into()),
        })
        .await
        .unwrap()
    {
        CommandResult::Session(s) => s.id,
        other => panic!("expected Session, got {other:?}"),
    };

    let too_long = "x".repeat(129);
    for bad in ["--exec=sh", "-c", "has space", "has\nnewline", &too_long] {
        let reply = c
            .call(Command::AgentMetaUpdate {
                id: sid,
                agent_meta: AgentMetaPatch {
                    resume_id: Some(bad.to_string()),
                    ..Default::default()
                },
            })
            .await
            .unwrap();
        assert!(
            matches!(reply, CommandResult::Error { .. }),
            "expected error for {bad:?}, got {reply:?}"
        );
    }

    let ok = c
        .call(Command::AgentMetaUpdate {
            id: sid,
            agent_meta: AgentMetaPatch {
                resume_id: Some("sess-ok-42".into()),
                ..Default::default()
            },
        })
        .await
        .unwrap();
    match ok {
        CommandResult::Session(info) => {
            assert_eq!(info.agent_meta.resume_id.as_deref(), Some("sess-ok-42"));
        }
        other => panic!("expected Session, got {other:?}"),
    }

    let cleared = c
        .call(Command::AgentMetaUpdate {
            id: sid,
            agent_meta: AgentMetaPatch {
                resume_id: Some(String::new()),
                ..Default::default()
            },
        })
        .await
        .unwrap();
    match cleared {
        CommandResult::Session(info) => {
            assert_eq!(info.agent_meta.resume_id, None);
        }
        other => panic!("expected Session, got {other:?}"),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn auth_token_file_and_scoped_tokens_file_authenticate() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().expect("tmpdir");
    let sock = home.path().join("aibtermd.sock");
    let admin_file = home.path().join("admin.token");
    let scoped_file = home.path().join("scoped.tokens");
    std::fs::write(&admin_file, "file-admin-tok\n").unwrap();
    std::fs::set_permissions(&admin_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::write(&scoped_file, "# scoped tokens\nreadonly:file-ro-tok\n").unwrap();
    std::fs::set_permissions(&scoped_file, std::fs::Permissions::from_mode(0o600)).unwrap();

    let bin = env!("CARGO_BIN_EXE_aibtermd");
    let mut child = ProcessCommand::new(bin)
        .arg("--auth-token-file")
        .arg(&admin_file)
        .arg("--scoped-tokens-file")
        .arg(&scoped_file)
        .env("AIBTERM_HOME", home.path())
        .env("AIBTERM_SOCK", &sock)
        .env("RUST_LOG", "error")
        .env_remove("AIBTERM_TOKEN")
        .env_remove("AIBTERM_SCOPED_TOKENS")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn aibtermd");
    wait_for_socket(&mut child, &sock);
    let _guard = DaemonGuard {
        child,
        sock: sock.clone(),
        _home: home,
    };

    // Unauthenticated rejected.
    let mut c_none = connect_raw(ConnectOpts {
        unix: Some(sock.clone()),
        tcp: None,
        auth_token: None,
    })
    .await
    .unwrap();
    assert!(matches!(
        c_none.call(Command::DaemonStatus).await.unwrap(),
        CommandResult::Error { .. }
    ));

    // Readonly scoped token from file allows status, denies SessionCreate.
    let mut c_ro = Client::connect_retry(
        ConnectOpts {
            unix: Some(sock.clone()),
            tcp: None,
            auth_token: Some("file-ro-tok".into()),
        },
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(matches!(
        c_ro.call(Command::DaemonStatus).await.unwrap(),
        CommandResult::DaemonStatus(_)
    ));
    assert!(matches!(
        c_ro.call(Command::SessionCreate {
            cwd: "/tmp".into(),
            cols: 80,
            rows: 24,
            shell: Some("/bin/sh".into()),
        })
        .await
        .unwrap(),
        CommandResult::Error { .. }
    ));

    // Admin token from file allows SessionCreate.
    let mut c_admin = Client::connect_retry(
        ConnectOpts {
            unix: Some(sock),
            tcp: None,
            auth_token: Some("file-admin-tok".into()),
        },
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(matches!(
        c_admin
            .call(Command::SessionCreate {
                cwd: "/tmp".into(),
                cols: 80,
                rows: 24,
                shell: Some("/bin/sh".into()),
            })
            .await
            .unwrap(),
        CommandResult::Session(_)
    ));
}
