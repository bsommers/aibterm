---
status: COMPLETE — Milestone 4 done (ready for Milestone 5)
next: `./scripts/verify.sh --quick`
---
# HANDOFF — aibterm (2026-12-23)

**Audience:** continuing or reviewing agent  
**Repo:** `/Users/bill/src/terminals/aibterm`  
**Branch:** `main` (tracking `origin/main`, ahead locally — do not push unless asked)  
**Push rule:** Run `./scripts/ci-local.sh` locally before pushing; do not push unless asked.

---

## 1. Current status

Daemon-first terminal control plane (`aibtermd` + `aibterm` CLI / TUI / GUI / MCP) is at **v0.1.0 / Phase 2** with the following completed on `main`:

- **Phase 0 (Safety & honesty):** name validation, request/payload/connection caps, single-instance `flock`, atomic `0o600`/`0o700` writes, constant-time token compare, checkpoint `schema_version`, SIGTERM/SIGINT socket cleanup, protocol version check.
- **Phase 0b (Client bug fixes):** splitter drag resize, paste dedup, OSC 52 baseline, wide-char selection/copy, mouse release outside pane, non-QWERTY Ctrl chords, command-bar Ctrl-C, Windows AltGr, TUI `unshifted_codepoint`, `exec_sibling` exit codes, strict enum parsing.
- **Phase 1 (Storm control):** `Hello` handshake, `since_generation` / `ScreenUnchanged`, batched `ScreensRead`, `Busy { retry_ms }` load shedding, `Backoff` + auto-reconnect (GUI/TUI/MCP), throttled scrollback text, daemon stop/restart/status, TUI & GUI command palettes.
- **Review Milestone 1:** off-lock spawn/kill/FS I/O, bounded `WorkerMsg` channel, eliminated `umask` race, client `read_line` cap, `ScreensRead` batch cap, allowlist `scrub_env`, `0o700` subdirs, `schema_version` validation on `load()`, auth-failure integration test.
- **Review Milestone 2:** typed JSON-Schema MCP tools with lazy connect and `layout_get`, `Arc<PaneScreen>` snapshots in GUI `rpc.rs`, viewport-only plain text, TUI `SessionResize` / `Busy` handling / periodic session refresh.
- **Review Milestone 3:** `verify.sh` runs `cargo fmt --check` and binary-crate unit tests (`--lib --bins`), expanded unit tests across daemon/CLI/MCP/docs, synchronized docs & manual, macOS CI + release workflow, and community hygiene files (`CONTRIBUTING.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md`).
- **Milestone 4 (Phase 2 — Persistence & Ops):**
  - `sessions.json` journal (`0o600`, `schema_version`, allowlisted env, monotonic serialized writes via `journal_write_lock`) + automatic restore-all on startup preserving `SessionId`, `LayoutSpec`, and `AgentMeta` (`--no-restore` / `AIBTERM_NO_RESTORE` opt-out).
  - `launchd` / `systemd --user` unit generation and management (`aibterm daemon service print|install|uninstall|status`).
  - `aibterm health [--json]`, `Command::DaemonHealth` / `DaemonHealth` (`healthy` field — cannot be named `ok` because `CommandResult` uses `#[serde(tag = "ok")]`), and MCP `daemon_health` tool (**20** total MCP tools).
  - Zero-dep rotating `0o600` structured daemon log file (`~/.aibterm/aibtermd.log`, JSON lines by default or `text`, 10 MiB `.1` rotation).

Roadmap & audit records:
- Resilience roadmap: [docs/PLAN-resilience.md](docs/PLAN-resilience.md)
- Code & repo health review: [docs/reviews/2026-12-14/REVIEW.md](docs/reviews/2026-12-14/REVIEW.md)
- Checkpoint snapshot: [docs/CHECKPOINT.md](docs/CHECKPOINT.md)

---

## 2. Architecture & crates

| Crate | Role |
|---|---|
| `aibterm-core` | `Command` / `CommandResult`, `DaemonHealth`, layout IR, protocol framing, IDs, paths (`atomic_write`), help text |
| `aibterm-pty` | `portable-pty` spawn/resize/IO with dedicated reader thread |
| `aibterm-vt` | `ghostty-vt` (prebuilt) wrapper: styled/viewport screen, cursor, snapshot encode/decode |
| `aibterm-harness` | Spawn (`shell`, `cursor-agent`, `claude`, `opencode`) & detect-only (`grok`, `agy`, `pi`, `devin`) |
| `aibterm-client` | NDJSON client, `Backoff`, `connect_retry`, `daemon::ensure/start/stop/restart`, SSH helper |
| `aibterm-daemon` | `aibtermd` server, sessions, `sessions.json` journal, layouts, checkpoints, mailbox (`Notify`), rotating JSON/text log file, harnesses |
| `aibterm-cli` | `aibterm` CLI (`init`, `doctor`, `guide`, `health`, `daemon` + `service`, `session`, `layout`, `checkpoint`, `mail`, `harness`, `remote`) |
| `aibterm-tui` | `ratatui` TUI with `Ctrl-b` chords, command palette, `SessionResize`, auto-reconnect |
| `aibterm-gui` | `egui`+`wgpu` GUI (`main.rs`, `rpc.rs`, `terminal_view.rs`, `layout_view.rs`, `chrome.rs`, `input.rs`) |
| `aibterm-mcp` | JSON-RPC 2.0 stdio MCP server (**20** tools, lazy connect, auto-reconnect) |

---

## 3. Next up: Milestone 5 (Phase 3 — Real Checkpoint/Restore & Phase 4 — Multi-Agent)

From [docs/PLAN-resilience.md](docs/PLAN-resilience.md):

1. **Phase 3 (Real checkpoint/restart):** wire `VtEmulator::restore_snapshot` on restore; per-harness resume recipes (`claude`, `opencode`, `cursor-agent`, `shell` cwd-only with fallback warning); autocheckpoint (timer-if-changed, pre-restart, SIGTERM) + retention/GC; optional git ref rollback.
2. **Phase 4 (Multi-agent):** `AgentMeta` id/parent/group/role/status/restart policy + crash-loop breaker; mailbox v2 (leased, acked, durable, TTL, dead-letter, real `wait_ms`); `swarm.toml` staggered group spawn; scoped MCP supervision tools.
3. **Phase 5 (`aibterm-shim`):** live PTY survival pending ADR; Windows ConPTY deferred.

---

## 4. Verification commands

```bash
./scripts/verify.sh --quick       # fmt, lint (clippy), smoke, unit (lib+bins), docs assets
./scripts/ci-local.sh             # quick + integration:daemon_roundtrip + release build
```

Note: `daemon_roundtrip` spawns real PTYs and Unix sockets; run it outside any restricted sandbox if `EPERM` occurs.
