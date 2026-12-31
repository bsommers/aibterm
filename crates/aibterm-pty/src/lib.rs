//! Portable PTY wrapper (macOS/Linux first).

use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
#[cfg(unix)]
use std::ffi::{CString, OsStr, OsString};
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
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
        Self::spawn_without(cwd, program, args, cols, rows, env, &[])
    }

    /// As [`PtySession::spawn`], with the variables in `unset` removed.
    pub fn spawn_without(
        cwd: &Path,
        program: &str,
        args: &[&str],
        cols: u16,
        rows: u16,
        env: &[(String, String)],
        unset: &[&str],
    ) -> PtyResult<Self> {
        // `CommandBuilder` starts the program in the home directory instead when
        // the requested directory does not exist.
        if !cwd.is_dir() {
            return Err(PtyError::Message(format!(
                "working directory `{}` is not an existing directory",
                cwd.display()
            )));
        }
        // `portable-pty` loses exec errors and looks for a bare name in `cwd` before
        // `PATH`, so the program is settled here.
        let program_path = resolve_program(program, cwd, env)?;
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| PtyError::Message(e.to_string()))?;

        let mut cmd = CommandBuilder::new(&program_path);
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
        for name in unset {
            cmd.env_remove(name);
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

    pub fn pid(&self) -> Option<u32> {
        self.child.process_id()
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

/// The file to execute for `program` when started in `cwd` with `env` added.
///
/// A name without a slash is looked up in the `PATH` the program will run with,
/// never in `cwd` unless `PATH` says so. A name with a slash is used as given,
/// relative to `cwd`. Fails if the file cannot be executed: not a regular file,
/// no execute permission, or a `#!` line naming such a file.
///
/// This is a check before the start, not the start itself. A file that passes
/// can still fail to run, for example a binary for another machine type or one
/// whose loader is missing; such a program ends at once and the session shows it.
#[cfg(unix)]
pub fn resolve_program(program: &str, cwd: &Path, env: &[(String, String)]) -> PtyResult<PathBuf> {
    let path = env
        .iter()
        .rev()
        .find(|(k, _)| k == "PATH")
        .map(|(_, v)| OsString::from(v))
        .or_else(|| std::env::var_os("PATH"));
    resolve_program_in(program, cwd, path.as_deref())
}

/// Search path of a program that is started without `PATH`, as `execvp` uses it.
#[cfg(unix)]
const DEFAULT_PATH: &str = "/bin:/usr/bin";

/// [`resolve_program`] with the search path given: `None` means that the program
/// will run without `PATH`.
#[cfg(unix)]
fn resolve_program_in(program: &str, cwd: &Path, path: Option<&OsStr>) -> PtyResult<PathBuf> {
    let fail = |why: String| PtyError::Message(format!("cannot execute `{program}`: {why}"));
    if program.is_empty() {
        return Err(fail("the name is empty".into()));
    }
    if program.contains('/') {
        check_executable(cwd, Path::new(program), 0).map_err(fail)?;
        return Ok(PathBuf::from(program));
    }
    let path = path.unwrap_or(OsStr::new(DEFAULT_PATH));
    let mut first_failure = None;
    for dir in std::env::split_paths(path) {
        // A relative entry is relative to the program's working directory, and
        // the result must keep a slash so it is not looked up a second time.
        let candidate = if dir.is_absolute() {
            dir.join(program)
        } else {
            Path::new(".").join(dir).join(program)
        };
        if !cwd.join(&candidate).is_file() {
            continue;
        }
        match check_executable(cwd, &candidate, 0) {
            Ok(()) => return Ok(candidate),
            Err(why) => first_failure = first_failure.or(Some(why)),
        }
    }
    Err(fail(
        first_failure.unwrap_or_else(|| "not found in PATH".into()),
    ))
}

#[cfg(not(unix))]
pub fn resolve_program(
    program: &str,
    _cwd: &Path,
    _env: &[(String, String)],
) -> PtyResult<PathBuf> {
    Ok(PathBuf::from(program))
}

/// Whether `execve` can be expected to accept `file`, resolved against `cwd`.
#[cfg(unix)]
fn check_executable(cwd: &Path, file: &Path, depth: u8) -> Result<(), String> {
    let full = cwd.join(file);
    let shown = full.display();
    let meta = std::fs::metadata(&full).map_err(|e| format!("{shown}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{shown} is not a regular file"));
    }
    let c_path = CString::new(full.as_os_str().as_bytes())
        .map_err(|_| "the path contains a NUL byte".to_string())?;
    // SAFETY: `c_path` is a NUL-terminated string that outlives the call.
    if unsafe { libc::access(c_path.as_ptr(), libc::X_OK) } != 0 {
        return Err(format!("{shown}: {}", std::io::Error::last_os_error()));
    }
    let Some(interpreter) = shebang_interpreter(&full) else {
        return Ok(());
    };
    // The kernel gives up on longer chains of scripts.
    if depth >= 4 {
        return Err(format!("{shown}: too many levels of `#!` interpreters"));
    }
    check_executable(cwd, &interpreter, depth + 1)
        .map_err(|why| format!("interpreter of {shown}: {why}"))
}

/// The interpreter named by a `#!` line. `None` for anything else, including a
/// file that may be executed but not read.
#[cfg(unix)]
fn shebang_interpreter(file: &Path) -> Option<PathBuf> {
    let mut head = Vec::new();
    // Linux reads this much of a file to find the line.
    std::fs::File::open(file)
        .ok()?
        .take(256)
        .read_to_end(&mut head)
        .ok()?;
    let name = head
        .strip_prefix(b"#!")?
        .split(|b| matches!(b, b'\n' | 0))
        .next()?
        .split(|b| matches!(b, b' ' | b'\t'))
        .find(|word| !word.is_empty())?;
    Some(PathBuf::from(OsStr::from_bytes(name)))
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

#[cfg(all(test, unix))]
mod resolve_tests {
    use super::resolve_program_in;
    use std::ffi::OsStr;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    /// A directory with an executable `sh` of its own, which is no shell.
    fn dir_with_own_sh(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("aib-resolve-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sh");
        std::fs::write(&file, "#!/bin/sh\nexit 7\n").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        dir
    }

    #[test]
    fn a_program_without_path_is_searched_in_the_system_directories() {
        let dir = dir_with_own_sh("nopath");
        let found = resolve_program_in("sh", &dir, None).unwrap();
        assert!(
            found == Path::new("/bin/sh") || found == Path::new("/usr/bin/sh"),
            "{found:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_working_directory_is_searched_only_where_path_names_it() {
        let dir = dir_with_own_sh("empty");
        // An empty `PATH` entry stands for the working directory.
        for path in ["", ":/bin", "/no/such/dir:"] {
            let found = resolve_program_in("sh", &dir, Some(OsStr::new(path))).unwrap();
            assert_eq!(found, Path::new("./sh"), "PATH={path:?}");
        }
        let found = resolve_program_in("sh", &dir, Some(OsStr::new("/bin:"))).unwrap();
        assert_eq!(found, Path::new("/bin/sh"));
        assert!(resolve_program_in("sh", &dir, Some(OsStr::new("/no/such/dir"))).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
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
