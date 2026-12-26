use crate::ids::SessionId;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AutoLayoutMode {
    #[default]
    Tile,
    Stack,
    Grid,
}

impl AutoLayoutMode {
    pub fn parse(s: &str) -> crate::error::AibResult<Self> {
        match s.to_ascii_lowercase().as_str() {
            "tile" => Ok(Self::Tile),
            "stack" => Ok(Self::Stack),
            "grid" => Ok(Self::Grid),
            _ => Err(crate::error::AibError::msg(format!(
                "unknown layout mode `{s}` (expected tile, stack, or grid)"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitDir {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LayoutNode {
    Pane {
        session_id: Option<SessionId>,
    },
    Split {
        dir: SplitDir,
        /// Fraction for the first child, strictly between zero and one.
        #[serde(deserialize_with = "deserialize_ratio")]
        ratio: f32,
        children: Box<(LayoutNode, LayoutNode)>,
    },
    Stack {
        panes: Vec<LayoutNode>,
        active: usize,
    },
}

// Each split or stack costs two JSON levels. Leave headroom under serde_json's
// 128-level limit for requests, responses and journal envelopes.
const MAX_LAYOUT_DEPTH: usize = 32;

fn valid_ratio(ratio: f32) -> bool {
    ratio > 0.0 && ratio < 1.0
}

fn deserialize_ratio<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
    let ratio = f32::deserialize(d)?;
    if !valid_ratio(ratio) {
        return Err(serde::de::Error::custom(
            "split ratio must be strictly between 0 and 1",
        ));
    }
    Ok(ratio)
}

impl LayoutNode {
    fn validate(&self, depth: usize) -> crate::AibResult<()> {
        if depth > MAX_LAYOUT_DEPTH {
            return Err(crate::AibError::msg(format!(
                "layout exceeds maximum depth {MAX_LAYOUT_DEPTH}"
            )));
        }
        match self {
            Self::Pane { .. } => Ok(()),
            Self::Split {
                ratio, children, ..
            } => {
                if !valid_ratio(*ratio) {
                    return Err(crate::AibError::msg(
                        "split ratio must be strictly between 0 and 1",
                    ));
                }
                children.0.validate(depth + 1)?;
                children.1.validate(depth + 1)
            }
            Self::Stack { panes, .. } => panes.iter().try_for_each(|p| p.validate(depth + 1)),
        }
    }
}

impl Default for LayoutNode {
    fn default() -> Self {
        Self::Pane { session_id: None }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct LayoutSpec {
    pub name: Option<String>,
    pub root: LayoutNode,
    pub focused: Option<SessionId>,
}

impl LayoutSpec {
    /// Check geometry before installing a layout or persisting it in the journal.
    pub fn validate(&self) -> crate::AibResult<()> {
        self.root.validate(0)
    }

    pub fn single_pane(session_id: SessionId) -> Self {
        Self {
            name: None,
            root: LayoutNode::Pane {
                session_id: Some(session_id),
            },
            focused: Some(session_id),
        }
    }

    /// Collect all session ids referenced in the tree.
    pub fn session_ids(&self) -> Vec<SessionId> {
        let mut out = Vec::new();
        collect_ids(&self.root, &mut out);
        out
    }

    /// Add a session to the layout, preserving existing splits or stacked tabs.
    pub fn add_session(&mut self, id: SessionId) {
        let mut ids = self.session_ids();
        if ids.is_empty() {
            *self = Self::single_pane(id);
            return;
        }
        let new_pane = LayoutNode::Pane {
            session_id: Some(id),
        };
        match &mut self.root {
            LayoutNode::Stack { panes, active } => {
                panes.push(new_pane);
                *active = panes.len() - 1;
            }
            _ => {
                // A new enclosing stack would push a full-depth tree over the limit.
                if self.root.validate(1).is_err() {
                    ids.push(id);
                    *self = auto_layout(AutoLayoutMode::Stack, &ids);
                    self.focus_session(id);
                    return;
                }
                let prev = std::mem::take(&mut self.root);
                self.root = LayoutNode::Stack {
                    panes: vec![prev, new_pane],
                    active: 1,
                };
            }
        }
        self.focused = Some(id);
    }

    /// Split the pane owning `target` along `dir`, placing `new_id` in the new sibling pane.
    pub fn split_session(&mut self, target: SessionId, dir: SplitDir, new_id: SessionId) -> bool {
        if split_node(&mut self.root, target, dir, new_id, 0) {
            self.focused = Some(new_id);
            true
        } else {
            false
        }
    }

    /// Remove `id` from the layout tree, collapsing single-child splits and stacks.
    pub fn remove_session(&mut self, id: SessionId) {
        if !prune_node(&mut self.root, id) {
            self.root = LayoutNode::Pane { session_id: None };
        }
        if self.focused == Some(id) {
            self.focused = self.session_ids().first().copied();
        }
    }

    /// Replace `old` with `new` in place, preserving the pane's position.
    /// Returns false if `old` is not in the layout.
    pub fn replace_session(&mut self, old: SessionId, new: SessionId) -> bool {
        let found = replace_in_node(&mut self.root, old, new);
        if found && self.focused == Some(old) {
            self.focused = Some(new);
        }
        found
    }

    /// Focus `id` and activate any enclosing `Stack` branch containing it.
    pub fn focus_session(&mut self, id: SessionId) {
        self.focused = Some(id);
        activate_stack_branch(&mut self.root, id);
    }
}

fn replace_in_node(node: &mut LayoutNode, old: SessionId, new: SessionId) -> bool {
    match node {
        LayoutNode::Pane { session_id } => {
            if *session_id == Some(old) {
                *session_id = Some(new);
                true
            } else {
                false
            }
        }
        LayoutNode::Split { children, .. } => {
            replace_in_node(&mut children.0, old, new) || replace_in_node(&mut children.1, old, new)
        }
        LayoutNode::Stack { panes, .. } => panes.iter_mut().any(|p| replace_in_node(p, old, new)),
    }
}

fn split_node(
    node: &mut LayoutNode,
    target: SessionId,
    dir: SplitDir,
    new_id: SessionId,
    depth: usize,
) -> bool {
    if depth >= MAX_LAYOUT_DEPTH {
        return false;
    }
    match node {
        LayoutNode::Pane { session_id } if *session_id == Some(target) => {
            *node = LayoutNode::Split {
                dir,
                ratio: 0.5,
                children: Box::new((
                    LayoutNode::Pane {
                        session_id: Some(target),
                    },
                    LayoutNode::Pane {
                        session_id: Some(new_id),
                    },
                )),
            };
            true
        }
        LayoutNode::Pane { .. } => false,
        LayoutNode::Split { children, .. } => {
            split_node(&mut children.0, target, dir, new_id, depth + 1)
                || split_node(&mut children.1, target, dir, new_id, depth + 1)
        }
        LayoutNode::Stack { panes, active } => {
            for (idx, pane) in panes.iter_mut().enumerate() {
                if split_node(pane, target, dir, new_id, depth + 1) {
                    *active = idx;
                    return true;
                }
            }
            false
        }
    }
}

/// Returns `true` if `node` still contains at least one non-empty pane.
fn prune_node(node: &mut LayoutNode, target: SessionId) -> bool {
    match node {
        LayoutNode::Pane { session_id } => {
            if *session_id == Some(target) {
                *session_id = None;
            }
            session_id.is_some()
        }
        LayoutNode::Split { children, .. } => {
            let keep_left = prune_node(&mut children.0, target);
            let keep_right = prune_node(&mut children.1, target);
            match (keep_left, keep_right) {
                (true, true) => true,
                (true, false) => {
                    *node = std::mem::take(&mut children.0);
                    true
                }
                (false, true) => {
                    *node = std::mem::take(&mut children.1);
                    true
                }
                (false, false) => false,
            }
        }
        LayoutNode::Stack { panes, active } => {
            let old_active = *active;
            let mut idx = 0usize;
            let mut new_active = 0usize;
            let mut active_kept = false;
            panes.retain_mut(|p| {
                let keep = prune_node(p, target);
                if idx < old_active && !keep {
                    // a removed pane before the active one shifts it left
                } else if idx < old_active {
                    new_active += 1;
                } else if idx == old_active {
                    active_kept = keep;
                }
                idx += 1;
                keep
            });
            if panes.is_empty() {
                return false;
            }
            // If the active pane itself was removed, the pane that took its
            // slot (or the last one) becomes active.
            *active = if active_kept {
                new_active
            } else {
                new_active.min(panes.len() - 1)
            };
            if panes.len() == 1 {
                *node = panes.remove(0);
            }
            true
        }
    }
}

fn activate_stack_branch(node: &mut LayoutNode, target: SessionId) -> bool {
    match node {
        LayoutNode::Pane { session_id } => *session_id == Some(target),
        LayoutNode::Split { children, .. } => {
            activate_stack_branch(&mut children.0, target)
                || activate_stack_branch(&mut children.1, target)
        }
        LayoutNode::Stack { panes, active } => {
            for (idx, pane) in panes.iter_mut().enumerate() {
                if activate_stack_branch(pane, target) {
                    *active = idx;
                    return true;
                }
            }
            false
        }
    }
}

fn collect_ids(node: &LayoutNode, out: &mut Vec<SessionId>) {
    match node {
        LayoutNode::Pane { session_id } => {
            if let Some(id) = session_id {
                out.push(*id);
            }
        }
        LayoutNode::Split { children, .. } => {
            collect_ids(&children.0, out);
            collect_ids(&children.1, out);
        }
        LayoutNode::Stack { panes, .. } => {
            for p in panes {
                collect_ids(p, out);
            }
        }
    }
}

/// Build an automatic layout from a list of sessions.
pub fn auto_layout(mode: AutoLayoutMode, sessions: &[SessionId]) -> LayoutSpec {
    if sessions.is_empty() {
        return LayoutSpec::default();
    }
    if sessions.len() == 1 {
        return LayoutSpec::single_pane(sessions[0]);
    }
    match mode {
        AutoLayoutMode::Stack => LayoutSpec {
            name: Some("auto-stack".into()),
            root: LayoutNode::Stack {
                panes: sessions
                    .iter()
                    .map(|id| LayoutNode::Pane {
                        session_id: Some(*id),
                    })
                    .collect(),
                active: 0,
            },
            focused: Some(sessions[0]),
        },
        AutoLayoutMode::Tile => LayoutSpec {
            name: Some("auto-tile".into()),
            root: tile_tree(sessions, SplitDir::Vertical),
            focused: Some(sessions[0]),
        },
        AutoLayoutMode::Grid => LayoutSpec {
            name: Some("auto-grid".into()),
            root: grid_tree(sessions),
            focused: Some(sessions[0]),
        },
    }
}

fn tile_tree(sessions: &[SessionId], dir: SplitDir) -> LayoutNode {
    if sessions.len() == 1 {
        return LayoutNode::Pane {
            session_id: Some(sessions[0]),
        };
    }
    let mid = sessions.len() / 2;
    let next = match dir {
        SplitDir::Vertical => SplitDir::Horizontal,
        SplitDir::Horizontal => SplitDir::Vertical,
    };
    LayoutNode::Split {
        dir,
        ratio: mid as f32 / sessions.len() as f32,
        children: Box::new((
            tile_tree(&sessions[..mid], next),
            tile_tree(&sessions[mid..], next),
        )),
    }
}

fn grid_tree(sessions: &[SessionId]) -> LayoutNode {
    let n = sessions.len();
    let cols = (n as f64).sqrt().ceil() as usize;
    let rows: Vec<&[SessionId]> = sessions.chunks(cols).collect();
    if rows.len() == 1 {
        return tile_tree(sessions, SplitDir::Vertical);
    }
    let mid = rows.len() / 2;
    let top: Vec<SessionId> = rows[..mid].iter().flat_map(|r| r.iter().copied()).collect();
    let bot: Vec<SessionId> = rows[mid..].iter().flat_map(|r| r.iter().copied()).collect();
    LayoutNode::Split {
        dir: SplitDir::Horizontal,
        ratio: mid as f32 / rows.len() as f32,
        children: Box::new((
            tile_tree(&top, SplitDir::Vertical),
            tile_tree(&bot, SplitDir::Vertical),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(layout: &LayoutSpec) -> LayoutSpec {
        serde_json::from_slice(&serde_json::to_vec(layout).unwrap()).unwrap()
    }

    #[test]
    fn any_accepted_layout_can_be_saved_and_loaded() {
        let pane = r#"{"type":"pane","session_id":null}"#;
        for ratio in ["1e39", "-1e39", "-0.5", "0", "1", "1.1", "1e-50", "0.5"] {
            let json = format!(
                r#"{{"name":null,"focused":null,"root":{{"type":"split","dir":"vertical","ratio":{ratio},"children":[{pane},{pane}]}}}}"#
            );
            let decoded = serde_json::from_str::<LayoutSpec>(&json);
            assert_eq!(decoded.is_ok(), ratio == "0.5", "{ratio}");
            if let Ok(accepted) = decoded {
                assert_eq!(roundtrip(&accepted), accepted);
            }
        }
    }

    #[test]
    fn repeatedly_splitting_the_newest_pane_stays_loadable() {
        let mut last = SessionId::new();
        let mut layout = LayoutSpec::single_pane(last);
        for depth in 0..70 {
            let id = SessionId::new();
            let before = layout.clone();
            if layout.split_session(last, SplitDir::Vertical, id) {
                assert!(depth < MAX_LAYOUT_DEPTH);
                last = id;
            } else {
                assert!(depth >= MAX_LAYOUT_DEPTH);
                assert_eq!(layout, before);
            }
        }
        assert_eq!(roundtrip(&layout), layout);
        let mut ids = layout.session_ids();
        let extra = SessionId::new();
        ids.push(extra);
        layout.add_session(extra);
        layout.validate().unwrap();
        assert_eq!(layout.session_ids(), ids);
        assert_eq!(layout.focused, Some(extra));
        assert_eq!(roundtrip(&layout), layout);
    }

    #[test]
    fn layout_mode_parse_rejects_unknown() {
        assert_eq!(
            AutoLayoutMode::parse("stack").unwrap(),
            AutoLayoutMode::Stack
        );
        assert_eq!(AutoLayoutMode::parse("GRID").unwrap(), AutoLayoutMode::Grid);
        assert!(AutoLayoutMode::parse("tabs").is_err());
    }

    #[test]
    fn stack_active_follows_pane_after_earlier_removal() {
        let (a, b, c) = (SessionId::new(), SessionId::new(), SessionId::new());
        let mut l = auto_layout(AutoLayoutMode::Stack, &[a, b, c]);
        l.focus_session(b);
        l.remove_session(a);
        match &l.root {
            LayoutNode::Stack { panes, active } => {
                assert!(
                    matches!(&panes[*active], LayoutNode::Pane { session_id } if *session_id == Some(b))
                );
            }
            other => panic!("expected stack, got {other:?}"),
        }
    }

    #[test]
    fn replace_session_keeps_slot() {
        let (a, b, n) = (SessionId::new(), SessionId::new(), SessionId::new());
        let mut l = auto_layout(AutoLayoutMode::Tile, &[a, b]);
        assert!(l.replace_session(b, n));
        assert_eq!(l.session_ids(), vec![a, n]);
    }

    #[test]
    fn auto_tile_two_sessions() {
        let a = SessionId::new();
        let b = SessionId::new();
        let layout = auto_layout(AutoLayoutMode::Tile, &[a, b]);
        assert!(matches!(layout.root, LayoutNode::Split { .. }));
        assert_eq!(layout.session_ids().len(), 2);
    }

    #[test]
    fn auto_stack() {
        let a = SessionId::new();
        let b = SessionId::new();
        let layout = auto_layout(AutoLayoutMode::Stack, &[a, b]);
        match layout.root {
            LayoutNode::Stack { panes, active } => {
                assert_eq!(panes.len(), 2);
                assert_eq!(active, 0);
            }
            _ => panic!("expected stack"),
        }
    }

    #[test]
    fn layout_add_split_focus_remove() {
        let a = SessionId::new();
        let b = SessionId::new();
        let c = SessionId::new();

        let mut layout = LayoutSpec::default();
        layout.add_session(a);
        assert_eq!(layout.session_ids(), vec![a]);
        assert_eq!(layout.focused, Some(a));

        assert!(layout.split_session(a, SplitDir::Vertical, b));
        assert_eq!(layout.session_ids(), vec![a, b]);
        assert_eq!(layout.focused, Some(b));

        layout.add_session(c);
        assert_eq!(layout.session_ids(), vec![a, b, c]);
        assert_eq!(layout.focused, Some(c));

        layout.focus_session(a);
        assert_eq!(layout.focused, Some(a));
        match &layout.root {
            LayoutNode::Stack { active, .. } => assert_eq!(*active, 0),
            other => panic!("expected stack, got {other:?}"),
        }

        layout.remove_session(b);
        assert_eq!(layout.session_ids(), vec![a, c]);

        layout.remove_session(a);
        assert_eq!(layout.session_ids(), vec![c]);
        assert!(matches!(layout.root, LayoutNode::Pane { session_id: Some(id) } if id == c));

        layout.remove_session(c);
        assert!(layout.session_ids().is_empty());
        assert_eq!(layout.focused, None);
    }
}
