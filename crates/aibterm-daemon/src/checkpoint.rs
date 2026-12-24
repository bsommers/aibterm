use aibterm_core::{
    checkpoints_dir, ensure_private_dir, AgentMeta, AibError, CheckpointId, CheckpointInfo,
    SessionId,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

pub const SUPPORTED_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointRecord {
    #[serde(default = "schema_v1")]
    pub schema_version: u32,
    pub info: CheckpointInfo,
    pub cwd: String,
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cols: u16,
    pub rows: u16,
    pub screen_text: String,
    /// Base64 of libghostty-vt snapshot bytes.
    pub vt_snapshot_b64: String,
}

fn schema_v1() -> u32 {
    1
}

#[derive(Clone)]
pub struct CheckpointStore {
    dir: PathBuf,
}

impl CheckpointStore {
    pub fn new() -> anyhow::Result<Self> {
        Self::new_in(checkpoints_dir())
    }

    pub fn new_in(dir: PathBuf) -> anyhow::Result<Self> {
        ensure_private_dir(&dir)?;
        Ok(Self { dir })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create(
        &self,
        session_id: SessionId,
        label: String,
        agent_meta: AgentMeta,
        cwd: String,
        argv: Vec<String>,
        env: Vec<(String, String)>,
        cols: u16,
        rows: u16,
        screen_text: String,
        vt_snapshot: Vec<u8>,
    ) -> anyhow::Result<CheckpointInfo> {
        let id = CheckpointId::new();
        let info = CheckpointInfo {
            id,
            session_id,
            label,
            created_at: Utc::now().to_rfc3339(),
            agent_meta,
        };
        let scrubbed_env = scrub_env(env);
        let rec = CheckpointRecord {
            schema_version: 1,
            info: info.clone(),
            cwd,
            argv,
            env: scrubbed_env,
            cols,
            rows,
            screen_text,
            vt_snapshot_b64: base64_encode(&vt_snapshot),
        };
        let path = self.dir.join(format!("{id}.json"));
        aibterm_core::atomic_write(&path, &serde_json::to_vec_pretty(&rec)?)?;
        Ok(info)
    }

    pub fn list(&self, session_id: Option<SessionId>) -> anyhow::Result<Vec<CheckpointInfo>> {
        let mut out = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            if entry.path().extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let rec: CheckpointRecord = match fs::read(entry.path())
                .map_err(anyhow::Error::from)
                .and_then(|d| serde_json::from_slice(&d).map_err(anyhow::Error::from))
            {
                Ok(r) => r,
                Err(e) => {
                    tracing::warn!(
                        "skipping corrupt checkpoint {}: {e}",
                        entry.path().display()
                    );
                    continue;
                }
            };
            if rec.schema_version != SUPPORTED_SCHEMA_VERSION {
                tracing::warn!(
                    "skipping checkpoint {} with unsupported schema_version {}",
                    entry.path().display(),
                    rec.schema_version
                );
                continue;
            }
            if let Some(sid) = session_id {
                if rec.info.session_id != sid {
                    continue;
                }
            }
            out.push(rec.info);
        }
        out.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        Ok(out)
    }

    pub fn load(&self, id: CheckpointId) -> Result<CheckpointRecord, AibError> {
        let path = self.dir.join(format!("{id}.json"));
        let data = fs::read(&path).map_err(|e| match e.kind() {
            ErrorKind::NotFound => AibError::CheckpointNotFound(id.to_string()),
            _ => AibError::msg(format!("read checkpoint {id}: {e}")),
        })?;
        let rec: CheckpointRecord = serde_json::from_slice(&data)
            .map_err(|e| AibError::msg(format!("decode checkpoint {id}: {e}")))?;
        if rec.schema_version != SUPPORTED_SCHEMA_VERSION {
            return Err(AibError::msg(format!(
                "unsupported checkpoint schema_version {} (expected {SUPPORTED_SCHEMA_VERSION})",
                rec.schema_version
            )));
        }
        Ok(rec)
    }
}

pub(crate) fn scrub_env(env: Vec<(String, String)>) -> Vec<(String, String)> {
    const ALLOW: &[&str] = &[
        "TERM",
        "COLORTERM",
        "TERM_PROGRAM",
        "TERM_PROGRAM_VERSION",
        "LANG",
        "LANGUAGE",
        "TZ",
        "SHELL",
        "USER",
        "LOGNAME",
        "HOME",
        "PATH",
        "EDITOR",
        "VISUAL",
        "PAGER",
        "PWD",
        "OLDPWD",
        "TMPDIR",
        "COLUMNS",
        "LINES",
        "CLICOLOR",
        "CLICOLOR_FORCE",
        "NO_COLOR",
        "FORCE_COLOR",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_STATE_HOME",
        "XDG_RUNTIME_DIR",
        "DISPLAY",
        "WAYLAND_DISPLAY",
    ];
    env.into_iter()
        .filter(|(k, _)| k.starts_with("LC_") || ALLOW.contains(&k.as_str()))
        .collect()
}

fn base64_encode(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(data)
}

pub fn base64_decode(s: &str) -> anyhow::Result<Vec<u8>> {
    use base64::Engine;
    Ok(base64::engine::general_purpose::STANDARD.decode(s)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrub_env_allowlist_strips_secrets_and_unknown_vars() {
        let kept_and_stripped = scrub_env(vec![
            ("TERM".into(), "xterm-256color".into()),
            ("LANG".into(), "en_US.UTF-8".into()),
            ("LC_ALL".into(), "C.UTF-8".into()),
            ("PATH".into(), "/usr/bin".into()),
            ("ANTHROPIC_API_KEY".into(), "sk-ant-123".into()),
            ("DATABASE_URL".into(), "postgres://secret".into()),
            ("GH_PAT".into(), "ghp_123".into()),
            ("CUSTOM_SECRET".into(), "shh".into()),
            ("FOO".into(), "bar".into()),
        ]);
        let keys: Vec<_> = kept_and_stripped.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, vec!["TERM", "LANG", "LC_ALL", "PATH"]);
    }

    #[test]
    fn load_rejects_unsupported_schema_version() {
        let dir = tempfile::tempdir().unwrap();
        let store = CheckpointStore::new_in(dir.path().to_path_buf()).unwrap();
        let sid = SessionId::new();
        let info = store
            .create(
                sid,
                "v1".into(),
                AgentMeta::default(),
                "/tmp".into(),
                vec!["/bin/sh".into()],
                vec![],
                80,
                24,
                String::new(),
                vec![],
            )
            .unwrap();

        let make_bad = |ver: u32| -> CheckpointId {
            let id = CheckpointId::new();
            let rec = CheckpointRecord {
                schema_version: ver,
                info: CheckpointInfo {
                    id,
                    session_id: sid,
                    label: format!("v{ver}"),
                    created_at: Utc::now().to_rfc3339(),
                    agent_meta: AgentMeta::default(),
                },
                cwd: "/tmp".into(),
                argv: vec!["/bin/sh".into()],
                env: vec![],
                cols: 80,
                rows: 24,
                screen_text: String::new(),
                vt_snapshot_b64: String::new(),
            };
            fs::write(
                dir.path().join(format!("{id}.json")),
                serde_json::to_vec(&rec).unwrap(),
            )
            .unwrap();
            id
        };

        let v0 = make_bad(0);
        let v2 = make_bad(2);
        fs::write(dir.path().join("corrupt.json"), b"{not valid json").unwrap();

        assert!(store.load(info.id).is_ok());
        assert!(store
            .load(v0)
            .unwrap_err()
            .to_string()
            .contains("schema_version"));
        assert!(store
            .load(v2)
            .unwrap_err()
            .to_string()
            .contains("schema_version"));

        let listed = store.list(None).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, info.id);
    }

    #[test]
    fn create_load_roundtrip_preserves_metadata_snapshot_and_filters_by_session() {
        let dir = tempfile::tempdir().unwrap();
        let store = CheckpointStore::new_in(dir.path().to_path_buf()).unwrap();
        let sid1 = SessionId::new();
        let sid2 = SessionId::new();
        let meta1 = AgentMeta {
            harness: Some(aibterm_core::HarnessKind::Claude),
            label: Some("worker-alpha".into()),
            notes: Some("before refactor".into()),
        };
        let raw_snap = vec![0x1b, 0x5b, 0x33, 0x32, 0x6d, 0x6f, 0x6b, 0x00, 0xff];

        let info1 = store
            .create(
                sid1,
                "snap-one".into(),
                meta1.clone(),
                "/work/repo".into(),
                vec!["/bin/sh".into(), "-c".into(), "echo hi".into()],
                vec![("TERM".into(), "xterm-256color".into())],
                120,
                40,
                "hello screen".into(),
                raw_snap.clone(),
            )
            .unwrap();

        let info2 = store
            .create(
                sid2,
                "snap-two".into(),
                AgentMeta::default(),
                "/tmp".into(),
                vec!["/bin/sh".into()],
                vec![],
                80,
                24,
                String::new(),
                vec![],
            )
            .unwrap();

        let rec = store.load(info1.id).unwrap();
        assert_eq!(rec.cwd, "/work/repo");
        assert_eq!(rec.argv, vec!["/bin/sh", "-c", "echo hi"]);
        assert_eq!(rec.cols, 120);
        assert_eq!(rec.rows, 40);
        assert_eq!(rec.screen_text, "hello screen");
        assert_eq!(rec.info.agent_meta.harness, meta1.harness);
        assert_eq!(rec.info.agent_meta.label, meta1.label);
        assert_eq!(rec.info.agent_meta.notes, meta1.notes);
        assert_eq!(base64_decode(&rec.vt_snapshot_b64).unwrap(), raw_snap);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.path().join(format!("{}.json", info1.id)))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        let only_s1 = store.list(Some(sid1)).unwrap();
        assert_eq!(only_s1.len(), 1);
        assert_eq!(only_s1[0].id, info1.id);

        let all = store.list(None).unwrap();
        assert_eq!(all.len(), 2);
        assert!(all.iter().any(|c| c.id == info1.id));
        assert!(all.iter().any(|c| c.id == info2.id));

        assert!(matches!(
            store.load(CheckpointId::new()),
            Err(AibError::CheckpointNotFound(_))
        ));
    }
}
