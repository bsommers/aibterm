//! Ties a session to one conversation of its agent, so that a restart continues
//! that conversation and never another session's.
//!
//! `claude`, `grok`, `pi` and `opencode` accept an id chosen by the caller, so the
//! session gets one at launch. `codex` and `agy` choose their own; it is read from
//! the files the running program holds open. The file layouts were checked against `claude` 2.1.358,
//! `grok` 2.0.31, `pi` 1.5.0, `opencode` 2.6.5, `codex` 0.180.0 and `agy` 1.6.6.
//! Every reader treats a layout it does not recognise as "not known".

use crate::{
    cli_supports_flag, is_valid_resume_id, sort_args, Cli, Registry, ResumePlan, AGY, CLAUDE,
    CODEX, GROK, OPENCODE, PI,
};
use aibterm_core::{HarnessKind, HarnessOpts};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::io::{BufRead, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Variables that choose where an agent keeps its account and conversations. They
/// hold paths, and a restart without them would use another account, so they are
/// saved with a session. An empty value says that the variable was not set: the
/// program is then started without it, whatever the daemon has.
pub const STATE_DIR_VARS: &[&str] = &[
    "CLAUDE_CONFIG_DIR",
    "CLAUDE_CODE_TMPDIR",
    "CODEX_HOME",
    "GROK_HOME",
    "PI_CODING_AGENT_DIR",
    "OPENCODE_CONFIG",
    "OPENCODE_CONFIG_DIR",
    "OPENCODE_DB",
];

type Env = [(String, String)];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    Claude,
    Codex,
    OpenCode,
    Grok,
    Agy,
    Pi,
}

impl Family {
    fn of(kind: &HarnessKind) -> Option<Self> {
        Some(match kind {
            HarnessKind::Claude | HarnessKind::ClaudeProfile(_) => Self::Claude,
            HarnessKind::Codex => Self::Codex,
            HarnessKind::OpenCode => Self::OpenCode,
            HarnessKind::Grok => Self::Grok,
            HarnessKind::Agy => Self::Agy,
            HarnessKind::Pi => Self::Pi,
            _ => return None,
        })
    }

    fn cli(self) -> &'static Cli {
        match self {
            Self::Claude => &CLAUDE,
            Self::Codex => &CODEX,
            Self::OpenCode => &OPENCODE,
            Self::Grok => &GROK,
            Self::Agy => &AGY,
            Self::Pi => &PI,
        }
    }

    /// The option that starts a conversation under a chosen id, and the text of
    /// `--help` that shows it.
    fn pin(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Claude | Self::Grok | Self::Pi => Some(("--session-id", "--session-id")),
            // An earlier `opencode` only continues existing sessions.
            Self::OpenCode => Some(("--session", "create if it does not exist")),
            Self::Codex | Self::Agy => None,
        }
    }

    /// The variables that choose this agent's own directory.
    fn state_vars(self) -> &'static [&'static str] {
        match self {
            Self::Claude => &["CLAUDE_CONFIG_DIR"],
            Self::Codex => &["CODEX_HOME"],
            Self::Grok => &["GROK_HOME"],
            Self::Pi => &["PI_CODING_AGENT_DIR"],
            Self::OpenCode => &["OPENCODE_CONFIG", "OPENCODE_CONFIG_DIR", "OPENCODE_DB"],
            Self::Agy => &[],
        }
    }

    fn new_id(self) -> String {
        let uuid = uuid::Uuid::new_v4();
        match self {
            Self::OpenCode => format!("ses_{}", &uuid.simple().to_string()[..26]),
            _ => uuid.to_string(),
        }
    }

    /// Options, each followed by an id, that open a conversation.
    fn openers(self) -> &'static [&'static str] {
        match self {
            Self::Claude => &["--session-id", "--resume", "-r"],
            Self::Grok => &["--session-id", "-s", "--resume", "-r"],
            Self::Pi => &["--session-id", "--session"],
            Self::OpenCode => &["--session", "-s"],
            Self::Codex => &["resume"],
            Self::Agy => &["--conversation", "--resume", "-r"],
        }
    }

    /// Options that select a conversation: with one of these no id is chosen.
    fn selects(self, name: &str) -> bool {
        self.openers().contains(&name)
            || matches!(
                name,
                "-c" | "--continue"
                    | "--fork"
                    | "--fork-session"
                    | "--from-pr"
                    | "--teleport"
                    | "--no-session"
            )
            || (self == Self::Pi && matches!(name, "-r" | "--resume"))
    }

    /// Options of a run that answers and exits. Such a run is repeated as it was:
    /// continuing its conversation without the prompt would do nothing.
    fn one_shot(self) -> &'static [&'static str] {
        match self {
            Self::Claude => &["-p", "--print"],
            Self::Grok => &["-p", "--single", "--prompt-file", "--prompt-json"],
            Self::Pi => &["-p", "--print", "--mode", "--export", "--list-models"],
            Self::Agy => &["-p", "--p", "-print", "--print", "-prompt", "--prompt"],
            Self::Codex | Self::OpenCode => &[],
        }
    }

    fn is_interactive(self, args: &[String]) -> bool {
        !args.iter().take_while(|a| *a != "--").any(|a| {
            let name = a.split('=').next().unwrap_or(a);
            self.one_shot().contains(&name)
        }) && sort_args(self.cli(), args).is_ok()
    }
}

fn var(env: &Env, name: &str) -> Option<PathBuf> {
    let named = env.iter().rev().find(|(k, _)| k == name);
    match named {
        Some((_, v)) => Some(PathBuf::from(v)),
        None => std::env::var_os(name).map(PathBuf::from),
    }
    .filter(|p| p.is_absolute())
}

/// Where the agent keeps its conversations.
fn state_dir(family: Family, env: &Env) -> Option<PathBuf> {
    let home = || var(env, "HOME");
    match family {
        Family::Claude => var(env, "CLAUDE_CONFIG_DIR").or_else(|| Some(home()?.join(".claude"))),
        Family::Codex => var(env, "CODEX_HOME").or_else(|| Some(home()?.join(".codex"))),
        Family::Grok => var(env, "GROK_HOME").or_else(|| Some(home()?.join(".grok"))),
        Family::Pi => var(env, "PI_CODING_AGENT_DIR").or_else(|| Some(home()?.join(".pi/agent"))),
        Family::Agy => Some(home()?.join(".gemini/antigravity-cli")),
        Family::OpenCode => None,
    }
}

/// The `claude-<name>` harnesses whose directory `~/.claude-<name>` has been used.
pub(crate) fn claude_profiles() -> Vec<HarnessKind> {
    let Some(home) = var(&[], "HOME") else {
        return Vec::new();
    };
    let mut found: Vec<String> = subdirs(&home)
        .filter(|dir| dir.join("projects").is_dir() || dir.join(".claude.json").is_file())
        .filter_map(|dir| {
            let name = dir.file_name()?.to_str()?.strip_prefix('.')?.to_string();
            HarnessKind::ClaudeProfile(name.clone())
                .claude_profile()
                .is_some()
                .then_some(name)
        })
        .collect();
    found.sort();
    found.into_iter().map(HarnessKind::ClaudeProfile).collect()
}

fn subdirs(dir: &Path) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.is_dir())
}

/// Whether the agent has saved this conversation. An id under which nothing was
/// said yet cannot be resumed. True where that cannot be told and does not matter.
fn is_saved(family: Family, args: &[String], env: &Env, id: &str) -> bool {
    if id.contains(['/', '\\']) {
        return false;
    }
    let Some(dir) = state_dir(family, env) else {
        return true;
    };
    match family {
        Family::Claude => {
            let file = format!("{id}.jsonl");
            subdirs(&dir.join("projects")).any(|p| p.join(&file).is_file())
        }
        // The second place is that of the "unified" `grok`.
        Family::Grok => {
            subdirs(&dir.join("sessions")).any(|p| p.join(id).is_dir())
                || dir.join("agent-host/sessions").join(id).is_dir()
        }
        Family::Agy => dir.join("conversations").join(format!("{id}.db")).is_file(),
        Family::Pi => {
            let end = format!("_{id}.jsonl");
            args.iter().any(|a| a == "--session-dir")
                || subdirs(&dir.join("sessions")).any(|p| {
                    std::fs::read_dir(p)
                        .into_iter()
                        .flatten()
                        .flatten()
                        .any(|f| f.file_name().to_string_lossy().ends_with(&end))
                })
        }
        // `codex` ids are only ever learned from a saved conversation, and
        // `opencode` continues or creates with the same option.
        Family::Codex | Family::OpenCode => true,
    }
}

/// Whether these arguments start a copy of a conversation.
fn is_fork(family: Family, args: &[String]) -> bool {
    match family {
        Family::Codex => args.first().is_some_and(|a| a == "fork"),
        _ => args.iter().take_while(|a| *a != "--").any(|a| {
            matches!(
                a.split('=').next().unwrap_or(a),
                "--fork-session" | "--fork"
            )
        }),
    }
}

/// The valid id that follows one of `options`.
fn id_after(args: &[String], options: &[&str]) -> Option<String> {
    let at = args.iter().position(|a| options.contains(&a.as_str()))?;
    args.get(at + 1)
        .filter(|id| is_valid_resume_id(id))
        .cloned()
}

/// Splits off the option that opens a conversation, where a launch or a resume
/// puts it: first, or for `claude` and `opencode` last.
fn split_opener(family: Family, args: &[String]) -> (Option<String>, Vec<String>) {
    let opens = |at: usize| {
        let id = args.get(at + 1)?;
        (family.openers().contains(&args[at].as_str()) && is_valid_resume_id(id))
            .then(|| id.clone())
    };
    // A copy has another id than the conversation it names.
    if is_fork(family, args) {
        return (None, args.to_vec());
    }
    let attached = args.first().and_then(|a| a.split_once('='));
    if let Some((_, id)) = attached.filter(|(name, id)| {
        name.starts_with("--") && family.openers().contains(name) && is_valid_resume_id(id)
    }) {
        return (Some(id.to_string()), args[1..].to_vec());
    }
    if args.len() < 2 {
        return (None, args.to_vec());
    }
    if let Some(id) = opens(0) {
        return (Some(id), args[2..].to_vec());
    }
    if matches!(family, Family::Claude | Family::OpenCode) && !args.iter().any(|a| a == "--") {
        let end = args.len() - 2;
        if let Some(id) = opens(end) {
            return (Some(id), args[..end].to_vec());
        }
    }
    (None, args.to_vec())
}

/// The arguments without the option that opens the latest conversation, if they
/// have it. By the time of a restart, the latest can be another session's.
fn without_latest(family: Family, args: &[String]) -> Option<Vec<String>> {
    if family == Family::Codex {
        let latest = args.first().is_some_and(|a| a == "resume")
            && args.get(1).is_some_and(|a| a == "--last");
        return latest.then(|| args[2..].to_vec());
    }
    let latest = |a: &str| matches!(a, "-c" | "--continue");
    let sorted = sort_args(family.cli(), args).ok()?;
    if is_fork(family, args) || !sorted.dropped.iter().any(|name| latest(name)) {
        return None;
    }
    let mut args = args.to_vec();
    args.remove(args.iter().position(|a| latest(a))?);
    Some(args)
}

/// What to start for a harness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
    pub resume_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryMode {
    /// The session's program has ended and is started again, with nobody watching.
    Restart,
    /// A checkpoint becomes a new session. `in_use`: a live session has the
    /// checkpoint's conversation, so the new one gets a copy.
    Restore { in_use: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recovery {
    pub plan: ResumePlan,
    /// The conversation of the started session, where it is known.
    pub resume_id: Option<String>,
}

impl Registry {
    /// Whether sessions of this harness are tied to a conversation.
    pub fn has_conversations(kind: &HarnessKind) -> bool {
        Family::of(kind).is_some()
    }

    /// As [`Registry::resolve_spawn`], and gives the session its own conversation
    /// and account. Runs the program's `--help`, so it can take seconds.
    pub fn prepare_launch(&self, kind: &HarnessKind, opts: &HarnessOpts) -> Result<Launch, String> {
        let (program, args, cwd) = self.resolve_spawn(kind, opts)?;
        let mut launch = Launch {
            program,
            args,
            cwd,
            env: opts.env.clone(),
            resume_id: opts.agent_meta.resume_id.clone(),
        };
        if let HarnessKind::ClaudeProfile(name) = kind {
            let dir = kind
                .claude_profile()
                .and_then(|profile| {
                    Some(var(&launch.env, "HOME")?.join(format!(".claude-{profile}")))
                })
                .ok_or_else(|| format!("invalid claude profile `{name}`"))?;
            if !dir.is_dir() {
                return Err(format!(
                    "harness not available: {name} (no directory {})",
                    dir.display()
                ));
            }
            launch.env.retain(|(k, _)| k != "CLAUDE_CONFIG_DIR");
            let dir = dir.display().to_string();
            launch.env.push(("CLAUDE_CONFIG_DIR".into(), dir));
        }
        let Some(family) = Family::of(kind) else {
            return Ok(launch);
        };
        // The daemon may be started again from another environment.
        for name in STATE_DIR_VARS {
            if !launch.env.iter().any(|(k, _)| k == name) {
                if let Ok(value) = std::env::var(name) {
                    launch.env.push(((*name).into(), value));
                } else if family.state_vars().contains(name) {
                    launch.env.push(((*name).into(), String::new()));
                }
            }
        }
        if family == Family::Codex {
            show_conversation(&launch.program, &mut launch.args);
        }
        if launch.resume_id.is_some() {
            return Ok(launch);
        }
        if let (Some(id), _) = split_opener(family, &launch.args) {
            launch.resume_id = Some(id);
            return Ok(launch);
        }
        if is_fork(family, &launch.args) {
            launch.resume_id = id_after(&launch.args, &["--session-id"]);
            return Ok(launch);
        }
        let Some((option, shown)) = family.pin() else {
            return Ok(launch);
        };
        let selects = sort_args(family.cli(), &launch.args)
            .map_or(true, |s| s.dropped.iter().any(|name| family.selects(name)));
        if selects && family.is_interactive(&launch.args) {
            launch.resume_id = id_after(&launch.args, family.openers());
        }
        if selects
            || !family.is_interactive(&launch.args)
            || !cli_supports_flag(&launch.program.display().to_string(), shown)
        {
            return Ok(launch);
        }
        let id = family.new_id();
        launch.args.splice(0..0, [option.to_string(), id.clone()]);
        launch.resume_id = Some(id);
        Ok(launch)
    }

    /// How to start the program of a saved session again: in its own conversation
    /// if that is known and was saved, otherwise as it was started.
    pub fn recover(
        &self,
        kind: Option<&HarnessKind>,
        argv: &[String],
        env: &Env,
        resume_id: Option<&str>,
        mode: RecoveryMode,
    ) -> Result<Recovery, String> {
        self.recover_with_probe(kind, argv, env, resume_id, mode, cli_supports_flag)
    }

    pub fn recover_with_probe(
        &self,
        kind: Option<&HarnessKind>,
        argv: &[String],
        env: &Env,
        resume_id: Option<&str>,
        mode: RecoveryMode,
        probe: impl Fn(&str, &str) -> bool,
    ) -> Result<Recovery, String> {
        let restart = mode == RecoveryMode::Restart;
        let as_it_was = || ResumePlan {
            program: argv.first().cloned().unwrap_or_default(),
            args: argv.iter().skip(1).cloned().collect(),
            strategy: "relaunch".into(),
            warning: None,
        };
        let family = kind.and_then(Family::of);
        let args = argv.get(1..).unwrap_or_default();
        let (mut opened, mut rest) = match family {
            Some(family) => split_opener(family, args),
            None => (None, Vec::new()),
        };
        if let Some(family) = family.filter(|family| is_fork(*family, args)) {
            let pinned = id_after(args, &["--session-id"]);
            let own = resume_id
                .map(str::to_string)
                .filter(|id| is_valid_resume_id(id))
                .or_else(|| pinned.clone());
            let made = own
                .as_deref()
                .is_some_and(|id| is_saved(family, args, env, id));
            if !made && (own.is_none() || own == pinned) {
                // The copy was never saved: make it again, not its original.
                let mut plan = as_it_was();
                plan.strategy = "fork-again".into();
                let mut resume_id = own;
                if let (Some(id), RecoveryMode::Restore { in_use: true }) = (&mut resume_id, mode) {
                    let new_id = family.new_id();
                    for arg in plan.args.iter_mut().filter(|arg| *arg == id) {
                        arg.clone_from(&new_id);
                    }
                    *id = new_id;
                }
                return Ok(Recovery { plan, resume_id });
            }
            // From here on it is a conversation like any other.
            opened = own;
            if family == Family::Codex {
                rest = args.get(2..).unwrap_or_default().to_vec();
            }
            if let Ok(sorted) = sort_args(family.cli(), &rest) {
                rest = sorted.kept;
            }
        }
        let resume_id = resume_id.filter(|id| !id.is_empty()).or(opened.as_deref());
        let known = |plan| {
            Ok(Recovery {
                plan,
                resume_id: resume_id.map(str::to_string),
            })
        };
        // As it was, but never the latest conversation of whichever session.
        let start_over = |family: Family| {
            let mut plan = as_it_was();
            let Some(args) = without_latest(family, args).filter(|_| restart) else {
                return known(plan);
            };
            plan.args = args;
            plan.warning = Some(
                "the agent's conversation is not known, so it starts a new one instead of \
                 continuing the latest"
                    .into(),
            );
            let pin = family
                .pin()
                .filter(|(_, shown)| probe(&plan.program, shown));
            let resume_id = pin.map(|(option, _)| {
                let id = family.new_id();
                plan.args.splice(0..0, [option.to_string(), id.clone()]);
                id
            });
            Ok(Recovery { plan, resume_id })
        };
        let (Some(family), Some(id)) = (family, resume_id.filter(|id| is_valid_resume_id(id)))
        else {
            if restart {
                return family.map_or_else(|| known(as_it_was()), start_over);
            }
            return known(self.resolve_resume_with_probe(kind, argv, resume_id, probe));
        };

        // Nobody is there to see that restrictions were left out.
        if restart && (self.directory_gone || !family.is_interactive(&rest)) {
            return known(as_it_was());
        }
        if !is_saved(family, &rest, env, id) && (restart || opened.is_some()) {
            let created = args.iter().any(|a| {
                let name = a.split('=').next().unwrap_or(a);
                name == "--session-id" || (family == Family::Grok && name == "-s")
            });
            // A path, a title or a part of an id, which only the agent can look up.
            if opened.as_deref() == Some(id) && !created && !is_fork(family, args) {
                if mode == (RecoveryMode::Restore { in_use: true }) {
                    return Err(format!(
                        "conversation {id} is open in a running session and cannot be copied; \
                         end that session first"
                    ));
                }
                return known(as_it_was());
            }
            // Nothing was said under this id: start again, prompt included.
            let Some((option, _)) = family.pin().filter(|_| opened.is_some()) else {
                return start_over(family);
            };
            let id = match mode {
                RecoveryMode::Restore { in_use: true } => family.new_id(),
                _ => id.to_string(),
            };
            let mut plan = as_it_was();
            plan.args = rest;
            plan.args.splice(0..0, [option.to_string(), id.clone()]);
            plan.strategy = "same-conversation-unused".into();
            return Ok(Recovery {
                plan,
                resume_id: Some(id),
            });
        }

        let mut saved = vec![argv.first().cloned().unwrap_or_default()];
        saved.extend(rest);
        // It was opened by id before, so the options exist.
        let probe = |program: &str, flag: &str| opened.is_some() || probe(program, flag);
        let mut plan = self.resolve_resume_with_probe(kind, &saved, Some(id), probe);
        if plan.strategy == "relaunch-fallback" || mode != (RecoveryMode::Restore { in_use: true })
        {
            return known(plan);
        }

        // Two programs must not write to one conversation.
        // `grok` takes no id for a copy; it is found while the copy runs.
        let new_id = matches!(family, Family::Claude | Family::Pi).then(|| family.new_id());
        let at = plan
            .args
            .iter()
            .position(|a| a == id)
            .ok_or("the resume plan does not name its conversation")?;
        match family {
            Family::Claude => plan.args.push("--fork-session".into()),
            Family::Grok => plan.args.insert(at + 1, "--fork-session".into()),
            Family::Codex => plan.args[at - 1] = "fork".into(),
            Family::Pi => plan.args[at - 1] = "--fork".into(),
            Family::Agy | Family::OpenCode => {
                return Err(format!(
                    "conversation {id} is open in a running session, and {} cannot copy a \
                     conversation; end that session first",
                    kind.map_or("the agent", HarnessKind::as_str)
                ))
            }
        }
        if let Some(new_id) = &new_id {
            let pin = ["--session-id".to_string(), new_id.clone()];
            match family {
                Family::Claude => plan.args.extend(pin),
                _ => drop(plan.args.splice(at + 1..at + 1, pin)),
            }
        }
        plan.strategy.push_str("-fork");
        Ok(Recovery {
            plan,
            resume_id: new_id,
        })
    }
}

/// `codex` shows which conversation it has open only when it runs without its
/// shared background server. Only Linux can read it.
fn show_conversation(program: &Path, args: &mut Vec<String>) {
    let named = args.first().is_some_and(|a| a == "resume" || a == "fork")
        && args.get(1).is_some_and(|id| is_valid_resume_id(id));
    let at = if named { 2 } else { 0 };
    let decided = args.iter().any(|a| {
        matches!(
            a.split('=').next().unwrap_or(a),
            "--no-daemon" | "--remote" | "--cloud"
        )
    });
    if cfg!(target_os = "linux")
        && !decided
        && Family::Codex.is_interactive(&args[at..])
        && cli_supports_flag(&program.display().to_string(), "--no-daemon")
    {
        args.insert(at, "--no-daemon".into());
    }
}

/// A running session, as far as finding its conversation needs it.
#[derive(Debug, Clone)]
pub struct Pane {
    pub kind: HarnessKind,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub pid: Option<u32>,
    pub started: SystemTime,
}

/// Clocks of file systems are coarser than the one a start is timed with.
const CLOCK_SLACK: Duration = Duration::from_secs(2);

/// The conversation the program of `pane` has open now, if the agent's files say so
/// without doubt.
pub fn discover(pane: &Pane) -> Option<String> {
    let family = Family::of(&pane.kind)?;
    let dir = state_dir(family, &pane.env)?;
    let id = match family {
        Family::Claude => claude_conversation(&dir, pane),
        Family::Grok => grok_conversation(&dir, pane),
        Family::Agy => agy_conversation(&dir, pane.pid?),
        Family::Codex => codex_conversation(&dir, pane.pid?),
        Family::Pi | Family::OpenCode => None,
    }?;
    // Until a copy is made, the program can show the conversation it copies.
    let original = is_fork(family, &pane.args)
        .then(|| id_after(&pane.args, &["fork", "--resume", "-r"]))
        .flatten();
    (is_valid_resume_id(&id) && original.as_ref() != Some(&id)).then_some(id)
}

fn read_json(file: &Path, max: u64) -> Option<Value> {
    let mut text = Vec::new();
    std::fs::File::open(file)
        .ok()?
        .take(max)
        .read_to_end(&mut text)
        .ok()?;
    serde_json::from_slice(&text).ok()
}

/// `claude` keeps `sessions/<pid>.json` up to date while it runs.
fn claude_conversation(dir: &Path, pane: &Pane) -> Option<String> {
    let pid = pane.pid?;
    let file = dir.join("sessions").join(format!("{pid}.json"));
    let written = std::fs::metadata(&file).ok()?.modified().ok()?;
    // Left behind by an earlier process with this pid.
    if written + CLOCK_SLACK < pane.started {
        return None;
    }
    let entry = read_json(&file, 256 * 1024)?;
    (entry["pid"].as_u64() == Some(pid.into()))
        .then(|| entry["sessionId"].as_str())?
        .map(str::to_string)
}

fn grok_conversation(dir: &Path, pane: &Pane) -> Option<String> {
    let pid = u64::from(pane.pid?);
    let open = read_json(&dir.join("active_sessions.json"), 8 * 1024 * 1024)?;
    let mut ids = open.as_array()?.iter().filter(|entry| {
        entry["pid"].as_u64() == Some(pid)
            && time(&entry["opened_at"]).is_some_and(|t| t + CLOCK_SLACK >= pane.started)
    });
    let id = ids.next()?["session_id"].as_str()?.to_string();
    ids.next().is_none().then_some(id)
}

fn time(value: &Value) -> Option<SystemTime> {
    let time = DateTime::parse_from_rfc3339(value.as_str()?).ok()?;
    Some(time.with_timezone(&Utc).into())
}

/// `agy` holds `presence/<id>.lock` open. Only Linux shows that without help.
fn agy_conversation(dir: &Path, pid: u32) -> Option<String> {
    let presence = dir.join("presence");
    let presence = presence.canonicalize().unwrap_or(presence);
    let mut ids: Vec<String> = open_files(pid)
        .into_iter()
        .filter(|file| file.parent() == Some(&presence))
        .filter_map(|file| {
            Some(
                file.to_str()?
                    .strip_suffix(".lock")?
                    .rsplit('/')
                    .next()?
                    .into(),
            )
        })
        .collect();
    ids.sort();
    ids.dedup();
    (ids.len() == 1).then(|| ids.remove(0))
}

/// The id in the first line of a `codex` conversation file. `None` for a subagent
/// or an `exec` run, which are never a session's own conversation.
fn rollout_id(file: &Path) -> Option<String> {
    let mut line = Vec::new();
    let file = std::fs::File::open(file).ok()?;
    std::io::BufReader::new(file.take(4 * 1024 * 1024))
        .read_until(b'\n', &mut line)
        .ok()?;
    let meta: Value = serde_json::from_slice(&line).ok()?;
    let meta = &meta["payload"];
    if meta["thread_source"] != "user" || meta["source"] == "exec" {
        return None;
    }
    meta["id"].as_str().map(str::to_string)
}

/// `codex --no-daemon` holds the files of the conversations it has used open; the
/// one written last is the current one. An installed `codex` can be a launcher
/// that runs the real program as its child.
fn codex_conversation(dir: &Path, pid: u32) -> Option<String> {
    let sessions = dir.join("sessions");
    let sessions = sessions.canonicalize().unwrap_or(sessions);
    let current = |pid: u32| {
        open_files(pid)
            .into_iter()
            .filter(|file| file.starts_with(&sessions))
            .filter_map(|file| {
                let written = std::fs::metadata(&file).ok()?.modified().ok()?;
                Some((written, rollout_id(&file)?))
            })
            .max()
            .map(|(_, id)| id)
    };
    current(pid).or_else(|| {
        let children = std::fs::read_dir(format!("/proc/{pid}/task")).ok()?;
        children
            .flatten()
            .filter_map(|task| std::fs::read_to_string(task.path().join("children")).ok())
            .flat_map(|list| {
                list.split_whitespace()
                    .filter_map(|pid| pid.parse().ok())
                    .collect::<Vec<u32>>()
            })
            .filter(|pid| {
                std::fs::read(format!("/proc/{pid}/comm")).is_ok_and(|name| name == b"codex\n")
            })
            .find_map(current)
    })
}

/// The files a process has open. None where there is no `/proc`.
fn open_files(pid: u32) -> Vec<PathBuf> {
    std::fs::read_dir(format!("/proc/{pid}/fd"))
        .into_iter()
        .flatten()
        .filter_map(|fd| std::fs::read_link(fd.ok()?.path()).ok())
        .collect()
}
