use std::path::PathBuf;

/// Resolve aibterm data directory (`$AIBTERM_HOME` or `~/.aibterm`).
pub fn data_dir() -> PathBuf {
    if let Ok(home) = std::env::var("AIBTERM_HOME") {
        return PathBuf::from(home);
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".aibterm")
}

pub fn socket_path() -> PathBuf {
    if let Ok(p) = std::env::var("AIBTERM_SOCK") {
        return PathBuf::from(p);
    }
    data_dir().join("aibtermd.sock")
}

pub fn layouts_dir() -> PathBuf {
    data_dir().join("layouts")
}

pub fn checkpoints_dir() -> PathBuf {
    data_dir().join("checkpoints")
}

pub fn mail_dir() -> PathBuf {
    data_dir().join("mail")
}

pub fn shims_dir() -> PathBuf {
    data_dir().join("shims")
}

pub fn auth_token_path() -> PathBuf {
    data_dir().join("auth.token")
}

pub fn gui_prefs_path() -> PathBuf {
    data_dir().join("gui-prefs.json")
}

pub fn sessions_journal_path() -> PathBuf {
    data_dir().join("sessions.json")
}

pub fn daemon_log_path() -> PathBuf {
    data_dir().join("aibtermd.log")
}

/// Ensure `path` exists as a private directory (`0o700` on Unix).
pub fn ensure_private_dir(path: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub fn ensure_data_dirs() -> std::io::Result<()> {
    ensure_private_dir(&data_dir())?;
    ensure_private_dir(&layouts_dir())?;
    ensure_private_dir(&checkpoints_dir())?;
    ensure_private_dir(&mail_dir())?;
    ensure_private_dir(&shims_dir())?;
    Ok(())
}

/// True if `name` is safe to use as a file stem under a data subdirectory
/// (`[A-Za-z0-9_.-]{1,64}`, not starting with `.`). Rejects path separators,
/// NUL, and `..`.
pub fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

/// Write `data` to `path` atomically: temp file in the same directory (mode
/// 0600 on unix), fsync, then rename over the destination.
pub fn atomic_write(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(
        ".{}.{}.{seq}.tmp",
        path.file_name().and_then(|s| s.to_str()).unwrap_or("file"),
        std::process::id()
    ));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let result = (|| {
        let mut f = opts.open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(is_valid_name("work-1_a.b"));
        for bad in [
            "",
            "..",
            ".hidden",
            "../x",
            "a/b",
            "/abs",
            "a\0b",
            &"x".repeat(65),
        ] {
            assert!(!is_valid_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn atomic_roundtrip() {
        let d = std::env::temp_dir().join(format!("aib-aw-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("f.json");
        atomic_write(&p, b"one").unwrap();
        atomic_write(&p, b"two").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn private_dir_mode_0700() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("aib-pd-{}", std::process::id()));
        let sub = d.join("nested");
        ensure_private_dir(&sub).unwrap();
        assert_eq!(
            std::fs::metadata(&sub).unwrap().permissions().mode() & 0o777,
            0o700
        );
        std::fs::remove_dir_all(&d).unwrap();
    }
}
