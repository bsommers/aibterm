# aibterm — Code & Repo Health Review (2026-12-14)

**Reviewed against:** `HEAD` (`8456b8c`), `README.md`, `docs/purpose.md`, and `docs/PLAN-resilience.md`.  
**Mode:** Read-only audit across three parallel lenses (Backend/Security, Clients/UX, Docs/Tests/Ops) plus baseline verification.

---

## 1. Verdict & Grades

aibterm has a clean 10-crate architecture, solid Phase 0 safety hardening (`flock`, `atomic_write`, `ct_eq`, `MAX_LINE_BYTES`, `is_valid_name`), and working Phase 1 storm control (`Hello`, `since_generation`, `ScreensRead`, `Busy`, `Backoff`). However, **global daemon lock contention**, **6 unfinished Phase 0b client bugs**, **empty MCP tool schemas**, **missing CLI/MCP/daemon unit tests**, and **stale docs (`HANDOFF.md`, checkpoint-restore docs)** hold it back from production readiness.

| Dimension | Grade | Summary |
|---|---|---|
| Core & Daemon Architecture | **B-** | Good Phase 0/1 primitives, but `Mutex<DaemonState>` is held across blocking `join()` / `recv_timeout()` / sync FS I/O; `umask(0o177)` races with Tokio threads; `WorkerMsg` channel is unbounded; 10 MB scrollback is formatted every 100 ms. |
| Clients & UX (`gui`, `tui`, `cli`, `mcp`) | **C+** | GUI has layout/cursor/reconnect foundations, but `rpc.rs` clones all `StyledScreen`s at 60 FPS with `.lock().unwrap()`; 6 Phase 0b input/selection bugs remain; MCP has empty `{}` schemas and blocks `initialize` up to 10s; TUI lacks `SessionResize` and `LayoutSpec` rendering. |
| Security & Robustness | **B-** | Strong Phase 0 baseline, but `scrub_env` uses a denylist, `layouts/`/`checkpoints/`/`mail/` subdirs don't enforce `0o700`, `schema_version` isn't validated on `load()`, `aibterm-client` `read_line` is uncapped, and auth failure has no integration test. |
| Tests, CI & Ops | **C** | `verify.sh --quick` (5/5) and `daemon_roundtrip` (14/14) pass, but 6 of 9 `verify.sh` tiers are empty, `aibterm-cli` and `aibterm-mcp` have 0 tests, `cargo fmt --check` is never run, CI is `ubuntu-latest` only (no macOS), and `.github/` lacks community/release workflows. |
| Docs & Alignment | **C+** | Rich docs and diagrams, but `HANDOFF.md` is severely stale (cites deleted `cursor.rs` and "uncommitted" work), `architecture.md` / `04-checkpoints-and-mailbox.md` still claim removed stdin banner injection, and `02`/`06` user manual chapters lag behind shipped features. |

---

## 2. Baseline Verification

| Command | Result | Notes |
|---|---|---|
| `./scripts/verify.sh --quick` | **PASS (5/5, 8s)** | `lint` (`clippy -D warnings`), `unit` (`--workspace --lib`), `unit:test_docs_assets`, `smoke:smoke_core` (3 tests) |
| `./scripts/ci-local.sh` (sandboxed) | **FAIL** on `daemon_roundtrip` | 12/14 failed on Unix socket/PTY inside sandbox |
| `cargo test -p aibterm-daemon --test daemon_roundtrip` (unsandboxed) | **PASS (14/14, 1.16s)** | All Phase 0/1 daemon integration tests pass |

---

## 3. Progress Against `docs/PLAN-resilience.md`

- **Phase 0 (Safety & honesty):** Mostly done. Remaining gaps: no `auth_token` failure test in `daemon_roundtrip.rs`; `AgentMeta` `label`/`notes` not persisted on live `Session`.
- **Phase 0b (Code-review fixes):** 6/12 fixed (splitter drag, paste dedup, OSC 52 baseline, non-QWERTY GUI Ctrl chords, GUI restart harness/slot, stack `active` index). **6 remain open** (see findings below).
- **Phase 1 (Kill the storm):** Shipped (`Hello`, `since_generation`, `ScreensRead`, `Busy`, `Backoff`, 100 ms scrollback throttle). Deferred: cloning screens outside `Mutex<DaemonState>`, viewport-only plain text, mailbox `Notify`, subscribe/push stream.
- **Phases 2–5:** Not started (crash-safe `sessions.json` journal, launchd/systemd, `VtEmulator::restore_snapshot` + per-harness resume, durable leased mailbox + `AgentMeta` lifecycle, `aibterm-shim`).

---

## 4. Prioritized Findings

### High

| Area | Finding | Evidence | Fix |
|---|---|---|---|
| Daemon | Blocking `join()`, `recv_timeout(5s)`, and sync FS I/O inside `Mutex<DaemonState>` | `crates/aibterm-daemon/src/server.rs:213-218`, `state.rs:101,134,321-323,364`, `session.rs:247,257` | Remove `Session` from map under lock, run `kill`/`spawn` in `spawn_blocking`; use `tokio::sync::oneshot` for snapshots. |
| Daemon | Process-global `libc::umask(0o177)` races with Tokio worker threads | `crates/aibterm-daemon/src/main.rs:71,104`, `server.rs:71-77` | Bind socket inside a `0o700` dir (or set umask before spawning Tokio threads). |
| Daemon | Unbounded `mpsc::channel::<WorkerMsg>` between PTY reader and VT worker | `crates/aibterm-daemon/src/session.rs:94,100-124` | Switch to `mpsc::sync_channel` (e.g., 256–1024) for backpressure. |
| GUI (0b) | Wide-char selection/copy/glyph lookup assumes 1 char = 1 column | `crates/aibterm-gui/src/terminal_view.rs:794-872` | Map display-width columns to char ranges (`unicode-width` / `StyledSpan`). |
| GUI (0b) | Mouse release dropped when pointer leaves pane | `crates/aibterm-gui/src/terminal_view.rs:444-473` | Always forward `MouseAction::Release` when tracking is active (clamped to pane). |
| GUI (0b) | Command-bar `Ctrl-C` dead on Linux/Windows (`modifiers.command` == `ctrl`) | `crates/aibterm-gui/src/chrome.rs:356-360` | Check `modifiers.mac_cmd` instead of `modifiers.command`, or handle `Ctrl+C` first. |
| GUI (0b) | Windows `AltGr` (`Ctrl+Alt`) suppressed by `Event::Text` guard | `crates/aibterm-gui/src/input.rs:93-96,128-130` | Allow `Event::Text` when `modifiers.ctrl && modifiers.alt`. |
| GUI | `rpc.rs` clones full `RpcSnapshot` (all `StyledScreen`s) at 60+ FPS with 20+ `.lock().unwrap()` | `crates/aibterm-gui/src/rpc.rs:151-153`, `gui/src/main.rs:538` | Wrap `PaneScreen` in `Arc<PaneScreen>` and avoid `.unwrap()` on mutexes. |
| GUI | `rpc.rs` silently drops requests on disconnect; UI ignores `CommandResult::Error` | `crates/aibterm-gui/src/rpc.rs:235-238,279-330` | Surface errors/disconnects in UI; sleep accurately until `next_connect`. |
| TUI | Missing `SessionResize` (hardcodes `80x24`), `LayoutSpec` rendering, `Busy` handling, and periodic `SessionList` refresh | `crates/aibterm-tui/src/main.rs:231-236,482,553-591,599-600,654-685` | Send `SessionResize` on resize; handle `Busy`; refresh session list; add palette/layout/checkpoint/harness actions. |
| MCP | All 18 tool `inputSchema`s are empty `{}`; startup blocks up to 10s before `initialize` | `crates/aibterm-mcp/src/main.rs:16,94-124` | Define full JSON Schema `properties` & `required` per tool; lazy-connect on first `tools/call`. |
| Tests | 6 of 9 `verify.sh` tiers empty; 0 tests in `aibterm-cli`, `aibterm-mcp`, and `aibterm-daemon/src` | `scripts/verify.sh:26,38-51`, `crates/aibterm-cli`, `crates/aibterm-mcp`, `crates/aibterm-daemon/src` | Add CLI, MCP stdio, and daemon unit tests (auth, `checkpoint.rs`, `mailbox.rs`); populate or prune empty tiers. |
| CI/Ops | CI runs `ubuntu-latest` only (no macOS); missing `CONTRIBUTING.md`, `SECURITY.md`, `release.yml` | `.github/workflows/ci.yml:27-43`, `.github/` | Add `macos-latest` job (e.g., tag/dispatch), `release.yml`, and GitHub hygiene files. |
| Docs | `HANDOFF.md` cites deleted `cursor.rs` and "uncommitted" files; `architecture.md` / `04` claim removed stdin banner injection | `HANDOFF.md:104,139-155`, `docs/architecture.md:52`, `docs/usermanual/04-checkpoints-and-mailbox.md:13`, `state.rs:357` | Archive/update `HANDOFF.md`; update restore docs & stale comment in `state.rs:357`. |

### Medium & Low (Key Items)

- **Scrollback formatting (`session.rs:278,470`)**: Formats full 10 MB scrollback every 100 ms and clones `text` even for `Styled`/`Summary`. Keep `SharedScreen.text` to viewport or omit when `Styled` is requested.
- **Client `read_line` uncapped (`aibterm-client/src/lib.rs:99-100`) & `ScreensRead.reads` uncapped (`state.rs:199-207`)**: Add `read_capped_line` + I/O timeout in client and cap `reads.len()` (e.g., ≤ 256).
- **Security hardening (`checkpoint.rs:107-134`, `paths.rs:42-53`)**: Replace `scrub_env` denylist with allowlist; `chmod 0o700` `layouts/`/`checkpoints/`/`mail/`; validate `rec.schema_version == 1` on `load()`.
- **Mailbox `Notify` (`server.rs:193-212`)**: Replace 25 ms polling + repeated `check_auth` with per-agent `tokio::sync::Notify`.
- **TUI `unshifted_codepoint` (`tui/main.rs:839-912`) & CLI `exec_sibling` (`cli/main.rs:400-408`)**: Add shifted-to-unshifted ASCII table in TUI; propagate child exit code in `exec_sibling`.
- **CLI & MCP enum validation (`cli/main.rs:299-303,349-353`, `mcp/main.rs:212-216,299-307`)**: Reject unknown `layout auto` modes / `harness signal` values instead of silently defaulting to `Tile`/`Restart`.
- **MCP protocol & reconnect polish (`mcp/main.rs:40-81,126-175,312-313`)**: Ignore all notifications without `id`, return `isError: true` on tool errors, call `hello("mcp")`, clear `*client = None` on retry failure, expose `layout_get`.
- **GUI cell-grid drift & monolithic files**: `terminal_view.rs` (981L), `gui/main.rs` (972L), `chrome.rs` (843L) — paint per-cell or fix wide-char/bold drift; split `GuiApp::update`.
- **`verify.sh` `fmt` & `ci-local.sh` duplicate (`verify.sh:29-63`, `ci-local.sh:7-14`)**: `cargo fmt --check` is defined in `cmd_for` but never emitted by `all_stages()`.
- **Doc sync (`02-daemon-and-sessions.md`, `06-tui-gui-and-remote.md`, `docs/CHECKPOINT.md`, `docs/EVIDENCE.md`, `CHANGELOG.md`, `docs/index.html`)**: Sync user manual with `help.rs`, align `Phase 1` vs `Phase 1.5`, update `CHANGELOG.md` `[Unreleased]`.

---

## 5. Improvement Plan (Milestones)

### Milestone 1 — Finish Phase 0b & High-Severity Concurrency/Safety (~2–3 days)
1. **GUI/TUI/CLI Phase 0b fixes:** wide-char selection/copy (`terminal_view.rs`), mouse release outside pane (`terminal_view.rs`), command-bar `Ctrl-C` (`chrome.rs`), Windows `AltGr` (`input.rs`), TUI `unshifted_codepoint` (`tui/main.rs`), `exec_sibling` exit code (`cli/main.rs`).
2. **Daemon lock & channel safety:** move `Session::kill`/`spawn`/FS I/O off `Mutex<DaemonState>`, use `oneshot` for snapshots, bound `WorkerMsg` with `sync_channel`, eliminate `umask(0o177)` race.
3. **Bounds & security:** cap `aibterm-client` `read_line` + `ScreensRead.reads.len()`, switch `scrub_env` to allowlist, `0o700` subdirs, validate `schema_version == 1`.

### Milestone 2 — Client, MCP & Performance Hardening (~2–3 days)
1. **MCP server:** add JSON Schema `properties`/`required` to all 18 tools, lazy-connect on first `tools/call`, fix JSON-RPC notifications & `isError: true`, call `hello("mcp")`, add `layout_get` & strict enum validation.
2. **GUI/TUI performance & parity:** wrap `PaneScreen` in `Arc` in `rpc.rs`, surface `CommandResult::Error`, keep `SharedScreen.text` to viewport; add `SessionResize`, `Busy` handling, and periodic `SessionList` refresh to TUI.

### Milestone 3 — Docs, Tests & CI Hygiene (~2 days)
1. **Docs:** archive/update `HANDOFF.md` & `docs/CHECKPOINT.md`; fix restore docs (`architecture.md`, `04-checkpoints-and-mailbox.md`, `state.rs:357`); sync `02` & `06` user manual, `CHANGELOG.md`, `docs/EVIDENCE.md`, `docs/index.html`.
2. **Tests:** add auth-failure integration test, `checkpoint.rs`/`mailbox.rs` unit tests, `aibterm-cli` & `aibterm-mcp` tests; wire `cargo fmt --check` into `verify.sh`.
3. **CI/GitHub:** add `macos-latest` CI job, `release.yml` on `v*` tags, `CONTRIBUTING.md`, `SECURITY.md`, `CODE_OF_CONDUCT.md`.

### Milestone 4 — Phase 2 Persistence & Ops (~3 days, from `PLAN-resilience.md`)
1. `sessions.json` journal (sessions, layout, `AgentMeta`) + "restore all" on daemon startup.
2. `launchd` / `systemd` user service units + `aibterm health` / structured log file.

### Milestone 5 — Phase 3–4 Real Checkpoint/Restore & Multi-Agent (from `PLAN-resilience.md`)
1. Wire `VtEmulator::restore_snapshot` + per-harness resume recipes + autocheckpoint/GC.
2. Durable leased `Mailbox` with `tokio::sync::Notify` + `AgentMeta` lifecycle/crash-loop breaker. *(Phase 5 `aibterm-shim` remains deferred pending ADR.)*

---

## 6. What Was Not Checked
- Interactive GUI rendering on Linux/Wayland/X11 and Windows (reviewed statically only).
- Live multi-agent harness spawning (`claude`, `opencode`, `cursor-agent`).
- Long-running soak / memory-growth behavior under `aibtermd`.
