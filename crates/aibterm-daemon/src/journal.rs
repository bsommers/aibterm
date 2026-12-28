//! Crash-safe session & layout journal (`sessions.json`).

use aibterm_core::{
    atomic_write, ensure_private_dir, sessions_journal_path, AgentMeta, AgentRestartPolicy,
    LayoutSpec, SessionId,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shim_sock: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shim_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shim_nonce: Option<String>,
    /// Present when the session's program had ended by itself when the
    /// journal was written. Such a session is started again only when its
    /// restart policy asks for that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<EndedRecord>,
}

/// How a journalled session's program ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndedRecord {
    /// The exit code, when there was one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<i32>,
    /// Whether the exit code was 0; absent while the status was not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub success: Option<bool>,
}

impl SessionRecord {
    /// Whether a daemon start runs this session's program again.
    pub fn runs_again(&self) -> bool {
        let Some(ended) = self.ended else {
            return true;
        };
        match self.agent_meta.restart_policy {
            AgentRestartPolicy::Never => false,
            AgentRestartPolicy::OnFailure => ended.success == Some(false),
            AgentRestartPolicy::Always => true,
        }
    }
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

pub enum JournalLoad {
    Missing,
    Restored(SessionJournal),
    Quarantined(String, Option<SessionJournal>),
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

    pub fn load(&self) -> anyhow::Result<JournalLoad> {
        let data = match fs::read(&self.path) {
            Ok(d) => d,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(JournalLoad::Missing),
            Err(e) => return Err(e.into()),
        };
        let reason = match serde_json::from_slice::<SessionJournal>(&data) {
            Ok(j) if j.schema_version == JOURNAL_SCHEMA_VERSION => {
                return Ok(JournalLoad::Restored(j));
            }
            Ok(j) => format!("unsupported journal schema version {}", j.schema_version),
            Err(e) => format!(
                "invalid sessions journal at line {}, column {}",
                e.line(),
                e.column()
            ),
        };
        // Older layouts could contain ratios that are no longer valid. Salvage
        // session records only if the rest of the current-schema file decodes.
        let recovered = serde_json::from_slice::<serde_json::Value>(&data)
            .ok()
            .and_then(|mut value| {
                value.as_object_mut()?.remove("layout")?;
                serde_json::from_value::<SessionJournal>(value).ok()
            })
            .filter(|j| j.schema_version == JOURNAL_SCHEMA_VERSION);
        // Preserve the original bytes, including fields this version cannot decode.
        let backup = self
            .path
            .with_extension(format!("json.rejected-{}", uuid::Uuid::new_v4()));
        fs::rename(&self.path, &backup)?;
        Ok(JournalLoad::Quarantined(
            format!("{reason}, preserved at {}", backup.display()),
            recovered,
        ))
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
                    shim_sock: Some("/tmp/s1.sock".into()),
                    shim_pid: Some(4242),
                    shim_nonce: Some("0123456789abcdef0123456789abcdef".into()),
                    ended: None,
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
                    shim_sock: None,
                    shim_pid: None,
                    shim_nonce: None,
                    ended: None,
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

        let JournalLoad::Restored(loaded) = store.load().unwrap() else {
            panic!("journal should load");
        };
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
        assert_eq!(
            loaded.sessions[0].shim_sock.as_deref(),
            Some("/tmp/s1.sock")
        );
        assert_eq!(loaded.sessions[0].shim_pid, Some(4242));
        assert_eq!(
            loaded.sessions[0].shim_nonce.as_deref(),
            Some("0123456789abcdef0123456789abcdef")
        );
        assert!(loaded.sessions[1].shim_sock.is_none());
        assert_eq!(loaded.layout.session_ids(), vec![id1, id2]);
    }

    #[test]
    fn legacy_record_without_shim_fields_deserializes() {
        let id = SessionId::new();
        let raw = format!(
            r#"{{"id":"{id}","cwd":"/tmp","argv":["/bin/sh"],"cols":80,"rows":24,"created_at":"2026-01-01T00:00:00Z"}}"#
        );
        let rec: SessionRecord = serde_json::from_str(&raw).unwrap();
        assert_eq!(rec.id, id);
        assert!(rec.shim_sock.is_none());
        assert!(rec.shim_pid.is_none());
        assert!(rec.shim_nonce.is_none());
    }

    #[test]
    fn unusable_journal_is_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.json");
        let store = JournalStore::new_in(path.clone());
        assert!(matches!(store.load().unwrap(), JournalLoad::Missing));

        let inputs = ["{not json", r#"{"schema_version":99,"saved_at":"x"}"#];
        for input in inputs {
            fs::write(&path, input).unwrap();
            assert!(matches!(
                store.load().unwrap(),
                JournalLoad::Quarantined(_, None)
            ));
            assert!(!path.exists());
        }
        let backups: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
            .collect();
        assert_eq!(backups.len(), inputs.len());
        for input in inputs {
            assert!(backups.iter().any(|bytes| bytes == input));
        }
    }
}
