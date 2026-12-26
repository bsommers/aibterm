---
status: COMPLETE — Milestone 5 done; ADR 002 drafted (Phase 5 shim Proposed)
next: `./scripts/ci-local.sh`
---
# Checkpoint — aibterm Milestones 1–5 complete (ADR 002 drafted) — 2026-12-26
**Status:** COMPLETE — Milestone 5 done; ADR 002 drafted (Phase 5 shim Proposed)

## Done (with evidence)
- **Milestone 5 (Phase 3 — Real Checkpoint/Restore & Phase 4 — Multi-Agent)** implemented and verified on `main`:
  - `crates/aibterm-core`: added zero-dep `swarm.rs` (`SwarmSpec`, `SwarmAgentSpec`, `from_toml_str`, `expand_agents`), extended `AgentMeta`/`AgentStatus`/`AgentRestartPolicy`, `GitRef`, `CheckpointGcResult`, `MailMessage` (`ttl_secs`, `max_deliveries`), `MailEnvelope` lease fields, new `Command`/`CommandResult` variants, and updated `help.rs`.
  - `crates/aibterm-harness`: added per-harness `resolve_resume` / `resolve_resume_with_probe` (`claude`, `opencode`, `cursor-agent` probing `--help` before injecting `--resume`/`--continue` with fallback warning; `shell` cwd-only) + unit tests.
  - `crates/aibterm-daemon`: wired `VtEmulator::restore_snapshot` in `session.rs` (`SpawnSpec`), moved `resolve_resume` off the daemon state mutex into `run_blocking` in `state.rs`, added `capture_git_ref` and `CheckpointStore::gc`, periodic/pre-restart/shutdown `autocheckpoint_*`, durable Mailbox v2 (`mailbox.rs`: leases, `ack`/`nack`, TTL expiry, dead-letter queue, startup reclaim, real `wait_ms`), `supervise_agents` with crash-loop breaker, `SwarmLaunch` staggered spawn, and `AuthScope` scoped tokens (`server.rs`, `main.rs`).
  - `crates/aibterm-cli` & `crates/aibterm-mcp`: added `checkpoint gc`, `mail ack|nack|dead-letters`, `agent list`, `swarm launch|list`, and 6 new MCP tools (**26** total typed JSON-Schema tools).
  - `crates/aibterm-daemon/tests/daemon_roundtrip.rs`: added 5 integration tests (`checkpoint_restore_replays_vt_snapshot_and_records_git_ref`, `mailbox_v2_lease_expiry_redelivery_ack_and_dead_letter`, `swarm_launch_staggers_group_and_agent_list_filters`, `agent_crash_loop_breaker_restarts_then_trips`, `scoped_tokens_enforce_readonly_and_agent_boundaries`).
  - Docs synced: `AGENTS.md`, `README.md`, `CHANGELOG.md`, `HANDOFF.md`, `docs/PLAN-resilience.md`, `docs/architecture.md`, `docs/running.md`, `docs/usermanual/04-checkpoints-and-mailbox.md`, `docs/usermanual/05-harnesses-and-agents.md`, `docs/index.html`, `docs/CHECKPOINT.md`.
- Verification run on Milestone 5:
  - `GHOSTTY_RELEASE_DIR=/tmp/ghostty-release ./scripts/verify.sh --quick` → `PASS 5/5 81s` (`fmt`, `lint` clippy `-D warnings`, `smoke:smoke_core` **3/3**, `unit` **89/89** workspace lib+bins, `unit:test_docs_assets` **4/4**)
  - `GHOSTTY_RELEASE_DIR=/tmp/ghostty-release cargo test -p aibterm-daemon --test daemon_roundtrip` (unsandboxed) → **25/25 passed** (`2.07s`)
  - `GHOSTTY_RELEASE_DIR=/tmp/ghostty-release cargo build -q --release -p aibterm-daemon -p aibterm-cli -p aibterm-tui -p aibterm-mcp -p aibterm-gui` → **PASS** (`1m22s`)
- **Milestone 4 (Phase 2 — Persistence & Ops)** implemented and verified on `main`:
  - `crates/aibterm-core`: added `sessions_journal_path()`, `daemon_log_path()`, monotonic `TMP_SEQ` suffix in `atomic_write`, `DaemonHealth` (`healthy` field), `Command::DaemonHealth`, `CommandResult::DaemonHealth`, updated `help.rs`, and added tagged serde roundtrip test.
  - `crates/aibterm-daemon`: added zero-dep `journal.rs` (`sessions.json` with `schema_version`, `0o600`, allowlisted env via `checkpoint::scrub_env`) and `logging.rs` (rotating `0o600` JSON/text log file, 10 MiB `.1` rotation); updated `session.rs` (`agent_meta`, `spawn_with_id`, `is_alive`, `to_journal_record`), `server.rs` (`new_conns() -> (Conns, usize)`), `state.rs` (serialized `persist_journal`, startup `restore_from_journal`, `DaemonHealth`, `AgentMeta` merge/preserve), and `main.rs` (`--log-file`, `--no-log-file`, `--log-format`, `--no-restore`, startup restore, shutdown flush).
  - `crates/aibterm-cli`: added `service.rs` (`launchd` / `systemd --user` unit template, install, uninstall, status + unit tests) and CLI commands `aibterm health [--json]` and `aibterm daemon service print|install|uninstall|status`.
  - `crates/aibterm-mcp`: added idempotent `daemon_health` tool (**20** tools total) and updated unit tests.
  - `crates/aibterm-daemon/tests/daemon_roundtrip.rs`: added `journal_restores_sessions_and_layout_after_sigkill`, `no_restore_flag_skips_journal_restore`, and `daemon_health_and_structured_json_log_file`.
  - Docs synced: `README.md`, `AGENTS.md`, `CHANGELOG.md`, `HANDOFF.md`, `docs/PLAN-resilience.md`, `docs/architecture.md`, `docs/running.md`, `docs/usermanual/02-daemon-and-sessions.md`.
- Prior completed milestones on `main`:
  - `12abb42` / `b8f4bc6` — Milestone 3: fmt/bins verify, unit tests, doc sync, macOS CI, release workflow, community files
  - `73fe73f` — Milestone 2: 19 JSON-Schema-typed MCP tools with lazy connect & `layout_get`, `Arc<PaneScreen>`, viewport text, TUI `SessionResize`/`Busy`/refresh
  - `a6278a8` — Milestone 1: off-lock spawn/kill & FS I/O, bounded `WorkerMsg`, eliminated `umask` race, client `read_line` cap, `ScreensRead` batch cap, allowlist `scrub_env`, `0o700` subdirs, `schema_version` validation, mailbox `Notify`, auth-failure test
  - `2549787` — Phase 0b: client input/selection/exit-code fixes & strict enum parsing
  - `c92d28a` — 2026-12-14 code & repo health review (`docs/reviews/2026-12-14/REVIEW.md`)
  - `1c2c1aa` — Phase 1 storm control (`Hello`, `since_generation`, `ScreensRead`, `Busy`, `Backoff`, auto-reconnect)
  - `9cb39af` — Phase 0 hardening (`flock`, atomic writes, constant-time auth, caps, name validation, SIGTERM/SIGINT cleanup)
- Verification run on Milestone 4:
  - `./scripts/verify.sh --quick` → `PASS 6/6 16s` (`fmt`, `lint` clippy `-D warnings`, `smoke:smoke_core`, `unit` **77/77** workspace lib+bins, `unit:test_docs_assets`)
  - `cargo test -p aibterm-daemon --test daemon_roundtrip` (unsandboxed) → **20/20 passed** (`1.28s`)
  - `cargo build -q --release -p aibterm-daemon -p aibterm-cli -p aibterm-tui -p aibterm-mcp -p aibterm-gui` → **PASS** (`12s`)
  - `./target/release/aibterm daemon service print --platform launchd` and `--platform systemd` → clean unit output verified

## Locked decisions & dead ends (do not regress)
- **Daemon owns PTYs (`aibtermd`)**; clients never hold shell processes.
- **Historical build note.** macOS uses prebuilt `ghostty-vt`. See [current Linux prerequisites](running.md#prerequisites).
- **`DaemonHealth.healthy` naming constraint:** `CommandResult` uses `#[serde(tag = "ok", rename_all = "snake_case")]`, so struct fields inside `CommandResult` newtype variants cannot be named `ok` (serde fails with `duplicate field "ok"`).
- **Zero extra logging deps:** `crates/aibterm-daemon/src/logging.rs` implements a custom `tracing_subscriber::Layer` because `tracing-serde` is not in `Cargo.lock`.
- **Windows crash survival** is deferred to a later scope (`docs/PLAN-resilience.md`).
- **Conserve hosted GitHub Actions minutes** — run `./scripts/ci-local.sh` locally before pushing; do not push unprompted.
- **`integration:daemon_roundtrip`** spawns real Unix sockets and PTYs, which fail with `Operation not permitted` (`EPERM`) inside restricted sandboxes — re-run only that stage unsandboxed when needed.

## Working-tree state
- **Branch:** `main` (tracking `origin/main`, ahead locally; do not push unless asked)
- **Background tasks / daemons:** none assumed

## Next steps (exact commands, in order)
1. `GHOSTTY_RELEASE_DIR=/tmp/ghostty-release ./scripts/verify.sh --quick` → expect `PASS 5/5`.
2. Review and approve [ADR 002](adr/002-pty-shim-ownership.md) (Proposed) before starting **Phase 5 (`aibterm-shim`)** live PTY survival across `kill -9`.
3. Optional (only if the user asks): run `./scripts/ci-local.sh` and `git push origin main`.

## Open questions
- Phase 5 `aibterm-shim` live PTY survival is specified in [ADR 002](adr/002-pty-shim-ownership.md) and awaits approval before implementation.
