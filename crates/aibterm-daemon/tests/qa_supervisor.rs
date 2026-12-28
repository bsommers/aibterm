//! Agent supervisor: restart policy.

mod qa_common;

use aibterm_core::*;
use qa_common::*;
use std::time::{Duration, Instant};

async fn wait_status(c: &mut aibterm_client::Client, id: SessionId, want: AgentStatus) {
    let deadline = Instant::now() + LIMIT;
    loop {
        let got = sessions(c).await.into_iter().find(|s| s.id == id);
        if got.as_ref().is_some_and(|s| s.agent_meta.status == want) {
            return;
        }
        assert!(Instant::now() < deadline, "never {want:?}: {got:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Invocations of a child exiting `code` under `policy` with a budget of one
/// restart, observed until the supervisor settles.
async fn invocations(policy: AgentRestartPolicy, code: i32, settled: AgentStatus) -> usize {
    let d = Daemon::start_with(&[("AIBTERM_CRASH_LOOP_MAX", "1")]);
    let mut c = d.client().await;
    let log = d.path().join("runs.log");
    let cmd = format!("echo run >> '{}'; exit {code}", log.display());
    let id = spawn_agent(&mut c, policy, cmd).await;
    wait_status(&mut c, id, settled).await;
    if settled == AgentStatus::Exited {
        // `Exited` is reported as soon as the program is dead. Wait until the
        // supervisor has seen the end, then for several of its passes
        // (500 ms each), in which a wrong restart would happen.
        wait_end_journalled(&d);
        tokio::time::sleep(Duration::from_millis(1500)).await;
    }
    runs(&log)
}

#[tokio::test]
async fn never_policy_runs_once() {
    let n = invocations(AgentRestartPolicy::Never, 1, AgentStatus::Exited).await;
    assert_eq!(n, 1);
}

#[tokio::test]
async fn failing_child_restarts_up_to_the_budget() {
    for policy in [AgentRestartPolicy::OnFailure, AgentRestartPolicy::Always] {
        let n = invocations(policy, 1, AgentStatus::CrashLoop).await;
        assert_eq!(n, 2, "{policy:?}");
    }
}

#[tokio::test]
async fn on_failure_does_not_rerun_a_successful_child() {
    let d = Daemon::start_with(&[("AIBTERM_CRASH_LOOP_MAX", "1")]);
    let mut c = d.client().await;
    let log = d.path().join("runs.log");
    let cmd = format!("echo run >> '{}'; exit 0", log.display());
    spawn_agent(&mut c, AgentRestartPolicy::OnFailure, cmd).await;
    let deadline = Instant::now() + LIMIT;
    while runs(&log) == 0 {
        assert!(Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Several supervisor ticks (500 ms each).
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(runs(&log), 1);
}

/// PIDs of live processes whose command line mentions `marker`.
fn procs_with(marker: &str) -> usize {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            std::fs::read(e.path().join("cmdline"))
                .is_ok_and(|b| String::from_utf8_lossy(&b).contains(marker))
        })
        .count()
}

#[tokio::test]
async fn kill_during_supervisor_restart_stays_killed() {
    const AGENTS: usize = 40;
    let d = Daemon::start();
    let mut c = d.client().await;
    let die = d.path().join("die");
    let cmd = format!(
        "while [ ! -e '{}' ]; do sleep 0.02; done; rm -f /nonexistent; exit 1",
        die.display()
    );
    let mut ids = Vec::new();
    for _ in 0..AGENTS {
        ids.push(spawn_agent(&mut c, AgentRestartPolicy::Always, cmd.clone()).await);
    }
    std::fs::write(&die, "").unwrap();
    let deadline = Instant::now() + LIMIT;
    // restart_count is bumped when the supervisor collects its jobs, before
    // any of them is respawned: kill everything the moment that is visible.
    while !sessions(&mut c)
        .await
        .iter()
        .any(|s| s.agent_meta.restart_count > 0)
    {
        assert!(Instant::now() < deadline, "no restart observed");
    }
    std::fs::remove_file(&die).unwrap();
    for id in &ids {
        let r = call(&mut c, Command::SessionKill { id: *id }).await;
        assert_eq!(r, CommandResult::Empty);
    }
    // The restarts in flight end one after the other, each stopping the
    // program it started. Nothing may be left, and nothing may come back
    // during two seconds after that.
    let deadline = Instant::now() + LIMIT + Duration::from_secs(2);
    let mut quiet_since = None;
    let left = loop {
        let back = sessions(&mut c).await.len();
        let procs = procs_with(&die.display().to_string());
        let journal = std::fs::read_to_string(d.path().join("sessions.json")).unwrap();
        let journalled = ids
            .iter()
            .filter(|id| journal.contains(&id.to_string()))
            .count();
        let left = (back, procs, journalled);
        if left != (0, 0, 0) {
            quiet_since = None;
        } else if quiet_since.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(2) {
            break left;
        }
        if Instant::now() >= deadline {
            break left;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    // Release any survivors before asserting.
    std::fs::write(&die, "").unwrap();
    assert_eq!(
        left,
        (0, 0, 0),
        "(sessions, processes, journal entries) after killing all {AGENTS}"
    );
}

#[tokio::test]
async fn on_failure_restarts_a_child_ended_by_a_signal() {
    let d = Daemon::start_with(&[("AIBTERM_CRASH_LOOP_MAX", "1")]);
    let mut c = d.client().await;
    let log = d.path().join("runs.log");
    let cmd = format!("echo run >> '{}'; kill -KILL $$", log.display());
    let id = spawn_agent(&mut c, AgentRestartPolicy::OnFailure, cmd).await;
    wait_status(&mut c, id, AgentStatus::CrashLoop).await;
    assert_eq!(runs(&log), 2);
}

/// Waits until the daemon's journal says that a program has ended.
fn wait_end_journalled(d: &Daemon) {
    let journal = d.path().join("sessions.json");
    let deadline = Instant::now() + LIMIT;
    while !std::fs::read_to_string(&journal).is_ok_and(|j| j.contains("\"ended\"")) {
        assert!(Instant::now() < deadline, "the end was never journalled");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Runs a program that exits with `code` under `policy` until the supervisor
/// has settled it, restarts the daemon (`gracefully` or after a SIGKILL) and
/// returns how often the program ran before and after, and whether the
/// session is still listed. It waits for `more` further runs; with none
/// expected it leaves a wrong run a second to show.
async fn runs_across_a_daemon_restart(
    policy: AgentRestartPolicy,
    code: i32,
    settled: AgentStatus,
    gracefully: bool,
    more: usize,
) -> (usize, usize, bool) {
    let mut d = Daemon::start_with(&[("AIBTERM_CRASH_LOOP_MAX", "1")]);
    let mut c = d.client().await;
    let log = d.path().join("runs.log");
    let cmd = format!("echo run >> '{}'; exit {code}", log.display());
    let id = spawn_agent(&mut c, policy, cmd).await;
    wait_status(&mut c, id, settled).await;
    wait_end_journalled(&d);
    let before = runs(&log);
    drop(c);
    if gracefully {
        // A program that ends just before the daemon stops is taken to have
        // been stopped with it; this one ended well before.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(d.sigterm(LIMIT), "daemon did not exit");
    }
    d.restart(&[]);
    let mut c = d.client().await;
    if more == 0 {
        // Restoring happens before the daemon serves; give a restored shell
        // time to reach its first command.
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let deadline = Instant::now() + LIMIT;
    while runs(&log) < before + more && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let listed = sessions(&mut c).await.iter().any(|s| s.id == id);
    (before, runs(&log), listed)
}

#[tokio::test]
async fn a_finished_program_is_not_run_again_when_the_daemon_restarts() {
    use AgentRestartPolicy::{Never, OnFailure};
    for (policy, code, gracefully) in [
        (Never, 0, false),
        (Never, 3, false),
        (Never, 0, true),
        (OnFailure, 0, false),
    ] {
        let got =
            runs_across_a_daemon_restart(policy, code, AgentStatus::Exited, gracefully, 0).await;
        assert_eq!(
            got,
            (1, 1, false),
            "{policy:?}, exit {code}, graceful {gracefully}"
        );
    }
}

/// The crash-loop stop belongs to the daemon run that made it: after a
/// restart the program runs again and is supervised again, so it is started
/// once by the restore and once more by the supervisor (the budget is one).
#[tokio::test]
async fn a_supervised_program_that_failed_runs_again_when_the_daemon_restarts() {
    for policy in [AgentRestartPolicy::OnFailure, AgentRestartPolicy::Always] {
        let (before, after, listed) =
            runs_across_a_daemon_restart(policy, 1, AgentStatus::CrashLoop, false, 2).await;
        assert_eq!(before, 2, "{policy:?}");
        assert!(
            after >= before + 2 && listed,
            "{policy:?}: {after} runs, listed {listed}"
        );
    }
}

/// A service manager signals the daemon and its sessions at the same moment.
/// Such a session did not finish: it must be there again after the restart.
/// (Without that rule this fails only when the daemon notices the end before
/// it writes its last journal, so a pass here is not proof by itself.)
#[tokio::test]
async fn a_session_stopped_together_with_the_daemon_comes_back() {
    let mut d = Daemon::start();
    let mut c = d.client().await;
    let pidfile = d.path().join("child.pid");
    let cmd = format!("echo $$ >> '{}'; exec sleep 600", pidfile.display());
    let id = spawn_agent(&mut c, AgentRestartPolicy::Never, cmd).await;
    let pids = || -> Vec<i32> {
        std::fs::read_to_string(&pidfile)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.trim().parse().ok())
            .collect()
    };
    let deadline = Instant::now() + LIMIT;
    while pids().is_empty() {
        assert!(Instant::now() < deadline, "the program never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    drop(c);
    // Hold the daemon still so that both signals are pending at once.
    d.signal(libc::SIGSTOP);
    unsafe { libc::kill(pids()[0], libc::SIGKILL) };
    d.signal(libc::SIGTERM);
    d.signal(libc::SIGCONT);
    assert!(d.sigterm(LIMIT), "daemon did not exit");
    d.restart(&[]);
    let mut c = d.client().await;
    let deadline = Instant::now() + LIMIT;
    while pids().len() < 2 {
        assert!(
            Instant::now() < deadline,
            "the program was not started again"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let got = info(&mut c, id).await;
    assert!(
        got.alive && got.agent_meta.status == AgentStatus::Running,
        "{got:?}"
    );
}
