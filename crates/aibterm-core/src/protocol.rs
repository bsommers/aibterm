use crate::command::{Command, CommandResult};
use crate::error::{AibError, AibResult};
use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;
/// Maximum size of one NDJSON request line the daemon will buffer.
pub const MAX_LINE_BYTES: usize = 1024 * 1024;
/// Maximum size of one NDJSON response line the client will buffer.
pub const MAX_RESPONSE_LINE_BYTES: usize = 32 * 1024 * 1024;
/// Maximum number of session screen reads permitted in one `ScreensRead` batch.
pub const MAX_SCREENS_READ: usize = 256;
/// Largest terminal width or height, in cells, that the daemon accepts.
pub const MAX_TERM_CELLS: u16 = 1000;
/// Sessions, running or ended, the daemon holds before it refuses new ones, unless `AIBTERM_MAX_SESSIONS` says otherwise.
pub const MAX_SESSIONS: usize = 128;
/// The session limit that `AIBTERM_MAX_SESSIONS` asks for, or [`MAX_SESSIONS`].
/// The daemon reads it at start; clients check it before they start one.
pub fn max_sessions_from_env() -> AibResult<usize> {
    match std::env::var_os("AIBTERM_MAX_SESSIONS") {
        None => Ok(MAX_SESSIONS),
        Some(value) => value
            .to_str()
            .and_then(|v| v.parse().ok())
            .filter(|n| *n > 0)
            .ok_or_else(|| {
                AibError::msg(format!(
                    "AIBTERM_MAX_SESSIONS must be a positive integer, not `{}`",
                    value.to_string_lossy()
                ))
            }),
    }
}
/// Longest checkpoint label, in bytes.
pub const MAX_CHECKPOINT_LABEL_BYTES: usize = 256;
/// Largest stored checkpoint record that is written.
pub const MAX_CHECKPOINT_BYTES: usize = 16 * 1024 * 1024;
/// Checkpoints the store holds; no more are written beyond this.
pub const MAX_CHECKPOINTS: usize = 500;
/// Automatic checkpoints older than this are removed in the background.
pub const AUTOMATIC_CHECKPOINT_MAX_AGE_SECS: u64 = 30 * 24 * 60 * 60;

/// Checks a terminal size at the daemon boundary: each side is `1..=MAX_TERM_CELLS`.
///
/// A side of zero leaves a session that cannot draw, and the screen buffers
/// grow with the product of the two sides.
pub fn validate_size(cols: u16, rows: u16) -> AibResult<()> {
    let ok = |side: u16| (1..=MAX_TERM_CELLS).contains(&side);
    if ok(cols) && ok(rows) {
        Ok(())
    } else {
        Err(AibError::msg(format!(
            "terminal size {cols}x{rows} is out of range (each side must be 1 to {MAX_TERM_CELLS})"
        )))
    }
}

/// The nearest accepted size, for stored records that predate the check.
pub fn clamp_size(cols: u16, rows: u16) -> (u16, u16) {
    (cols.clamp(1, MAX_TERM_CELLS), rows.clamp(1, MAX_TERM_CELLS))
}
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub v: u32,
    pub id: u64,
    #[serde(default)]
    pub auth: Option<String>,
    pub cmd: Command,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub v: u32,
    pub id: u64,
    pub result: CommandResult,
}

impl Response {
    pub fn ok(id: u64, result: CommandResult) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            id,
            result,
        }
    }

    pub fn err(id: u64, err: AibError) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            id,
            result: CommandResult::Error {
                message: err.to_string(),
            },
        }
    }
}

/// Encode one JSON object followed by a newline (NDJSON framing).
pub fn encode_line<T: Serialize>(value: &T) -> AibResult<Vec<u8>> {
    let mut buf = serde_json::to_vec(value).map_err(|e| AibError::msg(e.to_string()))?;
    buf.push(b'\n');
    Ok(buf)
}

pub fn decode_line<T: for<'de> Deserialize<'de>>(line: &[u8]) -> AibResult<T> {
    serde_json::from_slice(line).map_err(|e| AibError::msg(format!("protocol decode: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::Command;

    #[test]
    fn terminal_sizes_are_checked_and_clamped() {
        for (cols, rows) in [(1, 1), (80, 24), (MAX_TERM_CELLS, MAX_TERM_CELLS)] {
            assert!(validate_size(cols, rows).is_ok(), "{cols}x{rows}");
            assert_eq!(clamp_size(cols, rows), (cols, rows));
        }
        for (cols, rows) in [
            (0, 24),
            (80, 0),
            (0, 0),
            (MAX_TERM_CELLS + 1, 1),
            (1, u16::MAX),
        ] {
            let err = validate_size(cols, rows).unwrap_err().to_string();
            assert!(err.contains("out of range"), "{cols}x{rows}: {err}");
        }
        assert_eq!(clamp_size(0, u16::MAX), (1, MAX_TERM_CELLS));
    }

    #[test]
    fn roundtrip_request() {
        let req = Request {
            v: PROTOCOL_VERSION,
            id: 1,
            auth: None,
            cmd: Command::DaemonStatus,
        };
        let bytes = encode_line(&req).unwrap();
        let back: Request = decode_line(&bytes[..bytes.len() - 1]).unwrap();
        assert_eq!(back.id, 1);
        assert!(matches!(back.cmd, Command::DaemonStatus));
    }
}
