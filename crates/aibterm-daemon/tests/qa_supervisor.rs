//! Agent supervisor: restart policy and kill-versus-restart interleavings.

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
