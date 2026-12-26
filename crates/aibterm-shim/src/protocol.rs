//! Compact length-prefixed binary framing between `aibtermd` and `aibterm-shim`.
//!
//! Wire format:
//! - `len`: `u32` big-endian payload length (`1..=MAX_FRAME_BYTES`, includes tag byte)
//! - `tag`: `u8` message discriminant
//! - `body`: `len - 1` payload bytes
//!
//! `ShimMsg::Output.seq` is the monotonic byte offset immediately **after** the
//! last byte of `data` (i.e. the cursor the client should pass as `last_seq` on
//! a future `Attach` to resume without duplication or gaps).

use crate::{ShimError, MAX_FRAME_BYTES};
use std::io::{Read, Write};

const CLIENT_TAG_ATTACH: u8 = 1;
const CLIENT_TAG_INPUT: u8 = 2;
const CLIENT_TAG_RESIZE: u8 = 3;
const CLIENT_TAG_SIGNAL: u8 = 4;
const CLIENT_TAG_KILL: u8 = 5;

const SHIM_TAG_ATTACHED: u8 = 1;
const SHIM_TAG_OUTPUT: u8 = 2;
const SHIM_TAG_EXITED: u8 = 3;
const SHIM_TAG_ERROR: u8 = 4;

/// Messages sent from the controller (`aibtermd`) to `aibterm-shim`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientMsg {
    Attach { nonce: [u8; 16], last_seq: u64 },
    Input(Vec<u8>),
    Resize { cols: u16, rows: u16 },
    Signal(i32),
    Kill,
}

/// Messages sent from `aibterm-shim` to the controller (`aibtermd`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShimMsg {
    Attached {
        pid: u32,
        cols: u16,
        rows: u16,
        base_seq: u64,
        next_seq: u64,
        dropped_bytes: u64,
        alive: bool,
        exit_code: Option<i32>,
    },
    /// `seq` is the monotonic end byte offset (immediately after `data`).
    Output {
        seq: u64,
        data: Vec<u8>,
    },
    Exited {
        code: Option<i32>,
    },
    Error(String),
}

fn finish_frame(tag: u8, body: &[u8]) -> Result<Vec<u8>, ShimError> {
    let payload_len = body
        .len()
        .checked_add(1)
        .ok_or_else(|| ShimError::Protocol("frame length overflow".into()))?;
    if payload_len > MAX_FRAME_BYTES {
        return Err(ShimError::Protocol(format!(
            "frame payload too large ({payload_len} > max {MAX_FRAME_BYTES})"
        )));
    }
    let mut frame = Vec::with_capacity(4 + payload_len);
    frame.extend_from_slice(&(payload_len as u32).to_be_bytes());
    frame.push(tag);
    frame.extend_from_slice(body);
    Ok(frame)
}

pub fn encode_client_msg(msg: &ClientMsg) -> Result<Vec<u8>, ShimError> {
    match msg {
        ClientMsg::Attach { nonce, last_seq } => {
            let mut body = Vec::with_capacity(24);
            body.extend_from_slice(nonce);
            body.extend_from_slice(&last_seq.to_be_bytes());
            finish_frame(CLIENT_TAG_ATTACH, &body)
        }
        ClientMsg::Input(data) => finish_frame(CLIENT_TAG_INPUT, data),
        ClientMsg::Resize { cols, rows } => {
            let mut body = Vec::with_capacity(4);
            body.extend_from_slice(&cols.to_be_bytes());
            body.extend_from_slice(&rows.to_be_bytes());
            finish_frame(CLIENT_TAG_RESIZE, &body)
        }
        ClientMsg::Signal(sig) => finish_frame(CLIENT_TAG_SIGNAL, &sig.to_be_bytes()),
        ClientMsg::Kill => finish_frame(CLIENT_TAG_KILL, &[]),
    }
}

pub fn decode_client_payload(payload: &[u8]) -> Result<ClientMsg, ShimError> {
    let (&tag, body) = payload
        .split_first()
        .ok_or_else(|| ShimError::Protocol("empty client frame payload".into()))?;
    match tag {
        CLIENT_TAG_ATTACH => {
            if body.len() != 24 {
                return Err(ShimError::Protocol(format!(
                    "invalid Attach length: {}",
                    body.len()
                )));
            }
            let mut nonce = [0u8; 16];
            nonce.copy_from_slice(&body[..16]);
            let last_seq = u64::from_be_bytes(body[16..24].try_into().unwrap());
            Ok(ClientMsg::Attach { nonce, last_seq })
        }
        CLIENT_TAG_INPUT => Ok(ClientMsg::Input(body.to_vec())),
        CLIENT_TAG_RESIZE => {
            if body.len() != 4 {
                return Err(ShimError::Protocol(format!(
                    "invalid Resize length: {}",
                    body.len()
                )));
            }
            let cols = u16::from_be_bytes(body[0..2].try_into().unwrap());
            let rows = u16::from_be_bytes(body[2..4].try_into().unwrap());
            Ok(ClientMsg::Resize { cols, rows })
        }
        CLIENT_TAG_SIGNAL => {
            if body.len() != 4 {
                return Err(ShimError::Protocol(format!(
                    "invalid Signal length: {}",
                    body.len()
                )));
            }
            let sig = i32::from_be_bytes(body[0..4].try_into().unwrap());
            Ok(ClientMsg::Signal(sig))
        }
        CLIENT_TAG_KILL => {
            if !body.is_empty() {
                return Err(ShimError::Protocol(format!(
                    "invalid Kill length: {}",
                    body.len()
                )));
            }
            Ok(ClientMsg::Kill)
        }
        other => Err(ShimError::Protocol(format!("unknown client tag: {other}"))),
    }
}

pub fn encode_shim_msg(msg: &ShimMsg) -> Result<Vec<u8>, ShimError> {
    match msg {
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
            let mut body = Vec::with_capacity(38);
            body.extend_from_slice(&pid.to_be_bytes());
            body.extend_from_slice(&cols.to_be_bytes());
            body.extend_from_slice(&rows.to_be_bytes());
            body.extend_from_slice(&base_seq.to_be_bytes());
            body.extend_from_slice(&next_seq.to_be_bytes());
            body.extend_from_slice(&dropped_bytes.to_be_bytes());
            body.push(u8::from(*alive));
            match exit_code {
                Some(code) => {
                    body.push(1);
                    body.extend_from_slice(&code.to_be_bytes());
                }
                None => body.push(0),
            }
            finish_frame(SHIM_TAG_ATTACHED, &body)
        }
        ShimMsg::Output { seq, data } => {
            let total = 8usize
                .checked_add(data.len())
                .and_then(|n| n.checked_add(1))
                .ok_or_else(|| ShimError::Protocol("output frame overflow".into()))?;
            if total > MAX_FRAME_BYTES {
                return Err(ShimError::Protocol(format!(
                    "output frame too large ({total} > max {MAX_FRAME_BYTES})"
                )));
            }
            let mut frame = Vec::with_capacity(4 + total);
            frame.extend_from_slice(&(total as u32).to_be_bytes());
            frame.push(SHIM_TAG_OUTPUT);
            frame.extend_from_slice(&seq.to_be_bytes());
            frame.extend_from_slice(data);
            Ok(frame)
        }
        ShimMsg::Exited { code } => {
            let mut body = Vec::with_capacity(5);
            match code {
                Some(c) => {
                    body.push(1);
                    body.extend_from_slice(&c.to_be_bytes());
                }
                None => body.push(0),
            }
            finish_frame(SHIM_TAG_EXITED, &body)
        }
        ShimMsg::Error(s) => finish_frame(SHIM_TAG_ERROR, s.as_bytes()),
    }
}

pub fn decode_shim_payload(payload: &[u8]) -> Result<ShimMsg, ShimError> {
    let (&tag, body) = payload
        .split_first()
        .ok_or_else(|| ShimError::Protocol("empty shim frame payload".into()))?;
    match tag {
        SHIM_TAG_ATTACHED => {
            if body.len() < 34 {
                return Err(ShimError::Protocol(format!(
                    "invalid Attached length: {}",
                    body.len()
                )));
            }
            let pid = u32::from_be_bytes(body[0..4].try_into().unwrap());
            let cols = u16::from_be_bytes(body[4..6].try_into().unwrap());
            let rows = u16::from_be_bytes(body[6..8].try_into().unwrap());
            let base_seq = u64::from_be_bytes(body[8..16].try_into().unwrap());
            let next_seq = u64::from_be_bytes(body[16..24].try_into().unwrap());
            let dropped_bytes = u64::from_be_bytes(body[24..32].try_into().unwrap());
            let alive = match body[32] {
                0 => false,
                1 => true,
                v => {
                    return Err(ShimError::Protocol(format!(
                        "invalid Attached alive byte: {v}"
                    )))
                }
            };
            let exit_code = match body[33] {
                0 if body.len() == 34 => None,
                1 if body.len() == 38 => Some(i32::from_be_bytes(body[34..38].try_into().unwrap())),
                _ => {
                    return Err(ShimError::Protocol(format!(
                        "invalid Attached exit_code encoding (flag={}, len={})",
                        body[33],
                        body.len()
                    )))
                }
            };
            Ok(ShimMsg::Attached {
                pid,
                cols,
                rows,
                base_seq,
                next_seq,
                dropped_bytes,
                alive,
                exit_code,
            })
        }
        SHIM_TAG_OUTPUT => {
            if body.len() < 8 {
                return Err(ShimError::Protocol(format!(
                    "invalid Output length: {}",
                    body.len()
                )));
            }
            let seq = u64::from_be_bytes(body[0..8].try_into().unwrap());
            let data = body[8..].to_vec();
            Ok(ShimMsg::Output { seq, data })
        }
        SHIM_TAG_EXITED => match body {
            [0] => Ok(ShimMsg::Exited { code: None }),
            [1, a, b, c, d] => Ok(ShimMsg::Exited {
                code: Some(i32::from_be_bytes([*a, *b, *c, *d])),
            }),
            _ => Err(ShimError::Protocol(format!(
                "invalid Exited length: {}",
                body.len()
            ))),
        },
        SHIM_TAG_ERROR => {
            let s = std::str::from_utf8(body)
                .map_err(|e| ShimError::Protocol(format!("invalid Error utf-8: {e}")))?;
            Ok(ShimMsg::Error(s.to_string()))
        }
        other => Err(ShimError::Protocol(format!("unknown shim tag: {other}"))),
    }
}

/// Validates a 4-byte big-endian frame payload length header.
pub fn validate_frame_len(len: usize) -> Result<(), ShimError> {
    if len == 0 {
        return Err(ShimError::Protocol("frame length must be >= 1".into()));
    }
    if len > MAX_FRAME_BYTES {
        return Err(ShimError::Protocol(format!(
            "frame payload too large ({len} > max {MAX_FRAME_BYTES})"
        )));
    }
    Ok(())
}

/// Attempts to extract one complete frame payload from `buf`, consuming its
/// 4-byte header and payload bytes. Returns `Ok(None)` if more bytes are needed.
pub fn try_extract_frame(buf: &mut Vec<u8>) -> Result<Option<Vec<u8>>, ShimError> {
    if buf.len() < 4 {
        return Ok(None);
    }
    let len = u32::from_be_bytes(buf[0..4].try_into().unwrap()) as usize;
    validate_frame_len(len)?;
    let total = 4usize
        .checked_add(len)
        .ok_or_else(|| ShimError::Protocol("frame length overflow".into()))?;
    if buf.len() < total {
        return Ok(None);
    }
    let payload = buf[4..total].to_vec();
    buf.drain(..total);
    Ok(Some(payload))
}

fn read_frame_payload<R: Read>(reader: &mut R) -> Result<Vec<u8>, ShimError> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header)?;
    let len = u32::from_be_bytes(header) as usize;
    validate_frame_len(len)?;
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    Ok(payload)
}

pub fn write_client_msg<W: Write>(writer: &mut W, msg: &ClientMsg) -> Result<(), ShimError> {
    let frame = encode_client_msg(msg)?;
    writer.write_all(&frame)?;
    writer.flush()?;
    Ok(())
}

pub fn read_client_msg<R: Read>(reader: &mut R) -> Result<ClientMsg, ShimError> {
    let payload = read_frame_payload(reader)?;
    decode_client_payload(&payload)
}

pub fn write_shim_msg<W: Write>(writer: &mut W, msg: &ShimMsg) -> Result<(), ShimError> {
    let frame = encode_shim_msg(msg)?;
    writer.write_all(&frame)?;
    writer.flush()?;
    Ok(())
}

pub fn read_shim_msg<R: Read>(reader: &mut R) -> Result<ShimMsg, ShimError> {
    let payload = read_frame_payload(reader)?;
    decode_shim_payload(&payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn protocol_frame_roundtrip_and_oversize_rejection() {
        let client_msgs = vec![
            ClientMsg::Attach {
                nonce: [0xA5; 16],
                last_seq: 123_456,
            },
            ClientMsg::Input(b"hello\n".to_vec()),
            ClientMsg::Resize {
                cols: 120,
                rows: 40,
            },
            ClientMsg::Signal(15),
            ClientMsg::Kill,
        ];
        for msg in client_msgs {
            let mut buf = Vec::new();
            write_client_msg(&mut buf, &msg).unwrap();
            let got = read_client_msg(&mut Cursor::new(buf)).unwrap();
            assert_eq!(got, msg);
        }

        let shim_msgs = vec![
            ShimMsg::Attached {
                pid: 4242,
                cols: 80,
                rows: 24,
                base_seq: 10,
                next_seq: 50,
                dropped_bytes: 10,
                alive: true,
                exit_code: None,
            },
            ShimMsg::Attached {
                pid: 99,
                cols: 100,
                rows: 30,
                base_seq: 0,
                next_seq: 7,
                dropped_bytes: 0,
                alive: false,
                exit_code: Some(137),
            },
            ShimMsg::Output {
                seq: 50,
                data: b"world".to_vec(),
            },
            ShimMsg::Exited { code: Some(0) },
            ShimMsg::Exited { code: None },
            ShimMsg::Error("bad nonce".into()),
        ];
        for msg in shim_msgs {
            let mut buf = Vec::new();
            write_shim_msg(&mut buf, &msg).unwrap();
            let got = read_shim_msg(&mut Cursor::new(buf)).unwrap();
            assert_eq!(got, msg);
        }

        // Zero-length frame rejected.
        let zero = 0u32.to_be_bytes().to_vec();
        assert!(read_client_msg(&mut Cursor::new(zero.clone())).is_err());
        assert!(read_shim_msg(&mut Cursor::new(zero)).is_err());

        // Oversized header rejected before allocation.
        let huge = ((MAX_FRAME_BYTES as u32) + 1).to_be_bytes().to_vec();
        assert!(read_client_msg(&mut Cursor::new(huge.clone())).is_err());
        assert!(read_shim_msg(&mut Cursor::new(huge)).is_err());

        // Oversized outbound message rejected.
        let big_input = ClientMsg::Input(vec![0u8; MAX_FRAME_BYTES]);
        assert!(encode_client_msg(&big_input).is_err());
        let big_out = ShimMsg::Output {
            seq: 1,
            data: vec![0u8; MAX_FRAME_BYTES],
        };
        assert!(encode_shim_msg(&big_out).is_err());

        // Unknown tag rejected.
        let mut bad = Vec::new();
        bad.extend_from_slice(&1u32.to_be_bytes());
        bad.push(250);
        assert!(read_client_msg(&mut Cursor::new(bad.clone())).is_err());
        assert!(read_shim_msg(&mut Cursor::new(bad)).is_err());
    }
}
