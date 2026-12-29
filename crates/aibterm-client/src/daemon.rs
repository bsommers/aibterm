//! Daemon lifecycle helpers shared by the CLI, TUI and GUI: start, stop, restart.

use crate::{Client, ConnectOpts};
use aibterm_core::{max_sessions_from_env, Command, CommandResult, DaemonStatus};
use anyhow::{anyhow, bail, Context, Result};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

/// Locate a sibling binary (next to the current exe, cargo target dirs, or PATH).
pub fn resolve_sibling_bin(name: &str) -> Result<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Ok(candidate);
            }
            if let Some(parent) = dir.parent() {
                for profile in ["debug", "release"] {
                    let cand = parent.join(profile).join(name);
                    if cand.is_file() {
                        return Ok(cand);
                    }
                }
            }
        }
    }
    which::which(name).map_err(|_| {
        anyhow!("could not find `{name}` next to this binary or on PATH (try ./scripts/install.sh --local)")
    })
}

/// Fetch daemon status, or `None` if nothing is listening.
///
/// An error means something is there but would not report its status (it
/// refused authentication, is overloaded or did not answer), so the daemon
/// must not be reported as absent.
pub async fn status(opts: &ConnectOpts) -> Result<Option<DaemonStatus>> {
    use std::io::ErrorKind::{ConnectionRefused, NotFound};
    let mut c = match Client::connect(opts.clone()).await {
        Ok(c) => c,
        Err(e) => match e.downcast_ref::<std::io::Error>().map(|io| io.kind()) {
            Some(NotFound | ConnectionRefused) => return Ok(None),
            _ => return Err(e),
        },
    };
    let reply = c
        .call(Command::DaemonStatus)
        .await
        .context("a daemon is listening but did not report its status")?;
    match reply {
        CommandResult::DaemonStatus(s) => Ok(Some(s)),
        CommandResult::Error { message } => bail!(
            "a daemon is running but refused the request: {message} (check --token / AIBTERM_TOKEN)"
        ),
        other => bail!("a daemon is running but sent an unexpected reply: {other:?}"),
    }
}

/// True when no live process holds the daemon's singleton lock for `socket`.
/// Unlike a pid check this is not fooled by zombie (unreaped child) processes.
#[cfg(unix)]
fn lock_free(socket: &str) -> bool {
    use std::os::unix::io::AsRawFd;
    let path = format!("{socket}.lock");
    let Ok(f) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
    else {
        return true; // no lock file: nothing holds it
    };
    // SAFETY: flock on a valid fd we own; the lock is released when `f` drops.
    unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

#[cfg(not(unix))]
fn lock_free(_socket: &str) -> bool {
    true
}

/// Ask the daemon to shut down gracefully and wait until it is gone.
/// Returns the status it had just before stopping, or `None` if none was running.
pub async fn stop(opts: &ConnectOpts, timeout: Duration) -> Result<Option<DaemonStatus>> {
    let Some(before) = status(opts).await? else {
        return Ok(None);
    };
    let mut c = Client::connect(opts.clone()).await?;
    if let CommandResult::Error { message } = c.call(Command::DaemonShutdown).await? {
        bail!("daemon refused shutdown: {message}");
    }
    drop(c);
    let remote = opts.tcp.is_some();
    let deadline = Instant::now() + timeout;
    loop {
        let unreachable = Client::connect(opts.clone()).await.is_err();
        let gone = unreachable && (remote || lock_free(&before.socket));
        if gone {
            return Ok(Some(before));
        }
        if Instant::now() >= deadline {
            bail!(
                "daemon (pid {}) did not exit within {:?}; try: kill {}",
                before.pid,
                timeout,
                before.pid
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Spawn `aibtermd` detached and wait until it accepts connections.
pub async fn start(opts: &ConnectOpts, listen: Option<&str>, timeout: Duration) -> Result<u32> {
    // The daemon inherits it and would exit without a visible message.
    max_sessions_from_env()?;
    if status(opts).await?.is_some() {
        bail!("daemon is already running");
    }
    let bin = resolve_sibling_bin("aibtermd")?;
    let mut cmd = std::process::Command::new(&bin);
    // The new daemon must use what this caller will use to reach it. The token
    // goes through the environment: other users can read a command line.
    if let Some(socket) = &opts.unix {
        cmd.arg("--socket").arg(socket);
    }
    if let Some(token) = &opts.auth_token {
        cmd.env("AIBTERM_TOKEN", token);
    }
    if let Some(addr) = listen {
        cmd.arg("--listen").arg(addr);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = cmd.spawn()?;
    let pid = child.id();
    let deadline = Instant::now() + timeout;
    loop {
        // A refusal can be transient here: the socket exists before the new
        // daemon has written its token file.
        let refused = match status(opts).await {
            Ok(Some(_)) => return Ok(pid),
            Ok(None) => None,
            Err(e) => Some(e),
        };
        // Daemon exited early (e.g. another instance holds the lock).
        if let Ok(Some(code)) = child.try_wait() {
            bail!("aibtermd exited immediately ({code}); is another daemon running?");
        }
        if Instant::now() >= deadline {
            if let Some(e) = refused {
                return Err(e.context(format!("aibtermd (pid {pid}) was started and is running")));
            }
            bail!("aibtermd (pid {pid}) did not become ready within {timeout:?}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Stop (if running) then start again, preserving the TCP listen address
/// unless `listen` overrides it. Returns (previous status, new pid).
pub async fn restart(
    opts: &ConnectOpts,
    listen: Option<String>,
    timeout: Duration,
) -> Result<(Option<DaemonStatus>, u32)> {
    // Checked before the running daemon is stopped: no new one could start.
    max_sessions_from_env()?;
    let before = stop(opts, timeout).await?;
    let listen = listen.or_else(|| before.as_ref().and_then(|s| s.tcp_listen.clone()));
    let pid = start(opts, listen.as_deref(), timeout).await?;
    Ok((before, pid))
}

/// Make sure a daemon is reachable, starting one if needed. Safe to call from many
/// processes at once: the daemon's singleton lock picks one winner and the losers
/// simply wait for it to become ready.
pub async fn ensure(opts: &ConnectOpts, timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    let mut backoff = crate::Backoff::interactive();
    loop {
        // An error also means a daemon is there; the caller's own call reports it.
        if !matches!(status(opts).await, Ok(None)) {
            return Ok(());
        }
        max_sessions_from_env()?;
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            bail!("daemon did not become available within {timeout:?}");
        }
        // Losing the start race (already running / lock held) is fine: loop and re-probe.
        let _ = start(opts, None, left.min(Duration::from_secs(5))).await;
        if !matches!(status(opts).await, Ok(None)) {
            return Ok(());
        }
        tokio::time::sleep(backoff.next_delay()).await;
    }
}
