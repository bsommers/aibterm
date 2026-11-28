//! Smoke: core protocol + help + layout.

use aibterm_core::*;

#[test]
fn help_nonempty() {
    assert!(help_text().contains("aibterm"));
    assert!(help_text().contains("SSH"));
}

#[test]
fn protocol_roundtrip() {
    let req = Request {
        v: PROTOCOL_VERSION,
        id: 42,
        auth: None,
        cmd: Command::Help,
    };
    let bytes = encode_line(&req).unwrap();
    let back: Request = decode_line(&bytes[..bytes.len() - 1]).unwrap();
    assert_eq!(back.id, 42);
}

#[test]
fn layout_grid() {
    let a = SessionId::new();
    let b = SessionId::new();
    let c = SessionId::new();
    let layout = auto_layout(AutoLayoutMode::Grid, &[a, b, c]);
    assert_eq!(layout.session_ids().len(), 3);
}
