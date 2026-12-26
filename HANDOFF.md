---
status: COMPLETE — Phases 0–5 shipped (aibterm-shim opt-in via --pty-backend shim), ops & diagnostics complete
next: `./scripts/ci-local.sh`
---
# HANDOFF — aibterm (2026-12-26)

**Audience:** continuing or reviewing agent  
**Repo:** `/Users/bill/src/terminals/aibterm`  
**Branch:** `main` (tracking `origin/main`, ahead locally — do not push unless asked)  
**Push rule:** Run `./scripts/ci-local.sh` locally before pushing; do not push unless asked.

---

## 1. Current status

Daemon-first terminal control plane (`aibtermd` + `aibterm` CLI / TUI / GUI / MCP) is at **v0.1.0 / Phases 0–4** with the following completed on `main`:

- **Phase 0 (Safety & honesty):** name validation, request/payload/connection caps, single-instance `flock`, atomic `0o600`/`0o700` writes, constant-time token compare, checkpoint `schema_version`, SIGTERM/SIGINT socket cleanup, protocol version check.
- **Phase 0b (Client bug fixes):** splitter drag resize, paste dedup, OSC 52 baseline, wide-char selection/copy, mouse release outside pane, non-QWERTY Ctrl chords, command-bar Ctrl-C, Windows AltGr, TUI `unshifted_codepoint`, `exec_sibling` exit codes, strict enum parsing.
- **Phase 1 (Storm control):** `Hello` handshake, `since_generation` / `ScreenUnchanged`, batched `ScreensRead`, `Busy { retry_ms }` load shedding, `Backoff` + auto-reconnect (GUI/TUI/MCP), throttled scrollback text, daemon stop/restart/status, TUI & GUI command palettes.
- **Review Milestone 1:** off-lock spawn/kill/FS I/O, bounded `WorkerMsg` channel, eliminated `umask` race, client `read_line` cap, `ScreensRead` batch cap, allowlist `scrub_env`, `0o700` subdirs, `schema_version` validation on `load()`, auth-failure integration test.
- **Review Milestone 2:** typed JSON-Schema MCP tools with lazy connect and `layout_get`, `Arc<PaneScreen>` snapshots in GUI `rpc.rs`, viewport-only plain text, TUI `SessionResize` / `Busy` handling / periodic session refresh.
- **Review Milestone 3:** `verify.sh` runs `cargo fmt --check` and binary-crate unit tests (`--lib --bins`), expanded unit tests across daemon/CLI/MCP/docs, synchronized docs & manual, macOS CI + release workflow, and community hygiene files (`CONTRIBUTING.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md`).
- **Milestone 4 (Phase 2 — Persistence & Ops):**
  - `sessions.json` journal (`0o600`, `schema_version`, allowlisted env, monotonic serialized writes via `journal_write_lock`) + automatic restore-all on startup preserving `SessionId`, `LayoutSpec`, and `AgentMeta` (`--no-restore` / `AIBTERM_NO_RESTORE` opt-out).
  - `launchd` / `systemd --user` unit generation and management (`aibterm daemon service print|install|uninstall|status`).
  - `aibterm health [--json]`, `Command::DaemonHealth` / `DaemonHealth` (`healthy` field — cannot be named `ok` because `CommandResult` uses `#[serde(tag = "ok")]`), and MCP `daemon_health` tool (**20** total MCP tools at Milestone 4).
  - Zero-dep rotating `0o600` structured daemon log file (`~/.aibterm/aibtermd.log`, JSON lines by default or `text`, 10 MiB `.1` rotation).
- **Milestone 5 (Phase 3 — Real Checkpoint/Restore & Phase 4 — Multi-Agent):**
  - `VtEmulator::restore_snapshot` replay on `CheckpointRestore` (with resize reconciliation) and off-lock per-harness resume recipes (`claude`, `opencode`, `cursor-agent` probing `--help` before injecting `--resume`/`--continue` with fallback warning; `shell` cwd-only).
  - Best-effort `git_ref` capture (`HEAD`, branch, dirty flag) on checkpoints, `CheckpointGc` (`aibterm checkpoint gc`, MCP `checkpoint_gc`), and periodic/pre-restart/shutdown autocheckpoint for changed sessions (`--autocheckpoint-secs`, `--autocheckpoint-keep`).
  - Extended `AgentMeta` lifecycle (`agent_id`, `parent`, `group`, `role`, `status`, `restart_policy`, `resume_id`, `restart_count`) with background `supervise_agents` and crash-loop breaker (`AIBTERM_CRASH_LOOP_MAX`, `AIBTERM_CRASH_LOOP_WINDOW_SECS`).
  - Durable Mailbox v2: leases (`lease_ms`), `ack`/`nack`, TTL expiry (`ttl_secs`), delivery caps (`max_deliveries`), dead-letter queue (`~/.aibterm/mail/dead-letter/`), restart reclaim, and real `wait_ms` wakeup via `Notify`.
  - Zero-dep `swarm.toml` parser (`crates/aibterm-core/src/swarm.rs`) and staggered `SwarmLaunch` (`aibterm swarm launch|list`, `aibterm agent list`).
  - Scoped auth tokens (`AuthScope`: `admin`, `agent`, `readonly`) via `--scoped-token SCOPE:TOKEN` / `AIBTERM_SCOPED_TOKENS`.
  - **26** typed JSON-Schema MCP tools (+6: `checkpoint_gc`, `mailbox_ack`, `mailbox_nack`, `mailbox_dead_letters`, `agent_list`, `swarm_launch`).

- **2026-12-24 review follow-ups (`c675068`):** mailbox disk write/delete error surfacing, `mailbox_io_lock`, prepare/commit rollback; MCP checked integer conversions and aligned schema maxima; `verify.sh` current-run (`last.tsv`) vs history (`summary.tsv`); consolidated community guides.
- **Ops & diagnostics (`d485419`):** read-only `MailboxHealth` in `DaemonHealth`, dead-letter replay by ID (`aibterm mail replay`, MCP `mailbox_dead_letter_replay` — **27** total MCP tools) with dry-run, write-before-archive, restart-safe duplicate protection, and `AuthScope` enforcement; names-only `scrubbed_env_markers` diagnostics in `aibterm health` and `aibterm doctor`.
- **Phase 5 live PTY survival (`aibterm-shim`, ADR 002 Accepted):** standalone Unix-only `crates/aibterm-shim` crate/binary (`fork()+setsid()`, bounded drop-oldest ring buffer, binary framing, `0o700`/`0o600` socket + `flock`, `SUN_LEN` check, pipe-only config + 128-bit nonce, peer UID + constant-time nonce auth), daemon `--pty-backend direct|shim` (`AIBTERM_PTY_BACKEND`, default `direct`), additive `sessions.json` shim metadata, startup re-adoption with truncation gap marker, `SIGTERM`/`SIGINT` detach vs `DaemonShutdown` kill, and `aibterm doctor` shim inspection.

Roadmap & audit records:
- Resilience roadmap: [docs/PLAN-resilience.md](docs/PLAN-resilience.md)
- Code & repo health review: [docs/reviews/2026-12-14/REVIEW.md](docs/reviews/2026-12-14/REVIEW.md)
- Checkpoint snapshot: [docs/CHECKPOINT.md](docs/CHECKPOINT.md)

---

## 2. Architecture & crates

| Crate | Role |
|---|---|
| `aibterm-core` | `Command` / `CommandResult`, `DaemonHealth`, `SwarmSpec`, layout IR, protocol framing, IDs, paths (`atomic_write`), help text |
| `aibterm-pty` | `portable-pty` spawn/resize/IO with dedicated reader thread |
| `aibterm-shim` | Unix-only per-PTY owner, ring buffer, `0o600` control socket (`--pty-backend shim`, ADR 002) |
| `aibterm-vt` | `ghostty-vt` (prebuilt) wrapper: styled/viewport screen, cursor, snapshot encode/decode |
| `aibterm-harness` | Spawn (`shell`, `cursor-agent`, `claude`, `opencode`), per-harness resume probing, detect-only (`grok`, `agy`, `pi`, `devin`) |
| `aibterm-client` | NDJSON client, `Backoff`, `connect_retry`, `daemon::ensure/start/stop/restart`, SSH helper |
| `aibterm-daemon` | `aibtermd` server, scoped auth, sessions, `sessions.json` journal, layouts, checkpoints/autocheckpoint/GC, Mailbox v2, agent supervisor, rotating JSON/text log file |
| `aibterm-cli` | `aibterm` CLI (`init`, `doctor`, `guide`, `health`, `daemon` + `service`, `session`, `layout`, `checkpoint` + `gc`, `mail` v2, `harness`, `agent`, `swarm`, `remote`) |
| `aibterm-tui` | `ratatui` TUI with `Ctrl-b` chords, command palette, `SessionResize`, auto-reconnect |
| `aibterm-gui` | `egui`+`wgpu` GUI (`main.rs`, `rpc.rs`, `terminal_view.rs`, `layout_view.rs`, `chrome.rs`, `input.rs`) |
| `aibterm-mcp` | JSON-RPC 2.0 stdio MCP server (**27** tools, lazy connect, auto-reconnect) |

---

## 3. Next up: soak & default flip for `aibterm-shim`

1. Run extended soak tests on `--pty-backend shim` across macOS and Linux (RSS per shim, 20+ session re-adoption latency, long-running builds) before considering flipping the Unix default from `direct` to `shim`.
2. **Windows ConPTY** live PTY survival remains deferred to a later scope.

---

## 4. Verification commands

```bash
./scripts/verify.sh --quick       # fmt, lint (clippy), smoke, unit (lib+bins), docs assets
./scripts/ci-local.sh             # quick + integration:daemon_roundtrip + release build
```

Note: `daemon_roundtrip` spawns real PTYs and Unix sockets; run it outside any restricted sandbox if `EPERM` occurs.
