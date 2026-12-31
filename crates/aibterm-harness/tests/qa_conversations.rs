//! QA: each session keeps to its own agent conversation, with stub CLIs and
//! stand-ins for the files the agents write.
#![cfg(unix)]

use aibterm_core::{HarnessKind as H, HarnessOpts};
use aibterm_harness::{discover, Launch, Pane, Recovery, RecoveryMode, Registry};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

/// `PATH` is process-wide, and serialising also avoids ETXTBSY on fresh stubs.
static SERIAL: Mutex<()> = Mutex::new(());

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("aib-conv-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir.canonicalize().unwrap())
    }
    fn write(&self, file: &str, text: &str) -> PathBuf {
        let path = self.0.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }
    /// The environment of a session whose home is this directory.
    fn env(&self) -> Vec<(String, String)> {
        let at = |name: &str| self.0.join(name).display().to_string();
        vec![
            ("HOME".into(), self.0.display().to_string()),
            ("CLAUDE_CONFIG_DIR".into(), at(".claude")),
            ("CODEX_HOME".into(), at(".codex")),
            ("GROK_HOME".into(), at(".grok")),
            ("PI_CODING_AGENT_DIR".into(), at(".pi/agent")),
        ]
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const HELP: &str = "echo ' --session-id --resume --continue --conversation resume --session or to create if it does not exist'";

fn launch_in(home: &Dir, kind: &H, args: &[&str], help: &str) -> Result<Launch, String> {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let bin = Dir::new();
    for name in ["claude", "codex", "opencode", "grok", "agy", "pi"] {
        let p = bin.write(name, &format!("#!/bin/sh\n{help}\n"));
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let old = std::env::var_os("PATH").unwrap();
    std::env::set_var("PATH", &bin.0);
    let launch = Registry::new().prepare_launch(
        kind,
        &HarnessOpts {
            args: args.iter().map(|s| s.to_string()).collect(),
            env: home.env(),
            ..Default::default()
        },
    );
    std::env::set_var("PATH", old);
    launch
}

fn launch(kind: H, args: &[&str]) -> Launch {
    launch_in(&Dir::new(), &kind, args, HELP).unwrap()
}

#[test]
fn every_launch_gets_a_conversation_of_its_own_where_the_agent_takes_an_id() {
    for (kind, option) in [
        (H::Claude, "--session-id"),
        (H::Grok, "--session-id"),
        (H::Pi, "--session-id"),
        (H::OpenCode, "--session"),
    ] {
        let a = launch(
            kind.clone(),
            &["--", "x"][..usize::from(kind != H::OpenCode) * 2],
        );
        let b = launch(kind.clone(), &[]);
        let id = a.resume_id.clone().unwrap();
        assert_eq!(a.args[..2], [option.to_string(), id.clone()], "{kind:?}");
        assert_ne!(a.resume_id, b.resume_id);
        assert_eq!(id.starts_with("ses_"), kind == H::OpenCode);
    }
    for kind in [H::Codex, H::Agy] {
        let l = launch(kind, &["--model", "m"]);
        assert_eq!((l.args.len(), l.resume_id), (2, None));
    }
}

#[test]
fn a_launch_that_selects_or_cannot_take_a_conversation_is_left_alone() {
    for (kind, args) in [
        (H::Claude, &["--continue"][..]),
        (H::Claude, &["-p", "job"]),
        (H::Claude, &["--print=x"]),
        (H::Claude, &["mcp", "list"]),
        (H::Claude, &["-cn"]),
        (H::Claude, &["--cloud"]),
        (H::Grok, &["--single", "job"]),
        (H::Grok, &["-c"]),
        (H::Pi, &["--no-session"]),
        (H::Pi, &["--mode", "rpc"]),
        (H::OpenCode, &["run", "x"]),
    ] {
        let l = launch(kind, args);
        assert_eq!(l.args, args);
        assert_eq!(l.resume_id, None, "{args:?}");
    }
    // A conversation named by the caller is the session's.
    let l = launch(H::Codex, &["resume", "abc", "-m", "x"]);
    assert_eq!(l.resume_id.as_deref(), Some("abc"));
    assert_eq!(l.args, ["resume", "abc", "-m", "x"]);
    // An agent without the option starts as before.
    let old = launch_in(&Dir::new(), &H::Claude, &[], "echo --resume").unwrap();
    assert_eq!((old.args.len(), old.resume_id), (0, None));
}

#[test]
fn a_profile_uses_its_own_account_directory() {
    let home = Dir::new();
    let kind = H::parse("claude-ultra");
    let err = launch_in(&home, &kind, &[], HELP).unwrap_err();
    assert!(err.contains(".claude-ultra"), "{err}");
    std::fs::create_dir(home.0.join(".claude-ultra")).unwrap();
    let l = launch_in(&home, &kind, &[], HELP).unwrap();
    assert!(l.program.ends_with("claude"));
    let dirs: Vec<_> = l
        .env
        .iter()
        .filter(|(k, _)| k == "CLAUDE_CONFIG_DIR")
        .collect();
    assert_eq!(dirs.len(), 1);
    assert_eq!(
        dirs[0].1,
        home.0.join(".claude-ultra").display().to_string()
    );
}

fn recover(home: &Dir, kind: H, args: &[&str], id: Option<&str>, mode: RecoveryMode) -> Recovery {
    try_recover(home, kind, args, id, mode).unwrap()
}

fn try_recover(
    home: &Dir,
    kind: H,
    args: &[&str],
    id: Option<&str>,
    mode: RecoveryMode,
) -> Result<Recovery, String> {
    let argv: Vec<String> = std::iter::once("cli")
        .chain(args.iter().copied())
        .map(String::from)
        .collect();
    Registry::new().recover_with_probe(Some(&kind), &argv, &home.env(), id, mode, |_, _| true)
}

/// A home in which every agent has saved the conversation `A`.
fn saved() -> Dir {
    let home = Dir::new();
    home.write(".claude/projects/-w/A.jsonl", "{}");
    home.write(".grok/sessions/%2Fw/A/chat_history.jsonl", "");
    home.write(
        ".pi/agent/sessions/--w--/2026-01-01T00-00-00-000Z_A.jsonl",
        "{}",
    );
    home.write(".gemini/antigravity-cli/conversations/A.db", "");
    home
}

const RESTART: RecoveryMode = RecoveryMode::Restart;
const COPY: RecoveryMode = RecoveryMode::Restore { in_use: true };

#[test]
fn a_restart_continues_the_saved_conversation_without_the_prompt() {
    let home = saved();
    let cases: &[(H, &[&str], &[&str])] = &[
        (
            H::Claude,
            &["--session-id", "A", "--model", "m", "prompt"],
            &["--model", "m", "--resume", "A"],
        ),
        (
            H::Claude,
            &["--model", "m", "--resume", "A"],
            &["--model", "m", "--resume", "A"],
        ),
        (
            H::Grok,
            &["--session-id", "A", "--sandbox", "strict", "prompt"],
            &["--resume", "A", "--sandbox", "strict"],
        ),
        (
            H::Pi,
            &["--session-id", "A", "-nt", "-xt", "bash", "prompt"],
            &["--session-id", "A", "-nt", "-xt", "bash"],
        ),
        (
            H::Codex,
            &["-s", "read-only", "-mgpt", "prompt"],
            &["resume", "A", "-s", "read-only", "-mgpt"],
        ),
        (
            H::Codex,
            &["resume", "A", "-s", "read-only"],
            &["resume", "A", "-s", "read-only"],
        ),
        (
            H::Agy,
            &["-sandbox", "--mode=plan", "-i", "prompt"],
            &["--conversation", "A", "-sandbox", "--mode=plan"],
        ),
    ];
    for (kind, args, want) in cases {
        let r = recover(&home, kind.clone(), args, Some("A"), RESTART);
        assert_eq!(r.plan.args, *want, "{kind:?} {args:?}");
        assert_eq!(r.resume_id.as_deref(), Some("A"));
    }
    home.write(".grok/agent-host/sessions/U/meta.json", "");
    let r = recover(&home, H::Grok, &["--session-id", "U"], Some("U"), RESTART);
    assert_eq!(r.plan.args, ["--resume", "U"]);
    let args = ["--session", "ses_1", "--auto", "/w"];
    let r = recover(&home, H::OpenCode, &args, Some("ses_1"), RESTART);
    assert_eq!(r.plan.args, ["/w", "--auto", "--session", "ses_1"]);
}

#[test]
fn an_unused_conversation_is_started_again_with_its_prompt() {
    let home = Dir::new();
    for kind in [H::Claude, H::Grok, H::Pi] {
        let args = ["--session-id", "B", "prompt"];
        let r = recover(&home, kind.clone(), &args, Some("B"), RESTART);
        assert_eq!(r.plan.args, args, "{kind:?}");
    }
    // After `/clear` in a used conversation the agent has another, still empty one.
    let home = saved();
    for args in [["--session-id", "A"], ["--resume", "A"]] {
        let r = recover(&home, H::Claude, &args, Some("B"), RESTART);
        assert_eq!(r.plan.args, ["--session-id", "B"]);
    }
}

#[test]
fn an_unattended_restart_never_guesses_or_drops_restrictions() {
    let home = saved();
    for (kind, args, id) in [
        (H::Claude, &["-p", "job"][..], Some("A")),
        (H::Claude, &["--model", "m"], None),
        (H::Codex, &["-s", "read-only"], None),
        (H::Codex, &["exec", "job"], Some("A")),
        (H::Agy, &["--unknown", "x", "--sandbox"], Some("A")),
        (H::Pi, &["--no-tools=1"], Some("A")),
        (H::Shell, &["-l"], None),
    ] {
        let r = recover(&home, kind.clone(), args, id, RESTART);
        assert_eq!(r.plan.args, args, "{kind:?}");
    }
}

#[test]
fn a_restart_does_not_open_whichever_conversation_is_the_latest() {
    let home = saved();
    for kind in [H::Claude, H::Pi, H::OpenCode] {
        let r = recover(&home, kind.clone(), &["-c", "--model", "m"], None, RESTART);
        let id = r.resume_id.unwrap();
        assert_eq!(r.plan.args[1..], [&id, "--model", "m"], "{kind:?}");
        assert!(r.plan.warning.is_some());
    }
    let r = recover(
        &home,
        H::Codex,
        &["resume", "--last", "-m", "x"],
        None,
        RESTART,
    );
    assert_eq!(r.plan.args, ["-m", "x"]);
    // `-c` of `codex` is a setting.
    let r = recover(&home, H::Codex, &["-c", "a=b"], None, RESTART);
    assert_eq!(r.plan.args, ["-c", "a=b"]);
}

#[test]
fn a_conversation_named_in_another_way_stays_named_that_way() {
    let home = saved();
    for args in [["--session", "/w/x.jsonl"], ["--session", "par"]] {
        let r = recover(&home, H::Pi, &args, Some(args[1]), RESTART);
        assert_eq!(r.plan.args, args);
        assert!(try_recover(&home, H::Pi, &args, Some(args[1]), COPY).is_err());
    }
    let l = launch(H::OpenCode, &["--session=ses_1", "--auto"]);
    assert_eq!(l.resume_id.as_deref(), Some("ses_1"));
    let l = launch(H::OpenCode, &["--auto", "--session", "ses_1", "/w"]);
    assert_eq!(l.resume_id.as_deref(), Some("ses_1"));
}

#[test]
fn a_conversation_in_use_is_copied() {
    let home = saved();
    let r = recover(&home, H::Claude, &["--session-id", "A"], Some("A"), COPY);
    let new = r.resume_id.unwrap();
    assert_ne!(new, "A");
    assert_eq!(
        r.plan.args,
        ["--resume", "A", "--fork-session", "--session-id", &new]
    );
    let r = recover(&home, H::Pi, &["--session-id", "A", "-nt"], Some("A"), COPY);
    let new = r.resume_id.unwrap();
    assert_eq!(r.plan.args, ["--fork", "A", "--session-id", &new, "-nt"]);
    let r = recover(&home, H::Grok, &["--session-id", "A"], Some("A"), COPY);
    assert_eq!(r.plan.args, ["--resume", "A", "--fork-session"]);
    assert_eq!(r.resume_id, None);
    let r = recover(&home, H::Codex, &["-m", "x"], Some("A"), COPY);
    assert_eq!(r.plan.args, ["fork", "A", "-m", "x"]);
    for (kind, id) in [(H::Agy, "A"), (H::OpenCode, "ses_1")] {
        let err = try_recover(&home, kind, &[], Some(id), COPY).unwrap_err();
        assert!(err.contains("open in a running session"), "{err}");
    }
}

fn pane(home: &Dir, kind: H) -> Pane {
    Pane {
        kind,
        args: vec![],
        env: home.env(),
        pid: Some(std::process::id()),
        started: SystemTime::now() - Duration::from_secs(60),
    }
}

#[test]
fn claude_and_grok_name_the_conversation_of_a_process() {
    let home = Dir::new();
    let me = std::process::id();
    let mut p = pane(&home, H::Claude);
    assert_eq!(discover(&p), None);
    home.write(
        &format!(".claude/sessions/{me}.json"),
        &format!(r#"{{"pid":{me},"sessionId":"now"}}"#),
    );
    assert_eq!(discover(&p).as_deref(), Some("now"));
    // Written before this program started: another process had the pid.
    p.started = SystemTime::now() + Duration::from_secs(60);
    assert_eq!(discover(&p), None);

    let p = pane(&home, H::Grok);
    let at = |secs: i64| (chrono::Utc::now() - chrono::Duration::seconds(secs)).to_rfc3339();
    home.write(
        ".grok/active_sessions.json",
        &format!(
            r#"[{{"session_id":"other","pid":1,"opened_at":"{0}"}},
                {{"session_id":"stale","pid":{me},"opened_at":"{1}"}},
                {{"session_id":"mine","pid":{me},"opened_at":"{0}"}}]"#,
            at(5),
            at(500)
        ),
    );
    assert_eq!(discover(&p).as_deref(), Some("mine"));
}

#[cfg(target_os = "linux")]
#[test]
fn agy_is_known_by_the_presence_file_it_holds() {
    let home = Dir::new();
    let p = pane(&home, H::Agy);
    let lock = home.write(".gemini/antigravity-cli/presence/conv-1.lock", "");
    assert_eq!(discover(&p), None);
    let held = std::fs::File::open(&lock).unwrap();
    assert_eq!(discover(&p).as_deref(), Some("conv-1"));
    let other = home.write(".gemini/antigravity-cli/presence/conv-2.lock", "");
    let _second = std::fs::File::open(other).unwrap();
    assert_eq!(discover(&p), None);
    drop(held);
}

/// A `codex` conversation file, held open as a running `codex` does.
fn rollout(home: &Dir, id: &str, by: &str) -> std::fs::File {
    let source = if by == "user" {
        "\"vscode\""
    } else {
        "{\"subagent\":{}}"
    };
    let file = home.write(
        &format!(".codex/sessions/2026/12/30/rollout-{id}.jsonl"),
        &format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"source\":{source},\
             \"thread_source\":\"{by}\"}}}}\n{{}}\n"
        ),
    );
    std::fs::File::options().append(true).open(file).unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn codex_is_known_by_the_conversation_file_it_wrote_last() {
    use std::io::Write;
    let home = Dir::new();
    let mut p = pane(&home, H::Codex);
    // Another program's conversation in the same directory is not this one's.
    drop(rollout(&home, "others", "user"));
    let _helper = rollout(&home, "helper", "subagent");
    assert_eq!(discover(&p), None);
    let mut first = rollout(&home, "first", "user");
    assert_eq!(discover(&p).as_deref(), Some("first"));
    std::thread::sleep(Duration::from_millis(30));
    let _second = rollout(&home, "second", "user");
    assert_eq!(discover(&p).as_deref(), Some("second"));
    std::thread::sleep(Duration::from_millis(30));
    first.write_all(b"{}\n").unwrap();
    assert_eq!(discover(&p).as_deref(), Some("first"));
    // A copy that has not been written yet is not its original.
    p.args = vec!["fork".into(), "first".into()];
    assert_eq!(discover(&p), None);
}

#[cfg(target_os = "linux")]
#[test]
fn codex_is_started_so_that_its_conversation_can_be_read() {
    let help = "echo ' --no-daemon'";
    let args =
        |args: &[&str], help: &str| launch_in(&Dir::new(), &H::Codex, args, help).unwrap().args;
    assert_eq!(args(&["-m", "x"], help), ["--no-daemon", "-m", "x"]);
    assert_eq!(
        args(&["resume", "A", "-m", "x"], help),
        ["resume", "A", "--no-daemon", "-m", "x"]
    );
    for given in [&["exec", "job"][..], &["--remote", "x"], &["--no-daemon"]] {
        assert_eq!(args(given, help), given);
    }
    assert_eq!(args(&["-m", "x"], "echo"), ["-m", "x"]);
}

/// A copy is restarted as itself, and never as the conversation it was made from.
#[test]
fn a_restarted_copy_never_opens_its_original() {
    let home = saved();
    for (kind, options) in [
        (H::Claude, &["--model", "m"][..]),
        (H::Pi, &["--model", "m"]),
    ] {
        let mut args = vec!["--session-id", "A"];
        args.extend(options);
        let copy = recover(&home, kind.clone(), &args, Some("A"), COPY);
        let own = copy.resume_id.clone().unwrap();
        let args: Vec<&str> = copy.plan.args.iter().map(String::as_str).collect();
        // Not saved yet: the same copy is made again, under the same id.
        let again = recover(&home, kind.clone(), &args, Some(&own), RESTART);
        assert_eq!(again.plan.args, copy.plan.args, "{kind:?}");
        assert_eq!(again.resume_id.as_ref(), Some(&own));
        // A second copy of it needs an id of its own.
        let other = recover(&home, kind.clone(), &args, Some(&own), COPY);
        assert_ne!(other.resume_id.as_ref(), Some(&own));
        assert!(!other.plan.args.contains(&own), "{kind:?}");
        // Saved: it continues, with its options and without the original.
        for file in [
            format!(".claude/projects/-w/{own}.jsonl"),
            format!(".pi/agent/sessions/w/1_{own}.jsonl"),
        ] {
            home.write(&file, "");
        }
        let next = recover(&home, kind.clone(), &args, Some(&own), RESTART);
        assert_eq!(next.resume_id.as_ref(), Some(&own));
        assert!(next.plan.args.contains(&own) && next.plan.args.contains(&"m".into()));
        for gone in ["A", "--fork", "--fork-session"] {
            assert!(!next.plan.args.contains(&gone.into()), "{:?}", next.plan);
        }
    }
    // These choose the id of the copy themselves.
    let args = ["--resume", "A", "--fork-session", "-m", "x"];
    let unknown = recover(&home, H::Grok, &args, None, RESTART);
    assert_eq!(unknown.plan.args, args);
    assert_eq!(unknown.resume_id, None);
    home.write(".grok/agent-host/sessions/B/meta.json", "");
    let known = recover(&home, H::Grok, &args, Some("B"), RESTART);
    assert_eq!(known.plan.args, ["--resume", "B", "-m", "x"]);
    let args = ["fork", "A", "--no-daemon", "-m", "x"];
    let unknown = recover(&home, H::Codex, &args, None, RESTART);
    assert_eq!(unknown.plan.args, args);
    assert_eq!(unknown.resume_id, None);
    let known = recover(&home, H::Codex, &args, Some("B"), RESTART);
    assert_eq!(known.plan.args, ["resume", "B", "--no-daemon", "-m", "x"]);
}

#[test]
fn an_account_directory_that_was_not_set_is_saved_as_not_set() {
    let bin = Dir::new();
    let env = vec![("HOME".to_string(), bin.0.display().to_string())];
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let claude = bin.write("claude", "#!/bin/sh\n");
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (path, dir) = (
        std::env::var_os("PATH").unwrap(),
        std::env::var_os("CLAUDE_CONFIG_DIR"),
    );
    std::env::set_var("PATH", &bin.0);
    std::env::remove_var("CLAUDE_CONFIG_DIR");
    let opts = HarnessOpts {
        env,
        ..Default::default()
    };
    let launch = Registry::new().prepare_launch(&H::Claude, &opts);
    std::env::set_var("PATH", path);
    if let Some(dir) = dir {
        std::env::set_var("CLAUDE_CONFIG_DIR", dir);
    }
    let unset = ("CLAUDE_CONFIG_DIR".to_string(), String::new());
    assert!(launch.unwrap().env.contains(&unset));
}
