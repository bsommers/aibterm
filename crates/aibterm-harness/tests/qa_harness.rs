//! QA: harness detection, spawn planning and resume probing with stub CLIs.

use aibterm_core::{HarnessKind, HarnessOpts};
use aibterm_harness::{Registry, ResumePlan};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Mutex};
use std::time::Duration;

/// `PATH` is process-wide, and serialising also avoids ETXTBSY on fresh stubs.
static SERIAL: Mutex<()> = Mutex::new(());

fn stub(dir: &Path, name: &str, body: &str, mode: u32) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
    p
}

/// Run `f` with `PATH` set to a private directory of stubs only.
fn with_path<R>(f: impl FnOnce(&Path) -> R) -> R {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile_dir();
    let old = std::env::var_os("PATH");
    std::env::set_var("PATH", &dir);
    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&dir)));
    match old {
        Some(p) => std::env::set_var("PATH", p),
        None => std::env::remove_var("PATH"),
    }
    let _ = std::fs::remove_dir_all(&dir);
    out.unwrap_or_else(|e| std::panic::resume_unwind(e))
}

fn tempfile_dir() -> PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "aib-qa-h-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

const SPAWNABLE: [HarnessKind; 3] = [
    HarnessKind::CursorAgent,
    HarnessKind::Claude,
    HarnessKind::OpenCode,
];

#[test]
fn absent_and_non_executable_binaries_are_unavailable() {
    with_path(|dir| {
        for name in ["claude", "opencode", "cursor-agent", "grok"] {
            stub(dir, name, "true", 0o644);
        }
        std::fs::create_dir(dir.join("agent")).unwrap();
        let reg = Registry::new();
        for e in reg.list() {
            if e.kind != HarnessKind::Shell {
                assert!(!e.available, "{e:?}");
                assert_eq!(e.binary, None, "{e:?}");
            }
        }
        for kind in SPAWNABLE {
            let err = reg
                .resolve_spawn(&kind, &HarnessOpts::default())
                .unwrap_err();
            assert!(err.contains("not available"), "{err}");
        }
    });
}

#[test]
fn present_stubs_resolve_to_their_path_with_args_and_cwd() {
    with_path(|dir| {
        for name in ["claude", "opencode", "cursor-agent"] {
            stub(dir, name, "true", 0o755);
        }
        let opts = HarnessOpts {
            cwd: Some("/".into()),
            args: vec!["a b".into(), "--x".into()],
            ..Default::default()
        };
        for kind in SPAWNABLE {
            let (prog, args, cwd) = Registry::new().resolve_spawn(&kind, &opts).unwrap();
            assert_eq!(prog, dir.join(kind.as_str()));
            assert_eq!(args, opts.args);
            assert_eq!(cwd.as_deref(), Some(Path::new("/")));
        }
    });
}

#[test]
fn detect_only_harnesses_refuse_to_spawn_even_when_installed() {
    with_path(|dir| {
        for kind in [
            HarnessKind::Grok,
            HarnessKind::Agy,
            HarnessKind::Pi,
            HarnessKind::Devin,
        ] {
            stub(dir, kind.as_str(), "true", 0o755);
            let reg = Registry::new();
            let entry = reg.list().into_iter().find(|e| e.kind == kind).unwrap();
            assert!(entry.available && !entry.spawnable, "{entry:?}");
            let err = reg
                .resolve_spawn(&kind, &HarnessOpts::default())
                .unwrap_err();
            assert!(err.contains("detect-only"), "{err}");
        }
        let empty = HarnessKind::Custom("  ".into());
        assert!(Registry::new()
            .resolve_spawn(&empty, &HarnessOpts::default())
            .is_err());
    });
}

fn resume(help: &str, kind: HarnessKind, extra: &[&str]) -> ResumePlan {
    with_path(|dir| {
        let bin = stub(dir, kind.as_str(), help, 0o755);
        let mut argv = vec![bin.display().to_string()];
        argv.extend(extra.iter().map(|s| s.to_string()));
        Registry::new().resolve_resume(Some(&kind), &argv, Some("id-1"))
    })
}

#[test]
fn resume_flags_follow_what_help_advertises() {
    let p = resume("echo '  --resume <id>'", HarnessKind::Claude, &[]);
    assert_eq!(p.args, ["--resume", "id-1"]);
    let p = resume("echo '  --continue' >&2; exit 1", HarnessKind::Claude, &[]);
    assert_eq!(p.args, ["--continue"]);
    let p = resume("echo nothing", HarnessKind::OpenCode, &["--m", "x"]);
    assert_eq!(p.args, ["--m", "x"]);
    assert!(p.warning.is_some());
    // Flag after a few megabytes of help text.
    let big = "/usr/bin/head -c 4000000 /dev/zero; echo ' --resume'";
    let p = resume(big, HarnessKind::CursorAgent, &[]);
    assert_eq!(p.args, ["--resume", "id-1"]);
}

#[test]
fn resume_keeps_the_arguments_the_session_was_started_with() {
    let p = resume(
        "echo ' --resume'",
        HarnessKind::Claude,
        &["--model", "opus", "--permission-mode=plan", "fix the bug"],
    );
    assert_eq!(
        p.args,
        [
            "--model",
            "opus",
            "--permission-mode=plan",
            "--resume",
            "id-1"
        ]
    );
    let warning = p.warning.unwrap();
    assert!(!warning.contains("fix the bug"), "{warning}");
}

#[test]
fn a_missing_saved_program_falls_back_with_a_warning() {
    let argv = vec!["/no/such/claude".to_string(), "--keep".to_string()];
    let p = Registry::new().resolve_resume(Some(&HarnessKind::Claude), &argv, Some("x"));
    assert_eq!(p.args, ["--keep"]);
    assert!(p.warning.is_some());
}

#[test]
fn a_hanging_help_probe_is_bounded() {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(resume("exec /bin/sleep 12", HarnessKind::OpenCode, &[]));
    });
    let got = rx.recv_timeout(Duration::from_secs(8));
    assert!(got.is_ok(), "resolve_resume still blocked after 8s");
}
