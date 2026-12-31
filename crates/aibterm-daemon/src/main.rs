mod checkpoint;
mod journal;
mod logging;
mod mailbox;
mod server;
mod session;
mod state;

use aibterm_core::{auth_token_path, daemon_log_path, ensure_data_dirs, socket_path};
use anyhow::{Context, Result};
use clap::Parser;
use state::DaemonState;
use std::sync::Arc;
use tokio::sync::Mutex;

#[derive(Parser, Debug)]
#[command(name = "aibtermd", about = "aibterm session daemon")]
struct Args {
    /// Unix socket path (default: ~/.aibterm/aibtermd.sock)
    #[arg(long, env = "AIBTERM_SOCK")]
    socket: Option<std::path::PathBuf>,

    /// Optional TCP listen address for SSH tunnels (e.g. 127.0.0.1:7422)
    #[arg(long, env = "AIBTERM_LISTEN")]
    listen: Option<String>,

    /// Auth token required for TCP (and optional for Unix). Auto-generated if listen set.
    #[arg(long, env = "AIBTERM_TOKEN", hide_env_values = true)]
    auth_token: Option<String>,

    /// Private (0600) file whose only non-empty line is the primary auth token
    #[arg(long, env = "AIBTERM_TOKEN_FILE", conflicts_with = "auth_token")]
    auth_token_file: Option<std::path::PathBuf>,

    /// Log level filter
    #[arg(long, default_value = "info", env = "RUST_LOG")]
    log: String,

    /// Structured rotating log file path (default: ~/.aibterm/aibtermd.log)
    #[arg(long, env = "AIBTERM_LOG_FILE")]
    log_file: Option<std::path::PathBuf>,

    /// Disable writing daemon logs to a file
    #[arg(long, default_value_t = false)]
    no_log_file: bool,

    /// Log file format (json or text)
    #[arg(long, value_enum, default_value_t = logging::LogFormat::Json, env = "AIBTERM_LOG_FORMAT")]
    log_format: logging::LogFormat,

    /// Do not restore sessions from sessions.json on startup
    #[arg(long, default_value_t = false, env = "AIBTERM_NO_RESTORE")]
    no_restore: bool,

    /// Scoped token entry `SCOPE:TOKEN` (repeatable; scope is admin|agent|readonly)
    #[arg(long = "scoped-token")]
    scoped_tokens: Vec<String>,

    /// Private (0600) file of `SCOPE:TOKEN` entries, one per line, at least one
    #[arg(long, env = "AIBTERM_SCOPED_TOKENS_FILE")]
    scoped_tokens_file: Option<std::path::PathBuf>,

    /// Periodic autocheckpoint interval in seconds (0 disables)
    #[arg(long, default_value_t = 300, env = "AIBTERM_AUTOCHECKPOINT_SECS")]
    autocheckpoint_secs: u64,

    /// Automatic checkpoints kept per session; those older than 30 days are also
    /// removed. 0 keeps all of them
    #[arg(long, default_value_t = 20, env = "AIBTERM_AUTOCHECKPOINT_KEEP")]
    autocheckpoint_keep: usize,

    /// PTY ownership backend: direct (in-process) or shim (per-PTY aibterm-shim)
    #[arg(long, value_enum, default_value_t = session::PtyBackendKind::Direct, env = "AIBTERM_PTY_BACKEND")]
    pty_backend: session::PtyBackendKind,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let max_sessions = aibterm_core::max_sessions_from_env()?;
    ensure_data_dirs()?;
    let log_target = if args.no_log_file {
        None
    } else {
        Some(args.log_file.unwrap_or_else(daemon_log_path))
    };
    let active_log = logging::init_logging(&args.log, log_target.as_deref(), args.log_format);

    let sock = args.socket.unwrap_or_else(socket_path);
    // Refuse to start if another daemon owns this socket (never steal it).
    let _singleton = server::acquire_singleton(&sock)?;
    // Bind Unix socket before starting Tokio threads so umask(0o177) has no data race.
    #[cfg(unix)]
    let std_unix = server::bind_unix_sync(&sock)?;

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(async move {
        // Installed before anything else: the socket already exists, and once
        // the daemon answers a client, SIGTERM and SIGINT must take the clean
        // shutdown path below instead of killing the process.
        #[cfg(unix)]
        let (mut term, mut int) = {
            use tokio::signal::unix::{signal, SignalKind};
            (
                signal(SignalKind::terminate()).expect("sigterm handler"),
                signal(SignalKind::interrupt()).expect("sigint handler"),
            )
        };

        let explicit_auth = if let Some(path) = &args.auth_token_file {
            Some(
                server::read_auth_token_file(path)
                    .context("--auth-token-file (AIBTERM_TOKEN_FILE)")?,
            )
        } else {
            args.auth_token.clone()
        };

        let auth = if args.listen.is_some() {
            let token = explicit_auth.unwrap_or_else(|| {
                let t = uuid::Uuid::new_v4().to_string();
                if let Err(e) = aibterm_core::atomic_write(&auth_token_path(), t.as_bytes()) {
                    tracing::error!("could not write auth token: {e}");
                }
                tracing::info!("wrote auth token to {}", auth_token_path().display());
                t
            });
            Some(token)
        } else {
            explicit_auth
        };

        let mut scoped_tokens = Vec::new();
        for (i, raw) in args.scoped_tokens.iter().enumerate() {
            let entry = server::parse_scoped_token_entry(raw)
                .with_context(|| format!("--scoped-token number {}", i + 1))?;
            scoped_tokens.push(entry);
        }
        if let Some(path) = &args.scoped_tokens_file {
            scoped_tokens.extend(
                server::parse_scoped_tokens_file(path)
                    .context("--scoped-tokens-file (AIBTERM_SCOPED_TOKENS_FILE)")?,
            );
        }
        let env_list = match std::env::var("AIBTERM_SCOPED_TOKENS") {
            Ok(list) => Some(list),
            Err(std::env::VarError::NotPresent) => None,
            // Ignoring it would start a daemon without the tokens the operator configured.
            Err(std::env::VarError::NotUnicode(_)) => {
                anyhow::bail!("AIBTERM_SCOPED_TOKENS is not valid UTF-8")
            }
        };
        if let Some(env_list) = env_list {
            for (i, part) in env_list.split(',').map(str::trim).enumerate() {
                if part.is_empty() {
                    continue;
                }
                let entry = server::parse_scoped_token_entry(part)
                    .with_context(|| format!("AIBTERM_SCOPED_TOKENS entry {}", i + 1))?;
                scoped_tokens.push(entry);
            }
        }

        let conns = server::Conns::from_env();
        let state = Arc::new(Mutex::new(DaemonState::new(
            sock.display().to_string(),
            args.listen.clone(),
            auth,
            scoped_tokens,
            args.autocheckpoint_keep,
            args.pty_backend,
            conns.clone(),
            active_log.map(|p| p.display().to_string()),
        )?));
        state.lock().await.max_sessions = max_sessions;

        if !args.no_restore {
            let restored = state::restore_from_journal(&state).await;
            if restored > 0 {
                tracing::info!(restored, "restored sessions from journal");
            }
        }

        // Background agent supervisor (exited detection, auto-restart & crash-loop breaker).
        {
            let sup_state = state.clone();
            let max_restarts = std::env::var("AIBTERM_CRASH_LOOP_MAX")
                .ok()
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|n| *n > 0)
                .unwrap_or(5);
            let window_secs = std::env::var("AIBTERM_CRASH_LOOP_WINDOW_SECS")
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|n| *n > 0)
                .unwrap_or(60);
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(std::time::Duration::from_millis(500));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tick.tick().await;
                    state::supervise_agents(&sup_state, max_restarts, window_secs).await;
                }
            });
        }

        // Keeps track of which conversation each agent has open.
        {
            let state = state.clone();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(state::CONVERSATION_POLL);
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tick.tick().await;
                    state::track_conversations(&state).await;
                }
            });
        }

        // Background autocheckpoint loop (if enabled).
        if args.autocheckpoint_secs > 0 {
            let cp_state = state.clone();
            let secs = args.autocheckpoint_secs;
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(std::time::Duration::from_secs(secs));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                tick.tick().await; // skip immediate first tick at startup
                loop {
                    tick.tick().await;
                    let saved = state::autocheckpoint_changed_sessions(
                        &cp_state,
                        "auto",
                        std::time::Duration::from_secs(5),
                        true,
                    )
                    .await;
                    if saved > 0 {
                        tracing::info!(saved, "autocheckpoint completed");
                    }
                }
            });
        }

        if let Some(addr) = args.listen.clone() {
            let st = state.clone();
            let c = conns.clone();
            tokio::spawn(async move {
                if let Err(e) = server::serve_tcp(&addr, st, c).await {
                    tracing::error!("tcp server: {e:#}");
                }
            });
        }

        let shutdown_notify = state.lock().await.shutdown.clone();
        let shutdown = async {
            #[cfg(unix)]
            {
                tokio::select! {
                    _ = term.recv() => {},
                    _ = int.recv() => {},
                    _ = shutdown_notify.notified() => {
                        // let the DaemonShutdown reply reach the client first
                        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                    }
                }
            }
            #[cfg(not(unix))]
            {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {},
                    _ = shutdown_notify.notified() => {}
                }
            }
        };

        #[cfg(unix)]
        let result = {
            let unix_listener = tokio::net::UnixListener::from_std(std_unix)?;
            tokio::select! {
                r = server::serve_unix(unix_listener, &sock, state.clone(), conns) => r,
                _ = shutdown => {
                    tracing::info!("shutdown signal received");
                    Ok(())
                }
            }
        };
        #[cfg(not(unix))]
        let result: Result<()> = {
            let _ = (conns, shutdown);
            anyhow::bail!("unix sockets are not supported on this platform")
        };

        // From here on, a program that ends is taken to have been stopped with
        // the daemon, not to have finished: it runs again on the next start.
        state.lock().await.begin_shutdown();
        // Correct at once a journal that already records such an end: the
        // steps below take time and the daemon may be killed during them.
        state::persist_journal(&state).await;

        // Graceful exit: best-effort shutdown autocheckpoint for changed sessions,
        // flush final session metadata to journal, drain sessions under lock,
        // kill outside lock, and remove socket.
        if args.autocheckpoint_secs > 0 {
            let _ = state::autocheckpoint_changed_sessions(
                &state,
                "shutdown",
                std::time::Duration::from_secs(1),
                false,
            )
            .await;
        }
        state::persist_journal(&state).await;
        let kill_on_exit = state
            .lock()
            .await
            .kill_on_exit
            .load(std::sync::atomic::Ordering::SeqCst);
        let drained = state.lock().await.take_sessions_for_exit();
        let _ = tokio::task::spawn_blocking(move || {
            session::stop_sessions(drained, kill_on_exit);
        })
        .await;
        let _ = std::fs::remove_file(&sock);
        result
    })
}
