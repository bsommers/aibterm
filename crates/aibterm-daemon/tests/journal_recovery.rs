//! Startup failures must survive a later successful journal write.
use aibterm_client::{Client, ConnectOpts};
use aibterm_core::{Command, CommandResult, SessionId};
use serde_json::{json, Value};
use std::fs;
use std::time::Duration;

async fn save_after_recovery(home: &std::path::Path) -> String {
    let sock = home.join("daemon.sock");
    let mut daemon = tokio::process::Command::new(env!("CARGO_BIN_EXE_aibtermd"))
        .env("AIBTERM_HOME", home)
        .env("AIBTERM_SOCK", &sock)
        .env_remove("AIBTERM_SCOPED_TOKENS")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut client = Client::connect_retry(
        ConnectOpts {
            unix: Some(sock),
            tcp: None,
            auth_token: None,
        },
        Duration::from_secs(10),
    )
    .await
    .unwrap();
    let result = client
        .call(Command::SessionCreate {
            cwd: home.display().to_string(),
            cols: 80,
            rows: 24,
            shell: Some("/bin/sh".into()),
        })
        .await
        .unwrap();
    assert!(matches!(result, CommandResult::Session(_)), "{result:?}");
    let CommandResult::DaemonHealth(health) = client.call(Command::DaemonHealth).await.unwrap()
    else {
        panic!("expected daemon health");
    };
    assert!(!health.healthy && !health.journal_ok);
    assert_eq!(health.sessions_total, 1);
    daemon.kill().await.unwrap();
    health.journal_error.expect("recovery warning")
}

#[tokio::test]
async fn rejected_journal_shows_in_health() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("sessions.json");
    fs::write(&path, b"{truncated").unwrap();
    let warning = save_after_recovery(home.path()).await;
    assert!(warning.contains("preserved at"), "{warning}");
    let saved: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(saved["sessions"].as_array().unwrap().len(), 1);
    assert!(fs::read_dir(home.path())
        .unwrap()
        .filter_map(|entry| fs::read(entry.unwrap().path()).ok())
        .any(|bytes| bytes == b"{truncated"));
}

#[tokio::test]
async fn failed_restore_survives_next_journal_write() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("sessions.json");
    let id = SessionId::new();
    let missing = home.path().join("missing-executable");
    let record = json!({
        "id": id, "cwd": home.path(), "argv": [missing, "--resume"],
        "cols": 80, "rows": 24, "created_at": "2026-01-01T00:00:00Z"
    });
    let seed = json!({"schema_version":1, "saved_at":"x", "sessions":[record]});
    fs::write(&path, serde_json::to_vec(&seed).unwrap()).unwrap();
    let warning = save_after_recovery(home.path()).await;
    assert!(warning.contains("failed to restore"), "{warning}");
    let saved: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let sessions = saved["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2);
    let failed = sessions.iter().find(|s| s["id"] == record["id"]).unwrap();
    for key in ["cwd", "argv", "cols", "rows", "created_at"] {
        assert_eq!(failed[key], record[key]);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn unreadable_journal_blocks_overwrite() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("sessions.json");
    // ELOOP is deterministic even when the test runs as root.
    std::os::unix::fs::symlink(&path, &path).unwrap();
    let warning = save_after_recovery(home.path()).await;
    assert!(warning.contains("writes disabled"), "{warning}");
    assert_eq!(fs::read_link(&path).unwrap(), path);
}

#[tokio::test]
async fn session_with_a_removed_directory_is_restored() {
    let home = tempfile::tempdir().unwrap();
    let id = SessionId::new();
    let record = json!({
        "id": id, "cwd": home.path().join("removed"), "argv": ["/bin/sh"],
        "cols": 80, "rows": 24, "created_at": "2026-01-01T00:00:00Z"
    });
    let seed = json!({"schema_version":1, "saved_at":"x", "sessions":[record]});
    fs::write(
        home.path().join("sessions.json"),
        serde_json::to_vec(&seed).unwrap(),
    )
    .unwrap();
    let sock = home.path().join("daemon.sock");
    let mut daemon = tokio::process::Command::new(env!("CARGO_BIN_EXE_aibtermd"))
        .env("AIBTERM_HOME", home.path())
        .env("AIBTERM_SOCK", &sock)
        .env_remove("AIBTERM_SCOPED_TOKENS")
        .env_remove("AIBTERM_NO_RESTORE")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut client = Client::connect_retry(
        ConnectOpts {
            unix: Some(sock),
            tcp: None,
            auth_token: None,
        },
        Duration::from_secs(10),
    )
    .await
    .unwrap();
    let CommandResult::SessionList { sessions } = client.call(Command::SessionList).await.unwrap()
    else {
        panic!("expected a session list");
    };
    daemon.kill().await.unwrap();
    assert_eq!(sessions.len(), 1, "{sessions:?}");
    assert_eq!(sessions[0].id, id);
    assert_eq!(sessions[0].cwd, home.path().display().to_string());
}
