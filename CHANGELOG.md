# Changelog

All notable changes to this project are documented in this file.

## [Unreleased]

### Added
- **Phase 2 persistence & ops (Milestone 4):**
  - `sessions.json` crash-safe session & layout journal (`0o600`, `schema_version`, allowlisted env, monotonic serialized writes) with automatic restore-all on daemon startup preserving `SessionId`, `LayoutSpec`, and `AgentMeta` (`--no-restore` / `AIBTERM_NO_RESTORE` opt-out)
  - `aibterm daemon service print|install|uninstall|status` for `launchd` (`KeepAlive` on non-zero exit) and `systemd --user` (`Restart=on-failure`) units
  - `aibterm health [--json]`, `Command::DaemonHealth` / `DaemonHealth` (`healthy` field), and MCP `daemon_health` tool (20 total MCP tools)
  - Rotating `0o600` structured daemon log file (`~/.aibterm/aibtermd.log`, JSON lines by default or `text`, 10 MiB rotation to `.1`)
- **Phase 0 hardening:** layout/checkpoint name validation, request/payload/connection caps, single-instance `flock`, atomic `0o600`/`0o700` writes, constant-time token comparison, checkpoint `schema_version`, SIGTERM/SIGINT socket cleanup, protocol version check
- **Phase 1 storm control:** `Hello` handshake, `since_generation` / `ScreenUnchanged`, batched `ScreensRead`, `Busy { retry_ms }` load shedding, `Backoff` + auto-reconnect across GUI/TUI/MCP, throttled scrollback text
- **Daemon lifecycle & palettes:** `aibterm daemon start|stop|restart|status`, GUI `Daemon` menu & command palette, TUI `Ctrl-b : / p` command palette and `Ctrl-b R/X`
- **MCP (Milestone 2):** JSON Schema `properties`/`required` on all 19 tools (including `layout_get`), lazy daemon connect on first `tools/call`, proper notification handling, `isError: true` on errors
- **TUI & GUI parity (Milestone 2):** `Arc<PaneScreen>` snapshots and error surfacing in GUI `rpc.rs`, viewport-only plain text, TUI `SessionResize`, `Busy` handling, and periodic session refresh
- **Tests, docs & CI hygiene (Milestone 3):** `fmt` and `--bins` wired into `scripts/verify.sh`, expanded daemon/CLI/MCP/docs unit tests, synchronized `HANDOFF.md` / user manual / `architecture.md`, `macos-latest` CI job, `.github/workflows/release.yml`, `CONTRIBUTING.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md`

### Fixed
- **Phase 0b client fixes:** splitter drag resize, single paste path, OSC 52 baseline, wide-char selection/copy, mouse release outside pane, non-QWERTY Ctrl chords, command-bar `Ctrl-C` on Linux/Windows, Windows `AltGr`, TUI `unshifted_codepoint`, `exec_sibling` exit codes, strict enum parsing
- **Milestone 1 concurrency & security:** off-lock session spawn/kill and FS I/O, bounded `WorkerMsg` channel, removed `umask(0o177)` race, client `read_line` cap, `ScreensRead` batch cap, allowlist `scrub_env`, `0o700` subdirs, `schema_version` validation on `load()`, mailbox `Notify` wakeup, GUI mouse-tracking deadlock regression test

## [0.1.0] — 2026-11-28

### Added
- Daemon-first terminal control plane (`aibtermd`) with PTY + `ghostty-vt`
- Uniform `Command` / `CommandResult` surface for CLI, TUI, GUI, and MCP
- Layout engine: Tile / Stack / Grid auto layouts with save/load
- Checkpoint create/restore and durable mailbox
- Harness adapters: shell, cursor-agent, claude, opencode (spawn); grok/agy/pi/devin (detect-only)
- Help screen, SSH remote via TCP+token, GUI right-click menus and drag/drop
- **Phase 1.5 GUI:** egui+wgpu, reconnect UI, write bar, layout load, themed panes
- `scripts/install.sh` multi-scope installer; CLI `init` / `doctor` / `guide`
- `scripts/ci-local.sh` + `.github/workflows/ci.yml` (quota-conserving)
- Documentation suite, neon-grid GitHub Pages site, and brand kit
- `scripts/verify.sh` and `scripts/render-graphics.py`

### Verified
- `./scripts/verify.sh --quick` → PASS
- `./scripts/ci-local.sh` → PASS (local)
- `cargo test -p aibterm-daemon --test daemon_roundtrip` → PASS
- `cargo clippy --workspace --all-targets -- -D warnings` → PASS
