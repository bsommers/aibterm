//! Raw-socket robustness of the NDJSON protocol.

mod qa_common;

use aibterm_core::*;
use qa_common::*;

fn status_line(id: u64) -> Vec<u8> {
    format!("{{\"v\":1,\"id\":{id},\"cmd\":{{\"cmd\":\"daemon_status\"}}}}\n").into_bytes()
}

#[tokio::test]
async fn bad_lines_get_an_error_and_the_connection_stays_usable() {
    let d = Daemon::start();
    let mut raw = d.raw().await;
    let deep = "[".repeat(100_000);
    let cases: Vec<&[u8]> = vec![
        b"{not json",
        b"",
        b"   ",
        b"null",
        b"[]",
        b"42",
        b"{}",
        b"\"daemon_status\"",
        br#"{"v":1,"id":1}"#,
        br#"{"id":1,"cmd":{"cmd":"daemon_status"}}"#,
        br#"{"v":1,"id":-1,"cmd":{"cmd":"daemon_status"}}"#,
        br#"{"v":"1","id":1,"cmd":{"cmd":"daemon_status"}}"#,
        br#"{"v":1,"id":1,"cmd":"daemon_status"}"#,
        br#"{"v":1,"id":1,"cmd":{"cmd":"no_such_command"}}"#,
        br#"{"v":1,"id":1,"cmd":{"cmd":"session_kill"}}"#,
        br#"{"v":1,"id":1,"cmd":{"cmd":"session_kill","id":"not-a-uuid"}}"#,
        br#"{"v":1,"id":1,"cmd":{"cmd":"session_create","cwd":"/","cols":70000,"rows":1,"shell":null}}"#,
        br#"{"v":1,"id":1,"cmd":{"cmd":"session_create","cwd":"/","cols":-1,"rows":1,"shell":null}}"#,
        br#"{"v":1,"id":1,"cmd":{"cmd":"mailbox_recv","agent":"a","wait_ms":"soon"}}"#,
        b"\x00\x01\x02\xff\xfe binary",
        deep.as_bytes(),
    ];
    for case in cases {
        let mut line = case.to_vec();
        line.push(b'\n');
        raw.send(&line).await;
        let shown = String::from_utf8_lossy(&case[..case.len().min(80)]).into_owned();
        let resp = raw.line().await.unwrap_or_else(|| panic!("EOF: {shown}"));
        assert!(is_error(&resp.result), "{shown}: {:?}", resp.result);
    }
    raw.send(&status_line(9)).await;
    let resp = raw.line().await.expect("reply");
    assert_eq!(resp.id, 9);
    assert!(matches!(resp.result, CommandResult::DaemonStatus(_)));
}

#[tokio::test]
async fn unknown_extra_fields_are_ignored() {
    let d = Daemon::start();
    let mut raw = d.raw().await;
    raw.send(
        b"{\"v\":1,\"id\":3,\"zz\":[1],\"cmd\":{\"cmd\":\"daemon_status\",\"extra\":true}}\r\n",
    )
    .await;
    let resp = raw.line().await.expect("reply");
    assert!(matches!(resp.result, CommandResult::DaemonStatus(_)));
}

/// A request padded to exactly `len` bytes (newline not counted).
fn padded(len: usize) -> Vec<u8> {
    let head = r#"{"v":1,"id":5,"cmd":{"cmd":"hello","client":""#;
    let tail = r#""}}"#;
    let mut line = head.as_bytes().to_vec();
    line.resize(len - tail.len(), b'a');
    line.extend_from_slice(tail.as_bytes());
    line.push(b'\n');
    line
}

#[tokio::test]
async fn line_cap_is_inclusive_and_one_byte_over_disconnects() {
    let d = Daemon::start();
    let mut raw = d.raw().await;
    raw.send(&padded(MAX_LINE_BYTES)).await;
    let resp = raw.line().await.expect("at-cap line must be answered");
    assert!(matches!(resp.result, CommandResult::Hello { .. }));

    let mut raw = d.raw().await;
    // The daemon may hang up before the whole line is written.
    let line = padded(MAX_LINE_BYTES + 1);
    let _ = tokio::io::AsyncWriteExt::write_all(&mut raw.w, &line).await;
    assert!(raw.line().await.is_none(), "over-cap line must not be run");
    d.assert_healthy().await;
}

#[tokio::test]
async fn partial_line_then_disconnect_is_harmless() {
    let d = Daemon::start();
    for _ in 0..50 {
        let mut raw = d.raw().await;
        raw.send(b"{\"v\":1,\"id\":1,\"cmd\":{\"cmd\":\"daemon_sh")
            .await;
    }
    d.assert_healthy().await;
}

#[tokio::test]
async fn unterminated_truncated_shutdown_does_not_stop_the_daemon() {
    let d = Daemon::start();
    let mut raw = d.raw().await;
    raw.send(b"{\"v\":1,\"id\":1,\"cmd\":{\"cmd\":\"daemon_shutdown\"}")
        .await;
    tokio::io::AsyncWriteExt::shutdown(&mut raw.w)
        .await
        .unwrap();
    assert!(is_error(&raw.line().await.expect("reply").result));
    d.assert_healthy().await;
}

#[tokio::test]
async fn pipelined_requests_are_answered_in_order() {
    let d = Daemon::start();
    let raw = d.raw().await;
    let Raw { mut r, mut w } = raw;
    let mut batch = Vec::new();
    for id in 1..=2000u64 {
        batch.extend(status_line(id));
    }
    let writer = tokio::spawn(async move {
        tokio::io::AsyncWriteExt::write_all(&mut w, &batch)
            .await
            .unwrap();
        w
    });
    let mut line = String::new();
    for id in 1..=2000u64 {
        line.clear();
        tokio::time::timeout(
            LIMIT,
            tokio::io::AsyncBufReadExt::read_line(&mut r, &mut line),
        )
        .await
        .expect("timely")
        .unwrap();
        let resp: Response = serde_json::from_str(&line).unwrap();
        assert_eq!(resp.id, id);
    }
    writer.await.unwrap();
}

#[tokio::test]
async fn half_close_still_delivers_all_replies_then_eof() {
    let d = Daemon::start();
    let mut raw = d.raw().await;
    let mut batch = status_line(1);
    batch.extend(status_line(2));
    // Last request has no trailing newline.
    batch.extend(status_line(3));
    batch.pop();
    raw.send(&batch).await;
    tokio::io::AsyncWriteExt::shutdown(&mut raw.w)
        .await
        .unwrap();
    for id in 1..=3 {
        assert_eq!(raw.line().await.expect("reply").id, id);
    }
    assert!(raw.line().await.is_none());
}

#[tokio::test]
async fn clients_that_never_read_replies_do_not_stall_others() {
    let d = Daemon::start();
    let mut hogs = Vec::new();
    for _ in 0..8 {
        let mut raw = d.raw().await;
        let help = br#"{"v":1,"id":1,"cmd":{"cmd":"help"}}"#;
        let mut batch = Vec::new();
        for _ in 0..500 {
            batch.extend_from_slice(help);
            batch.push(b'\n');
        }
        raw.send(&batch).await;
        hogs.push(raw);
    }
    d.assert_healthy().await;
}
