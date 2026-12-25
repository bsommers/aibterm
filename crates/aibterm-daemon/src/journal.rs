//! Crash-safe session & layout journal (`sessions.json`).

use aibterm_core::{
    atomic_write, ensure_private_dir, sessions_journal_path, AgentMeta, LayoutSpec, SessionId,
};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

pub const JOURNAL_SCHEMA_VERSION: u32 = 1;

fn schema_v1() -> u32 {
    JOURNAL_SCHEMA_VERSION
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionRecord {
    pub id: SessionId,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pwd: Option<String>,
    pub argv: Vec<String>,
    #[serde(default)]
    pub env: Vec<(String, String)>,
    pub cols: u16,
    pub rows: u16,
    #[serde(default)]
    pub agent_meta: AgentMeta,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionJournal {
    #[serde(default = "schema_v1")]
    pub schema_version: u32,
    pub saved_at: String,
    #[serde(default)]
    pub sessions: Vec<SessionRecord>,
    #[serde(default)]
    pub layout: LayoutSpec,
}

#[derive(Clone)]
pub struct JournalStore {
    path: PathBuf,
}

impl JournalStore {
    pub fn new() -> Self {
        Self::new_in(sessions_journal_path())
    }

    pub fn new_in(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn save(&self, journal: &SessionJournal) -> anyhow::Result<()> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                ensure_private_dir(parent)?;
            }
        }
        let mut clean = journal.clone();
        clean.schema_version = JOURNAL_SCHEMA_VERSION;
        for rec in &mut clean.sessions {
            let raw = std::mem::take(&mut rec.env);
            rec.env = crate::checkpoint::scrub_env(raw);
        }
        let bytes = serde_json::to_vec_pretty(&clean)?;
        atomic_write(&self.path, &bytes)?;
        Ok(())
    }

    pub fn load(&self) -> anyhow::Result<Option<SessionJournal>> {
        let data = match fs::read(&self.path) {
            Ok(d) => d,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let journal: SessionJournal = match serde_json::from_slice(&data) {
            Ok(j) => j,
            Err(e) => {
                tracing::warn!(
                    path = %self.path.display(),
                    error = %e,
                    "ignoring corrupt sessions journal"
                );
                return Ok(None);
            }
        };
        if journal.schema_version != JOURNAL_SCHEMA_VERSION {
            tracing::warn!(
                path = %self.path.display(),
                schema_version = journal.schema_version,
                expected = JOURNAL_SCHEMA_VERSION,
                "ignoring sessions journal with unsupported schema_version"
            );
            return Ok(None);
        }
        Ok(Some(journal))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aibterm_core::{auto_layout, AutoLayoutMode, HarnessKind};
    use chrono::Utc;

    #[test]
    fn roundtrip_preserves_ids_metadata_layout_and_scrubs_env() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.json");
        let store = JournalStore::new_in(path.clone());

        let id1 = SessionId::new();
        let id2 = SessionId::new();
        let journal = SessionJournal {
            schema_version: JOURNAL_SCHEMA_VERSION,
            saved_at: Utc::now().to_rfc3339(),
            sessions: vec![
                SessionRecord {
                    id: id1,
                    cwd: "/tmp/a".into(),
                    pwd: Some("/tmp/a/sub".into()),
                    argv: vec!["/bin/sh".into()],
                    env: vec![
                        ("TERM".into(), "xterm-256color".into()),
                        ("ANTHROPIC_API_KEY".into(), "secret".into()),
                    ],
                    cols: 100,
                    rows: 30,
                    agent_meta: AgentMeta {
                        harness: Some(HarnessKind::Claude),
                        label: Some("worker-1".into()),
                        notes: Some("resume me".into()),
                        ..Default::default()
                    },
                    created_at: Utc::now().to_rfc3339(),
                },
                SessionRecord {
                    id: id2,
                    cwd: "/tmp/b".into(),
                    pwd: None,
                    argv: vec!["/bin/sh".into(), "-l".into()],
                    env: vec![("SECRET_TOKEN".into(), "nope".into())],
                    cols: 80,
                    rows: 24,
                    agent_meta: AgentMeta::default(),
                    created_at: Utc::now().to_rfc3339(),
                },
            ],
            layout: auto_layout(AutoLayoutMode::Tile, &[id1, id2]),
        };

        store.save(&journal).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let loaded = store.load().unwrap().expect("journal should load");
        assert_eq!(loaded.schema_version, JOURNAL_SCHEMA_VERSION);
        assert_eq!(loaded.sessions.len(), 2);
        assert_eq!(loaded.sessions[0].id, id1);
        assert_eq!(loaded.sessions[0].pwd.as_deref(), Some("/tmp/a/sub"));
        assert_eq!(
            loaded.sessions[0].env,
            vec![("TERM".into(), "xterm-256color".into())]
        );
        assert_eq!(
            loaded.sessions[0].agent_meta.label.as_deref(),
            Some("worker-1")
        );
        assert_eq!(
            loaded.sessions[0].agent_meta.notes.as_deref(),
            Some("resume me")
        );
        assert_eq!(
            loaded.sessions[0].agent_meta.harness,
            Some(HarnessKind::Claude)
        );
        assert!(loaded.sessions[1].env.is_empty());
        assert_eq!(loaded.layout.session_ids(), vec![id1, id2]);
    }

    #[test]
    fn missing_corrupt_and_bad_schema_return_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.json");
        let store = JournalStore::new_in(path.clone());

        assert!(store.load().unwrap().is_none());

        fs::write(&path, b"{not json").unwrap();
        assert!(store.load().unwrap().is_none());

        let bad = SessionJournal {
            schema_version: 99,
            saved_at: Utc::now().to_rfc3339(),
            sessions: vec![],
            layout: LayoutSpec::default(),
        };
        fs::write(&path, serde_json::to_vec(&bad).unwrap()).unwrap();
        assert!(store.load().unwrap().is_none());
    }
}
