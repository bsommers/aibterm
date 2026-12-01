use aibterm_core::{mail_dir, AgentAddr, MailEnvelope, MailMessage};
use chrono::Utc;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::PathBuf;
use uuid::Uuid;

pub struct Mailbox {
    queues: HashMap<String, VecDeque<MailEnvelope>>,
    dir: PathBuf,
}

impl Mailbox {
    pub fn new() -> anyhow::Result<Self> {
        let dir = mail_dir();
        fs::create_dir_all(&dir)?;
        let mut pending: Vec<MailEnvelope> = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            match fs::read(&path)
                .map_err(anyhow::Error::from)
                .and_then(|d| serde_json::from_slice::<MailEnvelope>(&d).map_err(anyhow::Error::from))
            {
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

    pub fn send(&mut self, to: AgentAddr, msg: MailMessage) -> anyhow::Result<MailEnvelope> {
        let env = MailEnvelope {
            id: Uuid::new_v4().to_string(),
            to: to.clone(),
            from: msg.from.clone(),
            subject: msg.subject.clone(),
            body: msg.body.clone(),
            created_at: Utc::now().to_rfc3339(),
        };
        self.persist(&env)?;
        self.queues
            .entry(to.0.clone())
            .or_default()
            .push_back(env.clone());
        Ok(env)
    }

    pub fn recv(&mut self, agent: &AgentAddr) -> Option<MailEnvelope> {
        let q = self.queues.entry(agent.0.clone()).or_default();
        let msg = q.pop_front()?;
        let path = self.dir.join(format!("{}.json", msg.id));
        let _ = fs::remove_file(path);
        Some(msg)
    }

    fn persist(&self, env: &MailEnvelope) -> anyhow::Result<()> {
        let path = self.dir.join(format!("{}.json", env.id));
        let data = serde_json::to_vec_pretty(env)?;
        aibterm_core::atomic_write(&path, &data)?;
        Ok(())
    }
}
