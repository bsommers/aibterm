//! Scope matrix: what every `Command` yields for each kind of token.

mod qa_common;

use aibterm_client::{Client, ConnectOpts};
use aibterm_core::*;
use qa_common::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const ENV: &[(&str, &str)] = &[
    ("AIBTERM_TOKEN", "adm-tok"),
    ("AIBTERM_SCOPED_TOKENS", "agent:agt-tok,readonly:ro-tok"),
];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Min {
    Readonly,
    Agent,
    Admin,
}

/// Documented intent: readonly observes, agent drives sessions and mail,
/// admin owns lifecycle, layout and daemon control. The exhaustive match makes
/// a new variant fail to compile until it is classified.
fn min_scope(c: &Command) -> Min {
    use Command as C;
    match c {
        C::DaemonStatus
        | C::DaemonHealth
        | C::Help
        | C::Hello { .. }
        | C::SessionList
        | C::SessionReadScreen { .. }
        | C::ScreensRead { .. }
        | C::LayoutGet
        | C::CheckpointList { .. }
        | C::HarnessList
        | C::AgentList { .. } => Min::Readonly,
        C::SessionCreate { .. }
        | C::SessionAttach { .. }
        | C::SessionWrite { .. }
        | C::SessionWriteBytes { .. }
        | C::SessionResize { .. }
        | C::SessionScroll { .. }
        | C::SessionKey { .. }
        | C::SessionMouse { .. }
        | C::SessionPaste { .. }
        | C::SessionFocus { .. }
        | C::CheckpointCreate { .. }
        | C::MailboxSend { .. }
        | C::MailboxRecv { .. }
        | C::MailboxAck { .. }
        | C::MailboxNack { .. }
        | C::MailboxDeadLetters { .. }
        | C::MailboxDeadLetterReplay { dry_run: true, .. }
        | C::AgentMetaUpdate { .. }
        | C::Ui { .. } => Min::Agent,
        C::DaemonShutdown
        | C::SessionKill { .. }
        | C::LayoutApply { .. }
        | C::LayoutSave { .. }
        | C::LayoutLoad { .. }
        | C::LayoutAuto { .. }
        | C::CheckpointRestore { .. }
        | C::CheckpointGc { .. }
        | C::MailboxDeadLetterReplay { dry_run: false, .. }
        | C::MailboxDeadLetterPurge { .. }
        | C::SwarmLaunch { .. }
        | C::HarnessSpawn { .. }
        | C::HarnessSignal { .. } => Min::Admin,
    }
}

/// One harmless instance of every variant (unknown ids, unspawnable things).
/// `DaemonShutdown` is last because admin really runs it.
fn all_commands() -> Vec<Command> {
    use Command as C;
    let id = SessionId::new();
    let agent = AgentAddr::named("nobody");
    vec![
        C::DaemonStatus,
        C::DaemonHealth,
        C::Help,
        C::Hello {
            client: "qa".into(),
        },
        C::SessionCreate {
            cwd: tmp(),
            cols: 80,
            rows: 24,
            shell: Some("/nonexistent/qa-shell".into()),
        },
        C::SessionList,
        C::SessionAttach { id },
        C::SessionKill { id },
        C::SessionWrite {
            id,
            data: "x".into(),
        },
        C::SessionWriteBytes {
            id,
            data_b64: "eA==".into(),
        },
        C::SessionReadScreen {
            id,
            mode: ScreenMode::Plain,
            since_generation: None,
        },
        C::ScreensRead { reads: vec![] },
        C::SessionResize {
            id,
            cols: 10,
            rows: 10,
            cell_width_px: 0,
            cell_height_px: 0,
        },
        C::SessionScroll {
            id,
            action: ScrollAction::Top,
        },
        C::SessionKey {
            id,
            event: TerminalKeyEvent {
                key: TermKey::A,
                action: KeyAction::Press,
                mods: KeyMods::default(),
                utf8: None,
                unshifted_codepoint: None,
                option_as_alt: false,
            },
        },
        C::SessionMouse {
            id,
            event: TerminalMouseEvent {
                action: MouseAction::Press,
                button: Some(MouseButton::Left),
                mods: KeyMods::default(),
                x_px: 1.0,
                y_px: 1.0,
                screen_width_px: 100,
                screen_height_px: 100,
                cell_width_px: 10,
                cell_height_px: 10,
                any_button_pressed: true,
            },
        },
        C::SessionPaste {
            id,
            text: "x".into(),
        },
        C::SessionFocus { id, focused: true },
        C::LayoutApply {
            layout: LayoutSpec::default(),
        },
        C::LayoutSave {
            name: "../x".into(),
        },
        C::LayoutLoad {
            name: "qa-missing".into(),
        },
        C::LayoutAuto {
            mode: AutoLayoutMode::Tile,
        },
        C::LayoutGet,
        C::CheckpointCreate {
            session_id: id,
            label: "l".into(),
            agent_meta: AgentMeta::default(),
        },
        C::CheckpointList { session_id: None },
        C::CheckpointRestore {
            checkpoint_id: CheckpointId::new(),
        },
        C::CheckpointGc {
            max_per_session: 5,
            max_age_secs: None,
        },
        C::MailboxSend {
            to: agent.clone(),
            msg: msg("s", "b"),
        },
        C::MailboxRecv {
            agent,
            wait_ms: None,
            lease_ms: None,
        },
        C::MailboxAck {
            id: "none".into(),
            lease_token: None,
        },
        C::MailboxNack {
            id: "none".into(),
            lease_token: None,
            requeue: true,
        },
        C::MailboxDeadLetters {
            agent: None,
            limit: None,
            after: None,
        },
        C::MailboxDeadLetterPurge { agent: None },
        C::MailboxDeadLetterReplay {
            id: "none".into(),
            dry_run: true,
        },
        C::MailboxDeadLetterReplay {
            id: "none".into(),
            dry_run: false,
        },
        C::AgentList { group: None },
        C::AgentMetaUpdate {
            id,
            agent_meta: AgentMetaPatch::default(),
        },
        C::SwarmLaunch {
            spec: SwarmSpec::default(),
        },
        C::HarnessSpawn {
            kind: HarnessKind::Custom("qa-none".into()),
            opts: HarnessOpts::default(),
        },
        C::HarnessSignal {
            id,
            signal: HarnessSignal::Pause,
        },
        C::HarnessList,
        C::Ui {
            action: UiAction::ShowHelp,
        },
        C::DaemonShutdown,
    ]
}

async fn matrix(token: &str, level: Min) {
    let d = Daemon::start_with(ENV);
    let mut c = d.client_as(Some(token)).await;
    let rank = |m: Min| m as u8;
    let mut wrong = Vec::new();
    for cmd in all_commands() {
        let want = rank(min_scope(&cmd)) <= rank(level);
        let shown = format!("{cmd:?}");
        let r = call(&mut c, cmd).await;
        let denied =
            matches!(&r, CommandResult::Error { message } if message.contains("auth scope"));
        if denied == want {
            wrong.push(format!("{shown}: allowed={}, want {want}", !denied));
        }
    }
    assert!(wrong.is_empty(), "{level:?}: {wrong:#?}");
}

#[tokio::test]
async fn readonly_matrix() {
    matrix("ro-tok", Min::Readonly).await;
}

#[tokio::test]
async fn agent_matrix() {
    matrix("agt-tok", Min::Agent).await;
}

#[tokio::test]
async fn admin_matrix() {
    matrix("adm-tok", Min::Admin).await;
}

#[tokio::test]
async fn missing_or_wrong_token_is_refused_for_every_command() {
    let d = Daemon::start_with(ENV);
    for token in [
        None,
        Some(""),
        Some("adm-to"),
        Some("adm-tokk"),
        Some("agent:agt-tok"),
    ] {
        let mut c = d.client_as(token).await;
        // Each refusal costs 250 ms; sample every variant once for two tokens.
        let cmds = if matches!(token, None | Some("adm-to")) {
            all_commands()
        } else {
            vec![Command::DaemonStatus, Command::DaemonShutdown]
        };
        for cmd in cmds {
            let shown = format!("{token:?} {cmd:?}");
            match call(&mut c, cmd).await {
                CommandResult::Error { message } => {
                    assert!(
                        message.to_lowercase().contains("auth"),
                        "{shown}: {message}"
                    )
                }
                other => panic!("{shown}: {other:?}"),
            }
        }
    }
    let mut admin = d.client_as(Some("adm-tok")).await;
    assert!(sessions(&mut admin).await.is_empty());
}

#[tokio::test]
async fn scoped_tokens_alone_still_require_a_token() {
    let d = Daemon::start_with(&[("AIBTERM_SCOPED_TOKENS", "readonly:ro-tok")]);
    let mut anon = d.client().await;
    assert!(is_error(&call(&mut anon, Command::SessionList).await));
    let mut ro = d.client_as(Some("ro-tok")).await;
    assert!(!is_error(&call(&mut ro, Command::SessionList).await));
}

#[tokio::test]
async fn unauthenticated_tcp_peers_cannot_starve_the_unix_socket() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let addr = format!("127.0.0.1:{port}");
    let d = Daemon::start_with(&[
        ("AIBTERM_LISTEN", &addr),
        ("AIBTERM_TOKEN", "adm-tok"),
        ("AIBTERM_MAX_CONNECTIONS", "4"),
    ]);
    // An already connected admin watches the peers take up slots.
    let mut watcher = d.client_as(Some("adm-tok")).await;
    let deadline = std::time::Instant::now() + LIMIT;
    let mut idle = Vec::new();
    // Keep adding peers until every TCP slot is held: four of them, next to
    // the watcher's own connection (an early peer can be shed while the
    // startup probe still owns a permit). Bounded, because a daemon with one
    // shared pool never gets that far.
    while idle.len() < 50 {
        match std::net::TcpStream::connect(&addr) {
            Ok(s) => idle.push(s),
            Err(e) => assert!(std::time::Instant::now() < deadline, "{e}"),
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        match call(&mut watcher, Command::DaemonHealth).await {
            CommandResult::DaemonHealth(h) if h.connections_active >= 5 => break,
            _ => {}
        }
    }
    let mut admin = d.client_as(Some("adm-tok")).await;
    let r = admin.call(Command::DaemonHealth).await;
    assert!(
        matches!(r, Ok(CommandResult::DaemonHealth(_))),
        "{:?}",
        r.map_err(|e| e.to_string())
    );
}

#[tokio::test]
async fn idle_unauthenticated_tcp_peers_are_closed_and_authenticated_ones_kept() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let addr = format!("127.0.0.1:{port}");
    let d = Daemon::start_with(&[("AIBTERM_LISTEN", &addr), ("AIBTERM_TOKEN", "adm-tok")]);
    let opts = ConnectOpts {
        unix: None,
        tcp: Some(addr.clone()),
        auth_token: Some("adm-tok".into()),
    };
    // The TCP listener may come up just after the Unix socket.
    let mut authed = Client::connect_retry(opts, LIMIT).await.unwrap();
    let r = call(&mut authed, Command::DaemonStatus).await;
    assert!(!is_error(&r), "{r:?}");

    let connected = std::time::Instant::now();
    let mut silent = TcpStream::connect(&addr).await.unwrap();
    let mut half_line = TcpStream::connect(&addr).await.unwrap();
    half_line.write_all(b"{\"v\":1,").await.unwrap();
    let mut wrong_token = TcpStream::connect(&addr).await.unwrap();
    wrong_token
        .write_all(b"{\"v\":1,\"id\":1,\"cmd\":{\"cmd\":\"daemon_status\"},\"auth\":\"nope\"}\n")
        .await
        .unwrap();
    for peer in [&mut silent, &mut half_line, &mut wrong_token] {
        let mut sink = Vec::new();
        // EOF or a reset both mean the daemon let go of the connection.
        let _ = tokio::time::timeout(LIMIT, peer.read_to_end(&mut sink))
            .await
            .expect("unauthenticated connection was never closed");
    }
    assert!(connected.elapsed() >= std::time::Duration::from_secs(5));

    // Idle for longer than the deadline, but it has authenticated.
    let r = call(&mut authed, Command::DaemonHealth).await;
    match r {
        CommandResult::DaemonHealth(h) => assert_eq!(h.connections_active, 1, "{h:?}"),
        other => panic!("{other:?}"),
    }
    drop(d);
}
