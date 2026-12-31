use aibterm_core::{
    checkpoints_dir, ensure_private_dir, AgentMeta, AibError, CheckpointGcResult, CheckpointId,
    CheckpointInfo, GitRef, SessionId, AUTOMATIC_CHECKPOINT_MAX_AGE_SECS, MAX_CHECKPOINTS,
    MAX_CHECKPOINT_BYTES, MAX_CHECKPOINT_LABEL_BYTES,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

pub const SUPPORTED_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointOrigin {
    // Legacy records have no reliable provenance. Labels are user-controlled.
    #[default]
    Manual,
    Automatic,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointRecord {
    #[serde(default)]
    pub origin: CheckpointOrigin,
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

/// An automatic checkpoint was not written: the store is full.
#[derive(Debug)]
pub struct StoreFull;

impl std::fmt::Display for StoreFull {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the checkpoint store is full")
    }
}

impl std::error::Error for StoreFull {}

/// A checkpoint was not written: its record is over the size limit.
#[derive(Debug)]
pub struct TooLarge {
    bytes: usize,
    limit: usize,
}

impl std::fmt::Display for TooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "checkpoint is {} bytes; the limit is {} bytes per checkpoint",
            self.bytes, self.limit
        )
    }
}

impl std::error::Error for TooLarge {}

/// What background retention needs to know about one file, so that it does not
/// read unchanged files again.
struct Seen {
    stamp: (u64, SystemTime),
    /// Session and creation time of an automatic checkpoint; `None` for a
    /// file that background retention leaves alone.
    automatic: Option<(SessionId, String)>,
}

#[derive(Clone)]
pub struct CheckpointStore {
    dir: PathBuf,
    max_record_bytes: usize,
    max_records: usize,
    /// Automatic checkpoints kept per session; 0 removes none automatically.
    pub automatic_keep: usize,
    /// Held while counting and writing, so that the count limit holds.
    write_lock: Arc<Mutex<()>>,
    seen: Arc<Mutex<HashMap<PathBuf, Seen>>>,
}

impl CheckpointStore {
    pub fn new() -> anyhow::Result<Self> {
        Self::new_in(checkpoints_dir())
    }

    pub fn new_in(dir: PathBuf) -> anyhow::Result<Self> {
        ensure_private_dir(&dir)?;
        Ok(Self {
            dir,
            max_record_bytes: MAX_CHECKPOINT_BYTES,
            max_records: MAX_CHECKPOINTS,
            automatic_keep: 0,
            write_lock: Arc::default(),
            seen: Arc::default(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create(
        &self,
        origin: CheckpointOrigin,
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
        if label.len() > MAX_CHECKPOINT_LABEL_BYTES {
            anyhow::bail!(
                "checkpoint label is {} bytes; the limit is {MAX_CHECKPOINT_LABEL_BYTES}",
                label.len()
            );
        }
        if label.chars().any(char::is_control) {
            anyhow::bail!("checkpoint label must not contain control characters");
        }
        let id = CheckpointId::new();
        let git_ref = capture_git_ref(Path::new(&cwd));
        let info = CheckpointInfo {
            id,
            session_id,
            label,
            created_at: Utc::now().to_rfc3339(),
            agent_meta,
            git_ref,
        };
        let scrubbed_env = scrub_env(env);
        let rec = CheckpointRecord {
            origin,
            schema_version: SUPPORTED_SCHEMA_VERSION,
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
        let data = serde_json::to_vec_pretty(&rec)?;
        if data.len() > self.max_record_bytes {
            return Err(TooLarge {
                bytes: data.len(),
                limit: self.max_record_bytes,
            }
            .into());
        }

        let _writing = self
            .write_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let victims = self.make_room(origin, session_id)?;
        if victims.is_empty() {
            aibterm_core::atomic_write(&path, &data)?;
            return Ok(info);
        }
        // The new record is on disk before anything is removed, under a name
        // that is not counted: the store never holds more than its limit.
        let staged = path.with_extension("staged");
        aibterm_core::atomic_write(&staged, &data)?;
        let placed = victims
            .iter()
            .try_for_each(|victim| match fs::remove_file(victim) {
                Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            })
            .and_then(|()| fs::rename(&staged, &path));
        if let Err(e) = placed {
            let _ = fs::remove_file(&staged);
            return Err(e.into());
        }
        Ok(info)
    }

    /// The files to remove so that one more checkpoint fits: none, or the
    /// oldest automatic ones of the whole store after the normal retention.
    /// A session that holds its full share replaces its own oldest one, because
    /// the next retention would remove that one anyway.
    /// Nothing else is ever chosen. Call with `write_lock` held.
    fn make_room(
        &self,
        origin: CheckpointOrigin,
        session_id: SessionId,
    ) -> anyhow::Result<Vec<PathBuf>> {
        if self.count()? < self.max_records {
            return Ok(Vec::new());
        }
        let mut automatic = Vec::new();
        if self.automatic_keep > 0 {
            self.gc_automatic(self.automatic_keep)?;
            let seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
            automatic.extend(seen.iter().filter_map(|(path, s)| {
                let (sid, created) = s.automatic.as_ref()?;
                let created = DateTime::parse_from_rfc3339(created).ok();
                Some((*sid != session_id, created, path.clone()))
            }));
            let own = automatic.iter().filter(|(other, ..)| !other).count();
            if origin == CheckpointOrigin::Manual || own < self.automatic_keep {
                automatic.iter_mut().for_each(|(other, ..)| *other = true);
            }
        }
        let needed = (self.count()? + 1).saturating_sub(self.max_records);
        if automatic.len() < needed {
            if origin == CheckpointOrigin::Automatic {
                return Err(StoreFull.into());
            }
            anyhow::bail!(
                "the checkpoint store holds its limit of {} checkpoints; remove some with \
                 `aibterm checkpoint gc --keep N` (the newest N per session stay) or \
                 `aibterm checkpoint gc --max-age-secs S` (older than S seconds go); \
                 without these only checkpoints beyond 20 per session are removed",
                self.max_records
            );
        }
        automatic.sort();
        Ok(automatic
            .into_iter()
            .take(needed)
            .map(|(_, _, path)| path)
            .collect())
    }

    /// Finish what a crash interrupted while a full store made room: a staged
    /// record takes the place that was freed for it, or goes if there is none.
    /// Call once, before the store is used.
    pub fn recover_staged(&self) -> std::io::Result<()> {
        let _writing = self
            .write_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for entry in fs::read_dir(&self.dir)? {
            let staged = entry?.path();
            if staged.extension().and_then(|s| s.to_str()) != Some("staged") {
                continue;
            }
            if self.count()? < self.max_records {
                fs::rename(&staged, staged.with_extension("json"))?;
            } else {
                fs::remove_file(&staged)?;
            }
        }
        Ok(())
    }

    /// Files in the store, counted without reading them.
    fn count(&self) -> std::io::Result<usize> {
        let mut n = 0;
        for entry in fs::read_dir(&self.dir)? {
            if entry?.path().extension().and_then(|s| s.to_str()) == Some("json") {
                n += 1;
            }
        }
        Ok(n)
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

    /// Background retention applies only to checkpoints the daemon marked automatic.
    pub fn gc_automatic(&self, keep: usize) -> anyhow::Result<CheckpointGcResult> {
        if keep == 0 {
            // Keep all: nothing is deleted automatically, by count or by age.
            return Ok(CheckpointGcResult {
                kept: self.count()?,
                removed: 0,
                corrupt_removed: 0,
            });
        }
        self.gc_inner(keep, Some(AUTOMATIC_CHECKPOINT_MAX_AGE_SECS), true)
    }

    /// Explicit GC applies quotas to all supported checkpoints.
    pub fn gc(
        &self,
        max_per_session: usize,
        max_age_secs: Option<u64>,
    ) -> anyhow::Result<CheckpointGcResult> {
        self.gc_inner(max_per_session, max_age_secs, false)
    }

    fn gc_inner(
        &self,
        max_per_session: usize,
        max_age_secs: Option<u64>,
        automatic_only: bool,
    ) -> anyhow::Result<CheckpointGcResult> {
        let mut kept = 0usize;
        let mut by_session: HashMap<SessionId, Vec<(String, PathBuf)>> = HashMap::new();
        let mut corrupt_removed = 0usize;
        let now = Utc::now();
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let mut seen_now = HashMap::new();

        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let stamp = entry
                .metadata()
                .ok()
                .and_then(|m| Some((m.len(), m.modified().ok()?)));
            if automatic_only {
                if let Some(hit) = seen.remove(&path).filter(|s| Some(s.stamp) == stamp) {
                    match &hit.automatic {
                        Some((sid, created)) => by_session
                            .entry(*sid)
                            .or_default()
                            .push((created.clone(), path.clone())),
                        None => kept += 1,
                    }
                    seen_now.insert(path, hit);
                    continue;
                }
            }
            let data = match fs::read(&path) {
                Ok(bytes) => bytes,
                Err(e) => {
                    tracing::warn!("skipping unreadable checkpoint {}: {e}", path.display());
                    kept += 1;
                    continue;
                }
            };
            let parsed = serde_json::from_slice::<CheckpointRecord>(&data);
            if let Some(stamp) = stamp.filter(|_| automatic_only) {
                let automatic = parsed.as_ref().ok().and_then(|rec| {
                    (rec.schema_version == SUPPORTED_SCHEMA_VERSION
                        && rec.origin == CheckpointOrigin::Automatic)
                        .then(|| (rec.info.session_id, rec.info.created_at.clone()))
                });
                seen_now.insert(path.clone(), Seen { stamp, automatic });
            }
            match parsed {
                Ok(rec)
                    if rec.schema_version == SUPPORTED_SCHEMA_VERSION
                        && (!automatic_only || rec.origin == CheckpointOrigin::Automatic) =>
                {
                    by_session
                        .entry(rec.info.session_id)
                        .or_default()
                        .push((rec.info.created_at, path));
                }
                // A future schema may not even deserialize as CheckpointRecord.
                // Only explicit GC may remove syntactically broken JSON.
                Err(_)
                    if !automatic_only
                        && serde_json::from_slice::<serde::de::IgnoredAny>(&data).is_err() =>
                {
                    if fs::remove_file(&path).is_ok() {
                        corrupt_removed += 1;
                    } else {
                        kept += 1;
                    }
                }
                _ => kept += 1,
            }
        }

        let mut removed = 0usize;

        for (_sid, mut items) in by_session {
            items.sort_by(|a, b| b.0.cmp(&a.0));
            for (idx, (created_at, path)) in items.into_iter().enumerate() {
                let over_count = max_per_session > 0 && idx >= max_per_session;
                let too_old = max_age_secs
                    .and_then(|secs| i64::try_from(secs).ok())
                    .and_then(|max_s| {
                        DateTime::parse_from_rfc3339(&created_at).ok().map(|dt| {
                            now.signed_duration_since(dt.with_timezone(&Utc))
                                .num_seconds()
                                > max_s
                        })
                    })
                    .unwrap_or(false);
                if over_count || too_old {
                    if fs::remove_file(&path).is_ok() {
                        seen_now.remove(&path);
                        removed += 1;
                    } else {
                        kept += 1;
                    }
                } else {
                    kept += 1;
                }
            }
        }

        // Explicit GC leaves what background retention knows as it is: a
        // changed or removed file no longer matches its entry.
        if automatic_only {
            *seen = seen_now;
        }

        Ok(CheckpointGcResult {
            kept,
            removed,
            corrupt_removed,
        })
    }
}

/// Longest `HEAD`, ref or `.git` pointer file that is read.
const GIT_SMALL_FILE_MAX: u64 = 4096;
/// How much of a `packed-refs` file is searched.
const GIT_PACKED_REFS_MAX: u64 = 16 * 1024 * 1024;
/// How many parent directories are searched for `.git`.
const GIT_ANCESTOR_LIMIT: usize = 64;

/// Best-effort git commit and branch for `cwd`.
///
/// The repository is read directly and `git` is never run: a repository's own
/// configuration can name programs for git to execute (`core.fsmonitor`,
/// filters, hooks), and the session's working directory is not trusted. For
/// the same reason there is no working-tree status here.
pub fn capture_git_ref(cwd: &Path) -> Option<GitRef> {
    let git_dir = find_git_dir(cwd)?;
    let head = read_small_file(&git_dir.join("HEAD"))?;
    let head = head.trim();
    let Some(reference) = head.strip_prefix("ref:") else {
        return is_object_id(head).then(|| GitRef {
            head: head.to_string(),
            branch: None,
        });
    };
    let reference = reference.trim();
    if !is_safe_ref_name(reference) {
        return None;
    }
    // A linked worktree keeps its refs in the main repository's directory.
    let common_dir = read_small_file(&git_dir.join("commondir"))
        .map(|rel| git_dir.join(rel.trim()))
        .unwrap_or_else(|| git_dir.clone());
    // A loose ref wins over packed-refs. One that is refused, or is not a
    // plain object id (a symbolic ref), is not resolved: the packed value may
    // be stale.
    let mut loose = None;
    for dir in [&git_dir, &common_dir] {
        loose = read_ref_file(dir, reference).ok()?;
        if loose.is_some() {
            break;
        }
    }
    let object_id = match loose {
        Some(text) => Some(text.trim().to_string()).filter(|id| is_object_id(id))?,
        None => packed_ref(&common_dir, reference)?,
    };
    Some(GitRef {
        head: object_id,
        branch: reference.strip_prefix("refs/heads/").map(str::to_string),
    })
}

/// A loose ref under `dir`: `Ok(None)` when there is none, `Err` when there
/// is one that is not read (a link, a pipe, an oversized file).
///
/// The file must really be inside `dir`: through a symlinked `refs` directory
/// any small file's contents could pass as the commit id.
fn read_ref_file(dir: &Path, reference: &str) -> Result<Option<String>, ()> {
    let path = dir.join(reference);
    match fs::symlink_metadata(&path) {
        // A directory here is the parent of other refs, not a ref.
        Ok(meta) if meta.is_dir() => return Ok(None),
        Ok(_) => {}
        Err(_) => return Ok(None),
    }
    let inside = fs::canonicalize(&path)
        .ok()
        .zip(fs::canonicalize(dir).ok())
        .is_some_and(|(file, dir)| file.starts_with(dir));
    if !inside {
        return Err(());
    }
    read_small_file(&path).map(Some).ok_or(())
}

/// The git directory of the work tree that contains `cwd`.
fn find_git_dir(cwd: &Path) -> Option<PathBuf> {
    for dir in cwd.ancestors().take(GIT_ANCESTOR_LIMIT) {
        let dot_git = dir.join(".git");
        let Ok(meta) = fs::metadata(&dot_git) else {
            continue;
        };
        if meta.is_dir() {
            return Some(dot_git);
        }
        // Worktrees and submodules have a file: "gitdir: <path>".
        let pointer = read_small_file(&dot_git)?;
        let target = pointer.trim().strip_prefix("gitdir:")?.trim();
        let git_dir = dir.join(target);
        return git_dir.is_dir().then_some(git_dir);
    }
    None
}

/// Opens a regular file for a bounded read.
///
/// The repository is not trusted, so the final path component may not be a
/// symlink (it could point at a secret or at an endless file such as
/// `/proc/self/pagemap`), the open must not wait on a pipe, and whatever was
/// opened has to be a regular file. Callers still cap what they read: a file's
/// reported size is not a limit.
fn open_regular_file(path: &Path) -> Option<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(not(unix))]
    if fs::symlink_metadata(path).ok()?.file_type().is_symlink() {
        return None;
    }
    let file = options.open(path).ok()?;
    file.metadata().ok()?.is_file().then_some(file)
}

/// The contents of a small regular file; anything longer is refused.
fn read_small_file(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut text = String::new();
    open_regular_file(path)?
        .take(GIT_SMALL_FILE_MAX + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() as u64 <= GIT_SMALL_FILE_MAX).then_some(text)
}

fn is_object_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A ref that stays inside the git directory when joined to it.
fn is_safe_ref_name(reference: &str) -> bool {
    reference.starts_with("refs/")
        && Path::new(reference)
            .components()
            .all(|part| matches!(part, std::path::Component::Normal(_)))
}

fn packed_ref(common_dir: &Path, reference: &str) -> Option<String> {
    use std::io::{BufRead, Read};
    let file = open_regular_file(&common_dir.join("packed-refs"))?;
    let mut reader = std::io::BufReader::new(file.take(GIT_PACKED_REFS_MAX));
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        // A line cut short by the cap could name a different ref.
        if !line.ends_with('\n') && reader.get_ref().limit() == 0 {
            return None;
        }
        if let Some((id, name)) = line.trim_end().split_once(' ') {
            if name == reference && is_object_id(id) {
                return Some(id.to_string());
            }
        }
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
        .filter(|(k, _)| {
            k.starts_with("LC_")
                || ALLOW.contains(&k.as_str())
                || aibterm_harness::STATE_DIR_VARS.contains(&k.as_str())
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
                CheckpointOrigin::Manual,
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
                origin: CheckpointOrigin::Manual,
                schema_version: ver,
                info: CheckpointInfo {
                    id,
                    session_id: sid,
                    label: format!("v{ver}"),
                    created_at: Utc::now().to_rfc3339(),
                    agent_meta: AgentMeta::default(),
                    git_ref: None,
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

        let result = store.gc(1, None).unwrap();
        assert_eq!(
            (result.kept, result.removed, result.corrupt_removed),
            (3, 0, 1)
        );
        for id in [v0, v2] {
            assert!(dir.path().join(format!("{id}.json")).exists());
        }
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
            ..Default::default()
        };
        let raw_snap = vec![0x1b, 0x5b, 0x33, 0x32, 0x6d, 0x6f, 0x6b, 0x00, 0xff];

        let info1 = store
            .create(
                CheckpointOrigin::Manual,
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
                CheckpointOrigin::Manual,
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

    #[test]
    fn gc_removes_corrupt_over_quota_and_expired_checkpoints() {
        let dir = tempfile::tempdir().unwrap();
        let store = CheckpointStore::new_in(dir.path().to_path_buf()).unwrap();
        let sid = SessionId::new();

        for i in 0..3 {
            let id = CheckpointId::new();
            let rec = CheckpointRecord {
                origin: CheckpointOrigin::Manual,
                schema_version: SUPPORTED_SCHEMA_VERSION,
                info: CheckpointInfo {
                    id,
                    session_id: sid,
                    label: format!("c{i}"),
                    created_at: (Utc::now() - chrono::Duration::days(3 - i)).to_rfc3339(),
                    agent_meta: AgentMeta::default(),
                    git_ref: None,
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
        }
        // Very old checkpoint that fails max_age_secs even within keep quota
        let old_id = CheckpointId::new();
        let old_rec = CheckpointRecord {
            origin: CheckpointOrigin::Manual,
            schema_version: SUPPORTED_SCHEMA_VERSION,
            info: CheckpointInfo {
                id: old_id,
                session_id: SessionId::new(),
                label: "ancient".into(),
                created_at: "2020-01-01T00:00:00Z".into(),
                agent_meta: AgentMeta::default(),
                git_ref: None,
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
            dir.path().join(format!("{old_id}.json")),
            serde_json::to_vec(&old_rec).unwrap(),
        )
        .unwrap();
        fs::write(dir.path().join("bad.json"), b"{corrupt").unwrap();

        let res = store.gc(2, Some(365 * 24 * 3600)).unwrap();
        assert_eq!(res.kept, 2);
        assert_eq!(res.removed, 2);
        assert_eq!(res.corrupt_removed, 1);

        let left = store.list(None).unwrap();
        assert_eq!(left.len(), 2);
        assert_eq!(left[0].label, "c2");
        assert_eq!(left[1].label, "c1");
    }

    #[test]
    fn automatic_gc_protects_manual_legacy_and_unknown_records() {
        let dir = tempfile::tempdir().unwrap();
        let store = CheckpointStore::new_in(dir.path().to_owned()).unwrap();
        let sid = SessionId::new();
        let save = |origin, day| {
            let info = store
                .create(
                    origin,
                    sid,
                    "auto".into(),
                    AgentMeta::default(),
                    dir.path().display().to_string(),
                    vec![],
                    vec![],
                    80,
                    24,
                    String::new(),
                    vec![],
                )
                .unwrap();
            let mut rec = store.load(info.id).unwrap();
            rec.info.created_at =
                (Utc::now() - chrono::Duration::days(10 - i64::from(day))).to_rfc3339();
            let path = dir.path().join(format!("{}.json", info.id));
            fs::write(&path, serde_json::to_vec(&rec).unwrap()).unwrap();
            path
        };
        let oldest = save(CheckpointOrigin::Automatic, 1);
        let newest = save(CheckpointOrigin::Automatic, 2);
        let manual = save(CheckpointOrigin::Manual, 3);
        let legacy = save(CheckpointOrigin::Manual, 4);
        let mut json: serde_json::Value =
            serde_json::from_slice(&fs::read(&legacy).unwrap()).unwrap();
        json.as_object_mut().unwrap().remove("origin");
        fs::write(&legacy, serde_json::to_vec(&json).unwrap()).unwrap();
        let future = dir.path().join("future.json");
        let nested = format!("{}true{}", "[".repeat(256), "]".repeat(256));
        fs::write(
            &future,
            format!(r#"{{"schema_version":99,"different":{nested}}}"#),
        )
        .unwrap();
        let corrupt = dir.path().join("bad.json");
        fs::write(&corrupt, b"{").unwrap();

        let result = store.gc_automatic(1).unwrap();
        assert_eq!(
            (result.kept, result.removed, result.corrupt_removed),
            (5, 1, 0)
        );
        assert!(!oldest.exists());
        assert!(newest.exists() && manual.exists() && legacy.exists() && corrupt.exists());
        let result = store.gc(0, Some(u64::MAX)).unwrap();
        assert_eq!(
            (result.kept, result.removed, result.corrupt_removed),
            (4, 0, 1)
        );
        assert!(future.exists());
    }

    #[test]
    fn capture_git_ref_handles_repo_and_non_repo() {
        let non_repo = tempfile::tempdir().unwrap();
        assert!(capture_git_ref(non_repo.path()).is_none());

        let repo = fake_repo("ref: refs/heads/main\n");
        fs::write(
            repo.path().join(".git/refs/heads/main"),
            format!("{ID_A}\n"),
        )
        .unwrap();
        let git_ref = capture_git_ref(repo.path()).expect("should detect git repo");
        assert_eq!(git_ref.head, ID_A);
        assert_eq!(git_ref.branch.as_deref(), Some("main"));
    }

    const ID_A: &str = "0123456789abcdef0123456789abcdef01234567";
    const ID_B: &str = "89abcdef0123456789abcdef0123456789abcdef";

    fn fake_repo(head: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".git/refs/heads")).unwrap();
        fs::write(dir.path().join(".git/HEAD"), head).unwrap();
        dir
    }

    #[test]
    fn capture_git_ref_reads_loose_packed_and_detached_heads() {
        let repo = fake_repo("ref: refs/heads/main\n");
        assert!(capture_git_ref(repo.path()).is_none(), "no commit yet");

        fs::write(
            repo.path().join(".git/packed-refs"),
            format!("# pack-refs with: peeled\n{ID_A} refs/heads/other\n{ID_B} refs/heads/main\n"),
        )
        .unwrap();
        let packed = capture_git_ref(repo.path()).unwrap();
        assert_eq!(
            (packed.head.as_str(), packed.branch.as_deref()),
            (ID_B, Some("main"))
        );

        // A loose ref is newer than the packed one.
        fs::write(
            repo.path().join(".git/refs/heads/main"),
            format!("{ID_A}\n"),
        )
        .unwrap();
        let nested = repo.path().join("a/b");
        fs::create_dir_all(&nested).unwrap();
        let loose = capture_git_ref(&nested).unwrap();
        assert_eq!(
            (loose.head.as_str(), loose.branch.as_deref()),
            (ID_A, Some("main"))
        );

        fs::write(repo.path().join(".git/HEAD"), format!("{ID_B}\n")).unwrap();
        let detached = capture_git_ref(repo.path()).unwrap();
        assert_eq!((detached.head.as_str(), detached.branch), (ID_B, None));
    }

    #[test]
    fn capture_git_ref_follows_a_worktree_pointer() {
        let main = fake_repo("ref: refs/heads/main\n");
        let git = main.path().join(".git");
        fs::write(git.join("refs/heads/topic"), format!("{ID_A}\n")).unwrap();
        let linked = git.join("worktrees/wt");
        fs::create_dir_all(&linked).unwrap();
        fs::write(linked.join("HEAD"), "ref: refs/heads/topic\n").unwrap();
        fs::write(linked.join("commondir"), "../..\n").unwrap();
        let tree = tempfile::tempdir().unwrap();
        fs::write(
            tree.path().join(".git"),
            format!("gitdir: {}\n", linked.display()),
        )
        .unwrap();

        let got = capture_git_ref(tree.path()).unwrap();
        assert_eq!(
            (got.head.as_str(), got.branch.as_deref()),
            (ID_A, Some("topic"))
        );
    }

    #[test]
    fn capture_git_ref_refuses_hostile_repository_files() {
        // Each case would yield a ref if its one defect were ignored.
        let valid = tempfile::tempdir().unwrap();
        let elsewhere = valid.path().join("id");
        fs::write(&elsewhere, format!("{ID_A}\n")).unwrap();

        // A ref that points outside the git directory.
        let outside = fake_repo("ref: refs/../../secret\n");
        fs::write(outside.path().join("secret"), format!("{ID_A}\n")).unwrap();
        assert!(capture_git_ref(outside.path()).is_none());

        let absolute = fake_repo(&format!("ref: {}\n", elsewhere.display()));
        assert!(capture_git_ref(absolute.path()).is_none());

        // Something that is not a commit id, even when packed-refs has one.
        let junk = fake_repo("ref: refs/heads/main\n");
        fs::write(
            junk.path().join(".git/refs/heads/main"),
            "ref: refs/heads/x\n",
        )
        .unwrap();
        fs::write(
            junk.path().join(".git/packed-refs"),
            format!("{ID_A} refs/heads/main\n"),
        )
        .unwrap();
        assert!(capture_git_ref(junk.path()).is_none());

        // A valid id in a file that is too long.
        let padding = " ".repeat(GIT_SMALL_FILE_MAX as usize);
        let huge = fake_repo(&format!("{ID_A}{padding}\n"));
        assert!(capture_git_ref(huge.path()).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn capture_git_ref_does_not_follow_links_or_wait_on_pipes() {
        use std::os::unix::fs::symlink;
        let valid = tempfile::tempdir().unwrap();
        let elsewhere = valid.path().join("id");
        fs::write(&elsewhere, format!("{ID_A}\n")).unwrap();

        // HEAD is a link to a file with a valid id outside the repository.
        let linked_head = fake_repo("");
        let head = linked_head.path().join(".git/HEAD");
        fs::remove_file(&head).unwrap();
        symlink(&elsewhere, &head).unwrap();
        assert!(capture_git_ref(linked_head.path()).is_none());

        // The branch file is a link; the packed value may be stale and is not used.
        let linked_ref = fake_repo("ref: refs/heads/main\n");
        symlink(&elsewhere, linked_ref.path().join(".git/refs/heads/main")).unwrap();
        fs::write(
            linked_ref.path().join(".git/packed-refs"),
            format!("{ID_B} refs/heads/main\n"),
        )
        .unwrap();
        assert!(capture_git_ref(linked_ref.path()).is_none());

        // packed-refs is a link.
        let packed = valid.path().join("packed");
        fs::write(&packed, format!("{ID_A} refs/heads/main\n")).unwrap();
        let linked_packed = fake_repo("ref: refs/heads/main\n");
        symlink(&packed, linked_packed.path().join(".git/packed-refs")).unwrap();
        assert!(capture_git_ref(linked_packed.path()).is_none());

        // The directory that holds the branch file is a link.
        let outside = valid.path().join("heads");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("main"), format!("{ID_A}\n")).unwrap();
        let linked_dir = fake_repo("ref: refs/heads/main\n");
        let heads = linked_dir.path().join(".git/refs/heads");
        fs::remove_dir(&heads).unwrap();
        symlink(&outside, &heads).unwrap();
        assert!(capture_git_ref(linked_dir.path()).is_none());

        // A link to a file that never ends must not be read.
        let endless = fake_repo("");
        let head = endless.path().join(".git/HEAD");
        fs::remove_file(&head).unwrap();
        symlink("/dev/zero", &head).unwrap();
        assert!(capture_git_ref(endless.path()).is_none());

        // A pipe in place of HEAD must not block.
        let pipe = fake_repo("");
        let head = pipe.path().join(".git/HEAD");
        fs::remove_file(&head).unwrap();
        let made = std::process::Command::new("mkfifo").arg(&head).status();
        assert!(matches!(made, Ok(status) if status.success()), "mkfifo");
        assert!(capture_git_ref(pipe.path()).is_none());
    }

    #[test]
    fn a_ref_directory_is_not_a_loose_ref() {
        // refs/heads/main/ is left over as a directory; the ref is packed.
        let repo = fake_repo("ref: refs/heads/main\n");
        fs::create_dir(repo.path().join(".git/refs/heads/main")).unwrap();
        fs::write(
            repo.path().join(".git/packed-refs"),
            format!("{ID_A} refs/heads/main\n"),
        )
        .unwrap();
        assert_eq!(capture_git_ref(repo.path()).unwrap().head, ID_A);
    }

    #[test]
    fn packed_refs_cut_at_the_cap_do_not_match_a_longer_name() {
        // The last line within the cap is "<id> refs/heads/main" cut out of
        // "<id> refs/heads/main-old".
        let wanted = format!("{ID_A} refs/heads/main");
        let filler = GIT_PACKED_REFS_MAX as usize - wanted.len();
        let mut text = "#".repeat(filler - 1);
        text.push('\n');
        text.push_str(&wanted);
        text.push_str("-old\n");
        let repo = fake_repo("ref: refs/heads/main\n");
        fs::write(repo.path().join(".git/packed-refs"), text).unwrap();
        assert!(capture_git_ref(repo.path()).is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn bounded_reads_do_not_trust_the_reported_size() {
        // Files under /proc report a size of zero whatever they hold.
        let path = Path::new("/proc/self/smaps");
        let longer = fs::read(path).is_ok_and(|bytes| bytes.len() as u64 > GIT_SMALL_FILE_MAX);
        if !longer || fs::metadata(path).unwrap().len() != 0 {
            return; // not available in this environment
        }
        assert!(read_small_file(path).is_none());
    }

    #[test]
    fn bounded_reads_stop_at_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let exact = dir.path().join("exact");
        fs::write(&exact, "x".repeat(GIT_SMALL_FILE_MAX as usize)).unwrap();
        assert!(read_small_file(&exact).is_some());
        let over = dir.path().join("over");
        fs::write(&over, "x".repeat(GIT_SMALL_FILE_MAX as usize + 1)).unwrap();
        assert!(read_small_file(&over).is_none());
        assert!(read_small_file(dir.path()).is_none(), "a directory");
    }

    fn add(
        store: &CheckpointStore,
        origin: CheckpointOrigin,
        session_id: SessionId,
        label: &str,
        vt: Vec<u8>,
    ) -> anyhow::Result<CheckpointInfo> {
        store.create(
            origin,
            session_id,
            label.into(),
            AgentMeta::default(),
            "/".into(),
            vec![],
            vec![],
            80,
            24,
            String::new(),
            vt,
        )
    }

    fn temp_store() -> (tempfile::TempDir, CheckpointStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = CheckpointStore::new_in(dir.path().to_path_buf()).unwrap();
        (dir, store)
    }

    fn files(dir: &tempfile::TempDir) -> usize {
        fs::read_dir(dir.path()).unwrap().count()
    }

    fn age(store: &CheckpointStore, id: CheckpointId, days: i64) {
        let mut rec = store.load(id).unwrap();
        rec.info.created_at = (Utc::now() - chrono::Duration::days(days)).to_rfc3339();
        let path = store.dir.join(format!("{id}.json"));
        fs::write(path, serde_json::to_vec(&rec).unwrap()).unwrap();
    }

    #[test]
    fn labels_are_bounded_and_have_no_control_characters() {
        let (dir, store) = temp_store();
        let sid = SessionId::new();
        for bad in [
            "x".repeat(MAX_CHECKPOINT_LABEL_BYTES + 1),
            "\u{e9}".repeat(MAX_CHECKPOINT_LABEL_BYTES / 2 + 1),
            "a\nb".into(),
            "a\u{1b}[2J".into(),
        ] {
            let e = add(&store, CheckpointOrigin::Manual, sid, &bad, vec![]).unwrap_err();
            assert!(e.to_string().contains("label"), "{e}");
        }
        assert_eq!(files(&dir), 0);
        let longest = "x".repeat(MAX_CHECKPOINT_LABEL_BYTES);
        add(&store, CheckpointOrigin::Manual, sid, &longest, vec![]).unwrap();
    }

    #[test]
    fn an_oversized_record_leaves_nothing_on_disk() {
        let (dir, mut store) = temp_store();
        store.max_record_bytes = 4096;
        let e = add(
            &store,
            CheckpointOrigin::Manual,
            SessionId::new(),
            "big",
            vec![0; 4096],
        )
        .unwrap_err();
        assert!(e.to_string().contains("limit is 4096"), "{e}");
        assert_eq!(files(&dir), 0);
    }

    #[test]
    fn a_new_store_refuses_records_over_the_published_size() {
        let (dir, store) = temp_store();
        // Base64 makes this just longer than the limit.
        let vt = vec![0; MAX_CHECKPOINT_BYTES / 4 * 3];
        let e = add(
            &store,
            CheckpointOrigin::Manual,
            SessionId::new(),
            "big",
            vt,
        )
        .unwrap_err();
        let limit = format!("limit is {MAX_CHECKPOINT_BYTES}");
        assert!(e.to_string().contains(&limit), "{e}");
        assert_eq!(files(&dir), 0);
    }

    #[test]
    fn a_full_store_refuses_manual_and_skips_automatic_checkpoints() {
        let (dir, mut store) = temp_store();
        store.max_records = 3;
        store.automatic_keep = 2;
        let sid = SessionId::new();
        for label in ["a", "b"] {
            add(&store, CheckpointOrigin::Manual, sid, label, vec![]).unwrap();
        }
        // A file that cannot be decoded takes a place too: nothing is read.
        fs::write(dir.path().join("junk.json"), b"{").unwrap();

        let e = add(&store, CheckpointOrigin::Manual, sid, "c", vec![]).unwrap_err();
        for hint in ["checkpoint gc --keep N", "--max-age-secs S"] {
            assert!(e.to_string().contains(hint), "{e}");
        }
        let e = add(&store, CheckpointOrigin::Automatic, sid, "auto", vec![]).unwrap_err();
        assert!(e.is::<StoreFull>(), "{e}");
        // Neither the manual ones nor the junk was touched.
        assert_eq!(files(&dir), 3);
    }

    #[test]
    fn a_full_store_gives_up_its_oldest_automatic_checkpoint() {
        let (dir, mut store) = temp_store();
        store.max_records = 4;
        store.automatic_keep = 2;
        let new_sid = SessionId::new();
        let put = |origin, days| {
            let cp = add(&store, origin, SessionId::new(), "old", vec![]).unwrap();
            age(&store, cp.id, days);
            cp.id
        };
        // The oldest file of all is manual; it stays.
        let manual = put(CheckpointOrigin::Manual, 20);
        let oldest = put(CheckpointOrigin::Automatic, 9);
        let older = put(CheckpointOrigin::Automatic, 8);
        let newer = put(CheckpointOrigin::Automatic, 7);

        let first = add(&store, CheckpointOrigin::Manual, new_sid, "m", vec![]).unwrap();
        assert!(store.load(oldest).is_err());
        store.load(older).unwrap();
        assert_eq!(files(&dir), 4);
        let second = add(&store, CheckpointOrigin::Automatic, new_sid, "a", vec![]).unwrap();
        assert!(store.load(older).is_err());
        assert_eq!(files(&dir), 4);
        for id in [manual, newer, first.id, second.id] {
            store.load(id).unwrap();
        }
    }

    #[test]
    fn a_session_with_its_full_share_replaces_its_own_oldest() {
        let (dir, mut store) = temp_store();
        store.max_records = 3;
        store.automatic_keep = 2;
        let (sid, other) = (SessionId::new(), SessionId::new());
        let put = |sid, days| {
            let cp = add(&store, CheckpointOrigin::Automatic, sid, "a", vec![]).unwrap();
            age(&store, cp.id, days);
            cp.id
        };
        let others = put(other, 9);
        let own_old = put(sid, 8);
        let own_new = put(sid, 7);

        add(&store, CheckpointOrigin::Automatic, sid, "a", vec![]).unwrap();
        assert!(store.load(own_old).is_err());
        store.load(own_new).unwrap();
        store.load(others).unwrap();
        // A manual one does not count against the share: the oldest of all goes.
        add(&store, CheckpointOrigin::Manual, sid, "m", vec![]).unwrap();
        assert!(store.load(others).is_err());
        assert_eq!(files(&dir), 3);
    }

    #[test]
    fn a_staged_record_is_recovered_or_removed() {
        let (dir, mut store) = temp_store();
        store.max_records = 2;
        let sid = SessionId::new();
        let stage = |id: CheckpointId| {
            let path = store.dir.join(format!("{id}.json"));
            fs::rename(&path, path.with_extension("staged")).unwrap();
        };
        let ids: Vec<_> = (0..2)
            .map(|_| {
                add(&store, CheckpointOrigin::Manual, sid, "m", vec![])
                    .unwrap()
                    .id
            })
            .collect();
        // Its victim was gone already: the new record takes the free place.
        stage(ids[1]);
        store.recover_staged().unwrap();
        store.load(ids[1]).unwrap();
        // Nothing was removed yet: the staged record goes.
        stage(ids[1]);
        add(&store, CheckpointOrigin::Manual, sid, "m", vec![]).unwrap();
        store.recover_staged().unwrap();
        assert!(store.load(ids[1]).is_err());
        assert_eq!(files(&dir), 2);
    }

    #[test]
    fn a_full_store_runs_retention_first_and_keeps_to_its_limit() {
        let (dir, mut store) = temp_store();
        store.automatic_keep = 2;
        let sid = SessionId::new();
        let ids: Vec<_> = (1..=4)
            .map(|_| {
                add(&store, CheckpointOrigin::Automatic, sid, "a", vec![])
                    .unwrap()
                    .id
            })
            .collect();
        // Over the limit, as after an upgrade: retention alone makes the room.
        store.max_records = 3;
        add(&store, CheckpointOrigin::Manual, sid, "m", vec![]).unwrap();
        assert_eq!(files(&dir), 3);
        assert!(store.load(ids[0]).is_err() && store.load(ids[1]).is_err());
    }

    #[test]
    fn concurrent_creates_never_exceed_the_limit() {
        let (dir, mut store) = temp_store();
        store.max_records = 3;
        let start = std::sync::Barrier::new(8);
        let saved = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        let sid = SessionId::new();
                        add(&store, CheckpointOrigin::Manual, sid, "m", vec![]).is_ok()
                    })
                })
                .collect();
            threads
                .into_iter()
                .map(|t| t.join().unwrap())
                .filter(|ok| *ok)
                .count()
        });
        assert_eq!((saved, files(&dir)), (3, 3));
    }

    #[test]
    fn background_retention_expires_only_old_automatic_checkpoints() {
        let (_dir, store) = temp_store();
        let sid = SessionId::new();
        let old = add(&store, CheckpointOrigin::Automatic, sid, "auto", vec![]).unwrap();
        let young = add(&store, CheckpointOrigin::Automatic, sid, "auto", vec![]).unwrap();
        let manual = add(&store, CheckpointOrigin::Manual, sid, "m", vec![]).unwrap();
        age(&store, young.id, 29);
        age(&store, manual.id, 400);
        assert_eq!(store.gc_automatic(10).unwrap().removed, 0);
        // Changed since the last pass: it has to be read again.
        age(&store, old.id, 31);
        assert_eq!(store.gc_automatic(10).unwrap().removed, 1);
        assert!(store.load(old.id).is_err());
        store.load(young.id).unwrap();
        store.load(manual.id).unwrap();
    }

    #[test]
    fn keep_zero_removes_no_automatic_checkpoint() {
        let (dir, mut store) = temp_store();
        store.max_records = 2;
        let sid = SessionId::new();
        for _ in 0..2 {
            let cp = add(&store, CheckpointOrigin::Automatic, sid, "auto", vec![]).unwrap();
            age(&store, cp.id, 400);
        }
        assert_eq!(store.gc_automatic(0).unwrap().removed, 0);
        let e = add(&store, CheckpointOrigin::Automatic, sid, "auto", vec![]).unwrap_err();
        assert!(e.is::<StoreFull>(), "{e}");
        let e = add(&store, CheckpointOrigin::Manual, sid, "m", vec![]).unwrap_err();
        assert!(e.to_string().contains("checkpoint gc --keep N"), "{e}");
        assert_eq!(files(&dir), 2);
    }
}
