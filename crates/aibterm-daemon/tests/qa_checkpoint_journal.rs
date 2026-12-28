//! Checkpoint store and `sessions.json` journal under restart and corruption.

mod qa_common;

use aibterm_client::Client;
use aibterm_core::*;
use qa_common::*;
use std::path::PathBuf;

async fn restore(c: &mut Client, checkpoint_id: CheckpointId) -> CommandResult {
    call(c, Command::CheckpointRestore { checkpoint_id }).await
}

fn file(d: &Daemon, id: CheckpointId) -> PathBuf {
    d.path().join(format!("checkpoints/{id}.json"))
}

#[tokio::test]
async fn restore_works_after_the_session_and_the_daemon_are_gone() {
    let mut d = Daemon::start();
    let mut c = d.client().await;
    let id = shell(&mut c).await;
    write(&mut c, id, "echo mark-$((6*7))\n").await;
    wait_screen(&mut c, id, "mark-42").await;
    let cp = checkpoint(&mut c, id, "before").await;
    call(&mut c, Command::SessionKill { id }).await;
    d.restart(&[]);
    let mut c = d.client().await;
    let new = match restore(&mut c, cp).await {
        CommandResult::Session(s) => s,
        other => panic!("{other:?}"),
    };
    assert_ne!(new.id, id);
    wait_screen(&mut c, new.id, "mark-42").await;
    write(&mut c, new.id, "echo after-$((1+1))\n").await;
    wait_screen(&mut c, new.id, "after-2").await;
    assert_eq!(list(&mut c, Some(id)).await.len(), 1);
}

#[tokio::test]
async fn damaged_checkpoints_are_errors_and_do_not_hide_good_ones() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let id = shell(&mut c).await;
    let good = checkpoint(&mut c, id, "good").await;
    let text = std::fs::read_to_string(file(&d, good)).unwrap();
    let mut json: serde_json::Value = serde_json::from_str(&text).unwrap();

    let truncated = CheckpointId::new();
    std::fs::write(file(&d, truncated), &text[..text.len() / 2]).unwrap();
    let future = CheckpointId::new();
    json["schema_version"] = 99.into();
    std::fs::write(file(&d, future), json.to_string()).unwrap();
    let badb64 = CheckpointId::new();
    json["schema_version"] = 1.into();
    json["vt_snapshot_b64"] = "%%%".into();
    json["info"]["id"] = badb64.to_string().into();
    std::fs::write(file(&d, badb64), json.to_string()).unwrap();

    for bad in [truncated, future, badb64, CheckpointId::new()] {
        assert!(is_error(&restore(&mut c, bad).await), "{bad}");
    }
    let ids: Vec<_> = list(&mut c, None).await.iter().map(|i| i.id).collect();
    assert!(ids.contains(&good) && !ids.contains(&truncated) && !ids.contains(&future));
    assert_eq!(sessions(&mut c).await.len(), 1);
    std::fs::remove_file(file(&d, badb64)).unwrap();
    let r = gc(&mut c, 10, None).await;
    // A checkpoint written with a newer schema is kept for a daemon that can read it.
    assert_eq!((r.kept, r.removed, r.corrupt_removed), (2, 0, 1));
    assert!(file(&d, future).exists() && !file(&d, truncated).exists());
}

#[tokio::test]
async fn garbage_vt_snapshot_restores_a_fresh_screen() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let id = shell(&mut c).await;
    let cp = checkpoint(&mut c, id, "l").await;
    let mut json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(file(&d, cp)).unwrap()).unwrap();
    json["vt_snapshot_b64"] = "Z2FyYmFnZQ==".into();
    std::fs::write(file(&d, cp), json.to_string()).unwrap();
    let new = match restore(&mut c, cp).await {
        CommandResult::Session(s) => s.id,
        other => panic!("{other:?}"),
    };
    write(&mut c, new, "echo fresh-$((2+2))\n").await;
    wait_screen(&mut c, new, "fresh-4").await;
}

#[tokio::test]
async fn gc_keeps_the_newest_per_session() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let (a, b) = (shell(&mut c).await, shell(&mut c).await);
    let mut newest = Vec::new();
    for id in [a, b] {
        for i in 0..5 {
            checkpoint(&mut c, id, &i.to_string()).await;
        }
    }
    // keep = 0 means unlimited.
    assert_eq!(gc(&mut c, 0, None).await.removed, 0);
    let r = gc(&mut c, 2, None).await;
    assert_eq!((r.kept, r.removed), (4, 6));
    for id in [a, b] {
        let labels: Vec<_> = list(&mut c, Some(id))
            .await
            .into_iter()
            .map(|i| i.label)
            .collect();
        newest.push(labels);
    }
    assert_eq!(newest, [["4", "3"], ["4", "3"]]);
}

#[tokio::test]
async fn gc_with_huge_max_age_keeps_everything() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let id = shell(&mut c).await;
    checkpoint(&mut c, id, "a").await;
    checkpoint(&mut c, id, "b").await;
    assert_eq!(gc(&mut c, 10, Some(u64::MAX)).await.removed, 0);
}

#[tokio::test]
async fn autocheckpoint_gc_keeps_manual_checkpoints() {
    let d = Daemon::start_with(&[
        ("AIBTERM_AUTOCHECKPOINT_SECS", "1"),
        ("AIBTERM_AUTOCHECKPOINT_KEEP", "2"),
    ]);
    let mut c = d.client().await;
    let id = shell(&mut c).await;
    let manual = checkpoint(&mut c, id, "before").await;
    let deadline = std::time::Instant::now() + LIMIT;
    let mut autos = std::collections::HashSet::new();
    let mut i = 0;
    // Keep the screen changing until three autocheckpoints have been taken.
    while autos.len() < 3 {
        assert!(std::time::Instant::now() < deadline, "no autocheckpoints");
        i += 1;
        write(&mut c, id, &format!("echo {i}\n")).await;
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        autos.extend(
            list(&mut c, Some(id))
                .await
                .into_iter()
                .filter(|i| i.label == "auto")
                .map(|i| i.id.to_string()),
        );
    }
    let ids: Vec<_> = list(&mut c, Some(id)).await.iter().map(|i| i.id).collect();
    assert!(ids.contains(&manual), "manual checkpoint was collected");
}

#[tokio::test]
async fn secrets_in_spawn_env_are_not_persisted() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let r = call(
        &mut c,
        Command::HarnessSpawn {
            kind: HarnessKind::Shell,
            opts: HarnessOpts {
                env: vec![("QA_API_KEY".into(), "hunter2-qa".into())],
                ..Default::default()
            },
        },
    )
    .await;
    let id = match r {
        CommandResult::Session(s) => s.id,
        other => panic!("{other:?}"),
    };
    let cp = checkpoint(&mut c, id, "l").await;
    for path in [file(&d, cp), d.path().join("sessions.json")] {
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("hunter2-qa"), "{}", path.display());
    }
}

#[tokio::test]
async fn journal_restore_preserves_identity_size_meta_and_layout() {
    let mut d = Daemon::start();
    let mut c = d.client().await;
    let a = shell(&mut c).await;
    let b = shell(&mut c).await;
    call(
        &mut c,
        Command::SessionResize {
            id: a,
            cols: 101,
            rows: 33,
            cell_width_px: 0,
            cell_height_px: 0,
        },
    )
    .await;
    call(
        &mut c,
        Command::AgentMetaUpdate {
            id: b,
            agent_meta: AgentMetaPatch {
                label: Some("lbl".into()),
                group: Some("g".into()),
                ..Default::default()
            },
        },
    )
    .await;
    let layout = call(
        &mut c,
        Command::LayoutAuto {
            mode: AutoLayoutMode::Stack,
        },
    )
    .await;
    // Resize is applied by the session worker after the reply.
    let deadline = std::time::Instant::now() + LIMIT;
    let before = loop {
        let s = sessions(&mut c).await;
        if s.iter().any(|s| s.id == a && s.cols == 101) {
            break s;
        }
        assert!(std::time::Instant::now() < deadline, "resize never applied");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    assert!(d.sigterm(LIMIT));
    d.restart(&[]);
    let mut c = d.client().await;
    let after = sessions(&mut c).await;
    assert_eq!(before.len(), after.len());
    for (x, y) in before.iter().zip(&after) {
        assert_eq!((x.id, &x.cwd, &x.created_at), (y.id, &y.cwd, &y.created_at));
        assert_eq!((x.cols, x.rows), (y.cols, y.rows));
        assert_eq!(x.agent_meta, y.agent_meta);
        assert!(y.alive);
    }
    assert_eq!(call(&mut c, Command::LayoutGet).await, layout);
}

#[tokio::test]
async fn resize_survives_sigkill() {
    let mut d = Daemon::start();
    let mut c = d.client().await;
    let id = shell(&mut c).await;
    call(
        &mut c,
        Command::SessionResize {
            id,
            cols: 111,
            rows: 37,
            cell_width_px: 0,
            cell_height_px: 0,
        },
    )
    .await;
    let deadline = std::time::Instant::now() + LIMIT;
    while sessions(&mut c).await[0].cols != 111 {
        assert!(std::time::Instant::now() < deadline, "resize never applied");
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    d.restart(&[]);
    let mut c = d.client().await;
    let s = sessions(&mut c).await.remove(0);
    assert_eq!((s.cols, s.rows), (111, 37));
}

#[tokio::test]
async fn unusable_journal_does_not_block_startup() {
    for journal in ["", TRUNCATED, FUTURE, "\u{0}\u{1}garbage"] {
        let d = seeded(journal);
        let mut c = d.client().await;
        assert!(sessions(&mut c).await.is_empty());
        shell(&mut c).await;
    }
}

/// Every file in the home directory, concatenated.
fn home_contents(d: &Daemon) -> String {
    std::fs::read_dir(d.path())
        .unwrap()
        .flatten()
        .filter_map(|e| std::fs::read(e.path()).ok())
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .collect()
}

#[tokio::test]
async fn unusable_journal_is_preserved() {
    for journal in [TRUNCATED, FUTURE] {
        let d = seeded(journal);
        let mut c = d.client().await;
        shell(&mut c).await;
        assert!(home_contents(&d).contains(journal), "lost: {journal}");
    }
}

#[tokio::test]
async fn rejected_journal_shows_in_health() {
    let d = seeded(TRUNCATED);
    let mut c = d.client().await;
    match call(&mut c, Command::DaemonHealth).await {
        CommandResult::DaemonHealth(h) => assert!(!h.journal_ok, "{h:?}"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn no_restore_leaves_the_journal_alone_until_something_changes() {
    let mut d = Daemon::start();
    let mut c = d.client().await;
    let id = shell(&mut c).await;
    d.restart(&["--no-restore"]);
    let mut c = d.client().await;
    assert!(sessions(&mut c).await.is_empty());
    d.restart(&[]);
    let mut c = d.client().await;
    assert_eq!(sessions(&mut c).await[0].id, id);
}

fn git(repo: &std::path::Path, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["-c", "user.name=qa", "-c", "user.email=qa@example.invalid"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .expect("git")
        .status
        .success();
    assert!(ok, "git {args:?}");
}

#[tokio::test]
async fn checkpoint_does_not_execute_repo_configured_commands() {
    let d = Daemon::start();
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    git(repo.path(), &["commit", "-q", "--allow-empty", "-m", "i"]);
    let marker = d.path().join("executed");
    let hook = script(
        d.path(),
        "hook.sh",
        &format!("touch '{}'", marker.display()),
    );
    git(repo.path(), &["config", "core.fsmonitor", &hook]);
    let mut c = d.client().await;
    let r = call(
        &mut c,
        Command::SessionCreate {
            cwd: repo.path().display().to_string(),
            cols: 80,
            rows: 24,
            shell: Some("/bin/sh".into()),
        },
    )
    .await;
    let id = match r {
        CommandResult::Session(s) => s.id,
        other => panic!("{other:?}"),
    };
    assert!(!marker.exists(), "ran before checkpoint");
    checkpoint(&mut c, id, "l").await;
    assert!(
        !marker.exists(),
        "daemon executed the repository's fsmonitor"
    );
}
