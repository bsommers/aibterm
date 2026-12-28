//! QA: PTY spawn, I/O, environment scrub and resource cleanup.

use aibterm_pty::PtySession;
use std::io::Read;
use std::path::Path;
use std::sync::{mpsc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Descriptor counts, child counts and env edits are process-wide.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

struct Kill(PtySession);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.alive();
    }
}

fn sh(script: &str, env: &[(String, String)]) -> Kill {
    Kill(PtySession::spawn(Path::new("/"), "/bin/sh", &["-c", script], 80, 24, env).unwrap())
}

/// Output up to EOF (Linux reports EIO) or until `needle` shows up.
fn read_until(pty: &PtySession, needle: Option<&str>) -> String {
    let reader = pty.reader_handle();
    let needle = needle.map(str::to_string);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut all = Vec::new();
        let mut buf = [0u8; 4096];
        let mut r = reader.lock().unwrap();
        while let Ok(n @ 1..) = r.read(&mut buf) {
            all.extend_from_slice(&buf[..n]);
            if needle
                .as_ref()
                .is_some_and(|s| String::from_utf8_lossy(&all).contains(s.as_str()))
            {
                break;
            }
        }
        let _ = tx.send(String::from_utf8_lossy(&all).into_owned());
    });
    rx.recv_timeout(Duration::from_secs(20))
        .expect("PTY read timed out")
}

fn wait_for(mut cond: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    while !cond() {
        if Instant::now() > end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

#[test]
fn echoes_input_and_reports_exit() {
    let _g = serial();
    let mut p = sh("read a; printf 'got:%s\\n' \"$a\"", &[]);
    assert!(p.0.alive());
    p.0.write_all(b"hi there\n").unwrap();
    assert!(read_until(&p.0, None).contains("got:hi there"));
    assert!(wait_for(|| !p.0.alive()));
    assert!(!p.0.alive(), "exit state must be sticky");
}

#[test]
fn initial_size_and_resize_reach_the_child() {
    let _g = serial();
    let mut p = sh("stty size; read x; stty size", &[]);
    assert!(read_until(&p.0, Some("24 80")).contains("24 80"));
    p.0.resize(132, 7).unwrap();
    assert_eq!((p.0.cols, p.0.rows), (132, 7));
    p.0.write_all(b"\n").unwrap();
    assert!(read_until(&p.0, None).contains("7 132"));
}

#[test]
fn session_markers_are_scrubbed_config_and_explicit_env_survive() {
    let _g = serial();
    for k in ["CLAUDECODE", "TMUX", "CLAUDE_CODE_SESSION_QA", "STY"] {
        std::env::set_var(k, "leak");
    }
    std::env::set_var("CLAUDE_CONFIG_DIR", "kept");
    std::env::set_var("QA_MARKER", "inherited");
    let script = "echo \"<$CLAUDECODE|$TMUX|$CLAUDE_CODE_SESSION_QA|$CLAUDE_CONFIG_DIR|\
                  $QA_MARKER|$STY|$TERM|$TERM_PROGRAM>\"";
    let out = read_until(&sh(script, &[]).0, None);
    assert!(
        out.contains("<|||kept|inherited||xterm-256color|aibterm>"),
        "{out:?}"
    );
    let env = [
        ("TMUX".to_string(), "explicit".to_string()),
        ("TERM".to_string(), "dumb".to_string()),
    ];
    let out = read_until(&sh("echo \"<$TMUX|$TERM>\"", &env).0, None);
    assert!(out.contains("<explicit|dumb>"), "{out:?}");
    for k in [
        "CLAUDECODE",
        "TMUX",
        "CLAUDE_CODE_SESSION_QA",
        "STY",
        "CLAUDE_CONFIG_DIR",
        "QA_MARKER",
    ] {
        std::env::remove_var(k);
    }
}

#[test]
fn cwd_is_applied_and_bad_programs_are_errors() {
    let _g = serial();
    let tmp = std::env::temp_dir().canonicalize().unwrap();
    let p = Kill(PtySession::spawn(&tmp, "/bin/sh", &["-c", "pwd -P"], 80, 24, &[]).unwrap());
    assert!(read_until(&p.0, None).contains(tmp.to_str().unwrap()));
    for bad in ["/no/such/program", "no-such-program-qa", "/etc/hostname"] {
        let got = PtySession::spawn(&tmp, bad, &[], 80, 24, &[]);
        assert!(got.is_err(), "spawned {bad:?}");
    }
}

#[test]
fn large_output_arrives_complete() {
    let _g = serial();
    let p = sh("head -c 2000000 /dev/zero | tr '\\0' x; echo END", &[]);
    let out = read_until(&p.0, None);
    assert_eq!(out.matches('x').count(), 2_000_000);
    assert!(out.contains("END"));
}

#[cfg(target_os = "linux")]
fn open_fds() -> usize {
    std::fs::read_dir("/proc/self/fd").unwrap().count()
}

/// Live or zombie direct children of this process.
#[cfg(target_os = "linux")]
fn children() -> usize {
    let me = std::process::id().to_string();
    std::fs::read_dir("/proc")
        .unwrap()
        .filter_map(|e| std::fs::read_to_string(e.ok()?.path().join("stat")).ok())
        .filter(|s| {
            s.rsplit(')')
                .next()
                .and_then(|rest| rest.split_whitespace().nth(1))
                == Some(me.as_str())
        })
        .count()
}

#[cfg(target_os = "linux")]
fn cycles(script: &str, n: usize, reap: bool) -> (usize, usize) {
    let before = (open_fds(), children());
    for _ in 0..n {
        let mut p =
            PtySession::spawn(Path::new("/"), "/bin/sh", &["-c", script], 80, 24, &[]).unwrap();
        read_until(&p, Some("ready"));
        p.kill().unwrap();
        if reap {
            assert!(wait_for(|| !p.alive()), "child survived kill");
        }
    }
    wait_for(|| open_fds() <= before.0);
    (
        open_fds().saturating_sub(before.0),
        children().saturating_sub(before.1),
    )
}

#[cfg(target_os = "linux")]
#[test]
fn fifty_spawn_kill_reap_cycles_leak_nothing() {
    let _g = serial();
    assert_eq!(cycles("echo ready; exec sleep 30", 50, true), (0, 0));
}

#[cfg(target_os = "linux")]
#[test]
fn a_child_that_ignores_hangup_is_still_killed() {
    let _g = serial();
    let script = "trap '' HUP; echo ready; exec sleep 30";
    assert_eq!(cycles(script, 5, true), (0, 0));
}

#[cfg(target_os = "linux")]
#[test]
fn kill_then_drop_reaps_the_child() {
    let _g = serial();
    let script = "trap '' HUP; echo ready; exec sleep 30";
    assert_eq!(cycles(script, 5, false), (0, 0));
}

#[test]
fn missing_cwd_is_an_error() {
    let _g = serial();
    let got = PtySession::spawn(
        Path::new("/no/such/dir"),
        "/bin/sh",
        &["-c", "true"],
        80,
        24,
        &[],
    );
    assert!(got.is_err(), "spawned in a directory that does not exist");
}
