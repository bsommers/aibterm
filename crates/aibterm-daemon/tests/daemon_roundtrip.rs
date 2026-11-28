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
            data: "printf 'aibterm-ok\\n'\n".into(),
        })
        .await
        .unwrap();

    tokio::time::sleep(Duration::from_millis(400)).await;

    let screen = client
        .call(Command::SessionReadScreen {
            id,
            mode: ScreenMode::Plain,
        })
        .await
        .unwrap();
    match screen {
        CommandResult::Screen { text, .. } => {
            assert!(
                text.contains("aibterm-ok") || text.contains("printf"),
                "screen was: {text:?}"
            );
        }
        other => panic!("unexpected {other:?}"),
    }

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
