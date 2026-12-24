use aibterm_core::{ensure_private_dir, mail_dir, AgentAddr, MailEnvelope, MailMessage};
use chrono::Utc;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub struct Mailbox {
    queues: HashMap<String, VecDeque<MailEnvelope>>,
    dir: PathBuf,
}

impl Mailbox {
    pub fn new() -> anyhow::Result<Self> {
        Self::new_in(mail_dir())
    }

    pub fn new_in(dir: PathBuf) -> anyhow::Result<Self> {
        ensure_private_dir(&dir)?;
        let mut pending: Vec<MailEnvelope> = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            match fs::read(&path).map_err(anyhow::Error::from).and_then(|d| {
                serde_json::from_slice::<MailEnvelope>(&d).map_err(anyhow::Error::from)
            }) {
                Ok(env) => pending.push(env),
                Err(e) => tracing::warn!("skipping corrupt mail {}: {e}", path.display()),
            }
        }
        pending.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        let mut queues: HashMap<String, VecDeque<MailEnvelope>> = HashMap::new();
        for env in pending {
            queues.entry(env.to.0.clone()).or_default().push_back(env);
        }
        Ok(Self { queues, dir })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn make_envelope(to: AgentAddr, msg: MailMessage) -> MailEnvelope {
        MailEnvelope {
            id: Uuid::new_v4().to_string(),
            to,
            from: msg.from,
            subject: msg.subject,
            body: msg.body,
            created_at: Utc::now().to_rfc3339(),
        }
    }

    pub fn persist_envelope(dir: &Path, env: &MailEnvelope) -> anyhow::Result<()> {
        let path = dir.join(format!("{}.json", env.id));
        let data = serde_json::to_vec_pretty(env)?;
        aibterm_core::atomic_write(&path, &data)?;
        Ok(())
    }

    pub fn enqueue(&mut self, env: MailEnvelope) {
        self.queues
            .entry(env.to.0.clone())
            .or_default()
            .push_back(env);
    }

    #[allow(dead_code)]
    pub fn send(&mut self, to: AgentAddr, msg: MailMessage) -> anyhow::Result<MailEnvelope> {
        let env = Self::make_envelope(to, msg);
        Self::persist_envelope(&self.dir, &env)?;
        self.enqueue(env.clone());
        Ok(env)
    }

    pub fn take_next(&mut self, agent: &AgentAddr) -> Option<(MailEnvelope, PathBuf)> {
        let q = self.queues.entry(agent.0.clone()).or_default();
        let msg = q.pop_front()?;
        let path = self.dir.join(format!("{}.json", msg.id));
        Some((msg, path))
    }

    #[allow(dead_code)]
    pub fn recv(&mut self, agent: &AgentAddr) -> Option<MailEnvelope> {
        let (msg, path) = self.take_next(agent)?;
        let _ = fs::remove_file(path);
        Some(msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn send_reload_recv_and_skip_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let agent = AgentAddr::named("worker-1");
        let mut mb = Mailbox::new_in(dir.path().to_path_buf()).unwrap();
        let env = mb
            .send(
                agent.clone(),
                MailMessage {
                    from: Some(AgentAddr::named("coord")),
                    subject: "task".into(),
                    body: "do it".into(),
                },
            )
            .unwrap();
        fs::write(dir.path().join("bad.json"), b"{corrupt").unwrap();

        let mut reloaded = Mailbox::new_in(dir.path().to_path_buf()).unwrap();
        let got = reloaded.recv(&agent).expect("reloaded mail");
        assert_eq!(got.id, env.id);
        assert_eq!(got.subject, "task");
        assert!(reloaded.recv(&agent).is_none());
        assert!(!dir.path().join(format!("{}.json", env.id)).exists());
    }

    #[test]
    fn fifo_ordering_agent_isolation_and_take_next_preserves_file() {
        let dir = tempfile::tempdir().unwrap();
        let agent_a = AgentAddr::named("agent-a");
        let agent_b = AgentAddr::named("agent-b");
        let mut mb = Mailbox::new_in(dir.path().to_path_buf()).unwrap();

        mb.send(
            agent_a.clone(),
            MailMessage {
                from: None,
                subject: "first".into(),
                body: "1".into(),
            },
        )
        .unwrap();
        mb.send(
            agent_a.clone(),
            MailMessage {
                from: None,
                subject: "second".into(),
                body: "2".into(),
            },
        )
        .unwrap();
        mb.send(
            agent_b.clone(),
            MailMessage {
                from: None,
                subject: "other".into(),
                body: "b".into(),
            },
        )
        .unwrap();

        let first = mb.recv(&agent_a).expect("first message");
        assert_eq!(first.subject, "first");

        let (second, second_path) = mb.take_next(&agent_a).expect("second message");
        assert_eq!(second.subject, "second");
        assert!(
            second_path.exists(),
            "take_next must leave file on disk until caller removes it"
        );

        let other = mb.recv(&agent_b).expect("agent-b message");
        assert_eq!(other.subject, "other");
        assert!(mb.recv(&agent_a).is_none());
        assert!(mb.recv(&agent_b).is_none());
    }
}
