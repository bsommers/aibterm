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
