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

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    tracing_subscriber::fmt()
        .with_env_filter(&args.log)
        .with_target(false)
        .init();

    ensure_data_dirs()?;
    let sock = args.socket.unwrap_or_else(socket_path);
    // Refuse to start if another daemon owns this socket (never steal it).
    let _singleton = server::acquire_singleton(&sock)?;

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

    let result = tokio::select! {
        r = server::serve_unix(&sock, state.clone(), conns) => r,
        _ = shutdown => {
            tracing::info!("shutdown signal received");
            Ok(())
        }
    };
    // Graceful exit: stop sessions (Drop kills PTYs) and remove the socket.
    state.lock().await.sessions.clear();
    let _ = std::fs::remove_file(&sock);
    result
}
