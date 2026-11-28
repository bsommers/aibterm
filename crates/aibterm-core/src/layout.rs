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
        /// Ratio for the first child (0.0–1.0). Second takes the remainder.
        ratio: f32,
        children: Box<(LayoutNode, LayoutNode)>,
    },
    Stack {
        panes: Vec<LayoutNode>,
        active: usize,
    },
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
}
