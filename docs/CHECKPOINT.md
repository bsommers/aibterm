---
status: IN PROGRESS — needs resume
next: `./scripts/verify.sh --quick`
---
# Checkpoint — aibterm Milestones 1–3 complete (ready for Milestone 4) — 2026-12-23
**Status:** IN PROGRESS — needs resume

## Done (with evidence)
- **Milestone 3 (Docs, Tests & CI Hygiene)** committed on `main` at `b8f4bc6` (26 files, +738/-278).
- Prior completed milestones on `main`:
  - `73fe73f` — Milestone 2: 19 JSON-Schema-typed MCP tools with lazy connect & `layout_get`, `Arc<PaneScreen>`, viewport text, TUI `SessionResize`/`Busy`/refresh
  - `a6278a8` — Milestone 1: off-lock spawn/kill & FS I/O, bounded `WorkerMsg`, eliminated `umask` race, client `read_line` cap, `ScreensRead` batch cap, allowlist `scrub_env`, `0o700` subdirs, `schema_version` validation, mailbox `Notify`, auth-failure test
  - `2549787` — Phase 0b: client input/selection/exit-code fixes & strict enum parsing
  - `c92d28a` — 2026-12-14 code & repo health review (`docs/reviews/2026-12-14/REVIEW.md`)
  - `1c2c1aa` — Phase 1 storm control (`Hello`, `since_generation`, `ScreensRead`, `Busy`, `Backoff`, auto-reconnect)
  - `9cb39af` — Phase 0 hardening (`flock`, atomic writes, constant-time auth, caps, name validation, SIGTERM/SIGINT cleanup)
- Verification run on `b8f4bc6`:
  - `./scripts/verify.sh` → `PASS 6/6 13s`
    - `fmt` (`cargo fmt --check`) → PASS (1s)
    - `lint` (`cargo clippy --workspace --all-targets -- -D warnings`) → PASS (4s)
    - `smoke:smoke_core` → 3/3 passed (0s)
    - `unit` (`cargo test --workspace --lib --bins --no-fail-fast`) → 68/68 passed (3s)
    - `unit:test_docs_assets` → 4/4 passed (2s)
    - `integration:daemon_roundtrip` → 17/17 passed (1.24s, run unsandboxed)
  - `cargo build -q --release -p aibterm-daemon -p aibterm-cli -p aibterm-tui -p aibterm-mcp -p aibterm-gui` → PASS (18s)
  - Workflow YAML validation (`ci.yml`, `pages.yml`, `release.yml`) → PASS (PyYAML, no `${{` interpolation inside `run:` blocks)

## Locked decisions & dead ends (do not regress)
- **Daemon owns PTYs (`aibtermd`)**; clients never hold shell processes.
- **Prebuilt `ghostty-vt`** — no system Zig required.
- **Do not edit `~/.cursor/plans/...`** (historical constraint from Phase 1).
- **Windows crash survival** is deferred to a later scope (`docs/PLAN-resilience.md`).
- **Conserve hosted GitHub Actions minutes** — run `./scripts/ci-local.sh` locally before pushing; do not push unprompted.
- **`scripts/verify.sh`** now emits `fmt` and runs `--workspace --lib --bins` (previously `--lib` alone skipped all 29 binary-crate unit tests).
- **`integration:daemon_roundtrip`** spawns real Unix sockets and PTYs, which fail with `Operation not permitted` (`EPERM`) inside restricted sandboxes — re-run only that stage unsandboxed when needed.
- **Phase 1 historical checkpoint** is preserved in git history (`264c6fe`..`b8f4bc6`).

## Working-tree state
- **Branch:** `main`, ahead of `origin/main` by 19 commits (20 after committing this checkpoint)
- **Working tree:** clean before this checkpoint
- **Background tasks / daemons:** none assumed

## Next steps (exact commands, in order)
1. `cd /Users/bill/src/terminals/aibterm && ./scripts/verify.sh --quick` → expect `PASS` on all quick stages (`fmt`, `lint`, `smoke:smoke_core`, `unit`, `unit:test_docs_assets`).
2. Review **Milestone 4 (Phase 2 — Persistence & Ops)** in `docs/PLAN-resilience.md` and `docs/reviews/2026-12-14/REVIEW.md`:
   - `sessions.json` journal (sessions, layout, `AgentMeta`) + "restore all" on daemon startup with stable IDs.
   - `launchd` / `systemd` user service units (`KeepAlive` / `Restart`).
   - `aibterm health` / structured daemon log file.
3. Optional (only if the user asks): run `./scripts/ci-local.sh` and `git push origin main`.

## Open questions
- None blocking Milestone 4. (Phase 5 `aibterm-shim` live PTY survival still requires an ADR before starting.)
