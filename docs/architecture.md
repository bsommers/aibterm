# Architecture

[← Docs hub](README.md) · [← Project README](../README.md)

![Architecture overview](assets/examples/architecture-overview.svg)

*Clients speak one Command protocol to `aibtermd`, which owns PTY + ghostty-vt + harnesses.*

## Layers

| Layer | Crate(s) | Role |
|-------|----------|------|
| Core contracts | `aibterm-core` | `Command`, layout IR, IDs, help text, protocol framing |
| PTY | `aibterm-pty` | `portable-pty` spawn/resize/IO; dedicated reader thread |
| Shim (Unix) | `aibterm-shim` | Optional per-PTY owner, ring buffer, `0o600` control socket for live survival across daemon restarts ([ADR 002](adr/002-pty-shim-ownership.md)) |
| VT | `aibterm-vt` | `ghostty-vt` wrapper: screen text + snapshot encode/decode |
| Harness | `aibterm-harness` | Detect/spawn adapters; ties each agent session to its own conversation |
| Daemon | `aibterm-daemon` (`aibtermd`) | Socket/TCP server, sessions, layout, checkpoint, mailbox |
| Client lib | `aibterm-client` | NDJSON client + SSH tunnel helper |
| Surfaces | `aibterm-cli`, `aibterm-tui`, `aibterm-gui`, `aibterm-mcp` | Human and agent frontends |

See [the repository guide](repository.md) for entry points, [the wire and tool reference](interfaces.md) for external clients and [operations](operations.md) for restart behavior.

## Data flow

```mermaid
flowchart LR
  CLI[CLI] --> Sock[Unix / TCP]
  TUI[TUI] --> Sock
  GUI[GUI] --> Sock
  MCP[MCP] --> Sock
  Sock --> Disp[CommandDispatcher]
  Disp --> Sess[SessionManager]
  Disp --> Lay[LayoutEngine]
  Disp --> Cp[CheckpointStore]
  Disp --> Mail[Mailbox]
  Disp --> Har[HarnessRegistry]
  Sess --> PTY[portable-pty]
  Sess --> VT[ghostty-vt]
```

## IPC

- **Framing:** newline-delimited JSON request/response (`aibterm-core` protocol), capped line lengths, protocol version check, and `Hello` handshake.
- **Polling & load shedding:** `since_generation` → `ScreenUnchanged`, batched `ScreensRead`, and `Busy { retry_ms }` past the connection cap (`AIBTERM_MAX_CONNECTIONS`).
- **Unix:** `~/.aibterm/aibtermd.sock` (override `AIBTERM_SOCK` / `AIBTERM_HOME`) inside a `0o700` data directory; single-instance `flock` with graceful SIGTERM/SIGINT cleanup.
- **TCP:** `aibtermd --listen 127.0.0.1:7422`; `0o600` token in `~/.aibterm/auth.token` (constant-time compare).

## Layout IR

Tree of Split | Pane | Stack persisted as JSON under `~/.aibterm/layouts/`. Auto modes: **Tile**, **Stack**, **Grid**.

## Checkpoint, journal, logging, mailbox & supervision

- **Session journal (`sessions.json`):** structural mutations (create, kill, layout changes, harness spawn/restart, checkpoint restore, drag) and graceful shutdown atomically persist active sessions (stable `SessionId`, `cwd`/`pwd`, `argv`, allowlisted env, `cols`×`rows`, `AgentMeta`) and `LayoutSpec` as `0o600` JSON under `~/.aibterm/sessions.json`. On startup (unless `--no-restore` / `AIBTERM_NO_RESTORE`), `aibtermd` restores all sessions with their original IDs and reconciles the layout. Corrupt or unsupported-schema journals warn and are skipped cleanly.
- **Structured logging:** `aibtermd` writes rotating `0o600` structured logs (JSON lines by default, configurable via `--log-format text`) to `~/.aibterm/aibtermd.log` alongside stderr output. `aibterm health [--json]` (and MCP `daemon_health`) reports protocol, session liveness, restored count, connection usage, journal status, and log path.
- **Checkpoints & resume:** checkpoints store `schema_version`, VT snapshot (base64), screen text, cwd/argv, allowlisted env (secrets excluded), cols/rows, `AgentMeta`, and best-effort `git_ref` (`HEAD`, branch) as atomic `0o600` JSON files under `~/.aibterm/checkpoints/` (`list` skips corrupt files and unsupported schema versions). `CheckpointRestore` replays the VT snapshot via `VtEmulator::restore_snapshot` (reconciling terminal dimensions) and resolves per-harness resume commands off-lock (`claude`, `opencode`, `cursor-agent` probe CLI `--help` before injecting `--resume`/`--continue` and fall back with a warning; a resumed agent keeps a fixed per-CLI list of its saved options, such as the model and the permission options, and the rest is left out with a warning that names no value; `shell` is cwd-only). Autocheckpoint snapshots changed sessions periodically (`--autocheckpoint-secs`), before restart, and on graceful shutdown, enforcing retention via `CheckpointGc` (`--autocheckpoint-keep`) and removing automatic checkpoints after 30 days. The daemon holds at most 128 sessions (`AIBTERM_MAX_SESSIONS`) and 500 checkpoints of at most 16 MiB.
- **Mailbox v2:** durable per-agent queue under `~/.aibterm/mail/` supporting leases (`lease_ms`), `ack`/`nack` (with optional requeue), TTL expiry (`ttl_secs`), delivery caps (`max_deliveries`), a dead-letter queue under `~/.aibterm/mail/dead-letter/`, write-before-archive dead-letter replay (`dead-letter/replayed/`), reload on startup (reclaiming expired leases), persistence failure counting, and real `wait_ms` wakeup via `Notify`. Sizes, queue depths, lifetimes and the number of dead letters are bounded by the constants in `aibterm-core/src/limits.rs`; the dead-letter list is paged and can be purged.
- **Diagnostics:** `DaemonHealth` (`aibterm health --json`, `aibterm doctor`, MCP `daemon_health`) exposes read-only `MailboxHealth` (counts, oldest pending age, `persistence_failures` — never bodies, subjects, or lease tokens) and `scrubbed_env_markers` (names only of inherited session markers stripped from child PTYs).
- **Per-PTY shim (`--pty-backend shim`):** optional Unix backend ([ADR 002](adr/002-pty-shim-ownership.md)) spawning one detached `aibterm-shim` per session under `~/.aibterm/shims/` (`0o700` dir, `0o600` socket, `flock`, peer UID + pipe-only 128-bit nonce auth). `SIGTERM`/`SIGINT` and `SIGKILL` leave shims alive for re-adoption (with ring-buffer replay and truncation gap marker); `DaemonShutdown` (`aibterm daemon stop`) terminates them cleanly.
- **Agent supervision & swarm:** `AgentMeta` tracks `agent_id`, `parent`, `group`, `role`, `status`, `restart_policy`, `resume_id`, and `restart_count`. A background supervisor restarts agents whose program ended by itself according to `restart_policy` (`on_failure`: only after a non-zero exit code or a signal; the session worker carries the exit status) and trips `AgentStatus::CrashLoop` when restarts exceed `AIBTERM_CRASH_LOOP_MAX` within `AIBTERM_CRASH_LOOP_WINDOW_SECS`. Each restart carries an attempt number that is checked under the state lock before the new program replaces the session, so a session killed meanwhile stays killed. `swarm.toml` (zero-dep parser in `aibterm-core`) drives staggered group launch (`SwarmLaunch`).
- **Scoped tokens:** `AuthScope` (`admin`, `agent`, `readonly`) enforces command-level permissions for `--scoped-token SCOPE:TOKEN` / `AIBTERM_SCOPED_TOKENS` alongside the primary admin token.

## Harnesses

| Kind | Support |
|------|---------|
| `shell`, `claude`, `claude-PROFILE`, `codex`, `opencode`, `grok`, `agy`, `pi`, `cursor-agent` | Spawn when binary on PATH |
| `devin` | Detect-only stub |

## Related graphics

- [Capability matrix](assets/examples/capability-matrix.svg)
- [Session workflow](assets/examples/workflow-session-roundtrip.svg)
- [SSH workflow](assets/examples/workflow-ssh-remote.svg)
