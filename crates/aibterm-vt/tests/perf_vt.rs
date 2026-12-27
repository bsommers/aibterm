//! Parser and snapshot throughput. Prints rates; asserts only that data survives.
//! Run with: `cargo test --release -p aibterm-vt --test perf_vt -- --ignored --nocapture`

use aibterm_vt::VtEmulator;
use std::time::Instant;

const SCROLLBACK: usize = 10_000_000;

fn corpus(line: &str, bytes: usize) -> Vec<u8> {
    line.as_bytes()
        .iter()
        .copied()
        .cycle()
        .take(line.len() * (bytes / line.len()))
        .collect()
}

#[test]
#[ignore = "perf: cargo test --release -- --ignored"]
fn parse_throughput() {
    let cases = [
        (
            "plain",
            "the quick brown fox jumps over the lazy dog 0123456789\r\n",
        ),
        ("sgr", "\x1b[1;38;2;10;200;150mcolour\x1b[0m plain \r\n"),
        ("wide", "漢字かなカナ 한글 漢字かなカナ\r\n"),
        ("cursor", "\x1b[H\x1b[2Kstatus 42%\x1b[10;5Hx"),
    ];
    for (name, line) in cases {
        let data = corpus(line, 32 << 20);
        let mut vt = VtEmulator::new(120, 40, SCROLLBACK).expect("vt");
        let start = Instant::now();
        // The daemon feeds the PTY in 8 KiB reads.
        for chunk in data.chunks(8192) {
            vt.feed(chunk);
        }
        let secs = start.elapsed().as_secs_f64();
        println!(
            "PERF vt.parse_{name} {:.1} MB/s",
            data.len() as f64 / 1e6 / secs
        );
        assert!(!vt.screen_text().expect("text").is_empty());
    }
}

#[test]
#[ignore = "perf: cargo test --release -- --ignored"]
fn snapshot_encode_and_decode() {
    let mut vt = VtEmulator::new(120, 40, SCROLLBACK).expect("vt");
    vt.feed(&corpus("scrollback line with some text in it\r\n", 8 << 20));
    let rounds = 20;
    let start = Instant::now();
    let mut bytes = Vec::new();
    for _ in 0..rounds {
        bytes = vt.snapshot().expect("snapshot");
    }
    let encode = start.elapsed().as_secs_f64() / f64::from(rounds);
    let start = Instant::now();
    for _ in 0..rounds {
        VtEmulator::restore_snapshot(&bytes).expect("restore");
    }
    let decode = start.elapsed().as_secs_f64() / f64::from(rounds);
    println!(
        "PERF vt.snapshot {} bytes, encode {:.2} ms, decode {:.2} ms",
        bytes.len(),
        encode * 1000.0,
        decode * 1000.0
    );
}
