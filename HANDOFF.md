---
status: IN PROGRESS — needs resume
next: `./scripts/verify.sh --quick`
---
# HANDOFF — aibterm (2026-12-23)

**Audience:** continuing or reviewing agent  
**Repo:** `/Users/bill/src/terminals/aibterm`  
**Branch:** `main` (HEAD `b8f4bc6`, tracking `origin/main`)  
**Push rule:** Run `./scripts/ci-local.sh` locally before pushing; do not push unless asked.

---

## 1. Current status

Daemon-first terminal control plane (`aibtermd` + `aibterm` CLI / TUI / GUI / MCP) is at **v0.1.0 / Phase 1.5** with the following completed on `main`:

- **Phase 0 (Safety & honesty):** name validation, request/payload/connection caps, single-instance `flock`, atomic `0o600`/`0o700` writes, constant-time token compare, checkpoint `schema_version`, SIGTERM/SIGINT socket cleanup, protocol version check.
- **Phase 0b (Client bug fixes):** splitter drag resize, paste dedup, OSC 52 baseline, wide-char selection/copy, mouse release outside pane, non-QWERTY Ctrl chords, command-bar Ctrl-C, Windows AltGr, TUI `unshifted_codepoint`, `exec_sibling` exit codes, strict enum parsing.
- **Phase 1 (Storm control):** `Hello` handshake, `since_generation` / `ScreenUnchanged`, batched `ScreensRead`, `Busy { retry_ms }` load shedding, `Backoff` + auto-reconnect (GUI/TUI/MCP), throttled scrollback text, daemon stop/restart/status, TUI & GUI command palettes.
- **Review Milestone 1:** off-lock spawn/kill/FS I/O, bounded `WorkerMsg` channel, eliminated `umask` race, client `read_line` cap, `ScreensRead` batch cap, allowlist `scrub_env`, `0o700` subdirs, `schema_version` validation on `load()`, auth-failure integration test.
- **Review Milestone 2:** 19 JSON-Schema-typed MCP tools with lazy connect and `layout_get`, `Arc<PaneScreen>` snapshots in GUI `rpc.rs`, viewport-only plain text, TUI `SessionResize` / `Busy` handling / periodic session refresh.
- **Review Milestone 3:** `verify.sh` now runs `cargo fmt --check` and binary-crate unit tests (`--lib --bins`), expanded unit tests across daemon/CLI/MCP/docs, synchronized docs & manual, macOS CI + release workflow, and community hygiene files (`CONTRIBUTING.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md`).

Roadmap & audit records:
- Resilience roadmap: [docs/PLAN-resilience.md](docs/PLAN-resilience.md)
- Code & repo health review: [docs/reviews/2026-12-14/REVIEW.md](docs/reviews/2026-12-14/REVIEW.md)
- Historical Phase 1 snapshot: [docs/CHECKPOINT.md](docs/CHECKPOINT.md)

---

## 2. Architecture & crates

| Crate | Role |
|---|---|
| `aibterm-core` | `Command` / `CommandResult`, layout IR, protocol framing, IDs, paths, help text |
| `aibterm-pty` | `portable-pty` spawn/resize/IO with dedicated reader thread |
| `aibterm-vt` | `ghostty-vt` (prebuilt) wrapper: styled/viewport screen, cursor, snapshot encode/decode |
| `aibterm-harness` | Spawn (`shell`, `cursor-agent`, `claude`, `opencode`) & detect-only (`grok`, `agy`, `pi`, `devin`) |
| `aibterm-client` | NDJSON client, `Backoff`, `connect_retry`, `daemon::ensure/start/stop/restart`, SSH helper |
| `aibterm-daemon` | `aibtermd` server, sessions, layouts, checkpoints, mailbox (`Notify`), harnesses |
| `aibterm-cli` | `aibterm` CLI (`init`, `doctor`, `guide`, `daemon`, `session`, `layout`, `checkpoint`, `mail`, `harness`, `remote`) |
| `aibterm-tui` | `ratatui` TUI with `Ctrl-b` chords, command palette, `SessionResize`, auto-reconnect |
| `aibterm-gui` | `egui`+`wgpu` GUI (`main.rs`, `rpc.rs`, `terminal_view.rs`, `layout_view.rs`, `chrome.rs`, `input.rs`) |
| `aibterm-mcp` | JSON-RPC 2.0 stdio MCP server (19 tools, lazy connect, auto-reconnect) |

---

## 3. Next up: Milestone 4 (Phase 2 — Persistence & Ops)

From [docs/PLAN-resilience.md](docs/PLAN-resilience.md):

1. `sessions.json` journal (sessions, layout, `AgentMeta`) + "restore all" on daemon startup with stable IDs.
2. `launchd` / `systemd` user service units (KeepAlive / Restart).
3. `aibterm health` / structured daemon log file.

Later: Phase 3 (VT snapshot replay + per-harness resume recipes + autocheckpoint/GC), Phase 4 (multi-agent lifecycle, leased/durable mailbox v2, `swarm.toml`), Phase 5 (`aibterm-shim` live PTY survival pending ADR; Windows ConPTY deferred).

---

## 4. Verification commands

```bash
./scripts/verify.sh --quick       # fmt, lint (clippy), smoke, unit (lib+bins), docs assets
./scripts/ci-local.sh             # quick + integration:daemon_roundtrip + release build
```

Note: `daemon_roundtrip` spawns real PTYs and Unix sockets; run it outside any restricted sandbox if EPERM occurs.
