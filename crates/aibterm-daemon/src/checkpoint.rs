use aibterm_core::{checkpoints_dir, AgentMeta, CheckpointId, CheckpointInfo, SessionId};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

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

pub struct CheckpointStore {
    dir: PathBuf,
}

impl CheckpointStore {
    pub fn new() -> anyhow::Result<Self> {
        let dir = checkpoints_dir();
        fs::create_dir_all(&dir)?;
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

    pub fn load(&self, id: CheckpointId) -> anyhow::Result<CheckpointRecord> {
        let path = self.dir.join(format!("{id}.json"));
        let data = fs::read(&path).map_err(|_| anyhow::anyhow!("checkpoint not found: {id}"))?;
        Ok(serde_json::from_slice(&data)?)
    }
}

fn scrub_env(env: Vec<(String, String)>) -> Vec<(String, String)> {
    const DENY: &[&str] = &[
        "AWS_SECRET_ACCESS_KEY",
        "AWS_SESSION_TOKEN",
        "GITHUB_TOKEN",
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "AIBTERM_TOKEN",
        "SSH_AUTH_SOCK",
    ];
    env.into_iter()
        .filter(|(k, _)| {
            let upper = k.to_ascii_uppercase();
            !DENY.iter().any(|d| upper.contains(d))
                && !upper.contains("SECRET")
                && !upper.contains("PASSWORD")
                && !upper.ends_with("_TOKEN")
                && !upper.ends_with("_KEY")
        })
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
