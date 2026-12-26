# ADR 002: Per-PTY shim process (`aibterm-shim`) for live PTY survival

**Status:** Accepted (implemented behind `--pty-backend direct|shim`, default `direct`) · **Date:** 2026-12-26 · **Amends:** [ADR 001](001-daemon-ipc-vt.md)

## Context

Today `aibtermd` owns every `PtySession` master fd in-process (`crates/aibterm-pty/src/lib.rs`, `crates/aibterm-daemon/src/session.rs`). Any `SIGKILL`, OOM kill, panic, or in-place upgrade of `aibtermd` closes every master fd (`SIGHUP`/`EIO`), terminating all running shells, builds, editors, and coding agents.

Phases 2–4 (`sessions.json` journal in `crates/aibterm-daemon/src/journal.rs`, `VtEmulator::restore_snapshot`, and per-harness resume recipes) recover session IDs, layouts, screen history, and `AgentMeta`, but respawn fresh processes. That loses live in-memory process state (editor buffers, running builds, interactive REPLs, nested SSH sessions).

Constraints:
- **Platform scope:** macOS and Linux only. **Windows ConPTY crash survival is explicitly deferred.**
- **Client isolation (ADR 001 preserved):** CLI, TUI, GUI, and MCP never talk to PTYs or shims directly; they continue to speak only the single `Command` protocol to `aibtermd`.
- **Security & hygiene:** Keep `0o700` private directories and `0o600` sockets (`crates/aibterm-core/src/paths.rs`), bounded memory, and reversible rollout alongside the current in-process backend.

## Decision

Introduce a minimal, Unix-only per-session binary `aibterm-shim` (new crate `crates/aibterm-shim`) that owns exactly one PTY master fd and child process group (`setsid`), maintains a bounded output ring buffer (default 1 MiB, dropping oldest bytes on overflow so the child never blocks), and serves a private `0o600` Unix control socket under `$AIBTERM_HOME/shims/<short-id>.sock` (inside a `0o700` `shims/` directory with a sibling exclusive `flock` file `<short-id>.lock`).

`aibtermd` retains ownership of `ghostty-vt`, layouts, checkpoints, mailbox, agent supervision, scoped auth, and all client IPC. PTY I/O moves behind a `PtyBackend` trait with two implementations — `direct` (current in-process `PtySession`) and `shim` (`aibterm-shim`) — selectable via `--pty-backend direct|shim` / `AIBTERM_PTY_BACKEND`. Default remains `direct` during initial rollout until soak gates pass, then flips to `shim` on Unix.

Spawn and re-adoption protocol:
1. **Spawn (`shim` mode):** `aibtermd` launches a detached `aibterm-shim`, passes the session ID and a random 128-bit `shim_nonce` over an inherited pipe/stdin (never CLI argv), waits for readiness, attaches as sole controller, and persists additive `#[serde(default)]` fields (`shim_sock`, `shim_pid`, `shim_nonce`) in `sessions.json` (`0o600`).
2. **Startup re-adoption:** `aibtermd` probes recorded shims, verifies same-UID peer credentials (`SO_PEERCRED` / `LOCAL_PEERCRED`) and `shim_nonce` (constant-time compare), replays buffered ring output into `VtEmulator` (emitting an explicit marker if bytes were truncated while the daemon was down), and falls back to Phase 2 journal respawn or `AgentStatus::Exited` for dead shims.
3. **Lifecycle semantics:** `aibterm daemon stop` sends `Kill` to active shims before exiting (ending sessions, matching existing UX); `aibterm daemon restart`, `SIGTERM`, and daemon crashes leave shims alive for re-adoption by the next `aibtermd`.

## Consequences

- **Pros:** Live shells, builds, editors, and coding agents survive `aibtermd` `kill -9`, panics, and daemon upgrades. `aibterm-shim` stays small and boring (no `ghostty-vt`, no tokio runtime bloat). All client surfaces (CLI, TUI, GUI, MCP) remain unchanged.
- **Cons:** One extra lightweight process and Unix socket per live session. Shim binary upgrades apply only to newly spawned sessions. Output exceeding the ring buffer cap while `aibtermd` is down is truncated with an explicit gap marker.
- **What gets harder:** Orphan shim detection and reaping (`aibterm doctor`), two-hop IPC debugging (`aibtermd` ↔ `aibterm-shim`), and staying under macOS `SUN_LEN` (~104-byte Unix socket path limit) when `$AIBTERM_HOME` is long.

## Defense

### Stability

| Failure mode | Invariant | Recovery path |
|---|---|---|
| Daemon `SIGKILL` or restart mid-output | Shim ignores `SIGPIPE` and continuously drains PTY master into the bounded ring buffer | Child never blocks on a full PTY pipe; next `aibtermd` replays ring buffer and marks any dropped-byte gap |
| Shim crash or child exit while daemon is down | Shim records exit status before unlinking socket (or releases `flock` on death) | Daemon detects `ENOENT`/`ECONNREFUSED` or unheld `.lock` and falls back to journal respawn or `AgentStatus::Exited` |
| Daemon crash mid-spawn before `sessions.json` flush | Shim requires an initial controller attach within a startup timeout (default 10s) | Shim self-terminates cleanly instead of leaking an untracked orphan |
| Stale socket, PID reuse, or local spoofing | `0o700` `shims/` dir, `0o600` socket, exclusive `flock` on `<short-id>.lock`, peer UID check (`SO_PEERCRED`/`LOCAL_PEERCRED`), and 128-bit `shim_nonce` passed via pipe (not argv) | Unauthenticated or wrong-UID callers are rejected; stale sockets without an active `flock` are unlinked safely |
| macOS `SUN_LEN` (~104-byte) socket path limit | Short `<short-id>.sock` filename under `shims/`, validated before `bind()` | Clear pre-bind error suggesting a shorter `AIBTERM_HOME` / shim dir rather than silent truncation or cryptic OS failure |
| Orphaned shims after manual kill / `daemon stop` vs `daemon restart` | `daemon stop` sends `Kill` and waits briefly for exit; `daemon restart` preserves shims | `aibterm doctor` detects and reports live shims not referenced by `sessions.json` or the active daemon |
| Disk full or spawn failure | Shim completes bind and initial handshake before daemon registers the session | Daemon returns `CommandResult::Error` without mutating layout or `sessions.json` |

### Critic

- **Strongest objection:** Phases 2–4 already provide journal restore, `VtEmulator::restore_snapshot` replay, and per-harness resume. Is adding a process, socket, `SUN_LEN` constraint, and orphan reaper per session worth the complexity?
- **Answer:** Respawn/resume cannot preserve in-memory interactive state (unsaved editors, long builds, REPL state, nested SSH sessions) across daemon upgrades or crashes. Isolating a tiny, VT-free shim behind `PtyBackend` keeps blast radius minimal, preserves ADR 001's client isolation, and makes rollout fully reversible.
- **Alternatives considered and rejected:**
  1. *Do nothing (keep PTYs inside `aibtermd` and rely on Phases 2–3 respawn/resume)* — kills every live interactive process on daemon upgrade or crash.
  2. *Single shared FD-holder / systemd `FDSTORE` (`SCM_RIGHTS`)* — `FDSTORE` is Linux-only (excludes macOS), and a shared holder recreates a single-process blast radius for all sessions.
  3. *Run `ghostty-vt` inside each shim* — duplicates VT memory and FFI per session, couples shim stability to VT upgrades, and widens the shim crash surface.
  4. *Wrap external `tmux`/`dtach`* — breaks native layout/resize/`AgentMeta` invariants and adds external runtime dependencies.
- **What evidence would make us revisit:** Soak tests showing >4 MiB RSS per shim, >50 ms/session re-adoption latency at 20+ sessions, or recurring macOS `SUN_LEN` / orphan-reaping failures — in which case keep `direct` as default and evaluate exec-in-place fd inheritance.

## Enforced by

Pre-merge Phase 5 verification checks (to land with `crates/aibterm-shim`):
- **`aibterm-shim` unit tests:** ring-buffer wraparound and truncation gap marker; non-blocking PTY drain with no controller attached; pipe-only nonce delivery (never in argv); `0o700` dir / `0o600` socket modes; `SUN_LEN` pre-bind rejection.
- **Daemon/shim integration tests:** `kill -9` `aibtermd` preserves live shell PID and in-memory shell variable across restart; output flood exceeding ring cap while daemon is down does not deadlock the child and stays within bounded memory; wrong `shim_nonce` and mismatched peer UID are rejected; stale socket/unheld `.lock` cleanup; `daemon stop` leaves zero orphaned shims; 20-session `kill -9` re-adoption fault-injection test.
