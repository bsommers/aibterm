//! Mixed operations from many clients at once.

mod qa_common;

use aibterm_client::Client;
use aibterm_core::*;
use qa_common::*;
use std::time::Duration;

const CLIENTS: usize = 30;
const OPS: usize = 100;

fn pick(ids: &[SessionId], n: usize) -> SessionId {
    ids.get(n % ids.len().max(1))
        .copied()
        .unwrap_or_else(SessionId::new)
}

async fn worker(mut c: Client, seed: usize) {
    let mut rng = seed as u64 * 2_654_435_761 + 1;
    let mut lease: Option<MailEnvelope> = None;
    for i in 0..OPS {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        let n = (rng >> 8) as usize;
        let ids: Vec<SessionId> = sessions(&mut c).await.iter().map(|s| s.id).collect();
        let id = pick(&ids, n);
        let cmd = match rng % 14 {
            0 if ids.len() < 25 => create_cmd("/bin/sh", 40, 10),
            1 => Command::SessionKill { id },
            2 => Command::SessionWrite {
                id,
                data: format!("echo {i}\n"),
            },
            3 => Command::SessionResize {
                id,
                cols: (n % 100) as u16 + 1,
                rows: (n % 40) as u16 + 1,
                cell_width_px: 0,
                cell_height_px: 0,
            },
            4 => Command::SessionReadScreen {
                id,
                mode: ScreenMode::Styled,
                since_generation: None,
            },
            5 => Command::CheckpointCreate {
                session_id: id,
                label: "c".into(),
                agent_meta: AgentMeta::default(),
            },
            6 => Command::CheckpointGc {
                max_per_session: 2,
                max_age_secs: None,
            },
            7 => Command::LayoutAuto {
                mode: AutoLayoutMode::Grid,
            },
            8 => Command::LayoutSave {
                name: "shared".into(),
            },
            9 => Command::LayoutLoad {
                name: "shared".into(),
            },
            10 => Command::MailboxSend {
                to: AgentAddr::named("pool"),
                msg: msg("s", "b"),
            },
            11 => Command::MailboxRecv {
                agent: AgentAddr::named("pool"),
                wait_ms: Some(5),
                lease_ms: Some(600_000),
            },
            12 => match lease.take() {
                Some(e) => Command::MailboxAck {
                    id: e.id,
                    lease_token: e.lease_token,
                },
                None => Command::DaemonHealth,
            },
            _ => Command::HarnessSignal {
                id,
                signal: HarnessSignal::Restart,
            },
        };
        let is_ack = matches!(cmd, Command::MailboxAck { .. });
        let r = call(&mut c, cmd).await;
        if is_ack {
            assert_eq!(r, CommandResult::Empty);
        }
        if let CommandResult::Mail(e) = r {
            if e.lease_token.is_some() {
                lease = Some(e);
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn mixed_load_stays_consistent() {
    let d = Daemon::start();
    let mut tasks = Vec::new();
    for seed in 0..CLIENTS {
        tasks.push(tokio::spawn(worker(d.client().await, seed)));
    }
    tokio::time::timeout(Duration::from_secs(90), async {
        for t in tasks {
            t.await.expect("worker");
        }
    })
    .await
    .expect("load run hung");

    let mut c = d.client().await;
    match call(&mut c, Command::DaemonHealth).await {
        CommandResult::DaemonHealth(h) => {
            assert!(h.healthy && h.journal_ok, "{h:?}");
        }
        other => panic!("{other:?}"),
    }
    for s in sessions(&mut c).await {
        call(&mut c, Command::SessionKill { id: s.id }).await;
    }
    assert!(sessions(&mut c).await.is_empty(), "leaked sessions");
    let journal = std::fs::read_to_string(d.path().join("sessions.json")).unwrap();
    let journal: serde_json::Value = serde_json::from_str(&journal).unwrap();
    assert_eq!(journal["sessions"].as_array().map(Vec::len), Some(0));
}

#[tokio::test(flavor = "multi_thread")]
async fn layout_matches_sessions_after_concurrent_restarts() {
    let d = Daemon::start();
    let mut c = d.client().await;
    let mut ids = Vec::new();
    for _ in 0..12 {
        ids.push(shell(&mut c).await);
    }
    let mut tasks = Vec::new();
    for id in ids {
        let mut a = d.client().await;
        let mut b = d.client().await;
        tasks.push(tokio::spawn(async move {
            call(
                &mut a,
                Command::HarnessSignal {
                    id,
                    signal: HarnessSignal::Restart,
                },
            )
            .await;
        }));
        tasks.push(tokio::spawn(async move {
            call(
                &mut b,
                Command::LayoutAuto {
                    mode: AutoLayoutMode::Tile,
                },
            )
            .await;
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    let mut live: Vec<String> = sessions(&mut c)
        .await
        .iter()
        .map(|s| s.id.to_string())
        .collect();
    let mut panes: Vec<String> = match call(&mut c, Command::LayoutGet).await {
        CommandResult::Layout(l) => l.session_ids().iter().map(|i| i.to_string()).collect(),
        other => panic!("{other:?}"),
    };
    live.sort();
    panes.sort();
    assert_eq!(panes, live);
}
