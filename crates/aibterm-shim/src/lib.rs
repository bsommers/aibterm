//! Minimal per-PTY ownership shim (`aibterm-shim`).
//!
//! Keeps one PTY master fd and child process group alive across `aibtermd`
//! restarts and crashes, buffers recent output in a bounded ring buffer, and
//! exposes a private `0o600` Unix control socket authenticated by peer UID and
//! a 128-bit nonce delivered over stdin (never CLI argv).

pub mod client;
pub mod protocol;
pub mod ring;
pub mod server;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use thiserror::Error;

/// Default bounded ring buffer size (1 MiB).
pub const DEFAULT_RING_BYTES: usize = 1024 * 1024;

/// Default startup timeout waiting for the initial controller attach (10s).
pub const DEFAULT_STARTUP_TIMEOUT_MS: u64 = 10_000;

/// Maximum binary protocol frame payload length (2 MiB, including tag byte).
pub const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;

/// Conservative Unix domain socket path byte limit (safe under macOS `SUN_LEN`).
pub const MAX_UNIX_SOCK_LEN: usize = 100;

/// Default grace period to stay alive after the child exits so a restarting
/// daemon can still attach, replay trailing output, and read exit status.
pub const DEFAULT_POST_EXIT_GRACE_MS: u64 = 60_000;

/// Maximum `ShimConfig` JSON size accepted on stdin (1 MiB).
pub const MAX_CONFIG_BYTES: usize = 1024 * 1024;

/// Chunk ceiling for replayed/forwarded `Output` frames.
pub const MAX_OUTPUT_CHUNK_BYTES: usize = MAX_FRAME_BYTES / 2;

pub use client::{encode_nonce_hex, parse_nonce_hex, ShimClient, ShimConn};
pub use protocol::{ClientMsg, ShimMsg};
pub use ring::RingBuffer;
pub use server::validate_sock_path;

#[derive(Debug, Error)]
pub enum ShimError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("unix socket path too long ({len} bytes > max {max}): {path}; choose a shorter AIBTERM_HOME or shim directory")]
    SocketPathTooLong {
        len: usize,
        max: usize,
        path: String,
    },
    #[error("shim already running for lock: {0}")]
    AlreadyRunning(String),
    #[error("unauthorized shim attach: {0}")]
    Unauthorized(String),
    #[error("shim error: {0}")]
    RemoteError(String),
    #[error("shim startup timed out after {0}ms")]
    StartupTimeout(u64),
    #[error("invalid nonce: {0}")]
    InvalidNonce(String),
    #[error("pty error: {0}")]
    Pty(String),
    #[error("aibterm-shim is only supported on Unix (macOS/Linux): {0}")]
    Unsupported(String),
}

fn default_ring_bytes() -> usize {
    DEFAULT_RING_BYTES
}

fn default_startup_timeout_ms() -> u64 {
    DEFAULT_STARTUP_TIMEOUT_MS
}

fn default_post_exit_grace_ms() -> u64 {
    DEFAULT_POST_EXIT_GRACE_MS
}

fn default_cols() -> u16 {
    80
}

fn default_rows() -> u16 {
    24
}

mod nonce_hex_serde {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S>(nonce: &[u8; 16], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&crate::encode_nonce_hex(nonce))
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<[u8; 16], D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        crate::parse_nonce_hex(&s).map_err(serde::de::Error::custom)
    }
}

/// Configuration passed to `aibterm-shim` over stdin JSON (never CLI argv).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShimConfig {
    pub session_id: String,
    pub sock_path: PathBuf,
    pub lock_path: PathBuf,
    #[serde(with = "nonce_hex_serde")]
    pub nonce: [u8; 16],
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    pub cwd: PathBuf,
    #[serde(default)]
    pub env: Vec<(String, String)>,
    #[serde(default)]
    pub strip_env: Vec<String>,
    #[serde(default = "default_cols")]
    pub cols: u16,
    #[serde(default = "default_rows")]
    pub rows: u16,
    #[serde(default = "default_ring_bytes")]
    pub ring_bytes: usize,
    #[serde(default = "default_startup_timeout_ms")]
    pub startup_timeout_ms: u64,
    #[serde(default = "default_post_exit_grace_ms")]
    pub post_exit_grace_ms: u64,
}

/// Readiness metadata returned by a freshly spawned `aibterm-shim`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpawnedShim {
    pub shim_pid: u32,
    pub child_pid: u32,
    pub sock_path: PathBuf,
}

/// Metadata returned in response to a successful `ClientMsg::Attach`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachedInfo {
    pub pid: u32,
    pub cols: u16,
    pub rows: u16,
    pub base_seq: u64,
    pub next_seq: u64,
    pub dropped_bytes: u64,
    pub alive: bool,
    pub exit_code: Option<i32>,
}

/// Constant-time comparison for 128-bit shim attach nonces.
pub fn constant_time_eq(a: &[u8; 16], b: &[u8; 16]) -> bool {
    let mut diff: u8 = 0;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    // Prevent optimizer from short-circuiting the loop.
    std::hint::black_box(diff) == 0
}
