mod checkpoint;
mod mailbox;
mod server;
mod session;
mod state;

use aibterm_core::{auth_token_path, ensure_data_dirs, socket_path};
use anyhow::Result;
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
    #[arg(long, env = "AIBTERM_TOKEN")]
    auth_token: Option<String>,

    /// Log level filter
    #[arg(long, default_value = "info", env = "RUST_LOG")]
    log: String,
}

fn main() -> Result<()> {
    let args = Args::parse();
    tracing_subscriber::fmt()
        .with_env_filter(&args.log)
        .with_target(false)
        .init();

    ensure_data_dirs()?;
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
        let auth = if args.listen.is_some() {
            let token = args.auth_token.clone().unwrap_or_else(|| {
                let t = uuid::Uuid::new_v4().to_string();
                if let Err(e) = aibterm_core::atomic_write(&auth_token_path(), t.as_bytes()) {
                    tracing::error!("could not write auth token: {e}");
                }
                tracing::info!("wrote auth token to {}", auth_token_path().display());
                t
            });
            Some(token)
        } else {
            args.auth_token
        };

        let state = Arc::new(Mutex::new(DaemonState::new(
            sock.display().to_string(),
            args.listen.clone(),
            auth,
        )?));

        let conns = server::new_conns();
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
                use tokio::signal::unix::{signal, SignalKind};
                let mut term = signal(SignalKind::terminate()).expect("sigterm handler");
                let mut int = signal(SignalKind::interrupt()).expect("sigint handler");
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

        // Graceful exit: drain sessions under lock, kill outside lock, and remove socket.
        let drained: Vec<_> = {
            let mut st = state.lock().await;
            st.sessions.drain().map(|(_, s)| s).collect()
        };
        let _ = tokio::task::spawn_blocking(move || drop(drained)).await;
        let _ = std::fs::remove_file(&sock);
        result
    })
}
