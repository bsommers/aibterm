//! QA: data paths, safe names, atomic writes and identifiers.

use aibterm_core::*;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Environment variables are process-global.
static ENV: Mutex<()> = Mutex::new(());

#[test]
fn names_allow_only_safe_file_stems() {
    let max = "a".repeat(64);
    for ok in ["a", "A-9_.z", "a..b", "a.", "-rf", "_", max.as_str()] {
        assert!(is_valid_name(ok), "{ok:?}");
    }
    let long = "a".repeat(65);
    for bad in [
        "",
        ".",
        "..",
        "...",
        ".a",
        "a/b",
        "a\\b",
        "/",
        "../a",
        "a b",
        "a\n",
        "a\0",
        "é",
        "ａ",
        "a\u{200b}",
        "a:b",
        "a*",
        "~",
        "%2e",
        long.as_str(),
    ] {
        assert!(!is_valid_name(bad), "{bad:?}");
    }
    for b in 0u8..128 {
        let s = format!("x{}", b as char);
        let want = b.is_ascii_alphanumeric() || b"_-.".contains(&b);
        assert_eq!(is_valid_name(&s), want, "byte {b}");
    }
}

#[test]
fn data_dir_and_socket_follow_the_environment() {
    let _guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var("HOME", "/nonexistent-home");
    std::env::remove_var("AIBTERM_HOME");
    std::env::remove_var("AIBTERM_SOCK");
    assert_eq!(data_dir(), Path::new("/nonexistent-home/.aibterm"));
    assert_eq!(socket_path(), data_dir().join("aibtermd.sock"));
    std::env::set_var("AIBTERM_HOME", "/h");
    assert_eq!(socket_path(), Path::new("/h/aibtermd.sock"));
    for p in [
        layouts_dir(),
        checkpoints_dir(),
        mail_dir(),
        auth_token_path(),
        gui_prefs_path(),
        sessions_journal_path(),
        daemon_log_path(),
    ] {
        assert!(p.starts_with("/h"), "{p:?}");
    }
    std::env::set_var("AIBTERM_SOCK", "/s/d.sock");
    assert_eq!(socket_path(), Path::new("/s/d.sock"));
    std::env::remove_var("AIBTERM_HOME");
    std::env::remove_var("AIBTERM_SOCK");
}

#[test]
fn ensure_data_dirs_tightens_existing_directories() {
    let _guard = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("h");
    std::fs::create_dir_all(home.join("mail")).unwrap();
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::set_var("AIBTERM_HOME", &home);
    let res = ensure_data_dirs();
    std::env::remove_var("AIBTERM_HOME");
    res.unwrap();
    for d in ["", "layouts", "checkpoints", "mail"] {
        let mode = std::fs::metadata(home.join(d))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700, "{d:?}");
    }
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect()
}

#[test]
fn atomic_write_replaces_tightens_and_cleans_up() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().join("f");
    std::fs::write(&p, "old").unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
    atomic_write(&p, b"").unwrap();
    assert_eq!(std::fs::read(&p).unwrap(), b"");
    let mode = std::fs::metadata(&p).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    // A symlink at the destination is replaced, not written through.
    let victim = tmp.path().join("victim");
    std::fs::write(&victim, "keep").unwrap();
    let link = tmp.path().join("link");
    std::os::unix::fs::symlink(&victim, &link).unwrap();
    atomic_write(&link, b"new").unwrap();
    assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
    assert!(std::fs::symlink_metadata(&link).unwrap().is_file());

    // Failure leaves no temp file behind.
    let dir = tmp.path().join("d");
    std::fs::create_dir(&dir).unwrap();
    assert!(atomic_write(&dir, b"x").is_err());
    assert!(atomic_write(&tmp.path().join("no/such/f"), b"x").is_err());
    assert_eq!(entries(tmp.path()).len(), 4);
}

#[test]
fn concurrent_atomic_writes_never_expose_a_torn_file() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().join("f");
    atomic_write(&p, &[0u8; 8192]).unwrap();
    std::thread::scope(|s| {
        for b in 1..=8u8 {
            let p = &p;
            s.spawn(move || {
                for _ in 0..25 {
                    atomic_write(p, &[b; 8192]).unwrap();
                }
            });
        }
        for _ in 0..500 {
            let got = std::fs::read(&p).unwrap();
            assert_eq!(got.len(), 8192);
            assert!(got.iter().all(|x| *x == got[0]), "torn read");
        }
    });
    assert_eq!(entries(tmp.path()).len(), 1);
}

#[test]
fn ids_format_parse_and_serialize_identically() {
    let id = SessionId::new();
    let text = id.to_string();
    assert_eq!(text.len(), 36);
    assert_eq!(text.parse::<SessionId>().unwrap(), id);
    assert_eq!(text.to_uppercase().parse::<SessionId>().unwrap(), id);
    assert_eq!(serde_json::to_string(&id).unwrap(), format!("\"{text}\""));
    for bad in ["", "x", "../..", &text[..35], &format!("{text} ")] {
        assert!(bad.parse::<SessionId>().is_err(), "{bad:?}");
        assert!(bad.parse::<CheckpointId>().is_err(), "{bad:?}");
        assert!(bad.parse::<MailId>().is_err(), "{bad:?}");
    }
    assert_eq!(
        AgentAddr::session(id).to_string(),
        format!("session:{text}")
    );
    assert_eq!(AgentAddr::named("bob").0, "bob");
}
