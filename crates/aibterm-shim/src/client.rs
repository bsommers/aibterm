//! Client helpers for spawning and attaching to `aibterm-shim`.

use crate::protocol::{read_shim_msg, write_client_msg, ClientMsg, ShimMsg};
use crate::server::validate_sock_path;
use crate::{AttachedInfo, ShimConfig, ShimError, SpawnedShim, MAX_FRAME_BYTES};
use std::path::Path;
use std::time::Duration;

const MAX_INPUT_CHUNK_BYTES: usize = MAX_FRAME_BYTES - 16;

/// Encodes a 128-bit nonce as a 32-character lowercase hex string.
pub fn encode_nonce_hex(nonce: &[u8; 16]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(32);
    for &b in nonce {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Parses a 32-character hex string into a 128-bit nonce.
pub fn parse_nonce_hex(s: &str) -> Result<[u8; 16], ShimError> {
    if s.len() != 32 {
        return Err(ShimError::InvalidNonce(format!(
            "expected 32 hex chars, got {}",
            s.len()
        )));
    }
    let bytes = s.as_bytes();
    let mut out = [0u8; 16];
    for i in 0..16 {
        let hi = hex_nibble(bytes[i * 2])
            .ok_or_else(|| ShimError::InvalidNonce("non-hex character".into()))?;
        let lo = hex_nibble(bytes[i * 2 + 1])
            .ok_or_else(|| ShimError::InvalidNonce("non-hex character".into()))?;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Stateless client entrypoints for spawning and attaching to `aibterm-shim`.
pub struct ShimClient;

#[cfg(unix)]
mod unix_client {
    use super::*;
    use serde::Deserialize;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::os::unix::process::CommandExt;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;

    #[derive(Deserialize)]
    struct ReadinessLine {
        ok: bool,
        shim_pid: Option<u32>,
        child_pid: Option<u32>,
        sock_path: Option<PathBuf>,
        error: Option<String>,
    }

    /// Connected controller handle to a live `aibterm-shim`.
    ///
    /// Dropping `ShimConn` (or calling [`ShimConn::detach`]) disconnects
    /// without killing the shim or its PTY child.
    #[derive(Debug)]
    pub struct ShimConn {
        stream: UnixStream,
    }

    impl ShimConn {
        pub fn try_clone(&self) -> Result<Self, ShimError> {
            Ok(Self {
                stream: self.stream.try_clone()?,
            })
        }

        pub fn set_read_timeout(&self, timeout: Option<Duration>) -> Result<(), ShimError> {
            self.stream.set_read_timeout(timeout)?;
            Ok(())
        }

        pub fn set_write_timeout(&self, timeout: Option<Duration>) -> Result<(), ShimError> {
            self.stream.set_write_timeout(timeout)?;
            Ok(())
        }

        pub fn set_nonblocking(&self, nonblocking: bool) -> Result<(), ShimError> {
            self.stream.set_nonblocking(nonblocking)?;
            Ok(())
        }

        pub fn send_input(&mut self, data: &[u8]) -> Result<(), ShimError> {
            for chunk in data.chunks(MAX_INPUT_CHUNK_BYTES.max(1)) {
                write_client_msg(&mut self.stream, &ClientMsg::Input(chunk.to_vec()))?;
            }
            Ok(())
        }

        pub fn resize(&mut self, cols: u16, rows: u16) -> Result<(), ShimError> {
            write_client_msg(&mut self.stream, &ClientMsg::Resize { cols, rows })
        }

        pub fn signal(&mut self, sig: i32) -> Result<(), ShimError> {
            write_client_msg(&mut self.stream, &ClientMsg::Signal(sig))
        }

        pub fn kill(&mut self) -> Result<(), ShimError> {
            write_client_msg(&mut self.stream, &ClientMsg::Kill)
        }

        pub fn recv_msg(&mut self) -> Result<ShimMsg, ShimError> {
            read_shim_msg(&mut self.stream)
        }

        /// Explicitly detaches from the shim without sending `Kill`.
        pub fn detach(self) {
            drop(self);
        }
    }

    impl ShimClient {
        /// Spawns `shim_bin` detached in its own session with NO secrets on
        /// argv. Configuration (including the 128-bit nonce) is sent over stdin
        /// JSON. Waits for the 1-line readiness JSON on stdout up to
        /// `cfg.startup_timeout_ms`.
        pub fn spawn_detached(shim_bin: &Path, cfg: &ShimConfig) -> Result<SpawnedShim, ShimError> {
            validate_sock_path(&cfg.sock_path)?;
            let config_json = serde_json::to_vec(cfg)?;

            let mut cmd = Command::new(shim_bin);
            cmd.stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            // The shim has no use for what its child must not see.
            for name in &cfg.strip_env {
                cmd.env_remove(name);
            }
            // Run shim in its own session so terminal signals to the parent
            // daemon do not kill live PTY shims.
            unsafe {
                cmd.pre_exec(|| {
                    if libc::setsid() < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }

            let mut child = cmd.spawn()?;
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(&config_json)?;
                stdin.flush()?;
                // Drop stdin so shim observes EOF immediately.
            }

            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| ShimError::Protocol("missing shim stdout pipe".into()))?;
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                let res = reader.read_line(&mut line).map(|_| line);
                let _ = tx.send(res);
            });

            let timeout = Duration::from_millis(cfg.startup_timeout_ms.max(500));
            let line = match rx.recv_timeout(timeout) {
                Ok(Ok(line)) => line,
                Ok(Err(e)) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(e.into());
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(ShimError::StartupTimeout(cfg.startup_timeout_ms));
                }
            };

            let trimmed = line.trim();
            if trimmed.is_empty() {
                let status = child.wait().ok();
                return Err(ShimError::RemoteError(format!(
                    "shim exited before readiness (status={status:?})"
                )));
            }
            let ready: ReadinessLine = match serde_json::from_str(trimmed) {
                Ok(r) => r,
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(ShimError::Protocol(format!(
                        "invalid readiness JSON {trimmed:?}: {e}"
                    )));
                }
            };
            if !ready.ok {
                let _ = child.wait();
                return Err(ShimError::RemoteError(
                    ready.error.unwrap_or_else(|| "shim startup failed".into()),
                ));
            }
            let shim_pid = ready
                .shim_pid
                .ok_or_else(|| ShimError::Protocol("readiness missing shim_pid".into()))?;
            let child_pid = ready
                .child_pid
                .ok_or_else(|| ShimError::Protocol("readiness missing child_pid".into()))?;
            let sock_path = ready.sock_path.unwrap_or_else(|| cfg.sock_path.clone());

            // Reap the short-lived launcher process (the daemonized shim
            // grandchild is adopted by PID 1 and survives parent exit).
            let _ = child.wait();

            Ok(SpawnedShim {
                shim_pid,
                child_pid,
                sock_path,
            })
        }

        /// Connects to a running shim socket, authenticates with `nonce`, and
        /// requests replay starting from `last_seq`.
        pub fn attach(
            sock_path: &Path,
            nonce: [u8; 16],
            last_seq: u64,
        ) -> Result<(AttachedInfo, ShimConn), ShimError> {
            validate_sock_path(sock_path)?;
            let mut stream = UnixStream::connect(sock_path)?;
            stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            write_client_msg(&mut stream, &ClientMsg::Attach { nonce, last_seq })?;
            match read_shim_msg(&mut stream)? {
                ShimMsg::Attached {
                    pid,
                    cols,
                    rows,
                    base_seq,
                    next_seq,
                    dropped_bytes,
                    alive,
                    exit_code,
                } => {
                    stream.set_read_timeout(None)?;
                    Ok((
                        AttachedInfo {
                            pid,
                            cols,
                            rows,
                            base_seq,
                            next_seq,
                            dropped_bytes,
                            alive,
                            exit_code,
                        },
                        ShimConn { stream },
                    ))
                }
                ShimMsg::Error(msg) => {
                    if msg.contains("nonce") || msg.contains("uid") || msg.contains("unauthorized")
                    {
                        Err(ShimError::Unauthorized(msg))
                    } else {
                        Err(ShimError::RemoteError(msg))
                    }
                }
                other => Err(ShimError::Protocol(format!(
                    "expected Attached response, got {other:?}"
                ))),
            }
        }
    }
}

#[cfg(unix)]
pub use unix_client::ShimConn;

#[cfg(not(unix))]
#[derive(Debug)]
pub struct ShimConn;

#[cfg(not(unix))]
impl ShimConn {
    pub fn try_clone(&self) -> Result<Self, ShimError> {
        Err(ShimError::Unsupported("not unix".into()))
    }
    pub fn set_read_timeout(&self, _timeout: Option<Duration>) -> Result<(), ShimError> {
        Err(ShimError::Unsupported("not unix".into()))
    }
    pub fn set_write_timeout(&self, _timeout: Option<Duration>) -> Result<(), ShimError> {
        Err(ShimError::Unsupported("not unix".into()))
    }
    pub fn set_nonblocking(&self, _nonblocking: bool) -> Result<(), ShimError> {
        Err(ShimError::Unsupported("not unix".into()))
    }
    pub fn send_input(&mut self, _data: &[u8]) -> Result<(), ShimError> {
        Err(ShimError::Unsupported("not unix".into()))
    }
    pub fn resize(&mut self, _cols: u16, _rows: u16) -> Result<(), ShimError> {
        Err(ShimError::Unsupported("not unix".into()))
    }
    pub fn signal(&mut self, _sig: i32) -> Result<(), ShimError> {
        Err(ShimError::Unsupported("not unix".into()))
    }
    pub fn kill(&mut self) -> Result<(), ShimError> {
        Err(ShimError::Unsupported("not unix".into()))
    }
    pub fn recv_msg(&mut self) -> Result<ShimMsg, ShimError> {
        Err(ShimError::Unsupported("not unix".into()))
    }
    pub fn detach(self) {}
}

#[cfg(not(unix))]
impl ShimClient {
    pub fn spawn_detached(_shim_bin: &Path, _cfg: &ShimConfig) -> Result<SpawnedShim, ShimError> {
        Err(ShimError::Unsupported("not unix".into()))
    }
    pub fn attach(
        _sock_path: &Path,
        _nonce: [u8; 16],
        _last_seq: u64,
    ) -> Result<(AttachedInfo, ShimConn), ShimError> {
        Err(ShimError::Unsupported("not unix".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonce_hex_roundtrip() {
        let n = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0, 1, 2, 3, 4, 5, 6, 255,
        ];
        let s = encode_nonce_hex(&n);
        assert_eq!(s, "0123456789abcdef00010203040506ff");
        assert_eq!(parse_nonce_hex(&s).unwrap(), n);
        assert_eq!(parse_nonce_hex(&s.to_uppercase()).unwrap(), n);
        assert!(parse_nonce_hex("short").is_err());
        assert!(parse_nonce_hex(&"z".repeat(32)).is_err());
    }
}
