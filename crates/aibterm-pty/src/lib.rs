//! Portable PTY wrapper (macOS/Linux first).

use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PtyError {
    #[error("pty: {0}")]
    Message(String),
}

pub type PtyResult<T> = Result<T, PtyError>;

/// Signals a session's child from a thread that does not own the [`PtySession`].
///
/// On Unix this sends SIGHUP once and does not wait or escalate;
/// [`PtySession::kill`] remains the way to make sure the child is gone.
pub struct PtyKiller(Box<dyn portable_pty::ChildKiller + Send + Sync>);

impl PtyKiller {
    pub fn kill(&mut self) -> PtyResult<()> {
        self.0.kill().map_err(|e| PtyError::Message(e.to_string()))
    }
}

/// How a child process ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtyExit {
    /// The exit code as the PTY layer reports it. A process ended by a
    /// signal is reported with code 1, so use `success` to tell failure.
    pub code: Option<i32>,
    /// True only for a normal exit with code 0.
    pub success: bool,
}

pub struct PtySession {
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    reader: Arc<Mutex<Box<dyn Read + Send>>>,
    pub cols: u16,
    pub rows: u16,
    pub cwd: String,
    pub argv: Vec<String>,
}

impl PtySession {
    pub fn spawn(
        cwd: &Path,
        program: &str,
        args: &[&str],
        cols: u16,
        rows: u16,
        env: &[(String, String)],
    ) -> PtyResult<Self> {
        // `CommandBuilder` starts the program in the home directory instead when
        // the requested directory does not exist.
        if !cwd.is_dir() {
            return Err(PtyError::Message(format!(
                "working directory `{}` is not an existing directory",
                cwd.display()
            )));
        }
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| PtyError::Message(e.to_string()))?;

        let mut cmd = CommandBuilder::new(program);
        cmd.cwd(cwd);
        for a in args {
            cmd.arg(a);
        }
        // The daemon outlives whoever started it. Drop per-session identity variables it
        // inherited (e.g. started from inside Claude Code) so child agents don't think
        // they are nested in someone else's session. Its tokens are dropped too, so a
        // session program is not handed one by accident. Explicit `env` below still wins:
        // a caller that names a token there hands over its own, on purpose.
        for (k, _) in std::env::vars_os() {
            if k.to_str().is_some_and(is_scrubbed_env) {
                cmd.env_remove(&k);
            }
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("TERM_PROGRAM", "aibterm");
        cmd.env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
        let has_locale = std::env::var_os("LANG").is_some()
            || std::env::var_os("LC_ALL").is_some()
            || env.iter().any(|(k, _)| k == "LANG" || k == "LC_ALL");
        if !has_locale {
            cmd.env("LANG", "en_US.UTF-8");
        }
        for (k, v) in env {
            cmd.env(k, v);
        }

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| PtyError::Message(e.to_string()))?;

        let writer = pair
            .master
            .take_writer()
            .map_err(|e| PtyError::Message(e.to_string()))?;
        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| PtyError::Message(e.to_string()))?;

        let mut argv = vec![program.to_string()];
        argv.extend(args.iter().map(|s| (*s).to_string()));

        Ok(Self {
            master: pair.master,
            child,
            writer: Arc::new(Mutex::new(writer)),
            reader: Arc::new(Mutex::new(reader)),
            cols,
            rows,
            cwd: cwd.display().to_string(),
            argv,
        })
    }

    pub fn spawn_shell(cwd: &Path, shell: Option<&str>, cols: u16, rows: u16) -> PtyResult<Self> {
        let shell = shell
            .map(str::to_string)
            .or_else(|| std::env::var("SHELL").ok())
            .unwrap_or_else(|| "/bin/zsh".into());
        Self::spawn(cwd, &shell, &["-l"], cols, rows, &[])
    }

    pub fn write_all(&self, data: &[u8]) -> PtyResult<()> {
        let mut w = self
            .writer
            .lock()
            .map_err(|_| PtyError::Message("writer lock".into()))?;
        w.write_all(data)
            .map_err(|e| PtyError::Message(e.to_string()))?;
        w.flush().map_err(|e| PtyError::Message(e.to_string()))
    }

    pub fn try_read(&self, buf: &mut [u8]) -> PtyResult<usize> {
        let mut r = self
            .reader
            .lock()
            .map_err(|_| PtyError::Message("reader lock".into()))?;
        match r.read(buf) {
            Ok(n) => Ok(n),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(0),
            Err(e) => Err(PtyError::Message(e.to_string())),
        }
    }

    pub fn reader_handle(&self) -> Arc<Mutex<Box<dyn Read + Send>>> {
        self.reader.clone()
    }

    /// The write side, for a thread that can afford to block while the child
    /// is not reading its input.
    pub fn writer_handle(&self) -> Arc<Mutex<Box<dyn Write + Send>>> {
        self.writer.clone()
    }

    /// A handle that signals the child without access to this session.
    pub fn killer(&self) -> PtyKiller {
        PtyKiller(self.child.clone_killer())
    }

    pub fn resize(&mut self, cols: u16, rows: u16) -> PtyResult<()> {
        self.resize_px(cols, rows, 0, 0)
    }

    pub fn resize_px(
        &mut self,
        cols: u16,
        rows: u16,
        pixel_width: u16,
        pixel_height: u16,
    ) -> PtyResult<()> {
        self.master
            .resize(PtySize {
                rows,
                cols,
                pixel_width,
                pixel_height,
            })
            .map_err(|e| PtyError::Message(e.to_string()))?;
        self.cols = cols;
        self.rows = rows;
        Ok(())
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// How the child ended, or `None` while it is still running (or when its
    /// status cannot be read).
    pub fn try_exit(&mut self) -> Option<PtyExit> {
        match self.child.try_wait() {
            Ok(Some(status)) => Some(PtyExit {
                code: i32::try_from(status.exit_code()).ok(),
                success: status.success(),
            }),
            _ => None,
        }
    }

    pub fn kill(&mut self) -> PtyResult<()> {
        self.child
            .kill()
            .map_err(|e| PtyError::Message(e.to_string()))?;
        // Wait briefly so a child terminated by kill is reaped before drop
        // instead of remaining a zombie.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) | Err(_) => break,
                Ok(None) if std::time::Instant::now() >= deadline => break,
                Ok(None) => std::thread::sleep(std::time::Duration::from_millis(5)),
            }
        }
        Ok(())
    }
}

/// Environment variables that identify the *launching* agent/terminal session and must not
/// leak into shells the daemon spawns. Config variables (e.g. `CLAUDE_CONFIG_DIR`) are kept.
pub fn is_inherited_session_marker(name: &str) -> bool {
    const EXACT: &[&str] = &[
        "CLAUDECODE",
        "CLAUDE_PID",
        "CLAUDE_CODE_ENTRYPOINT",
        "CLAUDE_CODE_EXECPATH",
        "CURSOR_TRACE_ID",
        "CODEX_THREAD_ID",
        "HERDR_ENV",
        "HERDR_PANE_ID",
        "HERDR_SOCKET_PATH",
        "GHOSTTY_RESOURCES_DIR",
        "GHOSTTY_BIN_DIR",
        "GHOSTTY_SHELL_FEATURES",
        "ITERM_SESSION_ID",
        "TERM_SESSION_ID",
        "TMUX",
        "TMUX_PANE",
        "STY",
        "WINDOWID",
    ];
    const PREFIX: &[&str] = &[
        "CLAUDE_CODE_CHILD_",
        "CLAUDE_CODE_SESSION_",
        "CLAUDE_CODE_MESSAGING_",
    ];
    EXACT.contains(&name) || PREFIX.iter().any(|p| name.starts_with(p))
}

/// Environment variables that carry a token for the daemon, or name its file.
pub const CREDENTIAL_ENV_VARS: &[&str] = &[
    "AIBTERM_TOKEN",
    "AIBTERM_TOKEN_FILE",
    "AIBTERM_SCOPED_TOKENS",
    "AIBTERM_SCOPED_TOKENS_FILE",
];

fn is_credential_env(name: &str) -> bool {
    CREDENTIAL_ENV_VARS.contains(&name)
}

/// Whether a variable inherited by the daemon is withheld from the programs it starts.
fn is_scrubbed_env(name: &str) -> bool {
    is_inherited_session_marker(name) || is_credential_env(name)
}

/// Return the sorted, deduplicated names of inherited session-marker and credential
/// variables that [`PtySession::spawn`] strips from child processes.
/// Only variable names are returned — never values or transcript paths.
pub fn scrubbed_inherited_marker_names() -> Vec<String> {
    scrubbed_marker_names_from(std::env::vars_os().map(|(k, _)| k))
}

fn scrubbed_marker_names_from(keys: impl IntoIterator<Item = std::ffi::OsString>) -> Vec<String> {
    let mut names: Vec<String> = keys
        .into_iter()
        .filter_map(|k| {
            let s = k.to_str()?;
            is_scrubbed_env(s).then(|| s.to_string())
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

#[cfg(test)]
mod env_marker_tests {
    use super::{is_inherited_session_marker as m, scrubbed_marker_names_from};
    use std::ffi::OsString;

    #[test]
    fn strips_session_identity_keeps_config() {
        assert!(m("CLAUDECODE"));
        assert!(m("CLAUDE_CODE_MESSAGING_TOKEN"));
        assert!(m("CLAUDE_CODE_SESSION_ID"));
        assert!(m("CLAUDE_CODE_CHILD_SESSION"));
        assert!(m("TMUX"));
        assert!(!m("CLAUDE_CONFIG_DIR"));
        assert!(!m("CLAUDE_CODE_USE_BEDROCK"));
        assert!(!m("ANTHROPIC_API_KEY"));
        assert!(!m("PATH"));
    }

    #[test]
    fn scrubbed_marker_names_are_sorted_deduped_and_filtered() {
        let keys = [
            "TMUX",
            "CLAUDE_CONFIG_DIR",
            "CODEX_THREAD_ID",
            "TMUX",
            "HERDR_PANE_ID",
            "ANTHROPIC_API_KEY",
            "CLAUDE_CODE_SESSION_ID",
            "AIBTERM_TOKEN",
            "AIBTERM_HOME",
        ]
        .into_iter()
        .map(OsString::from);
        assert_eq!(
            scrubbed_marker_names_from(keys),
            vec![
                "AIBTERM_TOKEN",
                "CLAUDE_CODE_SESSION_ID",
                "CODEX_THREAD_ID",
                "HERDR_PANE_ID",
                "TMUX",
            ]
        );
    }
}
