//! Durable Mailbox v2: leases, ack/nack, TTL expiry, and dead-letter queue.

use aibterm_core::{
    ensure_private_dir, is_valid_name, mail_dir, AgentAddr, AibError, MailEnvelope, MailMessage,
    MailReplayResult, MailboxHealth,
};
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Utc};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub const DEFAULT_MAX_DELIVERIES: u32 = 3;

#[derive(Debug, Clone)]
pub enum MailDiskOp {
    Persist(MailEnvelope),
    Delete(PathBuf),
    MoveToDeadLetter {
        env: MailEnvelope,
        old_path: PathBuf,
    },
}

#[derive(Debug, Clone)]
pub struct StagedDelivery {
    pub original: MailEnvelope,
    pub delivered: MailEnvelope,
    pub op: MailDiskOp,
}

#[derive(Debug, Clone)]
pub struct StagedTake {
    pub reclaim_ops: Vec<MailDiskOp>,
    pub delivery: Option<StagedDelivery>,
}

#[derive(Debug, Clone)]
pub struct PreparedReplay {
    pub source_id: String,
    pub replayed: MailEnvelope,
    pub archived: MailEnvelope,
    pub result: MailReplayResult,
}

pub struct Mailbox {
    queues: HashMap<String, VecDeque<MailEnvelope>>,
    leased: HashMap<String, MailEnvelope>,
    dead_letters: Vec<MailEnvelope>,
    replayed_dead_letters: HashMap<String, MailEnvelope>,
    dir: PathBuf,
    dead_letter_dir: PathBuf,
    replayed_dir: PathBuf,
    persistence_failures: u64,
    /// Files of delivered messages whose delete failed, by recipient. They
    /// are retried before that recipient's next receive.
    owed_deletes: Vec<(String, PathBuf)>,
}

impl Mailbox {
    pub fn new() -> anyhow::Result<Self> {
        Self::new_in(mail_dir())
    }

    pub fn new_in(dir: PathBuf) -> anyhow::Result<Self> {
        ensure_private_dir(&dir)?;
        let dead_letter_dir = dir.join("dead-letter");
        ensure_private_dir(&dead_letter_dir)?;
        let replayed_dir = dead_letter_dir.join("replayed");
        ensure_private_dir(&replayed_dir)?;

        let mut pending: Vec<MailEnvelope> = Vec::new();
        let mut leased: HashMap<String, MailEnvelope> = HashMap::new();
        for entry in fs::read_dir(&dir)? {
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            match fs::read(&path).map_err(anyhow::Error::from).and_then(|d| {
                serde_json::from_slice::<MailEnvelope>(&d).map_err(anyhow::Error::from)
            }) {
                Ok(env) => {
                    if env.lease_token.is_some() {
                        leased.insert(env.id.clone(), env);
                    } else {
                        pending.push(env);
                    }
                }
                Err(e) => tracing::warn!("skipping corrupt mail {}: {e}", path.display()),
            }
        }
        pending.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        let mut queues: HashMap<String, VecDeque<MailEnvelope>> = HashMap::new();
        for env in pending {
            queues.entry(env.to.0.clone()).or_default().push_back(env);
        }

        let mut replayed_dead_letters: HashMap<String, MailEnvelope> = HashMap::new();
        for entry in fs::read_dir(&replayed_dir)? {
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            match fs::read(&path).map_err(anyhow::Error::from).and_then(|d| {
                serde_json::from_slice::<MailEnvelope>(&d).map_err(anyhow::Error::from)
            }) {
                Ok(env) => {
                    replayed_dead_letters.insert(env.id.clone(), env);
                }
                Err(e) => tracing::warn!(
                    "skipping corrupt replayed dead-letter {}: {e}",
                    path.display()
                ),
            }
        }

        let mut dead_letters: Vec<MailEnvelope> = Vec::new();
        for entry in fs::read_dir(&dead_letter_dir)? {
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            match fs::read(&path).map_err(anyhow::Error::from).and_then(|d| {
                serde_json::from_slice::<MailEnvelope>(&d).map_err(anyhow::Error::from)
            }) {
                Ok(env) => {
                    if replayed_dead_letters.contains_key(&env.id) {
                        tracing::debug!(
                            mail_id = %env.id,
                            "skipping active dead-letter already archived as replayed"
                        );
                        continue;
                    }
                    dead_letters.push(env);
                }
                Err(e) => tracing::warn!("skipping corrupt dead-letter {}: {e}", path.display()),
            }
        }
        dead_letters.sort_by(|a, b| a.created_at.cmp(&b.created_at));

        let mut mb = Self {
            queues,
            leased,
            dead_letters,
            replayed_dead_letters,
            dir,
            dead_letter_dir,
            replayed_dir,
            persistence_failures: 0,
            owed_deletes: Vec::new(),
        };
        let ops = mb.reclaim_expired();
        if !ops.is_empty() {
            if let Err(e) = Self::apply_disk_ops_in(&mb.dir, &mb.dead_letter_dir, ops) {
                tracing::warn!(error = %e, "mailbox startup reclaim persistence failed");
                mb.record_persistence_failure();
            }
        }
        Ok(mb)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn dead_letter_dir(&self) -> &Path {
        &self.dead_letter_dir
    }

    pub fn replayed_dir(&self) -> &Path {
        &self.replayed_dir
    }

    pub fn record_persistence_failure(&mut self) {
        self.persistence_failures = self.persistence_failures.saturating_add(1);
    }

    pub fn owe_delete(&mut self, agent: &AgentAddr, path: PathBuf) {
        self.owed_deletes.push((agent.0.clone(), path));
    }

    pub fn owed_deletes(&self, agent: &AgentAddr) -> Vec<MailDiskOp> {
        self.owed_deletes
            .iter()
            .filter(|(to, _)| *to == agent.0)
            .map(|(_, path)| MailDiskOp::Delete(path.clone()))
            .collect()
    }

    /// Call only after every op from `owed_deletes(agent)` succeeded.
    pub fn clear_owed_deletes(&mut self, agent: &AgentAddr) {
        self.owed_deletes.retain(|(to, _)| *to != agent.0);
    }

    /// Compute read-only mailbox health metrics without exposing message bodies,
    /// subjects, or lease tokens.
    pub fn health(&self) -> MailboxHealth {
        let now = Utc::now();
        let mut pending = 0usize;
        let mut oldest_dt: Option<DateTime<Utc>> = None;
        for q in self.queues.values() {
            pending += q.len();
            for env in q {
                if let Ok(dt) = DateTime::parse_from_rfc3339(&env.created_at) {
                    let utc = dt.with_timezone(&Utc);
                    oldest_dt = Some(match oldest_dt {
                        Some(cur) if cur <= utc => cur,
                        _ => utc,
                    });
                }
            }
        }
        let oldest_pending_age_secs =
            oldest_dt.map(|dt| now.signed_duration_since(dt).num_seconds().max(0) as u64);
        MailboxHealth {
            pending,
            leased: self.leased.len(),
            dead_letters: self.dead_letters.len(),
            oldest_pending_age_secs,
            persistence_failures: self.persistence_failures,
        }
    }

    // Persist only timestamps that the RFC 3339 reader can recover on restart.
    fn expiry(
        now: DateTime<Utc>,
        value: u64,
        unit: fn(i64) -> Option<ChronoDuration>,
        field: &str,
    ) -> Result<String, AibError> {
        i64::try_from(value)
            .ok()
            .and_then(unit)
            .and_then(|duration| now.checked_add_signed(duration))
            .filter(|dt| dt.year() <= 9999)
            .map(|dt| dt.to_rfc3339())
            .ok_or_else(|| AibError::msg(format!("{field} exceeds supported timestamp range")))
    }

    pub fn make_envelope(to: AgentAddr, msg: MailMessage) -> Result<MailEnvelope, AibError> {
        let now = Utc::now();
        let expires_at = msg
            .ttl_secs
            .map(|secs| Self::expiry(now, secs, ChronoDuration::try_seconds, "ttl_secs"))
            .transpose()?;
        Ok(MailEnvelope {
            id: Uuid::new_v4().to_string(),
            to,
            from: msg.from,
            subject: msg.subject,
            body: msg.body,
            created_at: now.to_rfc3339(),
            lease_token: None,
            lease_expires_at: None,
            delivery_count: 0,
            max_deliveries: msg.max_deliveries.or(Some(DEFAULT_MAX_DELIVERIES)),
            expires_at,
            dead_letter_reason: None,
            replayed_from: None,
            replayed_to: None,
        })
    }

    pub fn persist_envelope(dir: &Path, env: &MailEnvelope) -> anyhow::Result<()> {
        let path = dir.join(format!("{}.json", env.id));
        let data = serde_json::to_vec_pretty(env)?;
        aibterm_core::atomic_write(&path, &data)?;
        Ok(())
    }

    pub fn apply_disk_ops_in(
        dir: &Path,
        dead_letter_dir: &Path,
        ops: Vec<MailDiskOp>,
    ) -> Result<(), AibError> {
        let mut errors = Vec::new();
        for op in ops {
            match op {
                MailDiskOp::Persist(env) => {
                    if let Err(e) = Self::persist_envelope(dir, &env) {
                        tracing::warn!(mail_id = %env.id, error = %e, "failed to persist mail");
                        errors.push(format!("persist {}: {e}", env.id));
                    }
                }
                MailDiskOp::Delete(path) => {
                    if let Err(e) = fs::remove_file(&path) {
                        if e.kind() != std::io::ErrorKind::NotFound {
                            tracing::warn!(
                                path = %path.display(),
                                error = %e,
                                "failed to delete mail"
                            );
                            errors.push(format!("delete {}: {e}", path.display()));
                        }
                    }
                }
                MailDiskOp::MoveToDeadLetter { env, old_path } => {
                    if let Err(e) = Self::persist_envelope(dead_letter_dir, &env) {
                        tracing::warn!(
                            mail_id = %env.id,
                            error = %e,
                            "failed to persist dead-letter mail, retaining original"
                        );
                        errors.push(format!("dead-letter persist {}: {e}", env.id));
                        continue;
                    }
                    if let Err(e) = fs::remove_file(&old_path) {
                        if e.kind() != std::io::ErrorKind::NotFound {
                            tracing::warn!(
                                mail_id = %env.id,
                                path = %old_path.display(),
                                error = %e,
                                "failed to remove original mail after dead-letter persist"
                            );
                            errors.push(format!("dead-letter remove {}: {e}", old_path.display()));
                        }
                    }
                }
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(AibError::msg(format!(
                "mailbox persistence failed: {}",
                errors.join("; ")
            )))
        }
    }

    pub fn enqueue(&mut self, env: MailEnvelope) {
        self.queues
            .entry(env.to.0.clone())
            .or_default()
            .push_back(env);
    }

    #[allow(dead_code)]
    pub fn send(&mut self, to: AgentAddr, msg: MailMessage) -> anyhow::Result<MailEnvelope> {
        let env = Self::make_envelope(to, msg)?;
        Self::persist_envelope(&self.dir, &env)?;
        self.enqueue(env.clone());
        Ok(env)
    }

    fn is_expired(env: &MailEnvelope, now: DateTime<Utc>) -> bool {
        env.expires_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc) <= now)
            .unwrap_or(false)
    }

    fn lease_expired(env: &MailEnvelope, now: DateTime<Utc>) -> bool {
        env.lease_expires_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc) <= now)
            .unwrap_or(true)
    }

    /// Reclaim expired leases back to the front of their agent queues, and move
    /// TTL-expired or over-delivery-limit messages into `dead_letters`.
    pub fn reclaim_expired(&mut self) -> Vec<MailDiskOp> {
        let now = Utc::now();
        let mut ops = Vec::new();

        // 1. Check queued messages for TTL expiry.
        for queue in self.queues.values_mut() {
            let mut keep = VecDeque::with_capacity(queue.len());
            while let Some(mut env) = queue.pop_front() {
                if Self::is_expired(&env, now) {
                    let old_path = self.dir.join(format!("{}.json", env.id));
                    env.dead_letter_reason = Some("ttl_expired".into());
                    env.lease_token = None;
                    env.lease_expires_at = None;
                    self.dead_letters.push(env.clone());
                    ops.push(MailDiskOp::MoveToDeadLetter { env, old_path });
                } else {
                    keep.push_back(env);
                }
            }
            *queue = keep;
        }

        // 2. Check leased messages for TTL or lease expiry.
        let expired_ids: Vec<String> = self
            .leased
            .iter()
            .filter(|(_, env)| Self::is_expired(env, now) || Self::lease_expired(env, now))
            .map(|(id, _)| id.clone())
            .collect();

        for id in expired_ids {
            let Some(mut env) = self.leased.remove(&id) else {
                continue;
            };
            let old_path = self.dir.join(format!("{}.json", env.id));
            if Self::is_expired(&env, now) {
                env.dead_letter_reason = Some("ttl_expired".into());
                env.lease_token = None;
                env.lease_expires_at = None;
                self.dead_letters.push(env.clone());
                ops.push(MailDiskOp::MoveToDeadLetter { env, old_path });
            } else {
                let max_d = env.max_deliveries.unwrap_or(DEFAULT_MAX_DELIVERIES);
                if env.delivery_count >= max_d {
                    env.dead_letter_reason = Some("max_deliveries_exceeded".into());
                    env.lease_token = None;
                    env.lease_expires_at = None;
                    self.dead_letters.push(env.clone());
                    ops.push(MailDiskOp::MoveToDeadLetter { env, old_path });
                } else {
                    env.lease_token = None;
                    env.lease_expires_at = None;
                    self.queues
                        .entry(env.to.0.clone())
                        .or_default()
                        .push_front(env.clone());
                    ops.push(MailDiskOp::Persist(env));
                }
            }
        }

        ops
    }

    /// Earliest lease expiration timestamp for messages addressed to `agent`.
    pub fn next_lease_expiry(&self, agent: &AgentAddr) -> Option<DateTime<Utc>> {
        self.leased
            .values()
            .filter(|env| env.to == *agent)
            .filter_map(|env| {
                env.lease_expires_at
                    .as_deref()
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .map(|dt| dt.with_timezone(&Utc))
            })
            .min()
    }

    /// Stage the next message for `agent`, returning reclaim disk ops separately
    /// from `(original_env, delivered_env, delivery_op)` so callers can roll back
    /// the in-memory dequeue/lease if disk persistence fails.
    pub fn take_next_or_lease_staged(
        &mut self,
        agent: &AgentAddr,
        lease_ms: Option<u64>,
    ) -> Result<StagedTake, AibError> {
        // Reject invalid leases before reclaiming or dequeuing any mail.
        let expiry = lease_ms
            .map(|ms| Self::expiry(Utc::now(), ms, ChronoDuration::try_milliseconds, "lease_ms"))
            .transpose()?;
        let reclaim_ops = self.reclaim_expired();
        let Some(original) = self.queues.entry(agent.0.clone()).or_default().pop_front() else {
            return Ok(StagedTake {
                reclaim_ops,
                delivery: None,
            });
        };
        let mut msg = original.clone();
        match expiry {
            None => {
                let path = self.dir.join(format!("{}.json", msg.id));
                Ok(StagedTake {
                    reclaim_ops,
                    delivery: Some(StagedDelivery {
                        original,
                        delivered: msg,
                        op: MailDiskOp::Delete(path),
                    }),
                })
            }
            Some(expires_at) => {
                msg.delivery_count = msg.delivery_count.saturating_add(1);
                msg.lease_token = Some(Uuid::new_v4().to_string());
                msg.lease_expires_at = Some(expires_at);
                self.leased.insert(msg.id.clone(), msg.clone());
                let op = MailDiskOp::Persist(msg.clone());
                Ok(StagedTake {
                    reclaim_ops,
                    delivery: Some(StagedDelivery {
                        original,
                        delivered: msg,
                        op,
                    }),
                })
            }
        }
    }

    /// Restore a message staged by `take_next_or_lease_staged` back to the front
    /// of its agent queue when persisting the lease or delete fails.
    pub fn rollback_take(&mut self, original_env: MailEnvelope) {
        self.leased.remove(&original_env.id);
        self.queues
            .entry(original_env.to.0.clone())
            .or_default()
            .push_front(original_env);
    }

    /// Take the next message for `agent`. When `lease_ms` is `None`, the message
    /// is removed on delivery (v1 compatibility). When `Some(ms)`, the message is
    /// leased until `now + ms` and must be acknowledged via `ack`/`nack`.
    #[allow(dead_code)]
    pub fn take_next_or_lease(
        &mut self,
        agent: &AgentAddr,
        lease_ms: Option<u64>,
    ) -> Result<(Option<MailEnvelope>, Vec<MailDiskOp>), AibError> {
        let mut staged = self.take_next_or_lease_staged(agent, lease_ms)?;
        let Some(delivery) = staged.delivery else {
            return Ok((None, staged.reclaim_ops));
        };
        staged.reclaim_ops.push(delivery.op);
        Ok((Some(delivery.delivered), staged.reclaim_ops))
    }

    /// Validate an `ack` and return its disk op without mutating in-memory state.
    pub fn prepare_ack(&self, id: &str, lease_token: Option<&str>) -> Result<MailDiskOp, AibError> {
        let Some(env) = self.leased.get(id) else {
            return Err(AibError::msg(format!("no leased message with id `{id}`")));
        };
        if let Some(tok) = lease_token {
            if env.lease_token.as_deref() != Some(tok) {
                return Err(AibError::msg("lease token mismatch"));
            }
        }
        Ok(MailDiskOp::Delete(self.dir.join(format!("{id}.json"))))
    }

    /// Finalize a validated `ack` after its disk delete succeeds.
    pub fn commit_ack(&mut self, id: &str) {
        self.leased.remove(id);
    }

    #[allow(dead_code)]
    pub fn ack(&mut self, id: &str, lease_token: Option<&str>) -> Result<MailDiskOp, AibError> {
        let op = self.prepare_ack(id, lease_token)?;
        self.commit_ack(id);
        Ok(op)
    }

    /// Validate a `nack` and compute `(will_requeue, disk_op)` without mutating
    /// in-memory state so a storage failure leaves the lease intact.
    pub fn prepare_nack(
        &self,
        id: &str,
        lease_token: Option<&str>,
        requeue: bool,
    ) -> Result<(bool, MailDiskOp), AibError> {
        let Some(env_ref) = self.leased.get(id) else {
            return Err(AibError::msg(format!("no leased message with id `{id}`")));
        };
        if let Some(tok) = lease_token {
            if env_ref.lease_token.as_deref() != Some(tok) {
                return Err(AibError::msg("lease token mismatch"));
            }
        }
        let mut env = env_ref.clone();
        let old_path = self.dir.join(format!("{}.json", env.id));
        let max_d = env.max_deliveries.unwrap_or(DEFAULT_MAX_DELIVERIES);
        if requeue && env.delivery_count < max_d {
            env.lease_token = None;
            env.lease_expires_at = None;
            Ok((true, MailDiskOp::Persist(env)))
        } else {
            env.dead_letter_reason = Some(if !requeue {
                "nacked".into()
            } else {
                "max_deliveries_exceeded".into()
            });
            env.lease_token = None;
            env.lease_expires_at = None;
            Ok((false, MailDiskOp::MoveToDeadLetter { env, old_path }))
        }
    }

    /// Finalize a validated `nack` after its disk op succeeds. Returns `true`
    /// when the message was requeued.
    pub fn commit_nack(&mut self, id: &str, requeue: bool) -> bool {
        let Some(mut env) = self.leased.remove(id) else {
            return false;
        };
        let max_d = env.max_deliveries.unwrap_or(DEFAULT_MAX_DELIVERIES);
        if requeue && env.delivery_count < max_d {
            env.lease_token = None;
            env.lease_expires_at = None;
            self.queues
                .entry(env.to.0.clone())
                .or_default()
                .push_front(env);
            true
        } else {
            env.dead_letter_reason = Some(if !requeue {
                "nacked".into()
            } else {
                "max_deliveries_exceeded".into()
            });
            env.lease_token = None;
            env.lease_expires_at = None;
            self.dead_letters.push(env);
            false
        }
    }

    /// Reject a leased message. Returns `(requeued, disk_op)`.
    #[allow(dead_code)]
    pub fn nack(
        &mut self,
        id: &str,
        lease_token: Option<&str>,
        requeue: bool,
    ) -> Result<(bool, MailDiskOp), AibError> {
        let (_will_requeue, op) = self.prepare_nack(id, lease_token, requeue)?;
        let requeued = self.commit_nack(id, requeue);
        Ok((requeued, op))
    }

    pub fn dead_letters(
        &mut self,
        agent: Option<&AgentAddr>,
    ) -> (Vec<MailEnvelope>, Vec<MailDiskOp>) {
        let ops = self.reclaim_expired();
        let list = self
            .dead_letters
            .iter()
            .filter(|env| match agent {
                Some(a) => env.to == *a,
                None => true,
            })
            .cloned()
            .collect();
        (list, ops)
    }

    /// Preview a dead-letter replay without mutating memory or disk.
    pub fn preview_dead_letter_replay(&self, id: &str) -> Result<MailReplayResult, AibError> {
        if !is_valid_name(id) {
            return Err(AibError::msg(format!("invalid dead-letter id `{id}`")));
        }
        if let Some(env) = self.replayed_dead_letters.get(id) {
            return Ok(MailReplayResult {
                source_id: env.id.clone(),
                dry_run: true,
                replayed_id: None,
                to: env.to.clone(),
                subject: env.subject.clone(),
                already_replayed: true,
            });
        }
        let Some(env) = self.dead_letters.iter().find(|e| e.id == id) else {
            return Err(AibError::msg(format!(
                "no dead-letter message with id `{id}`"
            )));
        };
        let archived_on_disk = self.replayed_dir.join(format!("{id}.json")).exists();
        Ok(MailReplayResult {
            source_id: env.id.clone(),
            dry_run: true,
            replayed_id: None,
            to: env.to.clone(),
            subject: env.subject.clone(),
            already_replayed: env.replayed_to.is_some() || archived_on_disk,
        })
    }

    /// Prepare a live dead-letter replay without mutating memory or disk.
    /// Callers must persist `prepared.replayed` to `dir()` FIRST before writing
    /// `prepared.archived` to `replayed_dir()` and removing the active dead-letter.
    pub fn prepare_dead_letter_replay(&self, id: &str) -> Result<PreparedReplay, AibError> {
        if !is_valid_name(id) {
            return Err(AibError::msg(format!("invalid dead-letter id `{id}`")));
        }
        if let Some(env) = self.replayed_dead_letters.get(id) {
            let target = env.replayed_to.as_deref().unwrap_or("unknown");
            return Err(AibError::msg(format!(
                "dead letter {id} was already replayed as {target}"
            )));
        }
        let Some(env) = self.dead_letters.iter().find(|e| e.id == id) else {
            return Err(AibError::msg(format!(
                "no dead-letter message with id `{id}`"
            )));
        };
        if let Some(ref target) = env.replayed_to {
            return Err(AibError::msg(format!(
                "dead letter {id} was already replayed as {target}"
            )));
        }
        if self.replayed_dir.join(format!("{id}.json")).exists() {
            return Err(AibError::msg(format!(
                "dead letter {id} was already replayed"
            )));
        }

        let new_id = Uuid::new_v4().to_string();
        let replayed = MailEnvelope {
            id: new_id.clone(),
            to: env.to.clone(),
            from: env.from.clone(),
            subject: env.subject.clone(),
            body: env.body.clone(),
            created_at: Utc::now().to_rfc3339(),
            lease_token: None,
            lease_expires_at: None,
            delivery_count: 0,
            max_deliveries: env.max_deliveries.or(Some(DEFAULT_MAX_DELIVERIES)),
            expires_at: None,
            dead_letter_reason: None,
            replayed_from: Some(env.id.clone()),
            replayed_to: None,
        };
        let mut archived = env.clone();
        archived.replayed_to = Some(new_id.clone());
        let result = MailReplayResult {
            source_id: env.id.clone(),
            dry_run: false,
            replayed_id: Some(new_id),
            to: env.to.clone(),
            subject: env.subject.clone(),
            already_replayed: false,
        };
        Ok(PreparedReplay {
            source_id: env.id.clone(),
            replayed,
            archived,
            result,
        })
    }

    /// Finalize a prepared replay after disk writes succeed.
    pub fn commit_dead_letter_replay(&mut self, prepared: &PreparedReplay) {
        self.dead_letters.retain(|e| e.id != prepared.source_id);
        self.replayed_dead_letters
            .insert(prepared.source_id.clone(), prepared.archived.clone());
        self.enqueue(prepared.replayed.clone());
    }

    #[allow(dead_code)]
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

    fn msg(subject: &str) -> MailMessage {
        MailMessage {
            from: Some(AgentAddr::named("coord")),
            subject: subject.into(),
            body: "body".into(),
            ttl_secs: None,
            max_deliveries: None,
        }
    }

    #[test]
    fn invalid_durations_do_not_mutate_the_queue() {
        let dir = tempfile::tempdir().unwrap();
        let mut mb = Mailbox::new_in(dir.path().into()).unwrap();
        let agent = AgentAddr::named("worker");
        for value in [u64::MAX, i64::MAX as u64, 300_000_000_000_000] {
            let mut invalid = msg("invalid");
            invalid.ttl_secs = Some(value);
            assert!(mb.send(agent.clone(), invalid).is_err());
        }
        let sent = mb.send(agent.clone(), msg("valid")).unwrap();
        for value in [u64::MAX, i64::MAX as u64, 300_000_000_000_000] {
            assert!(mb.take_next_or_lease(&agent, Some(value)).is_err());
        }
        let (got, _) = mb.take_next_or_lease(&agent, Some(1000)).unwrap();
        let got = got.unwrap();
        assert_eq!(got.id, sent.id);
        assert_eq!(got.delivery_count, 1);
        assert!(mb.recv(&agent).is_none());
    }

    #[test]
    fn failed_dead_letter_write_keeps_original_for_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut mb = Mailbox::new_in(dir.path().into()).unwrap();
        let agent = AgentAddr::named("worker");
        let mut expired = msg("expired");
        expired.ttl_secs = Some(0);
        let sent = mb.send(agent.clone(), expired).unwrap();
        let original = mb.dir().join(format!("{}.json", sent.id));
        let ops = mb.reclaim_expired();
        // A regular file as destination fails even when running as root.
        let res = Mailbox::apply_disk_ops_in(mb.dir(), &original, ops);
        assert!(res.is_err());
        assert!(original.is_file());
        drop(mb);
        let mut restored = Mailbox::new_in(dir.path().into()).unwrap();
        let (dead, _) = restored.dead_letters(Some(&agent));
        assert_eq!(dead.len(), 1);
        assert_eq!(dead[0].id, sent.id);
        assert!(!original.exists());
        assert!(restored
            .dead_letter_dir()
            .join(format!("{}.json", sent.id))
            .is_file());
    }

    #[test]
    fn send_reload_recv_and_skip_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let agent = AgentAddr::named("worker-1");
        let mut mb = Mailbox::new_in(dir.path().to_path_buf()).unwrap();
        let env = mb.send(agent.clone(), msg("task")).unwrap();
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

        mb.send(agent_a.clone(), msg("first")).unwrap();
        mb.send(agent_a.clone(), msg("second")).unwrap();
        mb.send(agent_b.clone(), msg("other")).unwrap();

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

    #[test]
    fn leased_delivery_ack_and_token_validation() {
        let dir = tempfile::tempdir().unwrap();
        let agent = AgentAddr::named("w");
        let mut mb = Mailbox::new_in(dir.path().to_path_buf()).unwrap();
        mb.send(agent.clone(), msg("job")).unwrap();

        let (got, ops) = mb.take_next_or_lease(&agent, Some(5_000)).unwrap();
        Mailbox::apply_disk_ops_in(mb.dir(), mb.dead_letter_dir(), ops).unwrap();
        let got = got.expect("leased message");
        assert_eq!(got.delivery_count, 1);
        let tok = got.lease_token.clone().expect("lease token");

        assert!(mb.ack(&got.id, Some("wrong-token")).is_err());
        let ack_op = mb.ack(&got.id, Some(&tok)).unwrap();
        Mailbox::apply_disk_ops_in(mb.dir(), mb.dead_letter_dir(), vec![ack_op]).unwrap();
        assert!(!dir.path().join(format!("{}.json", got.id)).exists());
        assert!(mb.ack(&got.id, Some(&tok)).is_err());
    }

    #[test]
    fn lease_expiry_redelivers_then_dead_letters_and_survives_reload() {
        let dir = tempfile::tempdir().unwrap();
        let agent = AgentAddr::named("w");
        let mut mb = Mailbox::new_in(dir.path().to_path_buf()).unwrap();
        let mut m = msg("flaky");
        m.max_deliveries = Some(2);
        mb.send(agent.clone(), m).unwrap();

        // First lease (expires immediately after sleep)
        let (first, ops) = mb.take_next_or_lease(&agent, Some(40)).unwrap();
        Mailbox::apply_disk_ops_in(mb.dir(), mb.dead_letter_dir(), ops).unwrap();
        let first = first.unwrap();
        assert_eq!(first.delivery_count, 1);
        std::thread::sleep(std::time::Duration::from_millis(60));

        // Reload from disk: expired lease is reclaimed into queue automatically.
        let mut reloaded = Mailbox::new_in(dir.path().to_path_buf()).unwrap();
        let (second, ops2) = reloaded.take_next_or_lease(&agent, Some(40)).unwrap();
        Mailbox::apply_disk_ops_in(reloaded.dir(), reloaded.dead_letter_dir(), ops2).unwrap();
        let second = second.unwrap();
        assert_eq!(second.id, first.id);
        assert_eq!(second.delivery_count, 2);
        std::thread::sleep(std::time::Duration::from_millis(60));

        // Second lease expired at max_deliveries=2 -> dead-letter!
        let (dead, ops3) = reloaded.dead_letters(Some(&agent));
        Mailbox::apply_disk_ops_in(reloaded.dir(), reloaded.dead_letter_dir(), ops3).unwrap();
        assert_eq!(dead.len(), 1);
        assert_eq!(
            dead[0].dead_letter_reason.as_deref(),
            Some("max_deliveries_exceeded")
        );
        assert!(reloaded
            .take_next_or_lease(&agent, Some(1000))
            .unwrap()
            .0
            .is_none());
    }

    #[test]
    fn ttl_expiry_and_nack_requeue_vs_dead_letter() {
        let dir = tempfile::tempdir().unwrap();
        let agent = AgentAddr::named("w");
        let mut mb = Mailbox::new_in(dir.path().to_path_buf()).unwrap();

        // Already-expired TTL
        let mut expired = Mailbox::make_envelope(agent.clone(), msg("stale")).unwrap();
        expired.expires_at = Some((Utc::now() - ChronoDuration::seconds(5)).to_rfc3339());
        Mailbox::persist_envelope(mb.dir(), &expired).unwrap();
        mb.enqueue(expired);

        let (dl, ops) = mb.dead_letters(Some(&agent));
        Mailbox::apply_disk_ops_in(mb.dir(), mb.dead_letter_dir(), ops).unwrap();
        assert_eq!(dl.len(), 1);
        assert_eq!(dl[0].dead_letter_reason.as_deref(), Some("ttl_expired"));

        // nack requeue=true then requeue=false
        mb.send(agent.clone(), msg("retry-me")).unwrap();
        let (l1, ops1) = mb.take_next_or_lease(&agent, Some(5_000)).unwrap();
        Mailbox::apply_disk_ops_in(mb.dir(), mb.dead_letter_dir(), ops1).unwrap();
        let l1 = l1.unwrap();
        let (requeued, op) = mb.nack(&l1.id, l1.lease_token.as_deref(), true).unwrap();
        assert!(requeued);
        Mailbox::apply_disk_ops_in(mb.dir(), mb.dead_letter_dir(), vec![op]).unwrap();

        let (l2, ops2) = mb.take_next_or_lease(&agent, Some(5_000)).unwrap();
        Mailbox::apply_disk_ops_in(mb.dir(), mb.dead_letter_dir(), ops2).unwrap();
        let l2 = l2.unwrap();
        assert_eq!(l2.delivery_count, 2);
        let (requeued2, op2) = mb.nack(&l2.id, l2.lease_token.as_deref(), false).unwrap();
        assert!(!requeued2);
        Mailbox::apply_disk_ops_in(mb.dir(), mb.dead_letter_dir(), vec![op2]).unwrap();

        let (dl2, ops3) = mb.dead_letters(Some(&agent));
        Mailbox::apply_disk_ops_in(mb.dir(), mb.dead_letter_dir(), ops3).unwrap();
        assert_eq!(dl2.len(), 2);
        assert_eq!(dl2[1].dead_letter_reason.as_deref(), Some("nacked"));
    }

    #[test]
    fn apply_disk_ops_reports_persist_delete_and_dead_letter_failures() {
        let dir = tempfile::tempdir().unwrap();
        let file_not_dir = dir.path().join("blocker");
        fs::write(&file_not_dir, b"x").unwrap();

        let non_empty_dir = dir.path().join("nonempty");
        fs::create_dir(&non_empty_dir).unwrap();
        fs::write(non_empty_dir.join("child"), b"y").unwrap();

        let agent = AgentAddr::named("worker");
        let env1 = Mailbox::make_envelope(agent.clone(), msg("p")).unwrap();
        let env2 = Mailbox::make_envelope(agent, msg("dl")).unwrap();
        let old_path = dir.path().join(format!("{}.json", env2.id));
        fs::write(&old_path, b"{}").unwrap();

        let err = Mailbox::apply_disk_ops_in(
            &file_not_dir,
            &file_not_dir,
            vec![
                MailDiskOp::Persist(env1),
                MailDiskOp::Delete(non_empty_dir),
                MailDiskOp::MoveToDeadLetter {
                    env: env2,
                    old_path: old_path.clone(),
                },
            ],
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("persist "), "{err}");
        assert!(err.contains("delete "), "{err}");
        assert!(err.contains("dead-letter persist "), "{err}");
        assert!(
            old_path.is_file(),
            "original must remain when dead-letter fails"
        );

        // Deleting a non-existent file is idempotent.
        Mailbox::apply_disk_ops_in(
            dir.path(),
            dir.path(),
            vec![MailDiskOp::Delete(dir.path().join("missing.json"))],
        )
        .unwrap();
    }

    #[test]
    fn prepare_commit_ack_and_nack_preserve_leased_state_on_disk_error() {
        let dir = tempfile::tempdir().unwrap();
        let agent = AgentAddr::named("worker");
        let mut mb = Mailbox::new_in(dir.path().to_path_buf()).unwrap();
        let sent = mb.send(agent.clone(), msg("durable")).unwrap();

        let staged = mb.take_next_or_lease_staged(&agent, Some(5_000)).unwrap();
        assert!(staged.reclaim_ops.is_empty());
        let delivery = staged.delivery.expect("staged message");
        Mailbox::apply_disk_ops_in(mb.dir(), mb.dead_letter_dir(), vec![delivery.op]).unwrap();
        let tok = delivery.delivered.lease_token.as_deref();

        // Simulate failed dead-letter write on prepare_nack: do not commit.
        let file_blocker = dir.path().join("dl-blocker");
        fs::write(&file_blocker, b"x").unwrap();
        let (_will_requeue, nack_op) = mb.prepare_nack(&sent.id, tok, false).unwrap();
        assert!(Mailbox::apply_disk_ops_in(mb.dir(), &file_blocker, vec![nack_op]).is_err());

        // Lease is still intact, so a subsequent valid ack succeeds.
        let ack_op = mb.prepare_ack(&sent.id, tok).unwrap();
        Mailbox::apply_disk_ops_in(mb.dir(), mb.dead_letter_dir(), vec![ack_op]).unwrap();
        mb.commit_ack(&sent.id);
        assert!(mb.prepare_ack(&sent.id, tok).is_err());
        assert!(!dir.path().join(format!("{}.json", sent.id)).exists());
    }

    #[test]
    fn health_tracks_counts_oldest_age_and_persistence_failures() {
        let dir = tempfile::tempdir().unwrap();
        let agent = AgentAddr::named("worker");
        let mut mb = Mailbox::new_in(dir.path().to_path_buf()).unwrap();
        assert_eq!(mb.health(), MailboxHealth::default());

        let _sent = mb.send(agent.clone(), msg("leased-subject")).unwrap();
        let (leased, ops) = mb.take_next_or_lease(&agent, Some(5_000)).unwrap();
        Mailbox::apply_disk_ops_in(mb.dir(), mb.dead_letter_dir(), ops).unwrap();
        let tok = leased.unwrap().lease_token.unwrap();

        let mut old = Mailbox::make_envelope(agent.clone(), msg("old-subject")).unwrap();
        old.body = "super-secret-body".into();
        old.created_at = (Utc::now() - ChronoDuration::seconds(30)).to_rfc3339();
        Mailbox::persist_envelope(mb.dir(), &old).unwrap();
        mb.enqueue(old);

        mb.record_persistence_failure();
        let h = mb.health();
        assert_eq!(h.pending, 1);
        assert_eq!(h.leased, 1);
        assert_eq!(h.dead_letters, 0);
        assert!(h.oldest_pending_age_secs.unwrap() >= 25);
        assert_eq!(h.persistence_failures, 1);

        let json = serde_json::to_string(&h).unwrap();
        assert!(!json.contains("super-secret-body"));
        assert!(!json.contains("old-subject"));
        assert!(!json.contains("leased-subject"));
        assert!(!json.contains(&tok));
    }

    #[test]
    fn dead_letter_replay_preview_live_rejects_traversal_and_duplicates_across_restart() {
        let dir = tempfile::tempdir().unwrap();
        let agent = AgentAddr::named("worker");
        let mut mb = Mailbox::new_in(dir.path().to_path_buf()).unwrap();

        assert!(mb.preview_dead_letter_replay("../escape").is_err());
        assert!(mb.prepare_dead_letter_replay("../escape").is_err());
        assert!(mb.preview_dead_letter_replay("missing-id").is_err());

        let sent = mb.send(agent.clone(), msg("retry-job")).unwrap();
        let (leased, ops) = mb.take_next_or_lease(&agent, Some(5_000)).unwrap();
        Mailbox::apply_disk_ops_in(mb.dir(), mb.dead_letter_dir(), ops).unwrap();
        let leased = leased.unwrap();
        let (_, nack_op) = mb
            .prepare_nack(&leased.id, leased.lease_token.as_deref(), false)
            .unwrap();
        Mailbox::apply_disk_ops_in(mb.dir(), mb.dead_letter_dir(), vec![nack_op]).unwrap();
        mb.commit_nack(&leased.id, false);

        // Preview leaves state unchanged.
        let preview = mb.preview_dead_letter_replay(&sent.id).unwrap();
        assert!(preview.dry_run);
        assert!(preview.replayed_id.is_none());
        assert!(!preview.already_replayed);
        assert_eq!(mb.health().dead_letters, 1);
        assert_eq!(mb.health().pending, 0);

        // Live replay write-before-archive.
        let prepared = mb.prepare_dead_letter_replay(&sent.id).unwrap();
        let new_id = prepared.result.replayed_id.clone().unwrap();
        assert_ne!(new_id, sent.id);
        assert_eq!(
            prepared.replayed.replayed_from.as_deref(),
            Some(sent.id.as_str())
        );
        assert_eq!(
            prepared.archived.replayed_to.as_deref(),
            Some(new_id.as_str())
        );

        Mailbox::persist_envelope(mb.dir(), &prepared.replayed).unwrap();
        Mailbox::persist_envelope(mb.replayed_dir(), &prepared.archived).unwrap();
        fs::remove_file(mb.dead_letter_dir().join(format!("{}.json", sent.id))).unwrap();
        mb.commit_dead_letter_replay(&prepared);

        assert_eq!(mb.health().dead_letters, 0);
        assert_eq!(mb.health().pending, 1);
        assert!(mb.prepare_dead_letter_replay(&sent.id).is_err());

        // Duplicate preview reports already_replayed = true.
        let dup_preview = mb.preview_dead_letter_replay(&sent.id).unwrap();
        assert!(dup_preview.already_replayed);
        assert!(dup_preview.replayed_id.is_none());

        // Restart preserves duplicate replay protection and replayed envelope.
        let mut reloaded = Mailbox::new_in(dir.path().to_path_buf()).unwrap();
        assert!(reloaded.prepare_dead_letter_replay(&sent.id).is_err());
        assert!(
            reloaded
                .preview_dead_letter_replay(&sent.id)
                .unwrap()
                .already_replayed
        );
        let got = reloaded.recv(&agent).expect("replayed pending mail");
        assert_eq!(got.id, new_id);
        assert_eq!(got.replayed_from.as_deref(), Some(sent.id.as_str()));
    }
}
