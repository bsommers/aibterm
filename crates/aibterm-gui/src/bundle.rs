//! Finder launches use the daemon packaged next to the GUI.
use std::path::Path;

fn bundled(path: &Path) -> bool {
    path.ends_with("Contents/MacOS/aibterm-gui")
        && path
            .ancestors()
            .nth(3)
            .and_then(Path::extension)
            .is_some_and(|ext| ext == "app")
        && path.with_file_name("aibtermd").is_file()
}

#[cfg(target_os = "macos")]
pub fn launched_from_app() -> bool {
    std::env::current_exe().is_ok_and(|path| bundled(&path))
}

pub fn can_start_local(configured: impl Fn(&str) -> bool) -> bool {
    ![
        "AIBTERM_TCP",
        "AIBTERM_LISTEN",
        "AIBTERM_SOCK",
        "AIBTERM_TOKEN",
        "AIBTERM_TOKEN_FILE",
        "AIBTERM_SCOPED_TOKENS",
        "AIBTERM_SCOPED_TOKENS_FILE",
    ]
    .into_iter()
    .any(configured)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_and_incomplete_bundles_keep_manual_startup() {
        assert!(!bundled(Path::new("/usr/local/bin/aibterm-gui")));
        assert!(!bundled(Path::new("absent.app/Contents/MacOS/aibterm-gui")));
    }

    #[test]
    fn custom_connections_and_credentials_are_never_auto_started() {
        assert!(can_start_local(|_| false));
        for key in [
            "AIBTERM_TCP",
            "AIBTERM_LISTEN",
            "AIBTERM_SOCK",
            "AIBTERM_TOKEN",
            "AIBTERM_TOKEN_FILE",
            "AIBTERM_SCOPED_TOKENS",
            "AIBTERM_SCOPED_TOKENS_FILE",
        ] {
            assert!(!can_start_local(|name| name == key), "{key}");
        }
    }
}
