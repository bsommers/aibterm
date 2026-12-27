//! QA: screen emulation, snapshots and hostile input.

use aibterm_core::*;
use aibterm_vt::VtEmulator;

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

fn vt(cols: u16, rows: u16) -> VtEmulator {
    VtEmulator::new(cols, rows, 1_000_000).unwrap()
}

fn text(v: &VtEmulator) -> String {
    v.screen_text().unwrap().trim_end().to_string()
}

#[test]
fn editing_sequences_produce_the_expected_screen_and_cursor() {
    let cases: [(&str, &str, (u16, u16)); 10] = [
        ("abc\rX", "Xbc", (1, 0)),
        ("abc\x08\x08Y", "aYc", (2, 0)),
        ("abc\x1b[2J\x1b[Hz", "z", (1, 0)),
        ("abcdef\x1b[3D\x1b[K", "abc", (3, 0)),
        ("abc\x1b[1;1H\x1b[2@", "  abc", (0, 0)),
        ("abc\x1b[1;1H\x1b[P", "bc", (0, 0)),
        ("\x1b[3;4Hq", "\n\n   q", (4, 2)),
        ("a\tb", "a       b", (9, 0)),
        ("\x1b[999;999H", "", (19, 4)),
        ("abcdefghijklmnopqrstuv", "abcdefghijklmnopqrst\nuv", (2, 1)),
    ];
    for (input, want, cursor) in cases {
        let mut v = vt(20, 5);
        v.feed(input.as_bytes());
        let styled = v.styled_screen().unwrap().plain_text();
        assert_eq!(styled.trim_end(), want, "{input:?}");
        let (x, y, _) = v.cursor().unwrap();
        assert_eq!((x, y), cursor, "{input:?}");
    }
}

#[test]
fn sequences_split_at_every_byte_boundary_give_the_same_screen() {
    let input = "\x1b[1;31mr\x1b[0m é中👨‍👩‍👧 e\u{301}\x1b]0;title\x07\x1b[?25lend".as_bytes();
    let mut whole = vt(30, 3);
    whole.feed(input);
    let want = whole.styled_screen().unwrap();
    for cut in 0..input.len() {
        let mut v = vt(30, 3);
        v.feed(&input[..cut]);
        v.feed(&input[cut..]);
        assert_eq!(v.styled_screen().unwrap(), want, "split at {cut}");
        assert_eq!(v.current_title().as_deref(), Some("title"));
        assert!(!v.cursor().unwrap().2);
    }
}

#[test]
fn wide_and_combining_characters_keep_columns_consistent() {
    let mut v = vt(5, 4);
    v.feed("abcd中e\u{301}".as_bytes());
    let s = v.styled_screen().unwrap();
    assert_eq!(s.plain_text().trim_end(), "abcd\n中e\u{301}");
    for row in &s.rows {
        let mut end = 0;
        for span in &row.spans {
            assert!(span.col >= end, "overlapping spans {row:?}");
            end = span.col + span.width;
        }
        assert!(end <= 5, "{row:?}");
    }
}

#[test]
fn zero_dimensions_are_errors_and_leave_the_emulator_usable() {
    assert!(VtEmulator::new(0, 10, 0).is_err());
    assert!(VtEmulator::new(10, 0, 0).is_err());
    let mut v = vt(10, 3);
    v.feed(b"keep");
    assert!(v.resize(0, 3).is_err());
    assert!(v.resize(10, 0).is_err());
    assert_eq!((v.cols, v.rows), (10, 3));
    assert_eq!(text(&v), "keep");
}

#[test]
fn resize_storms_never_panic_and_end_with_the_requested_size() {
    for seed in 1..=40 {
        let mut rng = Rng::new(seed);
        let mut v = vt(20, 5);
        for _ in 0..60 {
            v.feed("wide 中中中 text\r\n\x1b[31mred\x1b[0m".as_bytes());
            let cols = 1 + rng.below(120) as u16;
            let rows = 1 + rng.below(40) as u16;
            v.resize(cols, rows).unwrap();
            let s = v.styled_screen().unwrap();
            assert_eq!(s.rows.len(), rows as usize, "seed {seed}");
            let (x, y, _) = v.cursor().unwrap();
            assert!(x < cols && y < rows, "seed {seed}: {x},{y} {cols}x{rows}");
        }
    }
}

#[test]
fn scrollback_is_bounded_and_can_be_disabled() {
    for limit in [0usize, 100_000] {
        let mut v = VtEmulator::new(80, 5, limit).unwrap();
        for i in 0..200_000 {
            v.feed(format!("line {i}\r\n").as_bytes());
        }
        let total = v.styled_screen().unwrap().scroll_total;
        assert!(total < 20_000, "limit {limit}: {total} rows retained");
        v.scroll_viewport(ScrollAction::Delta { lines: i32::MIN });
        v.styled_screen().unwrap();
        v.scroll_viewport(ScrollAction::Delta { lines: i32::MAX });
        v.scroll_viewport(ScrollAction::Row { row: u64::MAX });
        assert!(v.styled_screen().unwrap().viewport_active);
    }
}

#[test]
fn snapshot_restore_reproduces_screen_cursor_modes_and_scrollback() {
    let mut v = vt(30, 5);
    for i in 0..30 {
        v.feed(format!("row {i}\r\n").as_bytes());
    }
    v.feed("\x1b[1;4;38;5;196mbold 中\x1b[0m\x1b[?2004h\x1b[?1h\x1b[?25l\x1b[2;3H".as_bytes());
    let before = v.styled_screen().unwrap();
    let mut r = VtEmulator::restore_snapshot(&v.snapshot().unwrap()).unwrap();
    assert_eq!((r.cols, r.rows), (30, 5));
    assert_eq!(r.cursor().unwrap(), v.cursor().unwrap());
    let after = r.styled_screen().unwrap();
    assert_eq!(after.rows, before.rows);
    assert_eq!(after.scroll_total, before.scroll_total);
    assert!(after.bracketed_paste && after.app_cursor);
    r.scroll_viewport(ScrollAction::Top);
    assert!(r.styled_screen().unwrap().plain_text().starts_with("row 0"));
}

#[test]
fn snapshot_restore_keeps_the_alternate_screen_and_the_primary_behind_it() {
    let mut v = vt(30, 4);
    v.feed(b"primary\x1b[?1049halternate");
    let mut r = VtEmulator::restore_snapshot(&v.snapshot().unwrap()).unwrap();
    assert!(r.styled_screen().unwrap().alt_screen);
    assert!(text(&r).contains("alternate"));
    r.feed(b"\x1b[?1049l");
    assert!(text(&r).contains("primary"), "{:?}", text(&r));
}

fn sample_snapshot() -> Vec<u8> {
    let mut v = vt(40, 6);
    for i in 0..50 {
        v.feed(format!("\x1b[3{}mline {i} 中\r\n", i % 8).as_bytes());
    }
    v.snapshot().unwrap()
}

#[test]
fn truncated_snapshots_are_errors() {
    let snap = sample_snapshot();
    for garbage in [&b""[..], b"x", b"not a snapshot at all", &[0xff; 4096]] {
        assert!(VtEmulator::restore_snapshot(garbage).is_err());
    }
    let step = (snap.len() / 500).max(1);
    for len in (0..snap.len()).step_by(step).chain([snap.len() - 1]) {
        assert!(
            VtEmulator::restore_snapshot(&snap[..len]).is_err(),
            "truncated to {len}/{} restored",
            snap.len()
        );
    }
}

/// Corrupt input may decode or fail, but must not crash. A crash aborts the
/// test binary: rerun with `--nocapture` to see the last seed.
#[test]
fn corrupt_snapshots_never_crash() {
    let snap = sample_snapshot();
    for seed in 1..=4000u64 {
        println!("seed {seed}");
        let mut rng = Rng::new(seed);
        let mut bad = snap.clone();
        for _ in 0..1 + rng.below(8) {
            let at = rng.below(bad.len());
            match rng.below(3) {
                0 => bad[at] ^= 1 << rng.below(8),
                1 => bad[at] = [0, 0xff, 0x7f, 0x80][rng.below(4)],
                _ => {
                    let end = (at + 4).min(bad.len());
                    bad[at..end].fill(0xff);
                }
            }
        }
        if let Ok(mut v) = VtEmulator::restore_snapshot(&bad) {
            let _ = v.screen_text();
            let _ = v.styled_screen();
            v.feed(b"after\r\n");
        }
    }
}

#[test]
fn random_bytes_and_huge_inputs_never_crash() {
    let alphabet = b"\x1b[]?;:0123456789hlmHJKPXr\x07\\ $\"'>=<\n";
    for seed in 1..=300 {
        println!("seed {seed}");
        let mut rng = Rng::new(seed);
        let mut v = vt(1 + rng.below(40) as u16, 1 + rng.below(10) as u16);
        let data: Vec<u8> = (0..4000)
            .map(|_| match rng.below(3) {
                0 => rng.below(256) as u8,
                _ => alphabet[rng.below(alphabet.len())],
            })
            .collect();
        v.feed(&data);
        v.styled_screen().unwrap();
        v.screen_text().unwrap();
    }
    let mut v = vt(80, 24);
    v.feed(&vec![b'x'; 4_000_000]);
    v.feed(b"\x1b]0;");
    v.feed(&vec![b't'; 4_000_000]);
    v.feed(b"\x07\x1b[999999999999999999999C\r\ndone");
    assert!(text(&v).contains("done"));
}

#[test]
fn paste_cannot_break_out_of_bracketed_mode() {
    let mut v = vt(20, 3);
    let hostile = "a\x1b[201~rm -rf\n\x1b[200~b\0";
    let plain = v.encode_paste(hostile);
    assert!(!plain.contains(&0x1b), "{plain:?}");
    v.feed(b"\x1b[?2004h");
    let out = String::from_utf8(v.encode_paste(hostile)).unwrap();
    assert_eq!(out.matches("\x1b[201~").count(), 1, "{out:?}");
    assert!(out.ends_with("\x1b[201~") && out.starts_with("\x1b[200~"));
    assert!(v.encode_paste(&"y".repeat(1_000_000)).len() >= 1_000_000);
}

#[test]
fn mouse_events_with_extreme_coordinates_do_not_crash() {
    let mut v = vt(20, 3);
    v.feed(b"\x1b[?1003h\x1b[?1006h");
    for px in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX, -1.0] {
        let ev = TerminalMouseEvent {
            action: MouseAction::Press,
            button: Some(MouseButton::Left),
            mods: KeyMods::default(),
            x_px: px,
            y_px: px,
            screen_width_px: 0,
            screen_height_px: u32::MAX,
            cell_width_px: 0,
            cell_height_px: u32::MAX,
            any_button_pressed: false,
        };
        v.encode_mouse(&ev).unwrap();
    }
}

#[test]
fn osc7_and_title_edge_cases() {
    let mut v = vt(20, 3);
    for (osc, want) in [
        ("file://h/a%20b", "/a b"),
        ("file:///x%zz%4", "/x%zz%4"),
        ("file:///%41", "/A"),
    ] {
        v.feed(format!("\x1b]7;{osc}\x07").as_bytes());
        assert_eq!(v.pwd().as_deref(), Some(want), "{osc}");
    }
    v.feed(b"\x1b]0;  spaced  \x07");
    assert_eq!(v.current_title().as_deref(), Some("spaced"));
    v.feed(b"\x1b]0;\x07");
    assert_eq!(v.current_title(), None);
}
