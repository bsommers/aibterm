//! Limits on sessions and on the checkpoint store.

mod qa_common;

use aibterm_core::*;
use qa_common::*;
use std::process::Stdio;
use std::time::{Duration, Instant};

const MAX: &str = "AIBTERM_MAX_SESSIONS";

fn refused(r: &CommandResult) {
    assert!(
        matches!(r, CommandResult::Error { message, .. } if message.contains(MAX)),
        "{r:?}"
    );
}

fn spawn_shell() -> Command {
    Command::HarnessSpawn {
        kind: HarnessKind::Shell,
        opts: HarnessOpts::default(),
    }
}

fn restore(checkpoint_id: CheckpointId) -> Command {
    Command::CheckpointRestore { checkpoint_id }
}

#[tokio::test]
async fn every_way_to_add_a_session_is_limited() {
    let d = Daemon::start_with(&[(MAX, "2")]);
    let mut c = d.client().await;
    let first = shell(&mut c).await;
    let cp = checkpoint(&mut c, first, "cp").await;

    // One place is free and the swarm needs two: nothing starts.
    let spec = SwarmSpec::from_toml_str(
        "name = \"qa\"\nstagger_ms = 0\n[[agents]]\nid = \"a\"\n[[agents]]\nid = \"b\"\n",
    )
    .unwrap();
    refused(&call(&mut c, Command::SwarmLaunch { spec }).await);
    assert_eq!(sessions(&mut c).await.len(), 1);

    let second = shell(&mut c).await;
    refused(&call(&mut c, create_cmd("/bin/sh", 80, 24)).await);
    refused(&call(&mut c, spawn_shell()).await);
    refused(&call(&mut c, restore(cp)).await);
    assert_eq!(sessions(&mut c).await.len(), 2);

    // A restart replaces a session, so it works at the limit.
    let r = call(
        &mut c,
        Command::HarnessSignal {
            id: second,
            signal: HarnessSignal::Restart,
        },
    )
    .await;
    assert!(matches!(r, CommandResult::Session(_)), "{r:?}");

    call(&mut c, Command::SessionKill { id: first }).await;
    let r = call(&mut c, restore(cp)).await;
    assert!(matches!(r, CommandResult::Session(_)), "{r:?}");
}

#[tokio::test]
async fn an_ended_session_keeps_its_place_until_it_is_killed() {
    let d = Daemon::start_with(&[(MAX, "2")]);
    let mut c = d.client().await;
    // A failed start takes no place.
    let r = call(&mut c, create_cmd("/no/such/shell", 80, 24)).await;
    assert!(is_error(&r), "{r:?}");
    let quits = script(d.path(), "quits", "exit 0");
    let ended = match call(&mut c, create_cmd(&quits, 80, 24)).await {
        CommandResult::Session(s) => s.id,
        other => panic!("create: {other:?}"),
    };
    let deadline = Instant::now() + LIMIT;
    while sessions(&mut c).await.iter().any(|s| s.alive) {
        assert!(Instant::now() < deadline, "the program did not end");
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    shell(&mut c).await;
    let r = call(&mut c, create_cmd("/bin/sh", 80, 24)).await;
    refused(&r);
    assert!(
        matches!(&r, CommandResult::Error { message, .. }
            if message.contains("2 held, 1 of them ended")
                && message.contains("aibterm session kill <id>")),
        "{r:?}"
    );
    call(&mut c, Command::SessionKill { id: ended }).await;
    shell(&mut c).await;
}

#[tokio::test]
async fn concurrent_requests_cannot_pass_the_limit_together() {
    let d = Daemon::start_with(&[(MAX, "2")]);
    let mut clients = Vec::new();
    for _ in 0..8 {
        clients.push(d.client().await);
    }
    let tasks: Vec<_> = clients
        .into_iter()
        .map(|mut c| tokio::spawn(async move { call(&mut c, create_cmd("/bin/sh", 80, 24)).await }))
        .collect();
    let mut created = 0;
    for task in tasks {
        match task.await.unwrap() {
            CommandResult::Session(_) => created += 1,
            r => refused(&r),
        }
    }
    assert_eq!(created, 2);
    assert_eq!(sessions(&mut d.client().await).await.len(), 2);
}

#[tokio::test]
async fn a_lower_limit_does_not_lose_restored_sessions() {
    let mut d = Daemon::start_with(&[(MAX, "3")]);
    {
        let mut c = d.client().await;
        for _ in 0..3 {
            shell(&mut c).await;
        }
    }
    d.sigkill();
    let home = std::mem::replace(&mut d.home, tempfile::tempdir().unwrap());
    let d = Daemon::start_in(home, &[(MAX, "1")]);
    let mut c = d.client().await;
    assert_eq!(sessions(&mut c).await.len(), 3);
    refused(&call(&mut c, create_cmd("/bin/sh", 80, 24)).await);
}

#[test]
fn a_limit_that_is_not_a_positive_integer_stops_the_daemon() {
    for bad in ["0", "-1", "many", ""] {
        let home = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_aibtermd"))
            .env("AIBTERM_HOME", home.path())
            .env("AIBTERM_SOCK", home.path().join("d.sock"))
            .env(MAX, bad)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + LIMIT;
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("the daemon started with {MAX}={bad:?}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let out = child.wait_with_output().unwrap();
        assert!(!out.status.success());
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains(MAX), "{err}");
    }
}

/// A home whose store holds `n` checkpoint files with the given contents.
fn seeded_store(n: usize, contents: &str) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("checkpoints");
    std::fs::create_dir(&dir).unwrap();
    for i in 0..n {
        std::fs::write(dir.join(format!("seed{i}.json")), contents).unwrap();
    }
    home
}

fn stored(d: &Daemon) -> usize {
    std::fs::read_dir(d.path().join("checkpoints"))
        .unwrap()
        .count()
}

async fn wait_full_warning(d: &Daemon) {
    let log = d.path().join("aibtermd.log");
    let deadline = Instant::now() + LIMIT;
    while !std::fs::read_to_string(&log)
        .unwrap_or_default()
        .contains("checkpoint store is full")
    {
        assert!(Instant::now() < deadline, "no warning");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn old_automatic_record() -> String {
    format!(
        r#"{{"origin":"automatic","schema_version":1,"info":{{"id":"{}","session_id":"{}",
        "label":"auto","created_at":"2020-01-01T00:00:00Z","agent_meta":{{}},"git_ref":null}},
        "cwd":"/","argv":[],"env":[],"cols":80,"rows":24,"screen_text":"","vt_snapshot_b64":""}}"#,
        CheckpointId::new(),
        SessionId::new()
    )
}

#[tokio::test]
async fn a_full_checkpoint_store_refuses_and_warns() {
    let d = Daemon::start_in(
        seeded_store(MAX_CHECKPOINTS, "{}"),
        &[("AIBTERM_AUTOCHECKPOINT_SECS", "1"), ("RUST_LOG", "warn")],
    );
    let mut c = d.client().await;
    let session_id = shell(&mut c).await;
    let r = call(
        &mut c,
        Command::CheckpointCreate {
            session_id,
            label: "one too many".into(),
            agent_meta: AgentMeta::default(),
        },
    )
    .await;
    assert!(
        matches!(&r, CommandResult::Error { message, .. }
            if message.contains("500") && message.contains("checkpoint gc --keep N")
                && message.contains("--max-age-secs S")),
        "{r:?}"
    );
    write(&mut c, session_id, "echo changed\n").await;
    wait_full_warning(&d).await;
    assert_eq!(stored(&d), MAX_CHECKPOINTS);
}

#[tokio::test]
async fn an_idle_daemon_expires_old_automatic_checkpoints() {
    let d = Daemon::start_in(
        seeded_store(1, &old_automatic_record()),
        &[("AIBTERM_AUTOCHECKPOINT_SECS", "1")],
    );
    let deadline = Instant::now() + LIMIT;
    while stored(&d) > 0 {
        assert!(Instant::now() < deadline, "not expired");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn keep_zero_expires_nothing_even_when_the_store_is_full() {
    let d = Daemon::start_in(
        seeded_store(MAX_CHECKPOINTS, &old_automatic_record()),
        &[
            ("AIBTERM_AUTOCHECKPOINT_SECS", "1"),
            ("AIBTERM_AUTOCHECKPOINT_KEEP", "0"),
            ("RUST_LOG", "warn"),
        ],
    );
    let mut c = d.client().await;
    let id = shell(&mut c).await;
    write(&mut c, id, "echo changed\n").await;
    wait_full_warning(&d).await;
    assert_eq!(stored(&d), MAX_CHECKPOINTS);
}
