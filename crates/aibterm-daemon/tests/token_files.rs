//! The daemon refuses to start on a token configuration it cannot use as
//! meant, and says so without printing any part of a token.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SECRET: &str = "very-secret-value";

/// Start the daemon, expect it to give up, and return what it printed.
fn refused(home: &Path, args: &[&str], env: &[(&str, &str)]) -> String {
    let log = home.join("output");
    let out = std::fs::File::create(&log).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_aibtermd"));
    for name in [
        "AIBTERM_LISTEN",
        "AIBTERM_TOKEN",
        "AIBTERM_TOKEN_FILE",
        "AIBTERM_SCOPED_TOKENS",
        "AIBTERM_SCOPED_TOKENS_FILE",
        "AIBTERM_LOG_FILE",
    ] {
        cmd.env_remove(name);
    }
    let mut child = cmd
        .env("AIBTERM_HOME", home)
        .env("AIBTERM_SOCK", home.join("d.sock"))
        .env("RUST_LOG", "error")
        .envs(env.iter().copied())
        .args(args)
        .stdin(Stdio::null())
        .stdout(out.try_clone().unwrap())
        .stderr(out)
        .spawn()
        .expect("spawn aibtermd");
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the daemon did not refuse to start: {args:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let printed = std::fs::read_to_string(&log).unwrap();
    assert!(!status.success(), "{args:?}: {printed}");
    printed
}

fn private_file(home: &Path, name: &str, text: &str) -> PathBuf {
    let path = home.join(name);
    std::fs::write(&path, text).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    path
}

#[test]
fn a_malformed_scoped_entry_is_located_but_never_printed() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    // Token and scope swapped, and a token with nothing after the colon.
    for bad in [format!("{SECRET}:readonly"), format!("{SECRET}:")] {
        let flags = ["--scoped-token", "agent:fine", "--scoped-token", &bad];
        let printed = refused(home, &flags, &[]);
        assert!(!printed.contains(SECRET), "{printed}");
        assert!(printed.contains("--scoped-token number 2"), "{printed}");

        let list = format!("agent:fine,{bad}");
        let printed = refused(home, &[], &[("AIBTERM_SCOPED_TOKENS", &list)]);
        assert!(!printed.contains(SECRET), "{printed}");
        assert!(
            printed.contains("AIBTERM_SCOPED_TOKENS entry 2"),
            "{printed}"
        );

        let file = private_file(home, "scoped", &format!("# one\n{bad}\n"));
        let file = file.to_str().unwrap();
        let printed = refused(home, &["--scoped-tokens-file", file], &[]);
        assert!(!printed.contains(SECRET), "{printed}");
        assert!(printed.contains("line 2 of"), "{printed}");
    }
}

#[test]
fn a_token_file_without_a_token_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    for text in ["", "\n  \n", "# only a comment\n\n"] {
        let file = private_file(home, "scoped", text);
        let args = ["--scoped-tokens-file", file.to_str().unwrap()];
        for env in [&[][..], &[("AIBTERM_TOKEN", "admin-token")][..]] {
            let printed = refused(home, &args, env);
            assert!(printed.contains("holds no entry"), "{printed}");
        }
    }
    for text in ["", " \n\t\n"] {
        let file = private_file(home, "auth", text);
        let printed = refused(home, &["--auth-token-file", file.to_str().unwrap()], &[]);
        assert!(printed.contains("must not be empty"), "{printed}");
    }
}

#[test]
fn an_auth_token_file_with_two_lines_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let file = private_file(home, "auth", &format!("{SECRET}\n{SECRET}-2\n"));
    let printed = refused(home, &["--auth-token-file", file.to_str().unwrap()], &[]);
    assert!(printed.contains("exactly one non-empty line"), "{printed}");
    assert!(!printed.contains(SECRET), "{printed}");
}

#[test]
fn a_fifo_is_refused_without_waiting_for_a_writer() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let fifo = home.join("fifo");
    let name = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
    // SAFETY: `name` is a NUL-terminated path that lives across the call.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    for flag in ["--auth-token-file", "--scoped-tokens-file"] {
        let printed = refused(home, &[flag, fifo.to_str().unwrap()], &[]);
        assert!(printed.contains("must be a regular file"), "{printed}");
    }
}

#[test]
fn a_token_and_a_token_file_together_are_refused() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let file = private_file(home, "auth", "from-the-file\n");
    let file = file.to_str().unwrap();
    for printed in [
        refused(
            home,
            &["--auth-token", SECRET, "--auth-token-file", file],
            &[],
        ),
        refused(
            home,
            &[],
            &[("AIBTERM_TOKEN", SECRET), ("AIBTERM_TOKEN_FILE", file)],
        ),
    ] {
        assert!(printed.contains("cannot be used with"), "{printed}");
        assert!(!printed.contains(SECRET), "{printed}");
    }
}

#[test]
fn help_does_not_print_a_token_from_the_environment() {
    let out = Command::new(env!("CARGO_BIN_EXE_aibtermd"))
        .env("AIBTERM_TOKEN", SECRET)
        .env_remove("AIBTERM_TOKEN_FILE")
        .arg("--help")
        .stdin(Stdio::null())
        .output()
        .expect("run aibtermd --help");
    let printed = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{printed}");
    assert!(printed.contains("AIBTERM_TOKEN"), "{printed}");
    assert!(!printed.contains(SECRET), "{printed}");
}

#[test]
fn a_token_given_as_a_file_name_is_not_printed() {
    let home = tempfile::tempdir().unwrap();
    for (args, env) in [
        (vec!["--auth-token-file", SECRET], vec![]),
        (vec!["--scoped-tokens-file", SECRET], vec![]),
        (vec![], vec![("AIBTERM_TOKEN_FILE", SECRET)]),
        (vec![], vec![("AIBTERM_SCOPED_TOKENS_FILE", SECRET)]),
    ] {
        let printed = refused(home.path(), &args, &env);
        assert!(!printed.contains(SECRET), "{args:?} {env:?}: {printed}");
        assert!(
            printed.contains("token file"),
            "{args:?} {env:?}: {printed}"
        );
    }
}

#[test]
fn a_byte_order_mark_is_not_part_of_a_token() {
    let home = tempfile::tempdir().unwrap();
    // Nothing but the mark: no token at all.
    let empty = private_file(home.path(), "bom-only", "\u{feff}\n");
    let printed = refused(
        home.path(),
        &["--auth-token-file", empty.to_str().unwrap()],
        &[],
    );
    assert!(printed.contains("must not be empty"), "{printed}");
    // The mark before a comment line: still no entry.
    let comments = private_file(home.path(), "bom-comment", "\u{feff}# none yet\n");
    let printed = refused(
        home.path(),
        &["--scoped-tokens-file", comments.to_str().unwrap()],
        &[],
    );
    assert!(printed.contains("holds no entry"), "{printed}");
}

#[test]
fn a_scoped_tokens_variable_that_cannot_be_read_is_refused() {
    use std::os::unix::ffi::OsStrExt;
    let home = tempfile::tempdir().unwrap();
    let log = home.path().join("output");
    let out = std::fs::File::create(&log).unwrap();
    let status = Command::new(env!("CARGO_BIN_EXE_aibtermd"))
        .env_remove("AIBTERM_LISTEN")
        .env_remove("AIBTERM_TOKEN")
        .env_remove("AIBTERM_TOKEN_FILE")
        .env_remove("AIBTERM_SCOPED_TOKENS_FILE")
        .env("AIBTERM_HOME", home.path())
        .env("AIBTERM_SOCK", home.path().join("d.sock"))
        .env(
            "AIBTERM_SCOPED_TOKENS",
            std::ffi::OsStr::from_bytes(b"readonly:\xff\xfe"),
        )
        .stdin(Stdio::null())
        .stdout(out.try_clone().unwrap())
        .stderr(out)
        .spawn()
        .expect("spawn aibtermd")
        .wait_timeout_or_kill(Duration::from_secs(20));
    let printed = std::fs::read_to_string(&log).unwrap();
    assert!(status.is_some_and(|s| !s.success()), "{printed}");
    assert!(
        printed.contains("AIBTERM_SCOPED_TOKENS is not valid UTF-8"),
        "{printed}"
    );
}

/// Wait for a child with a limit; `None` if it had to be killed.
trait WaitTimeout {
    fn wait_timeout_or_kill(self, limit: Duration) -> Option<std::process::ExitStatus>;
}

impl WaitTimeout for std::process::Child {
    fn wait_timeout_or_kill(mut self, limit: Duration) -> Option<std::process::ExitStatus> {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(status) = self.try_wait().unwrap() {
                return Some(status);
            }
            if Instant::now() >= deadline {
                let _ = self.kill();
                let _ = self.wait();
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
