//! Client for talking to `aibtermd` over Unix socket or TCP.

pub mod daemon;

use aibterm_core::{
    decode_line, encode_line, socket_path, Command, CommandResult, Request, Response,
    PROTOCOL_VERSION,
};
use anyhow::{bail, Context, Result};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpStream, UnixStream};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct ConnectOpts {
    pub unix: Option<PathBuf>,
    pub tcp: Option<String>,
    pub auth_token: Option<String>,
}

impl Default for ConnectOpts {
    fn default() -> Self {
        Self {
            unix: None,
            tcp: std::env::var("AIBTERM_TCP").ok(),
            auth_token: std::env::var("AIBTERM_TOKEN").ok(),
        }
    }
}

enum Stream {
    Unix(UnixStream),
    Tcp(TcpStream),
}

impl Stream {
    async fn split(
        self,
    ) -> (
        Box<dyn tokio::io::AsyncRead + Unpin + Send>,
        Box<dyn tokio::io::AsyncWrite + Unpin + Send>,
    ) {
        match self {
            Stream::Unix(s) => {
                let (r, w) = s.into_split();
                (Box::new(r), Box::new(w))
            }
            Stream::Tcp(s) => {
                let (r, w) = s.into_split();
                (Box::new(r), Box::new(w))
            }
        }
    }
}

pub struct Client {
    reader: BufReader<Box<dyn tokio::io::AsyncRead + Unpin + Send>>,
    writer: Box<dyn tokio::io::AsyncWrite + Unpin + Send>,
    auth: Option<String>,
}

impl Client {
    pub async fn connect(opts: ConnectOpts) -> Result<Self> {
        let stream = if let Some(addr) = opts.tcp.clone() {
            let s = TcpStream::connect(&addr)
                .await
                .with_context(|| format!("connect tcp {addr}"))?;
            Stream::Tcp(s)
        } else {
            let path = opts.unix.clone().unwrap_or_else(socket_path);
            let s = UnixStream::connect(&path)
                .await
                .with_context(|| format!("connect unix {}", path.display()))?;
            Stream::Unix(s)
        };
        let (r, w) = stream.split().await;
        Ok(Self {
            reader: BufReader::new(r),
            writer: w,
            auth: opts.auth_token,
        })
    }

    pub async fn call(&mut self, cmd: Command) -> Result<CommandResult> {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let req = Request {
            v: PROTOCOL_VERSION,
            id,
            auth: self.auth.clone(),
            cmd,
        };
        let bytes = encode_line(&req).map_err(|e| anyhow::anyhow!(e.to_string()))?;
        self.writer.write_all(&bytes).await?;
        self.writer.flush().await?;

        let mut line = String::new();
        let n = self.reader.read_line(&mut line).await?;
        if n == 0 {
            bail!("daemon closed connection");
        }
        let resp: Response = decode_line(line.trim_end().as_bytes())
            .map_err(|e| anyhow::anyhow!(e.to_string()))?;
        if resp.id != id {
            bail!("response id mismatch: expected {id}, got {}", resp.id);
        }
        Ok(resp.result)
    }
}

/// Run `ssh` with a remote local-forward helper and print connection hints.
pub fn ssh_tunnel_command(user_host: &str, local_port: u16, remote_port: u16) -> std::process::Command {
    let mut cmd = std::process::Command::new("ssh");
    cmd.arg("-N")
        .arg("-L")
        .arg(format!("{local_port}:127.0.0.1:{remote_port}"))
        .arg(user_host);
    cmd
}
