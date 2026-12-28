//! Session lifecycle edges.

mod qa_common;

use aibterm_core::*;
use qa_common::*;
use std::path::Path;
use std::time::{Duration, Instant};

fn write_bytes(id: SessionId, data: &[u8]) -> Command {
    use base64::Engine;
    Command::SessionWriteBytes {
        id,
        data_b64: base64::engine::general_purpose::STANDARD.encode(data),
    }
}

#[cfg(target_os = "linux")]
fn daemon_children(pid: u32) -> usize {
    let mut n = 0;
    for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Ok(stat) = std::fs::read_to_string(e.path().join("stat")) else {
            continue;
        };
        let ppid = stat
            .rsplit_once(") ")
            .and_then(|(_, rest)| rest.split_whitespace().nth(1))
            .and_then(|p| p.parse::<u32>().ok());
        if ppid == Some(pid) {
            n += 1;
        }
    }
    n
}

#[tokio::test]
async fn unknown_session_is_an_error_everywhere_and_kill_is_not_repeatable() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let id = shell(&mut c).await;
    assert_eq!(
        call(&mut c, Command::SessionKill { id }).await,
        CommandResult::Empty
    );
    for id in [id, SessionId::new()] {
        for cmd in [
            Command::SessionKill { id },
            Command::SessionAttach { id },
            resize(id, 10, 10),
            write_bytes(id, b"x"),
            Command::SessionScroll {
                id,
                action: ScrollAction::Top,
            },
            Command::SessionPaste {
                id,
                text: "x".into(),
            },
            Command::SessionFocus { id, focused: false },
            Command::HarnessSignal {
                id,
                signal: HarnessSignal::Restart,
            },
            Command::CheckpointCreate {
                session_id: id,
                label: "l".into(),
                agent_meta: AgentMeta::default(),
            },
        ] {
            let shown = format!("{cmd:?}");
            assert!(is_error(&call(&mut c, cmd).await), "{shown}");
        }
        assert!(is_error(&write(&mut c, id, "x").await));
    }
    assert!(sessions(&mut c).await.is_empty());
}

#[tokio::test]
async fn exited_shell_stays_listed_readable_and_killable() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let id = shell(&mut c).await;
    write(&mut c, id, "echo bye-$((40+2)); exit 3\n").await;
    wait_screen(&mut c, id, "bye-42").await;
    wait_dead(&mut c, id).await;
    assert_eq!(
        info(&mut c, id).await.agent_meta.status,
        AgentStatus::Exited
    );
    assert!(screen_text(&mut c, id).await.contains("bye-42"));
    let _ = call(&mut c, resize(id, 30, 5)).await;
    assert_eq!(
        call(&mut c, Command::SessionKill { id }).await,
        CommandResult::Empty
    );
    d.assert_healthy().await;
}

#[tokio::test]
async fn spawn_failure_creates_no_session() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let r = call(&mut c, create_cmd("/nonexistent/qa-shell", 80, 24)).await;
    assert!(is_error(&r), "{r:?}");
    assert!(sessions(&mut c).await.is_empty());
}

#[tokio::test]
async fn degenerate_resizes_leave_the_session_usable() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let id = shell(&mut c).await;
    for (cols, rows) in [(0, 0), (1, 1), (0, 10), (10, 0), (2000, 1), (1, 2000)] {
        let _ = call(&mut c, resize(id, cols, rows)).await;
        let _ = screen_text(&mut c, id).await;
    }
    call(&mut c, resize(id, 80, 24)).await;
    write(&mut c, id, "echo ok-$((1+1))\n").await;
    wait_screen(&mut c, id, "ok-2").await;
}

#[tokio::test]
async fn all_byte_values_reach_the_child_unchanged() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let out = d.path().join("bytes.bin");
    let body = format!(
        "stty raw -echo; echo READY; head -c 256 > '{}'; echo DONE; exec sleep 30",
        out.display()
    );
    let id = scripted(&d, &mut c, &body).await;
    let data: Vec<u8> = (0..=255).collect();
    assert_eq!(
        call(&mut c, write_bytes(id, &data)).await,
        CommandResult::Empty
    );
    wait_screen(&mut c, id, "DONE").await;
    assert_eq!(std::fs::read(&out).unwrap(), data);
}

#[tokio::test]
async fn multibyte_text_and_bad_base64() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let id = shell(&mut c).await;
    write(&mut c, id, "echo 'héllo wörld 字🦀'\n").await;
    wait_screen(&mut c, id, "héllo wörld").await;
    wait_screen(&mut c, id, "字").await;
    let r = call(
        &mut c,
        Command::SessionWriteBytes {
            id,
            data_b64: "!!not base64".into(),
        },
    )
    .await;
    assert!(is_error(&r), "{r:?}");
}

#[tokio::test]
async fn large_write_to_a_reading_child_arrives_whole() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let body = "stty raw -echo; echo READY; head -c 700000 | wc -c; exec sleep 30";
    let id = scripted(&d, &mut c, body).await;
    assert_eq!(
        write(&mut c, id, &"a".repeat(700_000)).await,
        CommandResult::Empty
    );
    wait_screen(&mut c, id, "700000").await;
}

#[tokio::test]
async fn wedged_child_does_not_stall_other_sessions() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let deaf = scripted(&d, &mut c, DEAF).await;
    write(&mut c, deaf, &"a".repeat(500_000)).await;
    for _ in 0..200 {
        // Must answer (success or "queue full"), never hang.
        let _ = write(&mut c, deaf, "b").await;
    }
    let other = shell(&mut c).await;
    write(&mut c, other, "echo alive-$((2+3))\n").await;
    wait_screen(&mut c, other, "alive-5").await;
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn many_sessions_are_all_reaped() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let mut ids = Vec::new();
    for _ in 0..60 {
        ids.push(shell(&mut c).await);
    }
    assert_eq!(sessions(&mut c).await.len(), 60);
    for id in ids {
        call(&mut c, Command::SessionKill { id }).await;
    }
    assert!(sessions(&mut c).await.is_empty());
    let deadline = Instant::now() + LIMIT;
    while daemon_children(d.child.id()) != 0 {
        assert!(Instant::now() < deadline, "child processes left behind");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    match call(&mut c, Command::LayoutGet).await {
        CommandResult::Layout(l) => assert!(l.session_ids().is_empty()),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn zero_sized_create_is_rejected() {
    let d = Daemon::start();
    let mut c = d.client().await;
    for (cols, rows) in [(0, 0), (0, 24), (80, 0)] {
        let r = call(&mut c, create_cmd("/bin/sh", cols, rows)).await;
        assert!(is_error(&r), "{cols}x{rows}: {r:?}");
    }
    assert!(sessions(&mut c).await.is_empty());
}

#[tokio::test]
async fn swarm_with_one_bad_size_starts_no_agent() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let spec = SwarmSpec::from_toml_str(
        "name = \"qa\"\nstagger_ms = 0\n[[agents]]\nid = \"a\"\n[[agents]]\nid = \"b\"\ncols = 5000\n",
    )
    .unwrap();
    let r = call(&mut c, Command::SwarmLaunch { spec }).await;
    assert!(is_error(&r), "{r:?}");
    assert!(sessions(&mut c).await.is_empty());
}

#[tokio::test]
async fn zero_resize_is_rejected() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let id = shell(&mut c).await;
    let r = call(&mut c, resize(id, 0, 0)).await;
    assert!(is_error(&r), "{r:?}");
}

#[tokio::test]
async fn oversized_create_and_resize_are_rejected() {
    let d = Daemon::start();
    let mut c = d.client().await;
    for (cols, rows) in [(5000, 1), (1, 5000), (1001, 24)] {
        let r = call(&mut c, create_cmd("/bin/sh", cols, rows)).await;
        assert!(is_error(&r), "{cols}x{rows}: {r:?}");
    }
    assert!(sessions(&mut c).await.is_empty());
    let id = shell(&mut c).await;
    for (cols, rows) in [(5000, 1), (1, 5000)] {
        let r = call(&mut c, resize(id, cols, rows)).await;
        assert!(is_error(&r), "{cols}x{rows}: {r:?}");
    }
    // The largest accepted side still works.
    for (cols, rows) in [(1000, 2), (2, 1000)] {
        let r = call(&mut c, resize(id, cols, rows)).await;
        assert!(!is_error(&r), "{cols}x{rows}: {r:?}");
    }
}

#[tokio::test]
async fn large_write_to_cat_does_not_wedge_the_session() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let body = "stty -echo; echo READY; cat; exec sleep 30";
    let id = scripted(&d, &mut c, body).await;
    let line = format!("{}\n", "y".repeat(63));
    let mut data = line.repeat(14_000);
    data.push_str("END-MARK\n");
    write(&mut c, id, &data).await;
    wait_screen(&mut c, id, "END-MARK").await;
}

#[tokio::test]
async fn kill_returns_when_child_stopped_reading_input() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let id = scripted(&d, &mut c, DEAF).await;
    let r = write(&mut c, id, &"a".repeat(500_000)).await;
    assert!(!is_error(&r), "{r:?}");
    d.assert_healthy().await;
    let started = Instant::now();
    call(&mut c, Command::SessionKill { id }).await;
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "kill took {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn sigterm_exits_when_a_child_stopped_reading_input() {
    let mut d = Daemon::start();
    let mut c = d.client().await;
    let id = scripted(&d, &mut c, DEAF).await;
    write(&mut c, id, &"a".repeat(500_000)).await;
    assert!(d.sigterm(Duration::from_secs(7)), "daemon still running");
}

#[tokio::test]
async fn input_for_a_program_that_never_reads_is_bounded() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let id = scripted(&d, &mut c, DEAF).await;
    // Unread input is held up to a cap; past it the write is refused.
    let chunk = "a".repeat(700_000);
    let mut refused = false;
    for _ in 0..12 {
        if is_error(&write(&mut c, id, &chunk).await) {
            refused = true;
            break;
        }
    }
    assert!(refused, "8 MB of unread input was accepted");
    // Fill the backlog to the last byte.
    let mut size = chunk.len();
    while size > 0 {
        if is_error(&write(&mut c, id, &chunk[..size]).await) {
            size /= 2;
        }
    }
    // Other kinds of input are refused too, not dropped behind a success.
    let key = Command::SessionKey {
        id,
        event: TerminalKeyEvent {
            key: TermKey::Enter,
            action: KeyAction::default(),
            mods: KeyMods::default(),
            utf8: None,
            unshifted_codepoint: None,
            option_as_alt: false,
        },
    };
    let paste = Command::SessionPaste {
        id,
        text: "p".into(),
    };
    let pause = Command::HarnessSignal {
        id,
        signal: HarnessSignal::Pause,
    };
    for input in [key, paste, pause] {
        let r = call(&mut c, input.clone()).await;
        assert!(is_error(&r), "{input:?}: {r:?}");
    }
    d.assert_healthy().await;
    // Other sessions keep working.
    let other = shell(&mut c).await;
    write(&mut c, other, "echo still-$((40+2))\n").await;
    wait_screen(&mut c, other, "still-42").await;
}

fn harness_cmd(cwd: Option<&str>) -> Command {
    Command::HarnessSpawn {
        kind: HarnessKind::Shell,
        opts: HarnessOpts {
            cwd: cwd.map(str::to_string),
            ..Default::default()
        },
    }
}

#[tokio::test]
async fn unusable_directories_are_refused_and_start_nothing() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let file = tempfile::NamedTempFile::new().unwrap();
    let file = file.path().to_str().unwrap();
    // A directory that exists but cannot be entered (except by root).
    let locked = tempfile::tempdir().unwrap();
    let locked_path = locked.path().to_str().unwrap();
    std::fs::set_permissions(
        locked_path,
        std::os::unix::fs::PermissionsExt::from_mode(0o000),
    )
    .unwrap();
    let mut cases = vec![
        // `.` exists in the daemon's own directory and must still be refused.
        (".", "absolute"),
        ("/no/such/dir", "cannot be used"),
        (file, "not a directory"),
    ];
    if unsafe { libc::geteuid() } != 0 {
        cases.push((locked_path, "cannot be entered"));
    }
    for (cwd, why) in cases {
        let create = Command::SessionCreate {
            cwd: cwd.into(),
            cols: 80,
            rows: 24,
            shell: Some("/bin/sh".into()),
        };
        // The second agent is the bad one: the first must not be started.
        let toml = format!("[[agents]]\nid = \"ok\"\n[[agents]]\nid = \"bad\"\ncwd = \"{cwd}\"\n");
        let spec = SwarmSpec::from_toml_str(&toml).unwrap();
        for cmd in [
            create,
            harness_cmd(Some(cwd)),
            Command::SwarmLaunch { spec },
        ] {
            match call(&mut c, cmd).await {
                CommandResult::Error { message } => assert!(
                    message.contains(&format!("`{cwd}`")) && message.contains(why),
                    "{message}"
                ),
                other => panic!("{cwd:?} accepted: {other:?}"),
            }
        }
    }
    assert!(sessions(&mut c).await.is_empty());
}

#[tokio::test]
async fn harness_without_a_directory_starts_in_the_home_directory() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap();
    let d = Daemon::start_with(&[("HOME", home)]);
    let mut c = d.client().await;
    // A client on another machine names no directory: absent, or empty where
    // the request has no way to leave it out.
    let create = Command::SessionCreate {
        cwd: String::new(),
        cols: 80,
        rows: 24,
        shell: Some("/bin/sh".into()),
    };
    for cmd in [harness_cmd(None), harness_cmd(Some("")), create] {
        match call(&mut c, cmd).await {
            CommandResult::Session(s) => assert_eq!(s.cwd, home),
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn respawn_survives_a_removed_directory() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let dir = tempfile::tempdir().unwrap();
    let CommandResult::Session(first) =
        call(&mut c, harness_cmd(Some(dir.path().to_str().unwrap()))).await
    else {
        panic!("spawn failed");
    };
    let CommandResult::Checkpoint(saved) = call(
        &mut c,
        Command::CheckpointCreate {
            session_id: first.id,
            label: "gone".into(),
            agent_meta: AgentMeta::default(),
        },
    )
    .await
    else {
        panic!("checkpoint failed");
    };
    dir.close().unwrap();
    for cmd in [
        Command::CheckpointRestore {
            checkpoint_id: saved.id,
        },
        Command::HarnessSignal {
            id: first.id,
            signal: HarnessSignal::Restart,
        },
    ] {
        match call(&mut c, cmd).await {
            CommandResult::Session(s) => {
                assert!(s.alive && Path::new(&s.cwd).is_dir(), "{s:?}")
            }
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn a_restore_without_the_saved_directory_passes_no_saved_argument() {
    let bin = tempfile::tempdir().unwrap();
    let log = bin.path().join("args");
    // A stand-in `claude` that records the arguments of each start.
    script(
        bin.path(),
        "claude",
        &format!(
            "case \"$1\" in --help) echo ' --resume --continue'; exit 0;; esac\n\
             echo \"$*\" >> '{}'\nexec sleep 30",
            log.display()
        ),
    );
    let path = format!(
        "{}:{}",
        bin.path().display(),
        std::env::var("PATH").unwrap()
    );
    let d = Daemon::start_with(&[("PATH", path.as_str())]);
    let mut c = d.client().await;
    let dir = tempfile::tempdir().unwrap();
    let starts = |want: usize| {
        let log = log.clone();
        async move {
            let deadline = Instant::now() + LIMIT;
            loop {
                let text = std::fs::read_to_string(&log).unwrap_or_default();
                if text.ends_with('\n') && text.lines().count() >= want {
                    return text.lines().map(str::to_string).collect::<Vec<_>>();
                }
                assert!(Instant::now() < deadline, "starts: {text:?}");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    };
    let spawn = Command::HarnessSpawn {
        kind: HarnessKind::Claude,
        opts: HarnessOpts {
            cwd: Some(dir.path().display().to_string()),
            args: vec!["--add-dir".into(), "..".into()],
            ..Default::default()
        },
    };
    let CommandResult::Session(first) = call(&mut c, spawn).await else {
        panic!("spawn failed");
    };
    starts(1).await;
    let CommandResult::Checkpoint(saved) = call(
        &mut c,
        Command::CheckpointCreate {
            session_id: first.id,
            label: "moved".into(),
            agent_meta: AgentMeta::default(),
        },
    )
    .await
    else {
        panic!("checkpoint failed");
    };
    let restore = || Command::CheckpointRestore {
        checkpoint_id: saved.id,
    };
    let r = call(&mut c, restore()).await;
    assert!(!is_error(&r), "{r:?}");
    assert_eq!(starts(2).await[1], "--add-dir .. --continue");
    dir.close().unwrap();
    let r = call(&mut c, restore()).await;
    assert!(!is_error(&r), "{r:?}");
    assert_eq!(starts(3).await[2], "--continue");
}

#[tokio::test]
async fn partial_meta_update_keeps_restart_policy() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let id = shell(&mut c).await;
    let update = |patch| Command::AgentMetaUpdate {
        id,
        agent_meta: patch,
    };
    call(
        &mut c,
        update(AgentMetaPatch {
            restart_policy: Some(AgentRestartPolicy::Always),
            ..Default::default()
        }),
    )
    .await;
    call(
        &mut c,
        update(AgentMetaPatch {
            label: Some("renamed".into()),
            ..Default::default()
        }),
    )
    .await;
    let meta = info(&mut c, id).await.agent_meta;
    assert_eq!(meta.label.as_deref(), Some("renamed"));
    assert_eq!(meta.restart_policy, AgentRestartPolicy::Always);
    // The policy can still be switched off explicitly.
    call(
        &mut c,
        update(AgentMetaPatch {
            restart_policy: Some(AgentRestartPolicy::Never),
            ..Default::default()
        }),
    )
    .await;
    assert_eq!(
        info(&mut c, id).await.agent_meta.restart_policy,
        AgentRestartPolicy::Never
    );
}
