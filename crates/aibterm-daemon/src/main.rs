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

    let auth = if args.listen.is_some() {
        let token = args.auth_token.clone().unwrap_or_else(|| {
            let t = uuid::Uuid::new_v4().to_string();
            let _ = std::fs::write(auth_token_path(), &t);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(
                    auth_token_path(),
                    std::fs::Permissions::from_mode(0o600),
                );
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

    if let Some(addr) = args.listen.clone() {
        let st = state.clone();
        tokio::spawn(async move {
            if let Err(e) = server::serve_tcp(&addr, st).await {
                tracing::error!("tcp server: {e:#}");
            }
        });
    }

    server::serve_unix(&sock, state).await
}
