//! Integration tests for mailbox health, dead-letter replay, and env-scrub diagnostics.

use aibterm_client::{Client, ConnectOpts};
use aibterm_core::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command as ProcessCommand, Stdio};
use std::time::Duration;

struct DaemonGuard {
    child: Child,
    sock: PathBuf,
    home: PathBuf,
    _tmp: Option<tempfile::TempDir>,
}

impl DaemonGuard {
    fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_file(&self.sock);
    }
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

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

fn start_daemon_in(home_dir: PathBuf, extra_env: &[(&str, &str)], extra_args: &[&str]) -> Child {
    let sock = home_dir.join("aibtermd.sock");
    let bin = env!("CARGO_BIN_EXE_aibtermd");
    let mut cmd = ProcessCommand::new(bin);
    cmd.env("AIBTERM_HOME", &home_dir)
        .env("AIBTERM_SOCK", &sock)
        .env("RUST_LOG", "error")
        .args(extra_args)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().expect("spawn aibtermd");
    wait_for_socket(&mut child, &sock);
    child
}

fn start_daemon(extra_env: &[(&str, &str)], extra_args: &[&str]) -> DaemonGuard {
    let tmp = tempfile::tempdir().expect("tmpdir");
    let home = tmp.path().to_path_buf();
    let sock = home.join("aibtermd.sock");
    let child = start_daemon_in(home.clone(), extra_env, extra_args);
    DaemonGuard {
        child,
        sock,
        home,
        _tmp: Some(tmp),
    }
}

fn restart_daemon(guard: &mut DaemonGuard, extra_env: &[(&str, &str)], extra_args: &[&str]) {
    guard.stop();
    guard.child = start_daemon_in(guard.home.clone(), extra_env, extra_args);
}

async fn connect_with(sock: &Path, token: Option<&str>) -> Client {
    Client::connect(ConnectOpts {
        unix: Some(sock.to_path_buf()),
        tcp: None,
        auth_token: token.map(str::to_string),
    })
    .await
    .expect("connect to daemon")
}

async fn health(client: &mut Client) -> DaemonHealth {
    match client.call(Command::DaemonHealth).await.unwrap() {
        CommandResult::DaemonHealth(h) => h,
        other => panic!("expected DaemonHealth, got {other:?}"),
    }
}

fn make_mail(subject: &str, body: &str) -> MailMessage {
    MailMessage {
        subject: subject.into(),
        body: body.into(),
        from: Some(AgentAddr::named("coord")),
        ttl_secs: None,
        max_deliveries: Some(2),
    }
}

#[tokio::test]
async fn mailbox_health_counts_and_redacts_sensitive_fields() {
    let guard = start_daemon(&[], &[]);
    let mut client = connect_with(&guard.sock, None).await;
    let agent = AgentAddr::named("health-worker");

    let initial = health(&mut client).await;
    assert_eq!(initial.mailbox, MailboxHealth::default());

    let leased_body = "TOP-SECRET-LEASED-BODY-991";
    let leased_subj = "SECRET-LEASED-SUBJECT-991";
    let pending_body = "TOP-SECRET-PENDING-BODY-992";
    let pending_subj = "SECRET-PENDING-SUBJECT-992";
    let dl_body = "TOP-SECRET-DL-BODY-993";
    let dl_subj = "SECRET-DL-SUBJECT-993";

    // Send 3 messages: lease first, dead-letter second, leave third pending.
    let _m1 = client
        .call(Command::MailboxSend {
            to: agent.clone(),
            msg: make_mail(leased_subj, leased_body),
        })
        .await
        .unwrap();
    let _m2 = client
        .call(Command::MailboxSend {
            to: agent.clone(),
            msg: make_mail(dl_subj, dl_body),
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let _m3 = client
        .call(Command::MailboxSend {
            to: agent.clone(),
            msg: make_mail(pending_subj, pending_body),
        })
        .await
        .unwrap();

    // Lease m1.
    let l1 = match client
        .call(Command::MailboxRecv {
            agent: agent.clone(),
            wait_ms: Some(100),
            lease_ms: Some(10_000),
        })
        .await
        .unwrap()
    {
        CommandResult::Mail(env) => env,
        other => panic!("expected mail, got {other:?}"),
    };
    let tok1 = l1.lease_token.expect("lease token");

    // Lease m2 and dead-letter it via nack(requeue=false).
    let l2 = match client
        .call(Command::MailboxRecv {
            agent: agent.clone(),
            wait_ms: Some(100),
            lease_ms: Some(10_000),
        })
        .await
        .unwrap()
    {
        CommandResult::Mail(env) => env,
        other => panic!("expected mail, got {other:?}"),
    };
    client
        .call(Command::MailboxNack {
            id: l2.id,
            lease_token: l2.lease_token,
            requeue: false,
        })
        .await
        .unwrap();

    // Inject a persistence failure by swapping mail dir with a regular file.
    let mail_dir = guard.home.join("mail");
    let mail_bak = guard.home.join("mail.bak");
    fs::rename(&mail_dir, &mail_bak).unwrap();
    fs::write(&mail_dir, b"blocker").unwrap();

    let failed_send = client
        .call(Command::MailboxSend {
            to: agent,
            msg: make_mail("fail-subj", "fail-body"),
        })
        .await
        .unwrap();
    assert!(matches!(failed_send, CommandResult::Error { .. }));

    // Restore mail dir.
    fs::remove_file(&mail_dir).unwrap();
    fs::rename(&mail_bak, &mail_dir).unwrap();

    let h = health(&mut client).await;
    assert_eq!(h.mailbox.pending, 1);
    assert_eq!(h.mailbox.leased, 1);
    assert_eq!(h.mailbox.dead_letters, 1);
    assert!(h.mailbox.oldest_pending_age_secs.is_some());
    assert_eq!(h.mailbox.persistence_failures, 1);

    let json = serde_json::to_string(&h).unwrap();
    for secret in [
        leased_body,
        leased_subj,
        pending_body,
        pending_subj,
        dl_body,
        dl_subj,
        &tok1,
    ] {
        assert!(
            !json.contains(secret),
            "health JSON leaked `{secret}`: {json}"
        );
    }
}

#[tokio::test]
async fn dead_letter_replay_preview_write_before_archive_and_duplicate_protection() {
    let mut guard = start_daemon(&[], &[]);
    let mut client = connect_with(&guard.sock, None).await;
    let agent = AgentAddr::named("replay-worker");

    let sent = match client
        .call(Command::MailboxSend {
            to: agent.clone(),
            msg: make_mail("job-alpha", "payload-alpha"),
        })
        .await
        .unwrap()
    {
        CommandResult::Mail(env) => env,
        other => panic!("expected mail, got {other:?}"),
    };
    let leased = match client
        .call(Command::MailboxRecv {
            agent: agent.clone(),
            wait_ms: Some(100),
            lease_ms: Some(10_000),
        })
        .await
        .unwrap()
    {
        CommandResult::Mail(env) => env,
        other => panic!("expected mail, got {other:?}"),
    };
    client
        .call(Command::MailboxNack {
            id: leased.id.clone(),
            lease_token: leased.lease_token,
            requeue: false,
        })
        .await
        .unwrap();

    // Traversal and unknown IDs are rejected.
    let bad = client
        .call(Command::MailboxDeadLetterReplay {
            id: "../secret".into(),
            dry_run: true,
        })
        .await
        .unwrap();
    assert!(matches!(bad, CommandResult::Error { .. }));

    // Preview does not mutate state.
    let preview = match client
        .call(Command::MailboxDeadLetterReplay {
            id: sent.id.clone(),
            dry_run: true,
        })
        .await
        .unwrap()
    {
        CommandResult::MailReplay(r) => r,
        other => panic!("expected MailReplay, got {other:?}"),
    };
    assert_eq!(preview.source_id, sent.id);
    assert!(preview.dry_run);
    assert!(preview.replayed_id.is_none());
    assert!(!preview.already_replayed);
    assert_eq!(preview.subject, "job-alpha");
    assert_eq!(health(&mut client).await.mailbox.dead_letters, 1);
    assert_eq!(health(&mut client).await.mailbox.pending, 0);

    // Inject write failure before replay: original dead-letter must remain untouched.
    let mail_dir = guard.home.join("mail");
    let mail_bak = guard.home.join("mail.bak");
    fs::rename(&mail_dir, &mail_bak).unwrap();
    fs::write(&mail_dir, b"blocker").unwrap();

    let failed_replay = client
        .call(Command::MailboxDeadLetterReplay {
            id: sent.id.clone(),
            dry_run: false,
        })
        .await
        .unwrap();
    assert!(matches!(failed_replay, CommandResult::Error { .. }));

    fs::remove_file(&mail_dir).unwrap();
    fs::rename(&mail_bak, &mail_dir).unwrap();

    assert!(guard
        .home
        .join("mail")
        .join("dead-letter")
        .join(format!("{}.json", sent.id))
        .is_file());
    assert!(!guard
        .home
        .join("mail")
        .join("dead-letter")
        .join("replayed")
        .join(format!("{}.json", sent.id))
        .exists());
    let after_fail = health(&mut client).await;
    assert_eq!(after_fail.mailbox.dead_letters, 1);
    assert_eq!(after_fail.mailbox.pending, 0);
    assert_eq!(after_fail.mailbox.persistence_failures, 1);

    // Live replay succeeds and links new envelope back to source.
    let replayed = match client
        .call(Command::MailboxDeadLetterReplay {
            id: sent.id.clone(),
            dry_run: false,
        })
        .await
        .unwrap()
    {
        CommandResult::MailReplay(r) => r,
        other => panic!("expected MailReplay, got {other:?}"),
    };
    let new_id = replayed.replayed_id.expect("new replayed id");
    assert_ne!(new_id, sent.id);
    assert!(!replayed.dry_run);
    assert!(!replayed.already_replayed);
    assert!(!guard
        .home
        .join("mail")
        .join("dead-letter")
        .join(format!("{}.json", sent.id))
        .exists());
    assert!(guard
        .home
        .join("mail")
        .join("dead-letter")
        .join("replayed")
        .join(format!("{}.json", sent.id))
        .is_file());

    // Duplicate replay rejected live.
    let dup = client
        .call(Command::MailboxDeadLetterReplay {
            id: sent.id.clone(),
            dry_run: false,
        })
        .await
        .unwrap();
    assert!(matches!(dup, CommandResult::Error { .. }));

    // Duplicate replay preview reports already_replayed = true.
    let dup_preview = match client
        .call(Command::MailboxDeadLetterReplay {
            id: sent.id.clone(),
            dry_run: true,
        })
        .await
        .unwrap()
    {
        CommandResult::MailReplay(r) => r,
        other => panic!("expected MailReplay, got {other:?}"),
    };
    assert!(dup_preview.already_replayed);
    assert!(dup_preview.replayed_id.is_none());

    // Restart daemon: duplicate replay protection and replayed pending message survive.
    restart_daemon(&mut guard, &[], &[]);
    let mut client = connect_with(&guard.sock, None).await;

    let dup_after_restart = client
        .call(Command::MailboxDeadLetterReplay {
            id: sent.id.clone(),
            dry_run: false,
        })
        .await
        .unwrap();
    assert!(matches!(dup_after_restart, CommandResult::Error { .. }));

    let got = match client
        .call(Command::MailboxRecv {
            agent,
            wait_ms: Some(100),
            lease_ms: None,
        })
        .await
        .unwrap()
    {
        CommandResult::Mail(env) => env,
        other => panic!("expected replayed mail, got {other:?}"),
    };
    assert_eq!(got.id, new_id);
    assert_eq!(got.replayed_from.as_deref(), Some(sent.id.as_str()));
    assert_eq!(got.subject, "job-alpha");
    assert_eq!(got.body, "payload-alpha");
    assert_eq!(got.delivery_count, 0);
}

#[tokio::test]
async fn scoped_tokens_enforce_replay_preview_vs_live() {
    let guard = start_daemon(
        &[],
        &[
            "--scoped-token",
            "admin:adm-tok",
            "--scoped-token",
            "agent:agt-tok",
            "--scoped-token",
            "readonly:ro-tok",
        ],
    );
    let mut admin = connect_with(&guard.sock, Some("adm-tok")).await;
    let mut agent = connect_with(&guard.sock, Some("agt-tok")).await;
    let mut ro = connect_with(&guard.sock, Some("ro-tok")).await;

    let addr = AgentAddr::named("scope-worker");
    let sent = match admin
        .call(Command::MailboxSend {
            to: addr.clone(),
            msg: make_mail("scoped-dl", "body"),
        })
        .await
        .unwrap()
    {
        CommandResult::Mail(env) => env,
        other => panic!("expected mail, got {other:?}"),
    };
    let leased = match admin
        .call(Command::MailboxRecv {
            agent: addr,
            wait_ms: Some(100),
            lease_ms: Some(10_000),
        })
        .await
        .unwrap()
    {
        CommandResult::Mail(env) => env,
        other => panic!("expected mail, got {other:?}"),
    };
    admin
        .call(Command::MailboxNack {
            id: leased.id,
            lease_token: leased.lease_token,
            requeue: false,
        })
        .await
        .unwrap();

    // Readonly allows dry_run preview and rejects live replay.
    let ro_preview = ro
        .call(Command::MailboxDeadLetterReplay {
            id: sent.id.clone(),
            dry_run: true,
        })
        .await
        .unwrap();
    assert!(matches!(ro_preview, CommandResult::MailReplay(r) if r.dry_run));

    let ro_live = ro
        .call(Command::MailboxDeadLetterReplay {
            id: sent.id.clone(),
            dry_run: false,
        })
        .await;
    assert!(ro_live.is_err() || matches!(ro_live, Ok(CommandResult::Error { .. })));

    // Agent allows dry_run preview and rejects live replay.
    let agt_preview = agent
        .call(Command::MailboxDeadLetterReplay {
            id: sent.id.clone(),
            dry_run: true,
        })
        .await
        .unwrap();
    assert!(matches!(agt_preview, CommandResult::MailReplay(r) if r.dry_run));

    let agt_live = agent
        .call(Command::MailboxDeadLetterReplay {
            id: sent.id.clone(),
            dry_run: false,
        })
        .await;
    assert!(agt_live.is_err() || matches!(agt_live, Ok(CommandResult::Error { .. })));

    // Admin allows live replay.
    let adm_live = admin
        .call(Command::MailboxDeadLetterReplay {
            id: sent.id,
            dry_run: false,
        })
        .await
        .unwrap();
    assert!(
        matches!(adm_live, CommandResult::MailReplay(r) if !r.dry_run && r.replayed_id.is_some())
    );
}

#[tokio::test]
async fn env_scrub_diagnostics_reports_names_only() {
    let secret_thread = "sk-secret-thread-id-XYZ";
    let secret_token = "tok-super-secret-messaging-999";
    let fake_transcript = "/Users/example/.claude/projects/transcript-secret.jsonl";
    let fake_socket = "/tmp/herdr-secret-pane.sock";

    let guard = start_daemon(
        &[
            ("CODEX_THREAD_ID", secret_thread),
            ("CLAUDE_CODE_MESSAGING_TOKEN", secret_token),
            ("CLAUDE_CODE_SESSION_ID", fake_transcript),
            ("HERDR_SOCKET_PATH", fake_socket),
            ("CLAUDE_CONFIG_DIR", "/tmp/kept-config"),
        ],
        &[],
    );
    let mut client = connect_with(&guard.sock, None).await;
    let h = health(&mut client).await;

    for expected in [
        "CODEX_THREAD_ID",
        "CLAUDE_CODE_MESSAGING_TOKEN",
        "CLAUDE_CODE_SESSION_ID",
        "HERDR_SOCKET_PATH",
    ] {
        assert!(
            h.scrubbed_env_markers.iter().any(|n| n == expected),
            "missing marker `{expected}` in {:?}",
            h.scrubbed_env_markers
        );
    }
    assert!(
        !h.scrubbed_env_markers
            .iter()
            .any(|n| n == "CLAUDE_CONFIG_DIR"),
        "config var must not appear in scrubbed_env_markers"
    );

    let json = serde_json::to_string(&h).unwrap();
    for leaked in [secret_thread, secret_token, fake_transcript, fake_socket] {
        assert!(
            !json.contains(leaked),
            "DaemonHealth leaked `{leaked}`: {json}"
        );
    }
}
