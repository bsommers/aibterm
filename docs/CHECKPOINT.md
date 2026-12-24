# Checkpoint — aibterm Phase 1 — 2026-11-28 00:41
**Status:** COMPLETE

> [!NOTE]
> **Historical Archive (Phase 1 — 2026-11-28).** Do not rely on this file for current repository state.
> For up-to-date status and roadmap, see [HANDOFF.md](../HANDOFF.md), [PLAN-resilience.md](PLAN-resilience.md), and [reviews/2026-12-14/REVIEW.md](reviews/2026-12-14/REVIEW.md). Living docs: [README.md](../README.md), [docs/README.md](README.md), and [docs/index.html](index.html).

## Goal (user's words)
> build a modern terminal to run on macos, linux, windows… libghostty… manage ai coding agents, checkpoint, restart, coordinate… MCP server… AGENTS.md… prioritize mac and linux… GUI and TUI… auto layouts… save layouts… support cursor-agent, grok, opencode, claude, agy, pi, devin… Rust
>
> go with your rec (1A daemon-first + 2A egui GUI / ratatui TUI)
>
> add a help screen, too. and ability to connect to it remotely over ssh. also right-click menus, drag, and drop, etc.
>
> Implement the plan as specified… Do NOT edit the plan file… Don't stop until you have completed all the to-dos.

## Decisions and corrections (verbatim)
- **"go with your rec"** — Phase 1 = daemon-first; GUI = egui+wgpu later/alongside; TUI = ratatui
- **VT:** `ghostty-vt` 0.9.0 (libghostty-vt 1.0.x prebuilt) — no Zig required on this machine
- **IPC:** NDJSON over Unix socket; optional TCP + auth token for SSH tunnels
- **Do NOT edit the plan file** at `~/.cursor/plans/aibterm daemon MVP-572446f9.plan.md`
- Added after plan: help screen, SSH remote, right-click menus, drag/drop (GUI + TUI mouse)

## Done (with evidence)
- Cargo workspace under `/Users/bill/src/terminals/aibterm` (not a git repo yet)
- Crates: core, pty, vt, harness, client, daemon (`aibtermd`), cli (`aibterm`), tui, mcp, gui
- `cargo build -p aibterm-daemon -p aibterm-cli -p aibterm-tui -p aibterm-mcp -p aibterm-gui` → **success**
- `cargo clippy --workspace --all-targets -- -D warnings` → **PASS**
- `./scripts/verify.sh --quick` → **PASS** (lint + smoke:smoke_core + unit)
- `cargo test -p aibterm-daemon --test daemon_roundtrip` → **PASS** (create/write/screen/mail/checkpoint create+restore/layout save+load/harness shell spawn)
- CLI smoke against temp daemon: status → session create → write → screen shows `cli-ok` → kill
- GUI E0502 fixed (collect session ids before context_menu)
- CLI clap duplicate `help` fixed (`disable_help_subcommand = true`)
- Detect-only harness stubs (grok/agy/pi/devin) reject spawn
- Docs: `README.md`, `AGENTS.md`, `docs/intent/…`, `docs/adr/001-daemon-ipc-vt.md`
- Plan todos (scaffold → verify-docs): implemented in tree; plan file intentionally **not** edited

## Dead ends (don't retry)
- System Zig/`pkg-config` libghostty — not installed; use crates.io `ghostty-vt` / `ghostty-vt-sys` prebuilts instead
- Blocking PTY read on control thread — fixed with dedicated reader thread → worker channel
- egui `MenuBar` / `frame_nr` — replaced with `egui::menu::bar` + `frame_count` (already in file)
- Holding `self.sessions.iter()` across `context_menu` closure — collect `SessionId`s first
- `std::process::Command` vs `aibterm_core::Command` in daemon_roundtrip — alias process Command
- `cargo test --lib --bins` without `--workspace` fails on bin-only crates — verify.sh uses `--workspace --lib`

## Working-tree state
- Branch: n/a (not a git repo)
- Uncommitted: entire project tree under `/Users/bill/src/terminals/aibterm`
- Stashes: none · Background jobs/agents: none · Ports: none assumed

## Authorizations and scope (RE-CONFIRM after reset)
- May implement full Phase 1 plan in-tree
- Do not edit the plan file
- Do not commit unless user asks
- No push/remote publish authorized

## Baseline check
- `./scripts/verify.sh --quick` → PASS
- `cargo build -p aibterm-gui` → OK
- `cargo test -p aibterm-daemon --test daemon_roundtrip` → OK
- CLI help / session roundtrip → OK

## Exact next command
```bash
# Phase 1 complete. Optional next:
# - git init + first commit (only if user asks)
# - Phase 1.5 GUI polish / Windows stubs
cd /Users/bill/src/terminals/aibterm && ./scripts/verify.sh --quick
```

## Resume focus (for /compact keep)
Keep: Phase 1 COMPLETE, do-not-edit-plan, no-commit-unless-asked, verify green, checkpoint path `docs/CHECKPOINT.md`.
