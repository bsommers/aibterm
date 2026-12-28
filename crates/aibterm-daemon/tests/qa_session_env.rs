//! Programs started by the daemon must not inherit its tokens; a caller may
//! still name one for a program on purpose.

#![cfg(unix)]

mod qa_common;

use aibterm_core::*;
use qa_common::*;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

const ADMIN: &str = "adm-secret-value";
const SCOPED: &str = "agent:agt-secret-value";

/// A script that records its environment in `<out>/<name>`, then stays alive.
fn dumper(dir: &Path, script_name: &str, out: &Path) -> String {
    script(
        dir,
        script_name,
        &format!(
            "out='{}'/\"$(basename \"$0\")\".$$\ncase \"$1\" in --help) out=\"$out.help\";; esac\n\
             env > \"$out.tmp\" && mv \"$out.tmp\" \"$out\"\n\
             case \"$1\" in --help) echo ' --resume --continue'; exit 0;; esac\nexec sleep 30",
            out.display()
        ),
    )
}

/// Dumps written by `script_name`, waiting until there are at least `want`.
async fn dumps(out: &Path, script_name: &str, help: bool, want: usize) -> Vec<String> {
    let deadline = Instant::now() + LIMIT;
    loop {
        let found: Vec<PathBuf> = std::fs::read_dir(out)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                let n = p.file_name().unwrap().to_string_lossy().into_owned();
                n.starts_with(&format!("{script_name}."))
                    && !n.ends_with(".tmp")
                    && n.ends_with(".help") == help
            })
            .collect();
        if found.len() >= want {
            return found
                .iter()
                .map(|p| std::fs::read_to_string(p).unwrap())
                .collect();
        }
        assert!(
            Instant::now() < deadline,
            "{script_name} help={help}: {found:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
}

fn assert_no_tokens(dumps: &[String]) {
    for env in dumps {
        // Control: the dump really is the program's environment.
        assert!(env.contains("TERM_PROGRAM=aibterm") || env.contains("AIBTERM_HOME="));
        for banned in [
            "AIBTERM_TOKEN",
            "AIBTERM_SCOPED_TOKENS",
            "adm-secret-value",
            "agt-secret-value",
        ] {
            assert!(!env.contains(banned), "{banned} reached a session program");
        }
    }
}

async fn spawn(c: &mut aibterm_client::Client, cmd: Command) -> SessionId {
    match call(c, cmd).await {
        CommandResult::Session(s) => s.id,
        other => panic!("{other:?}"),
    }
}

/// Where the daemon under test gets its tokens from.
#[derive(Clone, Copy, PartialEq)]
enum Source {
    Env,
    Files,
}

async fn tokens_are_withheld(source: Source, extra: &[(&str, &str)]) {
    let bin = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    // A stand-in `claude`, so that restore runs the `--help` probe too.
    dumper(bin.path(), "claude", out.path());
    let shell_path = dumper(bin.path(), "created", out.path());
    let harness_path = dumper(bin.path(), "harness", out.path());
    let swarm_path = dumper(bin.path(), "swarm", out.path());
    let path = format!(
        "{}:{}",
        bin.path().display(),
        std::env::var("PATH").unwrap()
    );
    let token_dir = tempfile::tempdir().unwrap();
    let token_file = |name: &str, text: &str| {
        let p = token_dir.path().join(name);
        std::fs::write(&p, text).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        p.display().to_string()
    };
    let admin_file = token_file("admin", ADMIN);
    let scoped_file = token_file("scoped", SCOPED);
    let (names, mut env) = match source {
        Source::Env => (
            ["AIBTERM_TOKEN", "AIBTERM_SCOPED_TOKENS"],
            vec![("AIBTERM_TOKEN", ADMIN), ("AIBTERM_SCOPED_TOKENS", SCOPED)],
        ),
        Source::Files => (
            ["AIBTERM_TOKEN_FILE", "AIBTERM_SCOPED_TOKENS_FILE"],
            vec![
                ("AIBTERM_TOKEN_FILE", admin_file.as_str()),
                ("AIBTERM_SCOPED_TOKENS_FILE", scoped_file.as_str()),
            ],
        ),
    };
    env.push(("PATH", path.as_str()));
    env.extend_from_slice(extra);
    let mut d = Daemon::start_with(&env);
    let mut c = d.client_as(Some(ADMIN)).await;

    let shell_opts = |script: &str| HarnessOpts {
        cwd: Some(tmp()),
        args: vec!["-c".into(), format!("exec {script}")],
        ..Default::default()
    };
    spawn(&mut c, create_cmd(&shell_path, 80, 24)).await;
    assert_no_tokens(&dumps(out.path(), "created", false, 1).await);
    spawn(
        &mut c,
        Command::HarnessSpawn {
            kind: HarnessKind::Shell,
            opts: shell_opts(&harness_path),
        },
    )
    .await;
    assert_no_tokens(&dumps(out.path(), "harness", false, 1).await);

    let spec = SwarmSpec::from_toml_str(&format!(
        "[[agents]]\nid = \"a\"\nharness = \"shell\"\ncwd = \"{}\"\nargs = [\"-c\", \"exec {swarm_path}\"]",
        tmp()
    ))
    .unwrap();
    let r = call(&mut c, Command::SwarmLaunch { spec }).await;
    assert!(!is_error(&r), "{r:?}");
    assert_no_tokens(&dumps(out.path(), "swarm", false, 1).await);

    let claude = spawn(
        &mut c,
        Command::HarnessSpawn {
            kind: HarnessKind::Claude,
            opts: HarnessOpts {
                cwd: Some(tmp()),
                ..Default::default()
            },
        },
    )
    .await;
    assert_no_tokens(&dumps(out.path(), "claude", false, 1).await);
    let checkpoint = checkpoint(&mut c, claude, "env").await;
    spawn(
        &mut c,
        Command::CheckpointRestore {
            checkpoint_id: checkpoint,
        },
    )
    .await;
    assert_no_tokens(&dumps(out.path(), "claude", true, 1).await);
    assert_no_tokens(&dumps(out.path(), "claude", false, 2).await);

    let health = call(&mut c, Command::DaemonHealth).await;
    let shown = format!("{health:?}");
    assert!(
        names.iter().all(|n| shown.contains(n)) && !shown.contains("secret-value"),
        "{shown}"
    );
    for file in ["sessions.json", "checkpoints"] {
        let p = d.path().join(file);
        let files: Vec<PathBuf> = if p.is_dir() {
            std::fs::read_dir(&p)
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect()
        } else {
            vec![p]
        };
        for f in files.iter().filter(|f| f.is_file()) {
            let text = std::fs::read_to_string(f).unwrap();
            assert!(!text.contains("secret-value"), "token in {}", f.display());
        }
    }

    // A restarted daemon either re-adopts the live programs or starts them again.
    if extra.is_empty() {
        d.restart(&[]);
        assert_no_tokens(&dumps(out.path(), "created", false, 2).await);
    }
    let mut c = d.client_as(Some(ADMIN)).await;
    // Ends the programs, shim-held ones included.
    for s in sessions(&mut c).await {
        call(&mut c, Command::SessionKill { id: s.id }).await;
    }
}

#[tokio::test]
async fn session_programs_do_not_inherit_daemon_tokens() {
    tokens_are_withheld(Source::Env, &[]).await;
}

#[tokio::test]
async fn session_programs_do_not_inherit_daemon_token_files() {
    tokens_are_withheld(Source::Files, &[]).await;
}

#[tokio::test]
async fn shim_session_programs_do_not_inherit_daemon_tokens() {
    let shim = shim_bin();
    let env = [("AIBTERM_PTY_BACKEND", "shim"), ("AIBTERM_SHIM_BIN", &shim)];
    tokens_are_withheld(Source::Env, &env).await;
}

#[tokio::test]
async fn shim_session_programs_do_not_inherit_daemon_token_files() {
    let shim = shim_bin();
    let env = [("AIBTERM_PTY_BACKEND", "shim"), ("AIBTERM_SHIM_BIN", &shim)];
    tokens_are_withheld(Source::Files, &env).await;
}

fn shim_bin() -> String {
    let shim = Path::new(env!("CARGO_BIN_EXE_aibtermd")).with_file_name("aibterm-shim");
    assert!(
        shim.is_file(),
        "missing {}: run `cargo build -p aibterm-shim` first",
        shim.display()
    );
    shim.display().to_string()
}

/// A caller may hand a session a token on purpose: an entry in the request's
/// `env` is the caller's own value. It reaches the program in place of what
/// the daemon holds, and it is not written to disk.
async fn a_named_token_is_handed_over(extra: &[(&str, &str)]) {
    let bin = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let given = dumper(bin.path(), "given", out.path());
    let mut env = vec![("AIBTERM_TOKEN", ADMIN), ("AIBTERM_SCOPED_TOKENS", SCOPED)];
    env.extend_from_slice(extra);
    let d = Daemon::start_with(&env);
    let mut c = d.client_as(Some(ADMIN)).await;
    let id = spawn(
        &mut c,
        Command::HarnessSpawn {
            kind: HarnessKind::Shell,
            opts: HarnessOpts {
                cwd: Some(tmp()),
                args: vec!["-c".into(), format!("exec {given}")],
                env: vec![
                    ("AIBTERM_TOKEN".into(), "handed-over-value".into()),
                    ("AIBTERM_TOKEN_FILE".into(), "handed-over-path".into()),
                ],
                ..Default::default()
            },
        },
    )
    .await;
    let seen = dumps(out.path(), "given", false, 1).await;
    assert!(
        seen[0]
            .lines()
            .any(|l| l == "AIBTERM_TOKEN=handed-over-value"),
        "the named token did not reach the program"
    );
    assert!(
        seen[0]
            .lines()
            .any(|l| l == "AIBTERM_TOKEN_FILE=handed-over-path"),
        "the named token file did not reach the program"
    );
    assert!(
        !seen[0].contains("secret-value") && !seen[0].contains("AIBTERM_SCOPED_TOKENS"),
        "a daemon token reached the program"
    );
    let journal = d.path().join("sessions.json");
    let deadline = Instant::now() + LIMIT;
    while !std::fs::read_to_string(&journal).is_ok_and(|j| j.contains(&id.to_string())) {
        assert!(
            Instant::now() < deadline,
            "the session was never journalled"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let journalled = std::fs::read_to_string(&journal).unwrap();
    assert!(
        !journalled.contains("handed-over-value"),
        "token in journal"
    );
    call(&mut c, Command::SessionKill { id }).await;
}

#[tokio::test]
async fn a_token_named_in_a_request_reaches_the_program() {
    a_named_token_is_handed_over(&[]).await;
}

#[tokio::test]
async fn a_token_named_in_a_request_reaches_the_shim_program() {
    let shim = shim_bin();
    a_named_token_is_handed_over(&[("AIBTERM_PTY_BACKEND", "shim"), ("AIBTERM_SHIM_BIN", &shim)])
        .await;
}
