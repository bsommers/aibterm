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

fn start_daemon() -> DaemonGuard {
    let home = tempfile::tempdir().expect("tmpdir");
    let sock = home.path().join("aibtermd.sock");
    let bin = env!("CARGO_BIN_EXE_aibtermd");
    let child = ProcessCommand::new(bin)
        .env("AIBTERM_HOME", home.path())
        .env("AIBTERM_SOCK", &sock)
        .env("RUST_LOG", "error")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn aibtermd");

    // Wait for socket
    for _ in 0..50 {
        if sock.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(sock.exists(), "daemon socket not created");

    DaemonGuard {
        child,
        sock,
        _home: home,
    }
}

#[tokio::test]
async fn create_write_screen_kill() {
    let guard = start_daemon();
    let mut client = Client::connect(ConnectOpts {
        unix: Some(guard.sock.clone()),
        tcp: None,
        auth_token: None,
    })
    .await
    .expect("connect");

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
            },
        })
        .await
        .unwrap();
    let mail = client
        .call(Command::MailboxRecv {
            agent: AgentAddr::session(id),
            wait_ms: Some(100),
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

    client
        .call(Command::SessionKill { id })
        .await
        .unwrap();
    let _ = client
        .call(Command::SessionKill { id: restored_id })
        .await;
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
    let mut client = Client::connect(ConnectOpts {
        unix: Some(guard.sock.clone()),
        tcp: None,
        auth_token: None,
    })
    .await
    .expect("connect");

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
            data: "vim -Nu NONE\r".into(),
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

async fn connect(g: &DaemonGuard) -> Client {
    Client::connect(ConnectOpts {
        unix: Some(g.sock.clone()),
        tcp: None,
        auth_token: None,
    })
    .await
    .expect("connect")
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
        assert!(matches!(r, CommandResult::Error { .. }), "save {bad:?}: {r:?}");
        let r = client
            .call(Command::LayoutLoad { name: bad.into() })
            .await
            .unwrap();
        assert!(matches!(r, CommandResult::Error { .. }), "load {bad:?}: {r:?}");
    }
    let r = client
        .call(Command::LayoutSave { name: "good-1".into() })
        .await
        .unwrap();
    assert!(matches!(r, CommandResult::Layout(_)), "{r:?}");
}

#[tokio::test]
async fn oversized_line_closes_connection_but_daemon_survives() {
    use tokio::io::AsyncWriteExt;
    let guard = start_daemon();
    let mut raw = tokio::net::UnixStream::connect(&guard.sock).await.unwrap();
    let chunk = vec![b'x'; 256 * 1024];
    // 2 MiB with no newline: exceeds MAX_LINE_BYTES.
    for _ in 0..8 {
        if raw.write_all(&chunk).await.is_err() {
            break;
        }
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
    std::fs::write(guard._home.path().join("checkpoints/junk.json"), b"{truncated").unwrap();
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
    let req = Request { v: 999, id: 7, auth: None, cmd: Command::DaemonStatus };
    w.write_all(&encode_line(&req).unwrap()).await.unwrap();
    let mut line = String::new();
    BufReader::new(r).read_line(&mut line).await.unwrap();
    assert!(line.contains("unsupported protocol version"), "{line}");
}

#[tokio::test]
async fn sigterm_removes_socket() {
    let mut guard = start_daemon();
    let pid = guard.child.id() as i32;
    unsafe { libc::kill(pid, libc::SIGTERM) };
    for _ in 0..50 {
        if !guard.sock.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!guard.sock.exists(), "socket should be removed on SIGTERM");
    let _ = guard.child.wait();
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
