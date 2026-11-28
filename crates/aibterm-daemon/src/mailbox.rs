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
        Ok(Self {
            queues: HashMap::new(),
            dir,
        })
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
        fs::write(path, data)?;
        Ok(())
    }
}
