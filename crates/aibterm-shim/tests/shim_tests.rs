//! Integration tests for `aibterm-shim` covering ADR 002 invariants.

#[cfg(unix)]
mod unix_tests {
    use aibterm_shim::client::{encode_nonce_hex, ShimClient, ShimConn};
    use aibterm_shim::server::{peer_uid, validate_sock_path, verify_peer_uid};
    use aibterm_shim::{
        ShimConfig, ShimError, ShimMsg, DEFAULT_POST_EXIT_GRACE_MS, MAX_UNIX_SOCK_LEN,
    };
    use std::io;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::io::AsRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempShimDir {
        dir: PathBuf,
    }

    impl TempShimDir {
        fn new(tag: &str) -> Self {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            // Keep path short so Unix sockets stay well under macOS SUN_LEN.
            let dir = PathBuf::from(format!("/tmp/as-{}-{tag}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            Self { dir }
        }

        fn sock(&self) -> PathBuf {
            self.dir.join("s.sock")
        }

        fn lock(&self) -> PathBuf {
            self.dir.join("s.lock")
        }
    }

    impl Drop for TempShimDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn shim_bin() -> PathBuf {
        PathBuf::from(env!("CARGO_BIN_EXE_aibterm-shim"))
    }

    fn base_cfg(tmp: &TempShimDir, program: &str, args: Vec<&str>) -> ShimConfig {
        ShimConfig {
            session_id: "test-sess".into(),
            sock_path: tmp.sock(),
            lock_path: tmp.lock(),
            nonce: [
                0x10, 0x21, 0x32, 0x43, 0x54, 0x65, 0x76, 0x87, 0x98, 0xa9, 0xba, 0xcb, 0xdc, 0xed,
                0xfe, 0x0f,
            ],
            program: program.into(),
            args: args.into_iter().map(str::to_string).collect(),
            cwd: PathBuf::from("/tmp"),
            env: Vec::new(),
            strip_env: Vec::new(),
            cols: 80,
            rows: 24,
            ring_bytes: 64 * 1024,
            startup_timeout_ms: 5_000,
            post_exit_grace_ms: DEFAULT_POST_EXIT_GRACE_MS,
        }
    }

    fn pid_alive(pid: u32) -> bool {
        let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
        rc == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }

    fn wait_for_pid_exit(pid: u32, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if !pid_alive(pid) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        !pid_alive(pid)
    }

    fn read_until_contains(conn: &mut ShimConn, needle: &str, timeout: Duration) -> (Vec<u8>, u64) {
        conn.set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let deadline = Instant::now() + timeout;
        let mut acc = Vec::new();
        while Instant::now() < deadline {
            match conn.recv_msg() {
                Ok(ShimMsg::Output { seq, data }) => {
                    acc.extend_from_slice(&data);
                    if String::from_utf8_lossy(&acc).contains(needle) {
                        return (acc, seq);
                    }
                }
                Ok(ShimMsg::Exited { .. }) => break,
                Ok(_) => {}
                Err(ShimError::Io(e))
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                Err(e) => panic!("unexpected recv error while waiting for {needle:?}: {e}"),
            }
        }
        panic!(
            "timed out waiting for {needle:?}; collected: {:?}",
            String::from_utf8_lossy(&acc)
        );
    }

    #[test]
    fn sock_path_sun_len_rejected() {
        let long_path = PathBuf::from(format!("/{}/s.sock", "a".repeat(MAX_UNIX_SOCK_LEN + 10)));
        let err = validate_sock_path(&long_path).unwrap_err();
        assert!(
            matches!(err, ShimError::SocketPathTooLong { .. }),
            "{err:?}"
        );

        let exact = PathBuf::from(format!("/{}", "a".repeat(MAX_UNIX_SOCK_LEN - 1)));
        assert!(validate_sock_path(&exact).is_ok());

        let tmp = TempShimDir::new("sunlen");
        let mut cfg = base_cfg(&tmp, "/bin/sh", vec![]);
        cfg.sock_path = long_path;
        let err = ShimClient::spawn_detached(&shim_bin(), &cfg).unwrap_err();
        assert!(
            matches!(err, ShimError::SocketPathTooLong { .. }),
            "{err:?}"
        );
        assert!(!tmp.dir.exists());
    }

    #[test]
    fn shim_dir_0700_and_socket_0600_modes() {
        let tmp = TempShimDir::new("modes");
        let cfg = base_cfg(&tmp, "/bin/sh", vec!["-c", "sleep 5"]);
        let spawned = ShimClient::spawn_detached(&shim_bin(), &cfg).unwrap();

        let dir_mode = std::fs::metadata(&tmp.dir).unwrap().permissions().mode() & 0o777;
        let sock_mode = std::fs::metadata(tmp.sock()).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700, "shims dir must be 0o700");
        assert_eq!(sock_mode, 0o600, "shim socket must be 0o600");

        let (_info, mut conn) = ShimClient::attach(&tmp.sock(), cfg.nonce, 0).unwrap();
        conn.kill().unwrap();
        assert!(wait_for_pid_exit(spawned.shim_pid, Duration::from_secs(3)));
    }

    #[test]
    fn pipe_only_nonce_not_in_argv_and_wrong_nonce_rejected() {
        let tmp = TempShimDir::new("nonce");
        let cfg = base_cfg(&tmp, "/bin/sh", vec!["-c", "sleep 5"]);
        let nonce_hex = encode_nonce_hex(&cfg.nonce);

        // Passing --nonce on CLI argv must be rejected immediately.
        let cli_out = Command::new(shim_bin())
            .args(["--nonce", &nonce_hex])
            .output()
            .unwrap();
        assert_eq!(cli_out.status.code(), Some(2));

        let spawned = ShimClient::spawn_detached(&shim_bin(), &cfg).unwrap();

        // Confirm nonce does NOT appear in process argv.
        let ps = Command::new("ps")
            .args(["-p", &spawned.shim_pid.to_string(), "-o", "args="])
            .output()
            .unwrap();
        let argv = String::from_utf8_lossy(&ps.stdout);
        assert!(
            !argv.contains(&nonce_hex),
            "nonce leaked into shim argv: {argv}"
        );

        // Wrong nonce must be rejected without disturbing the live shim.
        let mut wrong = cfg.nonce;
        wrong[0] ^= 0xff;
        let err = ShimClient::attach(&tmp.sock(), wrong, 0).unwrap_err();
        assert!(matches!(err, ShimError::Unauthorized(_)), "{err:?}");

        // Valid nonce still attaches cleanly.
        let (info, mut conn) = ShimClient::attach(&tmp.sock(), cfg.nonce, 0).unwrap();
        assert_eq!(info.pid, spawned.child_pid);
        assert!(info.alive);
        conn.kill().unwrap();
        assert!(wait_for_pid_exit(spawned.shim_pid, Duration::from_secs(3)));
    }

    #[test]
    fn non_blocking_drain_survives_output_flood_without_controller() {
        let tmp = TempShimDir::new("flood");
        let mut cfg = base_cfg(
            &tmp,
            "/bin/sh",
            vec![
                "-c",
                "i=0; while [ $i -lt 4000 ]; do echo \"LINE_$i: 0123456789abcdef0123456789abcdef\"; i=$((i+1)); done; echo FLOOD_DONE; sleep 2",
            ],
        );
        cfg.ring_bytes = 16 * 1024;

        let spawned = ShimClient::spawn_detached(&shim_bin(), &cfg).unwrap();

        // Intentionally stay detached while the child floods > 10x ring_bytes.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let (info, mut conn) = ShimClient::attach(&tmp.sock(), cfg.nonce, 0).unwrap();
            let mut replay = Vec::new();
            conn.set_read_timeout(Some(Duration::from_millis(100)))
                .unwrap();
            while let Ok(msg) = conn.recv_msg() {
                if let ShimMsg::Output { data, .. } = msg {
                    replay.extend_from_slice(&data);
                    if replay.len() >= info.next_seq.saturating_sub(info.base_seq) as usize {
                        break;
                    }
                } else {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&replay);
            if text.contains("FLOOD_DONE") {
                assert!(
                    info.dropped_bytes > 0,
                    "expected dropped_bytes > 0 after flood, got {info:?}"
                );
                assert!(info.base_seq > 0, "expected base_seq > 0, got {info:?}");
                assert!(
                    replay.len() <= cfg.ring_bytes + 4096,
                    "replayed bytes exceeded ring cap unexpectedly: {}",
                    replay.len()
                );
                conn.kill().unwrap();
                break;
            }
            conn.detach();
            assert!(
                Instant::now() < deadline,
                "flood did not complete within 5s (child may have blocked)"
            );
        }

        assert!(wait_for_pid_exit(spawned.shim_pid, Duration::from_secs(3)));
    }

    #[test]
    fn live_shell_survives_detach_and_reattach_replays_output() {
        let tmp = TempShimDir::new("survive");
        let cfg = base_cfg(&tmp, "/bin/sh", vec![]);
        let spawned = ShimClient::spawn_detached(&shim_bin(), &cfg).unwrap();

        let (info1, mut conn1) = ShimClient::attach(&tmp.sock(), cfg.nonce, 0).unwrap();
        assert_eq!(info1.pid, spawned.child_pid);
        assert!(info1.alive);

        conn1
            .send_input(b"export KEEP_ME=alive\necho SET_MARKER_OK\n")
            .unwrap();
        let (_out1, cursor1) =
            read_until_contains(&mut conn1, "SET_MARKER_OK", Duration::from_secs(5));
        assert!(cursor1 > 0);

        // Detach WITHOUT killing.
        conn1.detach();
        std::thread::sleep(Duration::from_millis(100));
        assert!(pid_alive(spawned.shim_pid));
        assert!(pid_alive(spawned.child_pid));

        // Re-attach from cursor1, confirm same PID and live shell variable.
        let (info2, mut conn2) = ShimClient::attach(&tmp.sock(), cfg.nonce, cursor1).unwrap();
        assert_eq!(info2.pid, spawned.child_pid);
        assert!(info2.alive);

        conn2.send_input(b"echo VAR_IS:$KEEP_ME\n").unwrap();
        let (out2, _cursor2) =
            read_until_contains(&mut conn2, "VAR_IS:alive", Duration::from_secs(5));
        assert!(String::from_utf8_lossy(&out2).contains("VAR_IS:alive"));

        // Re-attach from 0 and confirm earlier output is replayed from ring buffer.
        conn2.detach();
        let (info3, mut conn3) = ShimClient::attach(&tmp.sock(), cfg.nonce, 0).unwrap();
        assert_eq!(info3.pid, spawned.child_pid);
        let (replay, _) = read_until_contains(&mut conn3, "VAR_IS:alive", Duration::from_secs(3));
        assert!(String::from_utf8_lossy(&replay).contains("SET_MARKER_OK"));

        conn3.kill().unwrap();
        assert!(wait_for_pid_exit(spawned.shim_pid, Duration::from_secs(3)));
    }

    #[test]
    fn startup_timeout_cleans_up_unattached_shim() {
        let tmp = TempShimDir::new("timeout");
        let mut cfg = base_cfg(&tmp, "/bin/sh", vec!["-c", "sleep 30"]);
        cfg.startup_timeout_ms = 500;

        let spawned = ShimClient::spawn_detached(&shim_bin(), &cfg).unwrap();
        // Never attach; shim should self-terminate and clean up child, socket, and lock.
        assert!(
            wait_for_pid_exit(spawned.shim_pid, Duration::from_secs(4)),
            "unattached shim did not exit after startup timeout"
        );
        assert!(
            wait_for_pid_exit(spawned.child_pid, Duration::from_secs(2)),
            "child of timed-out shim survived"
        );
        assert!(!Path::new(&tmp.sock()).exists(), "socket should be removed");
        assert!(!Path::new(&tmp.lock()).exists(), "lock should be removed");
    }

    #[test]
    fn stale_socket_without_flock_is_replaced() {
        let tmp = TempShimDir::new("stale");
        std::fs::create_dir_all(&tmp.dir).unwrap();
        // Leave a dead socket file with no live flock.
        let listener = UnixListener::bind(tmp.sock()).unwrap();
        drop(listener);
        assert!(tmp.sock().exists());

        let cfg = base_cfg(&tmp, "/bin/sh", vec!["-c", "sleep 10"]);
        let spawned = ShimClient::spawn_detached(&shim_bin(), &cfg).unwrap();

        // A second shim targeting the same lock must fail with AlreadyRunning
        // and must NOT unlink the live shim's socket.
        let err = ShimClient::spawn_detached(&shim_bin(), &cfg).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("already running"),
            "expected already-running error, got: {msg}"
        );
        assert!(tmp.sock().exists(), "live socket must remain intact");

        let (info, mut conn) = ShimClient::attach(&tmp.sock(), cfg.nonce, 0).unwrap();
        assert_eq!(info.pid, spawned.child_pid);
        conn.kill().unwrap();
        assert!(wait_for_pid_exit(spawned.shim_pid, Duration::from_secs(3)));
    }

    #[test]
    fn kill_terminates_child_and_removes_socket_and_lock() {
        let tmp = TempShimDir::new("kill");
        let cfg = base_cfg(&tmp, "/bin/sh", vec!["-c", "sleep 60"]);
        let spawned = ShimClient::spawn_detached(&shim_bin(), &cfg).unwrap();

        let (info, mut conn) = ShimClient::attach(&tmp.sock(), cfg.nonce, 0).unwrap();
        assert_eq!(info.pid, spawned.child_pid);
        assert!(pid_alive(spawned.child_pid));

        conn.kill().unwrap();
        drop(conn);

        assert!(wait_for_pid_exit(spawned.shim_pid, Duration::from_secs(4)));
        assert!(wait_for_pid_exit(spawned.child_pid, Duration::from_secs(2)));
        assert!(!tmp.sock().exists(), "socket should be unlinked on Kill");
        assert!(!tmp.lock().exists(), "lock should be unlinked on Kill");
    }

    #[test]
    fn peer_uid_verification_accepts_same_uid() {
        let (a, _b) = UnixStream::pair().unwrap();
        let my_uid = unsafe { libc::geteuid() };
        let got_uid = peer_uid(a.as_raw_fd()).unwrap();
        assert_eq!(got_uid, my_uid);
        assert!(verify_peer_uid(my_uid, got_uid).is_ok());

        let err = verify_peer_uid(my_uid, my_uid.wrapping_add(1)).unwrap_err();
        assert!(matches!(err, ShimError::Unauthorized(_)), "{err:?}");
    }
}
