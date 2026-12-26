# aibterm resilience plan — multi-session, multi-agent, crash-safe

Reviewed 2026-11-30 against commit `af1eb33` by five parallel read-only reviews plus `/code-review high`.
Decisions (user, 2026-12-01): plan lives here; **Windows crash survival is a later scope**; start with Phase 0, then the code-review bug fixes.

## 1. Findings

**Against the product goals**

| # | Finding | Where |
|---|---------|-------|
| F1 | All session state is in memory; the daemon owns each PTY master, so `kill -9` kills every shell. Layout is never persisted. | `state.rs` `DaemonState`; `session.rs` Drop→kill |
| F2 | A second `aibtermd` unlinks the live daemon's socket and binds over it. No lock or liveness probe. | `server.rs:10` |
| F3 | Checkpoint restore only respawns argv; VT snapshot decoded and discarded (`_vt_bytes`); old screen is typed into the child's stdin as `# \| line`; layout reset to a single pane; `AgentMeta` dropped. | `state.rs` `CheckpointRestore` |
| F4 | No autocheckpoint; writes not atomic; no schema version, GC, or corrupt-file tolerance (one bad file breaks `list`). | `checkpoint.rs` |
| F5 | One global `Mutex<DaemonState>` held through `dispatch`; `MailboxRecv` re-locks every 25 ms. | `server.rs` |
| F6 | GUI polls every session every 35 ms with a full styled screen (~290 req/s/GUI at 10 sessions). `generation` only compared after the payload arrives. Scrollback is now 10 MB and full text is reformatted per PTY chunk. | `gui/rpc.rs`, `session.rs` |
| F7 | No reconnect: GUI waits for a click; TUI and MCP exit on first error (daemon restart kills all MCP bridges at once). Daemon start uses fixed sleeps. | `gui/rpc.rs`, `tui`, `mcp` |
| F8 | No line-length, connection, or payload caps (before auth); unbounded PTY channel; `v` never checked; no handshake. | `server.rs`, `session.rs` |
| F9 | Mail not reloaded after restart; deleted on `recv` before delivery; `wait_ms` ignored. | `mailbox.rs`, `state.rs` |
| F10 | No agent id/status/parent/restart policy; `RestartPolicy` unused; Restart loses argv/env; no harness knows how to resume. | `command.rs`, `harness/src/lib.rs` |

**Security**: layout `name` joined into a path unvalidated (traversal, `state.rs:246,258`); token compared with `==`; socket chmod after bind; token/checkpoint files world-readable before chmod; env scrub is a leaky denylist; restore executes argv from a possibly-writable file.

**Tests/ops**: 2 daemon tests; no auth/path/checkpoint/mailbox/multi-client tests; stress/torture/security tiers declared but empty; CI ubuntu-only; no launchd/systemd, health command, or log file.

## 2. Phases

### Phase 0 — Safety and honesty (~3 days) — DONE (2026-12-01)
1. Validate layout/checkpoint names (`[A-Za-z0-9_-]{1,64}`).
2. Cap request line length (~1 MiB), base64 payload, and connections.
3. Single-instance `flock` + probe socket before unlinking; SIGTERM/SIGINT graceful exit that removes the socket.
4. Atomic writes (tmp, fsync, rename) with 0600 files / 0700 data dir; constant-time token compare; umask before bind.
5. Checkpoint `schema_version`; `list` skips corrupt files with a warning.
6. Restore fixes: use `add_session`, stop writing the banner/screen into stdin, keep `AgentMeta`. Restart keeps argv/env/harness.
7. Merge Unix/TCP handlers; remove poisoning `unwrap()` on the screen lock; check `v`.
8. Tests: path traversal, oversized line, two-daemon race, corrupt checkpoint, auth failure.

### Phase 0b — Code-review fixes (small, GUI/daemon) — DONE (2026-12-14)
Splitter drag never resizes; paste sent 2–3×; stale OSC 52 overwrites clipboard on attach; selection/copy wrong after wide chars; Ctrl chords wrong on non-QWERTY; GUI Restart loses harness and layout slot; stack `active` index after pane removal; mouse release outside pane; TUI `unshifted_codepoint`; command-bar Ctrl-C on Linux/Windows; AltGr on Windows; `exec_sibling` exit codes.

### Phase 1 — Kill the storm (~4 days) — DONE except as noted (2026-12-02)
Shipped: `Hello` handshake; `since_generation` → `ScreenUnchanged`; batched `ScreensRead`; `Busy { retry_ms }` shedding past the connection cap (`AIBTERM_MAX_CONNECTIONS` override); `Backoff` + `Client::connect_retry` + `daemon::ensure` (single-flight start); auto-reconnect in GUI (jittered, adaptive 35→150 ms poll), TUI and MCP (reads replayed, writes never replayed); scrollback text rebuilt at most every 100 ms with a trailing flush. Tests: Hello, unchanged/batch/gone, Busy, 150-client storm, late daemon.
Not done (deferred): clone screens outside the global lock, mailbox `Notify` (still 25 ms poll, capped 500 ms), PTY-spawn semaphore (spawns are already serialised by the state lock), subscribe/push stream, launchd/systemd (Phase 2).

Original scope:
`Hello` (version, readiness); `since_generation` → `ScreenUnchanged`; batch read; clone screens outside the global lock and keep plain text to the viewport; mailbox `Notify`; shared client reconnect helper with jittered exponential backoff (GUI/TUI/MCP); lock-guarded `ensure_daemon()`; `Busy { retry_ms }`, PTY-spawn semaphore, staggered resync; later a subscribe/push stream.

### Phase 2 — Persistence (~3 days) — DONE (2026-12-23)
Shipped: `sessions.json` journal (`0o600`, `schema_version`, allowlisted env, serialized monotonic writes) + automatic restore-all on startup with stable `SessionId`s, `LayoutSpec` reconciliation, and `AgentMeta` preservation (`--no-restore` / `AIBTERM_NO_RESTORE` opt-out); `launchd` / `systemd --user` unit generation and management (`aibterm daemon service print|install|uninstall|status`); `aibterm health [--json]` / `Command::DaemonHealth` / MCP `daemon_health`; rotating `0o600` structured JSON/text daemon log file (`~/.aibterm/aibtermd.log`, 10 MiB `.1` rotation). Tests: journal roundtrip/corrupt/schema unit tests, logging format/rotation unit tests, service XML/systemd/install unit tests, `daemon_health` MCP roundtrip, SIGKILL journal restore & `--no-restore` & JSON log integration tests.

### Phase 3 — Real checkpoint/restart (~1 week) — DONE (2026-12-23)
Shipped: `VtEmulator::restore_snapshot` replay on `CheckpointRestore` (with resize reconciliation); per-harness resume recipes (`claude`, `opencode`, `cursor-agent`, `shell` cwd-only) probing CLI `--help` before injecting `--resume`/`--continue` and falling back with a warning; off-lock `resolve_resume`; best-effort `git_ref` capture (`HEAD`, branch, dirty flag); periodic (`--autocheckpoint-secs`), pre-restart, and shutdown autocheckpoint for changed sessions with retention GC (`--autocheckpoint-keep`, `Command::CheckpointGc`, `aibterm checkpoint gc`, MCP `checkpoint_gc`). Tests: harness resume recipe probe/fallback unit tests, `checkpoint_restore_replays_vt_snapshot_and_records_git_ref` integration test.

### Phase 4 — Multi-agent (~1.5 weeks) — DONE (2026-12-23)
Shipped: `AgentMeta` lifecycle (`agent_id`, `parent`, `group`, `role`, `status`, `restart_policy`, `resume_id`, `restart_count`) with background `supervise_agents` and crash-loop breaker (`AIBTERM_CRASH_LOOP_MAX`, `AIBTERM_CRASH_LOOP_WINDOW_SECS`); durable Mailbox v2 (leases, `ack`, `nack`, TTL expiry, dead-letter queue, real `wait_ms` wakeup via `Notify`); zero-dep `swarm.toml` parser and staggered `SwarmLaunch` (`aibterm swarm launch|list`, `aibterm agent list`); `AuthScope` scoped tokens (`admin|agent|readonly` via `--scoped-token` / `AIBTERM_SCOPED_TOKENS`); 26 typed MCP tools (+6 new). Tests: `auth_scope_permissions_match_tiers` unit test, `mailbox_v2_lease_expiry_redelivery_ack_and_dead_letter`, `swarm_launch_staggers_group_and_agent_list_filters`, `agent_crash_loop_breaker_restarts_then_trips`, and `scoped_tokens_enforce_readonly_and_agent_boundaries` integration tests.

### Phase 5 — Live PTY survival (1.5–2 weeks, riskiest) — SHIPPED opt-in (2026-12-26)
Shipped behind `--pty-backend direct|shim` (`AIBTERM_PTY_BACKEND`, default `direct` per [ADR 002](adr/002-pty-shim-ownership.md) — Accepted): standalone Unix-only `crates/aibterm-shim` binary (bounded drop-oldest ring buffer, binary framing, `0o700`/`0o600` socket + `flock`, `SUN_LEN` check, pipe-only config + nonce, peer UID + constant-time nonce auth, `fork()+setsid()` daemonization), additive `sessions.json` shim metadata, startup re-adoption with truncation gap marker, `SIGTERM`/`SIGINT` detach vs `DaemonShutdown` kill, and `aibterm doctor` shim socket diagnostics. Tests: `aibterm-shim` unit + `shim_tests.rs` (12/12) and `crates/aibterm-daemon/tests/shim_survival.rs` (6/6). macOS/Linux only; **Windows (ConPTY) deferred to a later scope.**

### Always — tests/ops
Fault injection: `kill -9` with 20 sessions, corrupt checkpoint, two daemons racing, 200-client reconnect storm, slow consumer, oversized lines, traversal names, wrong-token flood, file modes, 1–4 h soak. macOS CI job; wire stress/torture/security tiers into `ci-local.sh`; health/stats command and log file.

## 3. Risks
- Shim split changes a locked invariant; Phases 0–4 deliver most value without it.
- Harness CLI flags drift; session-id capture is heuristic when agents share a cwd.
- Protocol changes must be additive (`serde(default)`) so CLI/MCP/GUI keep working.
- Checkpoints may contain secrets: 0600, allowlist env.
