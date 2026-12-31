//! Agents that end, a daemon that is killed and a checkpoint that is restored:
//! each session must come back in its own conversation and account.
#![cfg(unix)]

mod qa_common;

use aibterm_client::Client;
use aibterm_core::*;
use qa_common::*;
use std::time::{Duration, Instant};

/// Behaves as `claude` does with ids: a used id cannot be started again, an
/// unused one cannot be resumed, and a conversation is saved with its first message.
const CLAUDE: &str = r#"
case "$1" in --help) echo ' --session-id --resume --continue'; exit 0;; esac
cfg="${CLAUDE_CONFIG_DIR:-$HOME/.claude}"; dir="$cfg/projects/-w"; mkdir -p "$dir" "$cfg/sessions"
id=; from=; fork=
while [ $# -gt 0 ]; do case "$1" in
  --session-id) id=$2; shift;;
  --resume) from=$2; shift;;
  --continue) echo GUESSED; exit 1;;
  --fork-session) fork=1;;
  *) echo "ARG $1";;
esac; shift; done
if [ -n "$from" ]; then
  [ -f "$dir/$from.jsonl" ] || { echo "No conversation found"; exit 1; }
  if [ -n "$fork" ]; then cp "$dir/$from.jsonl" "$dir/$id.jsonl"; else id=$from; fi
elif [ -f "$dir/$id.jsonl" ]; then echo "already in use"; exit 1; fi
note() { echo "{\"pid\":$$,\"sessionId\":\"$id\"}" > "$cfg/sessions/$$.json"; }
note
echo "SAID $(cat "$dir/$id.jsonl" 2>/dev/null | tr '\n' ' ')"
echo "READY $(basename "$cfg")"
while read -r word rest; do case "$word" in
  say) echo "$rest" >> "$dir/$id.jsonl"; echo "OK $rest";;
  clear) id=$rest; note; echo "CLEARED";;
  crash) exit 1;;
esac; done
"#;

struct World {
    d: Daemon,
    _bin: tempfile::TempDir,
    user: tempfile::TempDir,
}

fn world(extra: &[(&str, &str)]) -> World {
    let bin = tempfile::tempdir().unwrap();
    let user = tempfile::tempdir().unwrap();
    script(bin.path(), "claude", CLAUDE);
    for profile in ["pro", "ultra"] {
        std::fs::create_dir(user.path().join(format!(".claude-{profile}"))).unwrap();
    }
    let path = format!(
        "{}:{}",
        bin.path().display(),
        std::env::var("PATH").unwrap()
    );
    let home = user.path().display().to_string();
    let main = format!("{home}/.claude");
    let mut env = vec![
        ("PATH", path.as_str()),
        ("HOME", home.as_str()),
        ("CLAUDE_CONFIG_DIR", main.as_str()),
        ("AIBTERM_CRASH_LOOP_MAX", "50"),
    ];
    env.extend_from_slice(extra);
    World {
        d: Daemon::start_with(&env),
        _bin: bin,
        user,
    }
}

/// All sessions share one working directory: that is where conversations mix.
async fn agent(w: &World, c: &mut Client, kind: &str) -> SessionInfo {
    let r = call(
        c,
        Command::HarnessSpawn {
            kind: HarnessKind::parse(kind),
            opts: HarnessOpts {
                cwd: Some(w.user.path().display().to_string()),
                agent_meta: AgentMeta {
                    restart_policy: AgentRestartPolicy::Always,
                    ..Default::default()
                },
                ..Default::default()
            },
        },
    )
    .await;
    match r {
        CommandResult::Session(s) => {
            wait_screen(c, s.id, "READY").await;
            s
        }
        other => panic!("{other:?}"),
    }
}

async fn say(c: &mut Client, id: SessionId, text: &str) {
    write(c, id, &format!("say {text}\r")).await;
    wait_screen(c, id, &format!("OK {text}")).await;
}

async fn crash(c: &mut Client, id: SessionId) {
    let before = info(c, id).await.agent_meta.restart_count;
    write(c, id, "crash\r").await;
    let deadline = Instant::now() + LIMIT;
    while info(c, id).await.agent_meta.restart_count == before {
        assert!(Instant::now() < deadline, "not restarted");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn policy(c: &mut Client, id: SessionId, policy: AgentRestartPolicy) {
    let agent_meta = AgentMetaPatch {
        restart_policy: Some(policy),
        ..Default::default()
    };
    call(c, Command::AgentMetaUpdate { id, agent_meta }).await;
}

async fn restore(c: &mut Client, checkpoint_id: CheckpointId) -> SessionInfo {
    match call(c, Command::CheckpointRestore { checkpoint_id }).await {
        CommandResult::Session(s) => s,
        other => panic!("{other:?}"),
    }
}

async fn each_agent_keeps_its_conversation(extra: &[(&str, &str)], survives: bool) {
    let mut w = world(extra);
    let mut c = w.d.client().await;
    let mut agents = Vec::new();
    for (kind, dir, word) in [
        ("claude", ".claude", "apple"),
        ("claude", ".claude", "pear"),
        ("claude-pro", ".claude-pro", "plum"),
        ("claude-ultra", ".claude-ultra", "fig"),
    ] {
        let s = agent(&w, &mut c, kind).await;
        say(&mut c, s.id, word).await;
        agents.push((s.id, dir, word, s.agent_meta.resume_id.unwrap()));
    }
    for (id, ..) in &agents {
        crash(&mut c, *id).await;
    }
    for (id, dir, word, conversation) in &agents {
        wait_screen(&mut c, *id, &format!("SAID {word}")).await;
        wait_screen(&mut c, *id, &format!("READY {dir}")).await;
        let meta = info(&mut c, *id).await.agent_meta;
        assert_eq!(meta.resume_id.as_ref(), Some(conversation));
    }
    drop(c);
    w.d.restart(&[]);
    let mut c = w.d.client().await;
    for (id, dir, word, conversation) in &agents {
        if !survives {
            wait_screen(&mut c, *id, &format!("SAID {word}")).await;
        }
        wait_screen(&mut c, *id, &format!("READY {dir}")).await;
        let meta = info(&mut c, *id).await.agent_meta;
        assert_eq!(meta.resume_id.as_ref(), Some(conversation));
        say(&mut c, *id, "still-here").await;
    }
}

#[tokio::test]
async fn agents_in_one_directory_come_back_each_in_its_own_conversation() {
    each_agent_keeps_its_conversation(&[], false).await;
}

#[tokio::test]
async fn the_same_holds_with_the_shim_backend() {
    let shim = std::path::Path::new(env!("CARGO_BIN_EXE_aibtermd")).with_file_name("aibterm-shim");
    let shim = shim.display().to_string();
    let env = [("AIBTERM_PTY_BACKEND", "shim"), ("AIBTERM_SHIM_BIN", &shim)];
    each_agent_keeps_its_conversation(&env, true).await;
}

#[tokio::test]
async fn an_agent_that_ends_before_its_first_message_starts_again() {
    let w = world(&[]);
    let mut c = w.d.client().await;
    let s = agent(&w, &mut c, "claude").await;
    crash(&mut c, s.id).await;
    wait_screen(&mut c, s.id, "READY").await;
    say(&mut c, s.id, "first").await;
    crash(&mut c, s.id).await;
    wait_screen(&mut c, s.id, "SAID first").await;
}

#[tokio::test]
async fn a_restart_follows_the_agent_to_another_conversation() {
    let w = world(&[]);
    let mut c = w.d.client().await;
    let s = agent(&w, &mut c, "claude").await;
    say(&mut c, s.id, "old").await;
    write(&mut c, s.id, "clear 11111111-2222\r").await;
    wait_screen(&mut c, s.id, "CLEARED").await;
    say(&mut c, s.id, "new").await;
    // On request: asks the agent first, and gives the session a new id.
    let r = call(
        &mut c,
        Command::HarnessSignal {
            id: s.id,
            signal: HarnessSignal::Restart,
        },
    )
    .await;
    let CommandResult::Session(s) = r else {
        panic!("{r:?}")
    };
    wait_screen(&mut c, s.id, "SAID new").await;
    assert_eq!(s.agent_meta.resume_id.as_deref(), Some("11111111-2222"));
}

#[tokio::test]
async fn a_restored_checkpoint_continues_or_copies_but_never_shares() {
    let w = world(&[]);
    let mut c = w.d.client().await;
    let first = agent(&w, &mut c, "claude-pro").await;
    let own = first.agent_meta.resume_id.clone();
    say(&mut c, first.id, "one").await;
    let cp = checkpoint(&mut c, first.id, "cp").await;

    let copy = restore(&mut c, cp).await;
    wait_screen(&mut c, copy.id, "SAID one").await;
    wait_screen(&mut c, copy.id, "READY .claude-pro").await;
    assert!(copy.agent_meta.resume_id.is_some());
    assert_ne!(copy.agent_meta.resume_id, own);
    say(&mut c, copy.id, "two").await;
    crash(&mut c, first.id).await;
    wait_screen(&mut c, first.id, "SAID one\n").await;

    call(&mut c, Command::SessionKill { id: first.id }).await;
    let again = restore(&mut c, cp).await;
    assert_eq!(again.agent_meta.resume_id, own);
}

/// The ended session and the one restored from its checkpoint cannot both run.
#[tokio::test]
async fn an_ended_session_does_not_come_back_into_a_conversation_in_use() {
    let w = world(&[]);
    let mut c = w.d.client().await;
    let first = agent(&w, &mut c, "claude").await;
    say(&mut c, first.id, "one").await;
    let cp = checkpoint(&mut c, first.id, "cp").await;
    policy(&mut c, first.id, AgentRestartPolicy::Never).await;
    write(&mut c, first.id, "crash\r").await;
    wait_dead(&mut c, first.id).await;
    let deadline = Instant::now() + LIMIT;
    while info(&mut c, first.id).await.agent_meta.status != AgentStatus::Exited {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let second = restore(&mut c, cp).await;
    assert_eq!(second.agent_meta.resume_id, first.agent_meta.resume_id);

    let r = c
        .call(Command::HarnessSignal {
            id: first.id,
            signal: HarnessSignal::Restart,
        })
        .await;
    let text = format!("{r:?}");
    assert!(text.contains("has the conversation of session"), "{text}");
    policy(&mut c, first.id, AgentRestartPolicy::Always).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!info(&mut c, first.id).await.alive);
}

/// An agent can be switched to a conversation another session has open.
#[tokio::test]
async fn two_sessions_do_not_come_back_into_one_conversation() {
    let mut w = world(&[]);
    let mut c = w.d.client().await;
    let first = agent(&w, &mut c, "claude").await;
    let id = first.agent_meta.resume_id.clone().unwrap();
    say(&mut c, first.id, "one").await;
    let spawn = Command::HarnessSpawn {
        kind: HarnessKind::Claude,
        opts: HarnessOpts {
            args: vec!["--resume".into(), id.clone()],
            ..Default::default()
        },
    };
    let text = format!("{:?}", c.call(spawn).await);
    assert!(text.contains("has this conversation open"), "{text}");

    let second = agent(&w, &mut c, "claude").await;
    write(&mut c, second.id, &format!("clear {id}\r")).await;
    wait_screen(&mut c, second.id, "CLEARED").await;
    // Asks both agents.
    checkpoint(&mut c, second.id, "cp").await;
    assert_eq!(
        info(&mut c, second.id).await.agent_meta.resume_id,
        first.agent_meta.resume_id
    );
    drop(c);
    w.d.restart(&[]);
    let mut c = w.d.client().await;
    for s in [&first, &second] {
        wait_screen(&mut c, s.id, "SAID one").await;
    }
    let ids = [
        info(&mut c, first.id).await.agent_meta.resume_id,
        info(&mut c, second.id).await.agent_meta.resume_id,
    ];
    assert_ne!(ids[0], ids[1]);
    assert!(ids.contains(&Some(id)));
}

/// A copy keeps what was said in it, and the original gets none of it.
#[tokio::test]
async fn a_restarted_copy_stays_separate() {
    let w = world(&[]);
    let mut c = w.d.client().await;
    let first = agent(&w, &mut c, "claude").await;
    say(&mut c, first.id, "one").await;
    let cp = checkpoint(&mut c, first.id, "cp").await;
    let copy = restore(&mut c, cp).await;
    wait_screen(&mut c, copy.id, "READY").await;
    say(&mut c, copy.id, "two").await;
    for id in [copy.id, first.id] {
        crash(&mut c, id).await;
    }
    wait_screen(&mut c, copy.id, "SAID one two\n").await;
    wait_screen(&mut c, first.id, "SAID one\n").await;
}

/// The account is the one the session was started with, not the one of the shell
/// that starts the daemon again.
#[tokio::test]
async fn a_daemon_started_from_another_account_does_not_change_the_agents() {
    for backend in ["direct", "shim"] {
        let shim =
            std::path::Path::new(env!("CARGO_BIN_EXE_aibtermd")).with_file_name("aibterm-shim");
        let shim = shim.display().to_string();
        let mut w = world(&[
            ("CLAUDE_CONFIG_DIR", ""),
            ("AIBTERM_PTY_BACKEND", backend),
            ("AIBTERM_SHIM_BIN", &shim),
        ]);
        let mut c = w.d.client().await;
        let s = agent(&w, &mut c, "claude").await;
        say(&mut c, s.id, "mine").await;
        drop(c);
        let other = w.user.path().join(".claude-ultra").display().to_string();
        w.d.set_env("CLAUDE_CONFIG_DIR", &other);
        w.d.restart(&[]);
        let mut c = w.d.client().await;
        if backend == "shim" {
            crash(&mut c, s.id).await;
        }
        wait_screen(&mut c, s.id, "SAID mine").await;
    }
}

#[tokio::test]
async fn an_unknown_profile_is_refused_before_anything_starts() {
    let w = world(&[]);
    let mut c = w.d.client().await;
    let r = c
        .call(Command::HarnessSpawn {
            kind: HarnessKind::parse("claude-nobody"),
            opts: HarnessOpts::default(),
        })
        .await;
    let text = format!("{r:?}");
    assert!(text.contains(".claude-nobody"), "{text}");
    assert!(sessions(&mut c).await.is_empty());
}
