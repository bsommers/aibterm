//! Reading the token file that a listening daemon writes.

use anyhow::{bail, Context, Result};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

const MAX_TOKEN_BYTES: u64 = 4096;

/// The token in `path`, or `None` if there is no such file.
///
/// The daemon writes it as a regular file with mode `0600`. Anything else (a
/// symlink, another owner, access for group or others) is refused rather than
/// trusted.
pub(crate) fn read(path: &Path) -> Result<Option<String>> {
    let what = || format!("read token file {}", path.display());
    let file = match std::fs::OpenOptions::new()
        .read(true)
        // Do not follow a symlink, and do not block on a FIFO.
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(what),
    };
    let meta = file.metadata().with_context(what)?;
    // SAFETY: geteuid has no preconditions and cannot fail.
    if !meta.is_file() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        bail!(
            "refusing token file {}: it must be a regular file owned by you with mode 0600",
            path.display()
        );
    }
    let mut text = String::new();
    file.take(MAX_TOKEN_BYTES)
        .read_to_string(&mut text)
        .with_context(what)?;
    // A byte-order mark is not part of the token; the daemon drops it as well.
    let token = text.strip_prefix('\u{feff}').unwrap_or(&text).trim();
    Ok((!token.is_empty()).then(|| token.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn only_a_private_regular_file_is_trusted() {
        let dir = std::env::temp_dir().join(format!("aib-tok-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("auth.token");
        let chmod = |mode| {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        assert_eq!(read(&path).unwrap(), None);
        std::fs::write(&path, "secret\n").unwrap();
        chmod(0o600);
        assert_eq!(read(&path).unwrap().as_deref(), Some("secret"));
        // The daemon ignores a byte-order mark in a token file, so the client must too.
        std::fs::write(&path, "\u{feff}secret\n").unwrap();
        assert_eq!(read(&path).unwrap().as_deref(), Some("secret"));
        std::fs::write(&path, "\u{feff}\n").unwrap();
        assert_eq!(read(&path).unwrap(), None);
        for mode in [0o640, 0o604, 0o620] {
            chmod(mode);
            assert!(read(&path).is_err(), "{mode:o}");
        }
        chmod(0o600);
        let link = dir.join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(read(&link).is_err());
        assert!(read(&dir).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
