//! QA: layout tree invariants under auto layouts and random editing.

use aibterm_core::*;
use std::collections::BTreeSet;

fn ids(n: usize) -> Vec<SessionId> {
    (0..n).map(|_| SessionId::new()).collect()
}

/// (x, y, w, h) of every visible pane in the unit square.
fn rects(node: &LayoutNode, r: (f64, f64, f64, f64), out: &mut Vec<(f64, f64, f64, f64)>) {
    let (x, y, w, h) = r;
    match node {
        LayoutNode::Pane { .. } => out.push(r),
        LayoutNode::Split {
            dir,
            ratio,
            children,
        } => {
            assert!(*ratio > 0.0 && *ratio < 1.0, "ratio {ratio}");
            let q = f64::from(*ratio);
            // Which axis a direction uses does not matter for partitioning.
            let (a, b) = match dir {
                SplitDir::Vertical => ((x, y, w * q, h), (x + w * q, y, w * (1.0 - q), h)),
                SplitDir::Horizontal => ((x, y, w, h * q), (x, y + h * q, w, h * (1.0 - q))),
            };
            rects(&children.0, a, out);
            rects(&children.1, b, out);
        }
        LayoutNode::Stack { panes, active } => rects(&panes[*active], r, out),
    }
}

fn depth(node: &LayoutNode) -> usize {
    match node {
        LayoutNode::Pane { .. } => 1,
        LayoutNode::Split { children, .. } => 1 + depth(&children.0).max(depth(&children.1)),
        LayoutNode::Stack { panes, .. } => 1 + panes.iter().map(depth).max().unwrap_or(0),
    }
}

fn roundtrip(spec: &LayoutSpec) -> LayoutSpec {
    let bytes = serde_json::to_vec(spec).unwrap();
    serde_json::from_slice(&bytes).expect("a serialized layout must load again")
}

#[test]
fn auto_layouts_hold_every_session_once_and_partition_the_area() {
    for mode in [
        AutoLayoutMode::Tile,
        AutoLayoutMode::Stack,
        AutoLayoutMode::Grid,
    ] {
        for n in (0..=70).chain([128, 257, 1000]) {
            let s = ids(n);
            let l = auto_layout(mode, &s);
            assert_eq!(l.session_ids(), s, "{mode:?} {n}");
            assert_eq!(l.focused, s.first().copied());
            assert!(depth(&l.root) <= 24, "{mode:?} {n}: {}", depth(&l.root));
            assert_eq!(roundtrip(&l), l);

            let mut out = Vec::new();
            rects(&l.root, (0.0, 0.0, 1.0, 1.0), &mut out);
            let area: f64 = out.iter().map(|r| r.2 * r.3).sum();
            assert!((area - 1.0).abs() < 1e-4, "{mode:?} {n}: area {area}");
            for (i, a) in out.iter().enumerate().take(80) {
                for b in out.iter().skip(i + 1).take(80) {
                    let dx = (a.0 + a.2).min(b.0 + b.2) - a.0.max(b.0);
                    let dy = (a.1 + a.3).min(b.1 + b.3) - a.1.max(b.1);
                    assert!(dx < 1e-6 || dy < 1e-6, "{mode:?} {n}: overlap");
                }
            }
            if mode == AutoLayoutMode::Tile && n > 0 {
                for r in &out {
                    let share = r.2 * r.3 * n as f64;
                    assert!((share - 1.0).abs() < 1e-3, "{n}: unequal tile {share}");
                }
            }
        }
    }
}

fn check(l: &LayoutSpec, model: &BTreeSet<String>, ctx: &str) {
    fn walk(node: &LayoutNode, root: bool, ctx: &str) {
        match node {
            LayoutNode::Pane { session_id } => {
                assert!(root || session_id.is_some(), "empty inner pane {ctx}")
            }
            LayoutNode::Split {
                ratio, children, ..
            } => {
                assert!(*ratio > 0.0 && *ratio < 1.0, "{ctx}");
                walk(&children.0, false, ctx);
                walk(&children.1, false, ctx);
            }
            LayoutNode::Stack { panes, active } => {
                assert!(panes.len() >= 2, "stack of {} {ctx}", panes.len());
                assert!(*active < panes.len(), "active {active} {ctx}");
                panes.iter().for_each(|p| walk(p, false, ctx));
            }
        }
    }
    walk(&l.root, true, ctx);
    let got: Vec<String> = l.session_ids().iter().map(ToString::to_string).collect();
    assert_eq!(got.len(), model.len(), "duplicate or lost pane {ctx}");
    assert_eq!(&got.into_iter().collect::<BTreeSet<_>>(), model, "{ctx}");
    if let Some(f) = l.focused {
        assert!(model.contains(&f.to_string()), "dangling focus {ctx}");
    }
}

fn visible(node: &LayoutNode, id: SessionId) -> bool {
    match node {
        LayoutNode::Pane { session_id } => *session_id == Some(id),
        LayoutNode::Split { children, .. } => visible(&children.0, id) || visible(&children.1, id),
        LayoutNode::Stack { panes, active } => visible(&panes[*active], id),
    }
}

#[test]
fn random_edit_sequences_keep_the_tree_consistent() {
    for seed in 1..=300u64 {
        let mut x = seed.wrapping_mul(0x2545_f491_4f6c_dd1d);
        let mut next = move |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n as u64) as usize
        };
        let mut l = LayoutSpec::default();
        let mut live: Vec<SessionId> = Vec::new();
        for step in 0..120 {
            let ctx = format!("seed {seed} step {step}");
            let pick = (!live.is_empty()).then(|| live[next(live.len())]);
            match (next(6), pick) {
                (0, _) => {
                    let id = SessionId::new();
                    l.add_session(id);
                    live.push(id);
                }
                // Keep the nesting depth bounded.
                (1, Some(t)) if depth(&l.root) < 30 => {
                    let id = SessionId::new();
                    let dir = [SplitDir::Vertical, SplitDir::Horizontal][next(2)];
                    assert!(l.split_session(t, dir, id), "{ctx}");
                    assert!(visible(&l.root, id), "new split hidden {ctx}");
                    live.push(id);
                }
                (2, Some(t)) => {
                    l.remove_session(t);
                    live.retain(|i| *i != t);
                }
                (3, Some(t)) => {
                    let id = SessionId::new();
                    assert!(l.replace_session(t, id), "{ctx}");
                    live.retain(|i| *i != t);
                    live.push(id);
                }
                (4, Some(t)) => {
                    l.focus_session(t);
                    assert!(visible(&l.root, t), "focused pane hidden {ctx}");
                }
                _ => {
                    let ghost = SessionId::new();
                    let before = l.session_ids();
                    l.remove_session(ghost);
                    assert!(!l.replace_session(ghost, ghost), "{ctx}");
                    assert!(!l.split_session(ghost, SplitDir::Vertical, ghost), "{ctx}");
                    assert_eq!(l.session_ids(), before, "{ctx}");
                }
            }
            let model = live.iter().map(ToString::to_string).collect();
            check(&l, &model, &ctx);
            assert_eq!(roundtrip(&l), l, "{ctx}");
        }
    }
}

#[test]
fn out_of_range_stack_index_from_the_wire_does_not_panic() {
    let s = ids(3);
    let mut l = auto_layout(AutoLayoutMode::Stack, &s);
    if let LayoutNode::Stack { active, .. } = &mut l.root {
        *active = usize::MAX;
    }
    let mut l = roundtrip(&l);
    l.focus_session(SessionId::new());
    l.remove_session(s[0]);
    if let LayoutNode::Stack { panes, active } = &l.root {
        assert!(*active < panes.len());
    }
    let empty = r#"{"name":null,"focused":null,"root":{"type":"stack","panes":[],"active":7}}"#;
    let mut l: LayoutSpec = serde_json::from_str(empty).unwrap();
    l.remove_session(s[0]);
    l.add_session(s[0]);
    assert_eq!(l.session_ids(), vec![s[0]]);
}

#[test]
fn non_finite_ratio_is_rejected_on_load() {
    let pane = r#"{"type":"pane","session_id":null}"#;
    for ratio in ["null", "\"0.5\"", "NaN", "Infinity"] {
        let json = format!(
            r#"{{"name":null,"focused":null,"root":{{"type":"split","dir":"vertical","ratio":{ratio},"children":[{pane},{pane}]}}}}"#
        );
        assert!(
            serde_json::from_str::<LayoutSpec>(&json).is_err(),
            "{ratio}"
        );
    }
}

#[test]
fn any_accepted_layout_can_be_saved_and_loaded() {
    let pane = r#"{"type":"pane","session_id":null}"#;
    let json = format!(
        r#"{{"name":null,"focused":null,"root":{{"type":"split","dir":"vertical","ratio":1e39,"children":[{pane},{pane}]}}}}"#
    );
    if let Ok(accepted) = serde_json::from_str::<LayoutSpec>(&json) {
        roundtrip(&accepted);
    }
}

#[test]
fn repeatedly_splitting_the_newest_pane_stays_loadable() {
    let mut last = SessionId::new();
    let mut l = LayoutSpec::single_pane(last);
    let mut accepted = 0;
    for step in 0..70 {
        let id = SessionId::new();
        let before = l.clone();
        // A split either succeeds or is refused, leaving the layout as it was.
        if l.split_session(last, SplitDir::Vertical, id) {
            accepted += 1;
            last = id;
        } else {
            assert_eq!(l, before, "step {step}");
        }
        assert_eq!(roundtrip(&l), l, "step {step}");
    }
    assert!(accepted > 0);
    assert_eq!(l.session_ids().len(), accepted + 1);
}
