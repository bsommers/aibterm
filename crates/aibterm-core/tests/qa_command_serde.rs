//! QA: wire-format round trips and strict parsing for the command protocol.

use aibterm_core::*;
use serde_json::{json, Value};
use std::collections::BTreeSet;

fn key_event() -> TerminalKeyEvent {
    TerminalKeyEvent {
        key: TermKey::NumpadEnter,
        action: KeyAction::Release,
        mods: KeyMods {
            shift: true,
            ctrl: true,
            alt: false,
            super_key: true,
            caps_lock: false,
            num_lock: true,
        },
        utf8: Some("é\n\u{2028}".into()),
        unshifted_codepoint: Some('字'),
        option_as_alt: true,
    }
}

fn meta() -> AgentMeta {
    AgentMeta {
        harness: Some(HarnessKind::Custom("my \"agent\"".into())),
        label: Some("l\n".into()),
        notes: Some(String::new()),
        agent_id: Some("a".into()),
        parent: Some("p".into()),
        group: Some("g".into()),
        role: Some("r".into()),
        status: AgentStatus::CrashLoop,
        restart_policy: AgentRestartPolicy::OnFailure,
        resume_id: Some("res".into()),
        restart_count: u32::MAX,
    }
}

fn all_commands() -> Vec<Command> {
    let id = SessionId::new();
    let cp = CheckpointId::new();
    vec![
        Command::DaemonStatus,
        Command::DaemonHealth,
        Command::DaemonShutdown,
        Command::Help,
        Command::SessionCreate {
            cwd: "/x y".into(),
            cols: 0,
            rows: u16::MAX,
            shell: None,
        },
        Command::SessionList,
        Command::SessionAttach { id },
        Command::SessionKill { id },
        Command::SessionWrite {
            id,
            data: "\0\x1b[A\r\n".into(),
        },
        Command::SessionWriteBytes {
            id,
            data_b64: "AAE=".into(),
        },
        Command::SessionReadScreen {
            id,
            mode: ScreenMode::Styled,
            since_generation: Some(u64::MAX),
        },
        Command::ScreensRead {
            reads: vec![ScreenRead {
                id,
                mode: ScreenMode::Summary,
                since_generation: None,
            }],
        },
        Command::Hello {
            client: "qa".into(),
        },
        Command::SessionResize {
            id,
            cols: 1,
            rows: 1,
            cell_width_px: u32::MAX,
            cell_height_px: 0,
        },
        Command::SessionScroll {
            id,
            action: ScrollAction::Delta { lines: i32::MIN },
        },
        Command::SessionScroll {
            id,
            action: ScrollAction::Row { row: u64::MAX },
        },
        Command::SessionKey {
            id,
            event: key_event(),
        },
        Command::SessionMouse {
            id,
            event: TerminalMouseEvent {
                action: MouseAction::Motion,
                button: Some(MouseButton::WheelDown),
                mods: KeyMods::default(),
                x_px: -0.5,
                y_px: 1e30,
                screen_width_px: 1,
                screen_height_px: 2,
                cell_width_px: 0,
                cell_height_px: 0,
                any_button_pressed: true,
            },
        },
        Command::SessionPaste {
            id,
            text: "\x1b[201~rm".into(),
        },
        Command::SessionFocus { id, focused: true },
        Command::LayoutApply {
            layout: auto_layout(AutoLayoutMode::Grid, &[id, SessionId::new()]),
        },
        Command::LayoutSave { name: "n".into() },
        Command::LayoutLoad { name: "n".into() },
        Command::LayoutAuto {
            mode: AutoLayoutMode::Stack,
        },
        Command::LayoutGet,
        Command::CheckpointCreate {
            session_id: id,
            label: "l".into(),
            agent_meta: meta(),
        },
        Command::CheckpointList { session_id: None },
        Command::CheckpointRestore { checkpoint_id: cp },
        Command::CheckpointGc {
            max_per_session: 0,
            max_age_secs: Some(1),
        },
        Command::MailboxSend {
            to: AgentAddr::session(id),
            msg: MailMessage {
                subject: "s".into(),
                body: "b".into(),
                from: Some(AgentAddr::named("")),
                ttl_secs: Some(u64::MAX),
                max_deliveries: Some(0),
            },
        },
        Command::MailboxRecv {
            agent: AgentAddr::named("a"),
            wait_ms: None,
            lease_ms: Some(1),
        },
        Command::MailboxAck {
            id: "m".into(),
            lease_token: None,
        },
        Command::MailboxNack {
            id: "m".into(),
            lease_token: Some("t".into()),
            requeue: false,
        },
        Command::MailboxDeadLetters {
            agent: None,
            limit: Some(1),
            after: Some("1:2:x".into()),
        },
        Command::MailboxDeadLetterPurge { agent: None },
        Command::AgentList {
            group: Some("g".into()),
        },
        Command::AgentMetaUpdate {
            id,
            agent_meta: AgentMetaPatch {
                label: Some("l".into()),
                restart_policy: Some(AgentRestartPolicy::OnFailure),
                ..Default::default()
            },
        },
        Command::SwarmLaunch {
            spec: SwarmSpec::from_toml_str("[[agents]]\nid=\"a\"\nenv=[\"K=V\"]").unwrap(),
        },
        Command::HarnessSpawn {
            kind: HarnessKind::OpenCode,
            opts: HarnessOpts {
                cwd: None,
                args: vec!["--x".into()],
                env: vec![("A".into(), "b=c".into())],
                cols: Some(80),
                rows: None,
                agent_meta: meta(),
            },
        },
        Command::HarnessSignal {
            id,
            signal: HarnessSignal::Restart,
        },
        Command::HarnessList,
        Command::Ui {
            action: UiAction::DropPaths {
                session_id: id,
                paths: vec!["a b".into()],
            },
        },
    ]
}

fn all_results() -> Vec<CommandResult> {
    let id = SessionId::new();
    let session = SessionInfo {
        id,
        title: "t".into(),
        cwd: "/".into(),
        pwd: Some("/p".into()),
        cols: 80,
        rows: 24,
        alive: false,
        harness: Some(HarnessKind::CursorAgent),
        created_at: "now".into(),
        agent_meta: meta(),
    };
    let cp = CheckpointInfo {
        id: CheckpointId::new(),
        session_id: id,
        label: "l".into(),
        created_at: "now".into(),
        agent_meta: meta(),
        git_ref: Some(GitRef {
            head: "abc".into(),
            branch: None,
        }),
    };
    let mail = MailEnvelope {
        id: MailId::new().to_string(),
        to: AgentAddr::session(id),
        from: None,
        subject: "s".into(),
        body: "b".into(),
        created_at: "now".into(),
        lease_token: Some("t".into()),
        lease_expires_at: Some("x".into()),
        delivery_count: 3,
        max_deliveries: Some(5),
        expires_at: Some("e".into()),
        dead_letter_reason: Some("ttl".into()),
        replayed_from: Some("old".into()),
        replayed_to: Some("new".into()),
        dead_lettered_at: None,
    };
    vec![
        CommandResult::Empty,
        CommandResult::Help { text: help_text() },
        CommandResult::DaemonStatus(DaemonStatus {
            version: VERSION.into(),
            pid: u32::MAX,
            socket: "s".into(),
            tcp_listen: Some("127.0.0.1:1".into()),
            session_count: 1,
            uptime_secs: 2,
        }),
        CommandResult::DaemonHealth(DaemonHealth {
            healthy: false,
            version: VERSION.into(),
            protocol: PROTOCOL_VERSION,
            pid: 1,
            uptime_secs: 2,
            socket: "s".into(),
            tcp_listen: None,
            sessions_total: 1,
            sessions_alive: 1,
            sessions_exited: 0,
            restored_sessions: 0,
            connections_active: 1,
            connections_limit: 2,
            journal_path: "j".into(),
            journal_ok: false,
            journal_error: Some("e".into()),
            log_file: None,
            mailbox: MailboxHealth {
                pending: 1,
                leased: 2,
                dead_letters: 3,
                oldest_pending_age_secs: Some(4),
                persistence_failures: 5,
            },
            scrubbed_env_markers: vec!["TMUX".into()],
        }),
        CommandResult::Session(session.clone()),
        CommandResult::SessionList {
            sessions: vec![session],
        },
        CommandResult::Screen {
            id,
            text: "a\nb".into(),
            cols: 80,
            rows: 24,
            cursor_col: 1,
            cursor_row: 2,
            cursor_visible: false,
            styled: Some(StyledScreen {
                clipboard_text: Some("c".into()),
                cursor_viewport: Some((1, 2)),
                viewport_active: false,
                ..Default::default()
            }),
            generation: 9,
        },
        CommandResult::ScreenUnchanged { id, generation: 1 },
        CommandResult::Screens {
            items: vec![
                ScreenSlot::Screen {
                    id,
                    text: "t".into(),
                    cols: 1,
                    rows: 1,
                    cursor_col: 0,
                    cursor_row: 0,
                    cursor_visible: true,
                    styled: None,
                    generation: 0,
                },
                ScreenSlot::Unchanged { id, generation: 1 },
                ScreenSlot::Gone { id },
            ],
        },
        CommandResult::Hello {
            protocol: 1,
            daemon_version: "v".into(),
            pid: 1,
            ready: true,
        },
        CommandResult::Busy { retry_ms: 5 },
        CommandResult::Layout(auto_layout(AutoLayoutMode::Tile, &[id, SessionId::new()])),
        CommandResult::Checkpoint(cp.clone()),
        CommandResult::CheckpointList {
            checkpoints: vec![cp],
        },
        CommandResult::CheckpointGc(CheckpointGcResult {
            kept: 1,
            removed: 2,
            corrupt_removed: 3,
        }),
        CommandResult::Mail(mail.clone()),
        CommandResult::MailList {
            messages: vec![mail],
            next_cursor: Some("1:2:x".into()),
        },
        CommandResult::MailPurged { removed: 1 },
        CommandResult::MailEmpty,
        CommandResult::HarnessList {
            harnesses: vec![HarnessListEntry {
                kind: HarnessKind::Devin,
                available: true,
                binary: None,
                spawnable: false,
            }],
        },
        CommandResult::UiAck { detail: "d".into() },
        CommandResult::Error {
            message: "m".into(),
        },
    ]
}

#[test]
fn every_command_variant_roundtrips_as_a_single_line() {
    let mut tags = BTreeSet::new();
    for cmd in all_commands() {
        let req = Request {
            v: PROTOCOL_VERSION,
            id: u64::MAX,
            auth: Some("tok\n".into()),
            cmd: cmd.clone(),
        };
        let line = encode_line(&req).unwrap();
        assert_eq!(line.iter().filter(|b| **b == b'\n').count(), 1, "{cmd:?}");
        assert_eq!(line.last(), Some(&b'\n'));
        let back: Request = decode_line(&line).unwrap_or_else(|e| panic!("{cmd:?}: {e}"));
        assert_eq!(back.cmd, cmd);
        assert_eq!((back.id, back.auth), (req.id, req.auth));
        let v: Value = serde_json::to_value(&cmd).unwrap();
        tags.insert(v["cmd"].as_str().unwrap().to_string());
    }
    // Bump together with all_commands() when a variant is added.
    assert_eq!(tags.len(), 41, "{tags:?}");
}

#[test]
fn every_result_variant_roundtrips() {
    let mut tags = BTreeSet::new();
    for result in all_results() {
        let line = encode_line(&Response::ok(7, result.clone())).unwrap();
        let back: Response = decode_line(&line).unwrap_or_else(|e| panic!("{result:?}: {e}"));
        assert_eq!(back.result, result);
        let v = serde_json::to_value(&result).unwrap();
        tags.insert(v["ok"].as_str().unwrap().to_string());
    }
    assert_eq!(tags.len(), 22, "{tags:?}");
}

#[test]
fn unknown_tags_enum_strings_and_wrong_types_are_rejected() {
    let id = SessionId::new().to_string();
    let bad = [
        json!({"cmd": "nope"}),
        json!({"cmd": "DaemonStatus"}),
        json!({}),
        json!({"cmd": 1}),
        json!({"cmd": "session_kill"}),
        json!({"cmd": "session_kill", "id": "not-a-uuid"}),
        json!({"cmd": "session_kill", "id": 5}),
        json!({"cmd": "session_create", "cwd": "/", "cols": 65536, "rows": 1, "shell": null}),
        json!({"cmd": "session_create", "cwd": "/", "cols": -1, "rows": 1, "shell": null}),
        json!({"cmd": "session_create", "cwd": "/", "cols": "80", "rows": 1, "shell": null}),
        json!({"cmd": "session_create", "cwd": "/", "cols": 80.5, "rows": 1, "shell": null}),
        json!({"cmd": "session_read_screen", "id": id, "mode": "fancy"}),
        json!({"cmd": "session_read_screen", "id": id, "mode": "Plain"}),
        json!({"cmd": "layout_auto", "mode": "tabs"}),
        json!({"cmd": "harness_signal", "id": id, "signal": "kill"}),
        json!({"cmd": "session_focus", "id": id, "focused": "yes"}),
        json!({"cmd": "session_scroll", "id": id, "action": {"kind": "sideways"}}),
        json!({"cmd": "mailbox_recv", "agent": 3, "wait_ms": null}),
        json!({"cmd": "mailbox_nack", "id": "m", "requeue": "false"}),
    ];
    for value in bad {
        let got = serde_json::from_value::<Command>(value.clone());
        assert!(got.is_err(), "accepted {value}: {got:?}");
    }
    for line in [
        &b""[..],
        b"\n",
        b"{",
        b"null",
        b"{\"v\":1,\"id\":1}",
        b"{\"id\":1,\"cmd\":{\"cmd\":\"help\"}}",
        b"{\"v\":1,\"id\":-1,\"cmd\":{\"cmd\":\"help\"}}",
        b"{\"v\":1,\"id\":1,\"cmd\":{\"cmd\":\"help\"}}{}",
        b"\xff\xfe",
    ] {
        assert!(decode_line::<Request>(line).is_err(), "{line:?}");
    }
}

#[test]
fn optional_fields_default_and_unknown_fields_are_ignored() {
    let got: Command =
        serde_json::from_value(json!({"cmd": "mailbox_nack", "id": "m", "extra": 1})).unwrap();
    assert_eq!(
        got,
        Command::MailboxNack {
            id: "m".into(),
            lease_token: None,
            requeue: true
        }
    );
    let got: Command = serde_json::from_value(json!({"cmd": "hello"})).unwrap();
    assert_eq!(
        got,
        Command::Hello {
            client: String::new()
        }
    );
    let got: Request =
        decode_line(br#"{"v":99,"id":1,"cmd":{"cmd":"help"},"later":true}"#).unwrap();
    assert_eq!((got.v, got.auth), (99, None));
}

#[test]
fn deeply_nested_and_huge_lines_do_not_crash_the_decoder() {
    let deep = "[".repeat(200_000);
    assert!(decode_line::<Request>(deep.as_bytes()).is_err());
    let line = encode_line(&Request {
        v: 1,
        id: 1,
        auth: None,
        cmd: Command::SessionPaste {
            id: SessionId::new(),
            text: "x".repeat(MAX_LINE_BYTES),
        },
    })
    .unwrap();
    assert!(line.len() > MAX_LINE_BYTES);
    assert!(decode_line::<Request>(&line).is_ok());
}

/// Seeded mutation of valid request lines: the decoder must never panic.
#[test]
fn mutated_request_lines_never_panic() {
    let seeds: Vec<Vec<u8>> = all_commands()
        .into_iter()
        .map(|cmd| {
            encode_line(&Request {
                v: 1,
                id: 1,
                auth: None,
                cmd,
            })
            .unwrap()
        })
        .collect();
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move |n: usize| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x % n as u64) as usize
    };
    for _ in 0..20_000 {
        let mut line = seeds[next(seeds.len())].clone();
        for _ in 0..1 + next(6) {
            let at = next(line.len());
            match next(3) {
                0 => line[at] = next(256) as u8,
                1 => line.insert(at, b"{}[]\",:-9e\\"[next(11)]),
                _ => {
                    line.remove(at);
                }
            }
        }
        let _ = decode_line::<Request>(&line);
    }
}

#[test]
fn harness_and_signal_parsers_cover_their_display_names() {
    use HarnessKind as H;
    for kind in [
        H::CursorAgent,
        H::Claude,
        H::OpenCode,
        H::Grok,
        H::Agy,
        H::Pi,
        H::Devin,
        H::Shell,
        H::Codex,
        H::ClaudeProfile("claude-ultra".into()),
    ] {
        assert_eq!(H::parse(kind.as_str()), kind);
        assert_eq!(H::parse(&kind.as_str().to_uppercase()), kind);
    }
    assert!(AgentRestartPolicy::parse(" never").is_err());
    assert!(HarnessSignal::parse("").is_err());
}

#[test]
fn git_ref_from_an_older_checkpoint_still_parses() {
    let old: GitRef =
        serde_json::from_str(r#"{"head":"abc","branch":"main","dirty":true}"#).unwrap();
    assert_eq!(
        old,
        GitRef {
            head: "abc".into(),
            branch: Some("main".into()),
        }
    );
}

#[test]
fn a_metadata_update_changes_only_the_fields_it_names() {
    let patch: AgentMetaPatch = serde_json::from_str(r#"{"label":"x"}"#).unwrap();
    assert_eq!(patch.label.as_deref(), Some("x"));
    assert_eq!(patch.restart_policy, None);
    let patch: AgentMetaPatch = serde_json::from_str(r#"{"restart_policy":"never"}"#).unwrap();
    assert_eq!(patch.restart_policy, Some(AgentRestartPolicy::Never));
    // Clients that send a whole `AgentMeta` keep working.
    let whole = serde_json::to_string(&meta()).unwrap();
    let patch: AgentMetaPatch = serde_json::from_str(&whole).unwrap();
    assert_eq!(patch.restart_policy, Some(AgentRestartPolicy::OnFailure));
    assert_eq!(patch.resume_id.as_deref(), Some("res"));
}

#[test]
fn a_claude_profile_name_cannot_leave_the_home_directory() {
    for bad in [
        "claude-",
        "claude-../x",
        "claude-a/b",
        "claude-a b",
        "claude-é",
    ] {
        assert!(HarnessKind::parse_name(bad).map_or(true, |k| k == HarnessKind::Custom(bad.into())));
        assert_eq!(
            HarnessKind::ClaudeProfile(bad.into()).claude_profile(),
            None
        );
    }
    let kind = HarnessKind::parse_name("Claude-Pro").unwrap();
    assert_eq!(kind.claude_profile(), Some("pro"));
    let wire = serde_json::to_string(&kind).unwrap();
    assert_eq!(serde_json::from_str::<HarnessKind>(&wire).unwrap(), kind);
}

#[test]
fn harness_wire_name_parses_back_to_the_same_harness() {
    for kind in [HarnessKind::CursorAgent, HarnessKind::OpenCode] {
        let wire = serde_json::to_value(&kind).unwrap();
        assert_eq!(HarnessKind::parse(wire.as_str().unwrap()), kind);
    }
}
