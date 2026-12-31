//! Phase 5 integration tests: live PTY survival across `aibtermd` crashes
//! using `aibterm-shim` (ADR 002).

#![cfg(unix)]

use aibterm_client::{Client, ConnectOpts};
use aibterm_core::{
    Command, CommandResult, HarnessKind, HarnessOpts, HarnessSignal, ScreenMode, SessionId,
    SwarmSpec,
};
use aibterm_shim::{ShimClient, ShimError};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command as ProcCommand, Stdio};
use std::time::{Duration, Instant};

struct ShimTestHome {
    _dir: tempfile::TempDir,
    home: PathBuf,
    sock: PathBuf,
    shim_bin: PathBuf,
}

impl ShimTestHome {
    fn new() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("aib-s-")
            .tempdir_in("/tmp")
            .expect("create short tempdir under /tmp");
        let home = dir.path().to_path_buf();
        let sock = home.join("d.sock");
        let daemon_bin = PathBuf::from(env!("CARGO_BIN_EXE_aibtermd"));
        let shim_bin = daemon_bin.with_file_name("aibterm-shim");
        assert!(
            shim_bin.is_file(),
            "missing {} — run `cargo build -p aibterm-shim` before shim_survival tests",
            shim_bin.display()
        );
        Self {
            _dir: dir,
            home,
            sock,
            shim_bin,
        }
    }

    fn spawn_daemon(&self, extra_env: &[(&str, &str)]) -> Child {
        self.spawn_daemon_on("shim", extra_env)
    }

    fn spawn_daemon_on(&self, backend: &str, extra_env: &[(&str, &str)]) -> Child {
        let mut cmd = ProcCommand::new(env!("CARGO_BIN_EXE_aibtermd"));
        cmd.arg("--socket")
            .arg(&self.sock)
            .arg("--pty-backend")
            .arg(backend)
            .arg("--autocheckpoint-secs")
            .arg("0")
            .env("AIBTERM_HOME", &self.home)
            .env("AIBTERM_SOCK", &self.sock)
            .env("AIBTERM_SHIM_BIN", &self.shim_bin)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        cmd.spawn().expect("spawn aibtermd")
    }

    fn journal_path(&self) -> PathBuf {
        self.home.join("sessions.json")
    }
}

struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }

    fn kill9(&mut self) {
        if let Some(mut c) = self.0.take() {
            unsafe { libc::kill(c.id() as libc::pid_t, libc::SIGKILL) };
            let _ = c.wait();
        }
    }

    fn take(&mut self) -> Child {
        self.0.take().expect("child already taken")
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        self.kill9();
    }
}

fn pid_alive(pid: u32) -> bool {
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        true
    } else {
        let err = std::io::Error::last_os_error().raw_os_error();
        err == Some(libc::EPERM)
    }
}

fn wait_pid_dead(pid: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !pid_alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    !pid_alive(pid)
}

async fn connect_retry(sock: &Path) -> Client {
    let opts = ConnectOpts {
        unix: Some(sock.to_path_buf()),
        tcp: None,
        auth_token: None,
    };
    Client::connect_retry(opts, Duration::from_secs(5))
        .await
        .expect("connect to daemon")
}

async fn create_shell(client: &mut Client, cwd: &Path) -> SessionId {
    match client
        .call(Command::SessionCreate {
            cwd: cwd.display().to_string(),
            cols: 80,
            rows: 24,
            shell: Some("/bin/sh".into()),
        })
        .await
        .unwrap()
    {
        CommandResult::Session(info) => info.id,
        other => panic!("expected Session, got {other:?}"),
    }
}

async fn wait_for_screen_contains(client: &mut Client, id: SessionId, needle: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut last = String::new();
    while Instant::now() < deadline {
        match client
            .call(Command::SessionReadScreen {
                id,
                mode: ScreenMode::Plain,
                since_generation: None,
            })
            .await
            .unwrap()
        {
            CommandResult::Screen { text, .. } => {
                if text.contains(needle) {
                    return text;
                }
                last = text;
            }
            CommandResult::ScreenUnchanged { .. } => {}
            other => panic!("unexpected screen response: {other:?}"),
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    panic!("timed out waiting for {needle:?}; last screen:\n{last}");
}

async fn shutdown_daemon(client: &mut Client, child: &mut ChildGuard) {
    let _ = client.call(Command::DaemonShutdown).await;
    let mut c = child.take();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if c.try_wait().ok().flatten().is_some() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    unsafe { libc::kill(c.id() as libc::pid_t, libc::SIGKILL) };
    let _ = c.wait();
}

fn read_journal_sessions(path: &Path) -> Vec<Value> {
    let data = fs::read(path).expect("read sessions.json");
    let v: Value = serde_json::from_slice(&data).expect("parse sessions.json");
    v["sessions"].as_array().cloned().unwrap_or_default()
}

fn wait_journal_shim_pid(path: &Path, id: SessionId) -> (u32, PathBuf) {
    let target = id.to_string();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if path.exists() {
            let sessions = read_journal_sessions(path);
            if let Some(s) = sessions.iter().find(|s| s["id"].as_str() == Some(&target)) {
                if let (Some(pid), Some(sock)) = (s["shim_pid"].as_u64(), s["shim_sock"].as_str()) {
                    return (pid as u32, PathBuf::from(sock));
                }
            }
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    panic!("journal never recorded shim metadata for {id}");
}

#[tokio::test]
async fn kill_9_preserves_live_shell_pid_and_env_and_replays_output() {
    let env = ShimTestHome::new();
    let mut d1 = ChildGuard::new(env.spawn_daemon(&[]));
    let mut c1 = connect_retry(&env.sock).await;
    let sid = create_shell(&mut c1, &env.home).await;
    let (shim_pid, shim_sock) = wait_journal_shim_pid(&env.journal_path(), sid);

    c1.call(Command::SessionWrite {
        id: sid,
        // The quotes keep the marker out of the echoed command line, so the wait
        // below ends on the command's output, after the SHPID line.
        data: "SURVIVE_VAR=still-alive; printf 'SHPID=%s\\n' \"$$\"; echo READY_BE''FORE\n".into(),
    })
    .await
    .unwrap();
    let screen1 = wait_for_screen_contains(&mut c1, sid, "READY_BEFORE").await;
    // The line may start with the prompt: input written before the shell is
    // ready is echoed first, and the output then follows the prompt directly.
    let shell_pid: u32 = screen1
        .lines()
        .find_map(|l| {
            let rest = l.split("SHPID=").nth(1)?;
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            digits.parse().ok()
        })
        .unwrap_or_else(|| panic!("no SHPID=<pid> on screen:\n{screen1}"));
    assert!(pid_alive(shell_pid));
    assert!(pid_alive(shim_pid));

    // Crash the daemon with SIGKILL.
    d1.kill9();
    assert!(pid_alive(shim_pid), "shim must survive daemon SIGKILL");
    assert!(pid_alive(shell_pid), "shell must survive daemon SIGKILL");

    // Start a fresh daemon on the same AIBTERM_HOME and verify re-adoption.
    let mut d2 = ChildGuard::new(env.spawn_daemon(&[]));
    let mut c2 = connect_retry(&env.sock).await;
    let list = match c2.call(Command::SessionList).await.unwrap() {
        CommandResult::SessionList { sessions } => sessions,
        other => panic!("unexpected list: {other:?}"),
    };
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, sid);
    assert!(list[0].alive);

    // Buffered output from before crash must be replayed into VT.
    wait_for_screen_contains(&mut c2, sid, "READY_BEFORE").await;

    // Live shell state & PID must be preserved.
    c2.call(Command::SessionWrite {
        id: sid,
        data: "printf 'AFTER=%s:%s\\n' \"$SURVIVE_VAR\" \"$$\"\n".into(),
    })
    .await
    .unwrap();
    wait_for_screen_contains(&mut c2, sid, &format!("AFTER=still-alive:{shell_pid}")).await;

    // Graceful DaemonShutdown must terminate the shim cleanly.
    shutdown_daemon(&mut c2, &mut d2).await;
    assert!(
        wait_pid_dead(shim_pid, Duration::from_secs(5)),
        "shim {shim_pid} should exit after DaemonShutdown"
    );
    assert!(
        !shim_sock.exists(),
        "shim socket should be removed on DaemonShutdown"
    );
}

#[tokio::test]
async fn output_flood_exceeding_ring_cap_marks_gap_without_deadlock() {
    let env = ShimTestHome::new();
    let mut d1 = ChildGuard::new(env.spawn_daemon(&[("AIBTERM_SHIM_RING_BYTES", "4096")]));
    let mut c1 = connect_retry(&env.sock).await;
    let sid = create_shell(&mut c1, &env.home).await;
    let (shim_pid, _shim_sock) = wait_journal_shim_pid(&env.journal_path(), sid);

    c1.call(Command::SessionWrite {
        id: sid,
        data: "echo FLOOD_START; (sleep 0.3; seq 1 4000; echo FLOOD_END)\n".into(),
    })
    .await
    .unwrap();
    wait_for_screen_contains(&mut c1, sid, "FLOOD_START").await;

    // Kill daemon before flood finishes so all >16 KiB output hits the 4 KiB ring buffer offline.
    d1.kill9();
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(pid_alive(shim_pid));

    let mut d2 = ChildGuard::new(env.spawn_daemon(&[("AIBTERM_SHIM_RING_BYTES", "4096")]));
    let mut c2 = connect_retry(&env.sock).await;
    wait_for_screen_contains(&mut c2, sid, "FLOOD_END").await;

    // The gap marker was emitted before the 4 KiB replay and has scrolled into
    // scrollback above the 24-row viewport; scroll to Top to inspect it.
    c2.call(Command::SessionScroll {
        id: sid,
        action: aibterm_core::ScrollAction::Top,
    })
    .await
    .unwrap();
    let top_text = wait_for_screen_contains(&mut c2, sid, "bytes of output truncated").await;
    assert!(
        top_text.contains("bytes of output truncated"),
        "expected gap marker at top of scrollback:\n{top_text}"
    );
    c2.call(Command::SessionScroll {
        id: sid,
        action: aibterm_core::ScrollAction::Bottom,
    })
    .await
    .unwrap();

    c2.call(Command::SessionWrite {
        id: sid,
        data: "echo ALIVE_AFTER_FLOOD\n".into(),
    })
    .await
    .unwrap();
    wait_for_screen_contains(&mut c2, sid, "ALIVE_AFTER_FLOOD").await;

    shutdown_daemon(&mut c2, &mut d2).await;
    assert!(wait_pid_dead(shim_pid, Duration::from_secs(5)));
}

#[tokio::test]
async fn wrong_nonce_rejected_without_disrupting_session() {
    let env = ShimTestHome::new();
    let mut d = ChildGuard::new(env.spawn_daemon(&[]));
    let mut c = connect_retry(&env.sock).await;
    let sid = create_shell(&mut c, &env.home).await;
    let (shim_pid, shim_sock) = wait_journal_shim_pid(&env.journal_path(), sid);

    let err = ShimClient::attach(&shim_sock, [0xff; 16], 0).unwrap_err();
    assert!(
        matches!(err, ShimError::Unauthorized(_)),
        "expected Unauthorized, got {err:?}"
    );

    // Live session must remain unaffected.
    c.call(Command::SessionWrite {
        id: sid,
        data: "echo STILL_OK\n".into(),
    })
    .await
    .unwrap();
    wait_for_screen_contains(&mut c, sid, "STILL_OK").await;

    shutdown_daemon(&mut c, &mut d).await;
    assert!(wait_pid_dead(shim_pid, Duration::from_secs(5)));
}

#[tokio::test]
async fn stale_shim_socket_falls_back_to_respawn_and_cleans_files() {
    let env = ShimTestHome::new();
    let shims = env.home.join("shims");
    fs::create_dir_all(&shims).unwrap();
    let stale_sock = shims.join("dead12345678.sock");
    let stale_lock = shims.join("dead12345678.lock");
    fs::write(&stale_sock, b"").unwrap();
    fs::write(&stale_lock, b"").unwrap();

    let sid = SessionId::new();
    let journal = serde_json::json!({
        "schema_version": 1,
        "saved_at": "2026-12-26T00:00:00Z",
        "sessions": [{
            "id": sid.to_string(),
            "cwd": env.home.display().to_string(),
            "argv": ["/bin/sh"],
            "env": [],
            "cols": 80,
            "rows": 24,
            "created_at": "2026-12-26T00:00:00Z",
            "shim_sock": stale_sock.display().to_string(),
            "shim_pid": 999999,
            "shim_nonce": "0123456789abcdef0123456789abcdef"
        }],
        "layout": { "type": "pane", "session": sid.to_string() }
    });
    fs::write(
        env.journal_path(),
        serde_json::to_vec_pretty(&journal).unwrap(),
    )
    .unwrap();

    let mut d = ChildGuard::new(env.spawn_daemon(&[]));
    let mut c = connect_retry(&env.sock).await;
    let list = match c.call(Command::SessionList).await.unwrap() {
        CommandResult::SessionList { sessions } => sessions,
        other => panic!("unexpected list: {other:?}"),
    };
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, sid);
    assert!(list[0].alive);
    assert!(!stale_sock.exists(), "stale socket should be removed");
    assert!(!stale_lock.exists(), "stale lock should be removed");

    shutdown_daemon(&mut c, &mut d).await;
}

#[tokio::test]
async fn daemon_shutdown_kills_shims_cleanly() {
    let env = ShimTestHome::new();
    let mut d = ChildGuard::new(env.spawn_daemon(&[]));
    let mut c = connect_retry(&env.sock).await;
    let s1 = create_shell(&mut c, &env.home).await;
    let s2 = create_shell(&mut c, &env.home).await;
    let (p1, sock1) = wait_journal_shim_pid(&env.journal_path(), s1);
    let (p2, sock2) = wait_journal_shim_pid(&env.journal_path(), s2);
    assert!(pid_alive(p1) && pid_alive(p2));

    shutdown_daemon(&mut c, &mut d).await;
    assert!(wait_pid_dead(p1, Duration::from_secs(5)));
    assert!(wait_pid_dead(p2, Duration::from_secs(5)));
    assert!(!sock1.exists() && !sock2.exists());
}

#[tokio::test]
async fn multi_session_ten_shims_survive_sigkill() {
    let env = ShimTestHome::new();
    let mut d1 = ChildGuard::new(env.spawn_daemon(&[]));
    let mut c1 = connect_retry(&env.sock).await;

    let mut ids = Vec::new();
    let mut pids = Vec::new();
    for i in 0..10 {
        let sid = create_shell(&mut c1, &env.home).await;
        c1.call(Command::SessionWrite {
            id: sid,
            data: format!("echo S{i}=ok\n"),
        })
        .await
        .unwrap();
        wait_for_screen_contains(&mut c1, sid, &format!("S{i}=ok")).await;
        let (pid, _) = wait_journal_shim_pid(&env.journal_path(), sid);
        ids.push(sid);
        pids.push(pid);
    }

    d1.kill9();
    for pid in &pids {
        assert!(pid_alive(*pid), "shim {pid} died on SIGKILL");
    }

    let mut d2 = ChildGuard::new(env.spawn_daemon(&[]));
    let mut c2 = connect_retry(&env.sock).await;
    let list = match c2.call(Command::SessionList).await.unwrap() {
        CommandResult::SessionList { sessions } => sessions,
        other => panic!("unexpected list: {other:?}"),
    };
    let expected: HashSet<SessionId> = ids.iter().copied().collect();
    let actual: HashSet<SessionId> = list.iter().map(|s| s.id).collect();
    assert_eq!(actual, expected);
    for (i, sid) in ids.iter().enumerate() {
        wait_for_screen_contains(&mut c2, *sid, &format!("S{i}=ok")).await;
        let (pid_after, _) = wait_journal_shim_pid(&env.journal_path(), *sid);
        assert_eq!(pid_after, pids[i], "shim PID changed for session {i}");
    }

    shutdown_daemon(&mut c2, &mut d2).await;
    for pid in pids {
        assert!(wait_pid_dead(pid, Duration::from_secs(5)));
    }
}

/// Both backends look a program up the same way, and every request that starts
/// one reports a program that cannot be executed.
#[tokio::test]
async fn unexecutable_programs_are_errors_on_both_backends() {
    use std::os::unix::fs::PermissionsExt;
    for backend in ["direct", "shim"] {
        let env = ShimTestHome::new();
        let script = |name: &str, text: &str| {
            let file = env.home.join(name);
            fs::write(&file, text).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
            file.display().to_string()
        };
        let broken = script("broken", "#!/no/such/interpreter\n");
        script("true", "#!/bin/sh\necho PLAN''TED; exec sleep 30\n");
        let mut daemon = ChildGuard::new(env.spawn_daemon_on(backend, &[]));
        let mut client = connect_retry(&env.sock).await;
        let cwd = env.home.display().to_string();
        let opts = |program_env: Vec<(String, String)>| HarnessOpts {
            cwd: Some(cwd.clone()),
            env: program_env,
            ..Default::default()
        };
        let swarm = format!("[[agents]]\nid = \"a\"\nharness = \"{broken}\"\n");
        for command in [
            Command::SessionCreate {
                cwd: cwd.clone(),
                cols: 80,
                rows: 24,
                shell: Some(broken.clone()),
            },
            Command::HarnessSpawn {
                kind: HarnessKind::Custom(broken.clone()),
                opts: opts(Vec::new()),
            },
            // Only the session directory holds this name.
            Command::HarnessSpawn {
                kind: HarnessKind::Custom("broken".into()),
                opts: opts(Vec::new()),
            },
            Command::SwarmLaunch {
                spec: SwarmSpec::from_toml_str(&swarm).unwrap(),
            },
        ] {
            let got = client.call(command.clone()).await;
            let message = match got {
                Ok(CommandResult::Error { message }) => message,
                other => panic!("{backend} {command:?}: {other:?}"),
            };
            assert!(message.contains("cannot execute"), "{backend}: {message}");
        }

        // `true` comes from `PATH`, not from the script of that name in `cwd`.
        let result = client
            .call(Command::HarnessSpawn {
                kind: HarnessKind::Custom("true".into()),
                opts: opts(Vec::new()),
            })
            .await
            .unwrap();
        assert!(
            matches!(result, CommandResult::Session(_)),
            "{backend}: {result:?}"
        );
        // The `PATH` searched is the one the program is given.
        let result = client
            .call(Command::HarnessSpawn {
                kind: HarnessKind::Custom("true".into()),
                opts: opts(vec![("PATH".into(), cwd.clone())]),
            })
            .await
            .unwrap();
        let id = match result {
            CommandResult::Session(info) => info.id,
            other => panic!("{backend}: {other:?}"),
        };
        wait_for_screen_contains(&mut client, id, "PLANTED").await;
        shutdown_daemon(&mut client, &mut daemon).await;
    }
}

/// A restart whose program can no longer be executed is refused before the running
/// program is stopped, and the session stays.
#[tokio::test]
async fn a_restart_that_cannot_work_leaves_the_session_running() {
    use std::os::unix::fs::PermissionsExt;
    for backend in ["direct", "shim"] {
        let env = ShimTestHome::new();
        let program = env.home.join("agent");
        fs::write(
            &program,
            "#!/bin/sh\necho STAR''TED; read line; echo GOT-$line; exec sleep 300\n",
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        let mut daemon = ChildGuard::new(env.spawn_daemon_on(backend, &[]));
        let mut client = connect_retry(&env.sock).await;
        let spawned = client
            .call(Command::HarnessSpawn {
                kind: HarnessKind::Custom(program.display().to_string()),
                opts: HarnessOpts {
                    cwd: Some(env.home.display().to_string()),
                    ..Default::default()
                },
            })
            .await
            .unwrap();
        let id = match spawned {
            CommandResult::Session(info) => info.id,
            other => panic!("{backend}: {other:?}"),
        };
        wait_for_screen_contains(&mut client, id, "STARTED").await;

        fs::set_permissions(&program, fs::Permissions::from_mode(0o644)).unwrap();
        let refused = client
            .call(Command::HarnessSignal {
                id,
                signal: HarnessSignal::Restart,
            })
            .await;
        match refused {
            Ok(CommandResult::Error { message }) => {
                assert!(message.contains("cannot execute"), "{backend}: {message}")
            }
            other => panic!("{backend}: {other:?}"),
        }

        // A refused restart leaves no checkpoint behind.
        let listed = client
            .call(Command::CheckpointList {
                session_id: Some(id),
            })
            .await
            .unwrap();
        match listed {
            CommandResult::CheckpointList { checkpoints } => {
                assert!(checkpoints.is_empty(), "{backend}: {checkpoints:?}")
            }
            other => panic!("{backend}: {other:?}"),
        }
        // The same session is listed, keeps its pane, and its program still answers.
        match client.call(Command::LayoutGet).await.unwrap() {
            CommandResult::Layout(layout) => {
                assert!(layout.session_ids().contains(&id), "{backend}: {layout:?}")
            }
            other => panic!("{backend}: {other:?}"),
        }
        match client.call(Command::SessionList).await.unwrap() {
            CommandResult::SessionList { sessions } => {
                let session = sessions.iter().find(|s| s.id == id);
                assert!(session.is_some_and(|s| s.alive), "{backend}: {sessions:?}");
            }
            other => panic!("{backend}: {other:?}"),
        }
        client
            .call(Command::SessionWrite {
                id,
                data: "ping\n".into(),
            })
            .await
            .unwrap();
        wait_for_screen_contains(&mut client, id, "GOT-ping").await;
        shutdown_daemon(&mut client, &mut daemon).await;
    }
}

/// The shim of a program that has ended keeps the session's lock for a while; a
/// supervised restart needs the lock for the new program.
#[tokio::test]
async fn a_supervised_program_is_started_again() {
    let env = ShimTestHome::new();
    let log = env.home.join("runs");
    let mut daemon = ChildGuard::new(env.spawn_daemon(&[]));
    let mut client = connect_retry(&env.sock).await;
    let spawned = client
        .call(Command::HarnessSpawn {
            kind: HarnessKind::Shell,
            opts: HarnessOpts {
                cwd: Some(env.home.display().to_string()),
                args: vec![
                    "-c".into(),
                    format!(
                        "echo x >> {0}; echo RUN-$(wc -l < {0} | tr -d ' '); read line",
                        log.display()
                    ),
                ],
                env: vec![("SHELL".into(), "/bin/sh".into())],
                agent_meta: aibterm_core::AgentMeta {
                    restart_policy: aibterm_core::AgentRestartPolicy::Always,
                    ..Default::default()
                },
                ..Default::default()
            },
        })
        .await
        .unwrap();
    let id = match spawned {
        CommandResult::Session(info) => info.id,
        other => panic!("{other:?}"),
    };
    for run in 1..=3 {
        wait_for_screen_contains(&mut client, id, &format!("RUN-{run}")).await;
        client
            .call(Command::SessionWrite {
                id,
                data: "\n".into(),
            })
            .await
            .unwrap();
    }
    shutdown_daemon(&mut client, &mut daemon).await;
}
