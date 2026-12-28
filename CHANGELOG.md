# Changelog

All notable changes to this project are documented in this file.

## [Unreleased]

### CI
- **The `verify` check reports on every pull request.** The workflow no longer filters pull requests by path, because a required check that never starts blocks the merge. For a pull request into `main` that changes only documentation (Markdown files, and `docs/` outside `docs/assets/`), `verify` now runs the documentation checks instead of the whole gate; before, such a pull request ran nothing. `scripts/ci-needs-gate.sh` decides, in the version on the base branch. `docs/interfaces.md` counts as code, because a test compiles it in. Any error in that decision runs the whole gate.

### Documentation and installation
- Added a locally signed macOS app build with a Dock icon, bundled daemon and shim, and automatic startup for the default local connection.
- Added the workspace guide, operations runbook and agent protocol reference. Updated the manual, Pages examples and built-in instructions to start the daemon before checking its reachability.
- The installer now honors absolute and workspace-relative `CARGO_TARGET_DIR` values when locating release binaries.

### Access and tokens
- **Session programs no longer inherit the daemon's tokens.** Programs that the daemon started inherited `AIBTERM_TOKEN` and `AIBTERM_SCOPED_TOKENS` from its environment. Both are now withheld with either PTY backend, from the shim process and from the resume probe. `aibterm health` lists the names of the withheld variables, never their values. Sessions kept alive by a shim from an older daemon keep the environment they were started with. **Consequence:** when the daemon's token came from `--auth-token` or `AIBTERM_TOKEN` (so no `auth.token` exists), an `aibterm` or `aibterm-mcp` client run inside a session no longer logs in by itself. Name a token in the `env` of the request that starts the session, preferably a `readonly` or `agent` one; a value named there is the caller's own and still reaches the program.
- **TCP peers cannot lock out local clients.** TCP and the Unix socket shared one pool of connection slots, and nothing ended a silent connection. Each listener now has its own limit (`AIBTERM_MAX_CONNECTIONS` sets both; health reports the sum), and a TCP connection that has not sent a request with a valid token within 10 seconds is closed. TCP peers can still fill the TCP pool by reconnecting.
- **Tokens from private files.** `--auth-token` and `--scoped-token` put a token in the process list. `aibtermd` now also accepts `--auth-token-file` (`AIBTERM_TOKEN_FILE`) and `--scoped-tokens-file` (`AIBTERM_SCOPED_TOKENS_FILE`). The daemon refuses to start when a named file fails the checks in [the running guide](docs/running.md#token-files) or holds no token, and when a primary token and a token file are both given. Session programs do not inherit the two variables. The `aibterm` and `aibterm-mcp` clients do not read them.
- **Error messages no longer print tokens.** A malformed scoped-token entry was quoted in the startup error, which printed the token when the entry was swapped (`TOKEN:SCOPE`), unfinished or had no colon. The error now says which flag, variable entry or file line is wrong, and nothing of its content.
- **Help texts no longer print a token.** With `AIBTERM_TOKEN` set, `aibtermd --help` showed its value beside `--auth-token`, and `aibterm --help` beside `--token`. The value is now hidden.
- **A token file that cannot be opened is not named.** The error no longer shows the path, which may be a token given in place of a path. A byte-order mark at the start of a token file is ignored, by the daemon and by a client that reads `auth.token`; before, it became part of the token. The daemon refuses to start when `AIBTERM_SCOPED_TOKENS` is not valid UTF-8, where it used to ignore the variable.
- **What scopes are for.** The documentation now says plainly that token scopes guard against mistakes and are not a security boundary: an `agent` token can type into any session, and every program of the daemon's user can get hold of a token.

### Mailbox
- **A waiting receiver that disconnects no longer consumes mail.** A waiting `mailbox_recv` kept waiting after its client had disconnected, took the next message and, without a lease, deleted it before the reply was written. The wait now ends when the daemon sees the peer close the connection, and a message received without a lease is deleted only after the reply has been written; if that write fails, or the peer does not read the reply within 30 seconds, it goes back to the queue.
- **Delivery is at least once.** A message can arrive a second time after a daemon crash between reply and delete, after a failed delete followed by a restart, or after an expired lease, so receivers must tolerate duplicate IDs. Without a lease the daemon cannot know that a written reply was read, and over TCP a write to a peer that has just vanished can still succeed: use a lease when a lost message matters. A leased receive counts as a delivery even when its reply could not be written.
- **Failed deletes are reported.** A delete that fails after a delivery is retried by the same recipient's next receive, which returns the error until the delete works. A dead-letter replay that cannot remove the original file now returns an error that names the new message.
- **An empty recipient is refused** by `mailbox_send`.
- A client that closes only its sending side during a waiting receive now gets an empty reply at once.

### Starting programs
- **A program that cannot be executed is an error.** A session, harness or swarm agent whose program did not exist, was not executable or named a missing `#!` interpreter was reported as started and then ended at once. The daemon now checks the program before it starts anything and returns `cannot execute ...` to the caller, with either PTY backend. The check does not catch a binary built for another machine type or one whose loader is missing; such a program still starts and ends at once.
- **Bare program names come from `PATH` only.** A name without a slash was looked up in the session's working directory before `PATH`, so a file of the same name in a project directory ran in place of the real program. The name is now looked up in the `PATH` that the program will run with (`/bin:/usr/bin` when there is none); the working directory is searched only where `PATH` names it. A name with a slash is used as given, relative to the working directory. The program now sees the path that was found as its own name (`argv[0]`), for example `/usr/bin/fish` where it saw `fish` before.
- **A restart that cannot work leaves the session alone.** `harness signal <id> restart` stopped the running program first; when the new program could not be executed, the session was gone. The program is now checked before the running one is stopped, and a refused restart changes nothing. If the start still fails after that check, the session is removed as before, and the error now says so.
- **The resume probe is bounded.** To learn whether an agent CLI supports resume, the daemon runs it with `--help`. That run had no time limit and no output limit. It is now stopped after 5 seconds or 8 MiB of output, together with anything it started, and the CLI then counts as not supporting resume.

### Command line and swarms
- **`aibterm tui` and `aibterm gui` use the daemon you name.** `--socket`, `--tcp` and `--token` given before `tui` or `gui` were dropped, and the front end connected to the default daemon. They are now passed on through the environment.
- **`aibterm daemon start` starts the daemon you name.** `daemon start` ignored `--socket` and `--token`: the daemon came up on the default socket and without that token, and the command then waited for a daemon it could not reach. The socket is now passed on, and the token becomes the daemon's primary token. It goes through the environment, because other users can read a command line.
- **Both spellings of a harness name are read everywhere.** The CLI and swarm manifests used `cursor-agent` and `opencode`, while JSON requests required `cursor_agent` and `open_code`. Each input now reads both. Replies keep `cursor_agent` and `open_code`.
- **A misspelled harness name is refused.** `aibterm harness spawn` and swarm manifests ran any unknown name as a program from `PATH`, so `cluade` started whatever had that name. A program that is not a harness must now be given as a path with a slash, for example `./tool` or `/usr/bin/htop`. **This changes existing use:** `aibterm harness spawn htop` and `harness = "bash"` in a manifest must be rewritten as paths. A JSON request with `{"custom": "name"}` works as before.
- **A swarm is checked as a whole before it starts.** The harness and the program of every agent are now checked together with sizes and working directories. If one agent cannot be started, nothing is started and the error names the agent. Before, the agents ahead of it were started and left running.
- **A launch that fails part-way says what is running.** If an agent still fails to start after that check, the agents that did start keep running and are recorded, and the error names them with their session ids and lists the agents that were not started. Before, the error named only the failure, and the started agents were missing from the journal until the next change.
- **Stricter swarm specs.** A swarm is refused when it has no agents or two agents with the same id, and a JSON spec with a count of 0 is refused as a manifest with `count = 0` already was. A manifest is also refused for a key given twice in one table, an empty array element or an unescaped quote inside a string. Before, a JSON count of 0 was read as 1, an empty array element was dropped, and a key given twice was accepted (the later value won; two `env` lines were joined). When the parser cannot read a value (a string, an array, a number or an `env` entry), the error names the line and no longer repeats the value, which can be a token. An unknown harness, layout or restart policy is still named.

### Supervision
- **`on_failure` means failure.** The supervisor restarted an `on_failure` session whose program had exited with status 0. The session worker now carries the exit status (direct PTYs: from the child; shim sessions: from the shim's exit report), and `on_failure` restarts only after a non-zero exit code or a signal. While the status is not known yet, nothing is restarted.
- **A session killed during a restart stays killed.** The replacement program was started with the state lock released and then inserted unconditionally. Each restart now carries an attempt number, checked under the lock before the new program replaces the session; otherwise the new program is stopped. Metadata and a terminal size changed during the restart are kept, and a policy set to `never` during it cancels the restart.
- **Ended programs are not run again by a daemon restart.** The journal records sessions whose program had ended by itself and is rewritten when that happens. On start, such a program is run again only when its restart policy asks for it (`always`, or `on_failure` after a failure); otherwise the session is not restored and leaves the session list (its checkpoints remain; a shim session whose shim is still alive is attached as before). A program that ended during shutdown, or about a second or less before it began, is journalled as running, because whatever stops the daemon often stops its sessions at the same moment. The supervisor restarts nothing during shutdown, and a task that outlives the last journal write can no longer replace the journal with an empty one.
- **A session that runs again is `Running`.** A restored session kept the `Exited`, `Paused` or `CrashLoop` status of its last run, and a restored `CrashLoop` session was never supervised again. A program started by the restore is now `Running` and supervised afresh; an attached shim session whose program is alive loses a stale `Exited` or `CrashLoop`.
- **Killed PTY children are reaped.** `PtySession::kill` now waits briefly for the child to be reaped after signaling it, so killing and dropping a session whose program ignores `SIGHUP` does not leave a zombie.
- **Session resizes are journalled.** `SessionResize` now records the new terminal size in `sessions.json` using the requested size rather than waiting for the worker thread, so a resize survives an immediate daemon kill and restart.
- **Concurrent shutdown teardown.** On exit, the daemon now signals all sessions to stop before waiting on their workers against a shared deadline, avoiding linear teardown delay with many sessions.
- **Partial metadata updates.** `AgentMetaUpdate` now takes an `AgentMetaPatch` in which every field is optional, so an update without `restart_policy` no longer resets the policy to `never`. A full `AgentMeta` object is still accepted on the wire. Rust callers that built the command from an `AgentMeta` need the new type.

### Resume and dropped paths
- **Resume ids are checked.** A session's `resume_id` was passed to the harness after `--resume` as it was, so a value starting with `-` could be read as another option. An id must now be at most 128 bytes, not start with `-` and hold no whitespace or control characters. A metadata update with any other value is refused (an empty string clears the id), and a restart or restore ignores an invalid stored id and warns.
- **Dropped paths with control characters are refused.** A dropped file name holding a newline or an escape sequence was typed into the session's terminal. The whole drop is now refused with an error.

### Client contracts
- **Timeouts.** A client call that timed out left its late reply in the stream, so every later call on that connection got the previous call's answer; an MCP server stayed broken until it was restarted. A call now waits the 30 s base plus the wait the request itself asks for (`MailboxRecv` wait, swarm stagger), the error says that the request may still have been carried out, and the connection is replaced before the next call. The request is never replayed. `connect_retry`'s deadline now also covers a daemon that accepts and stays silent.
- **Local clients of a `--listen` daemon.** The local CLI could not authenticate on the Unix socket, so `daemon start --listen` reported a failure and left the daemon running, and `daemon stop` and `status` said it was not running. A Unix-socket client that was given no token now reads `auth.token` (regular file, owned by the caller, mode `0600`, and only when the socket's peer runs as the same user). The file's token is never sent over TCP, and a file that fails the checks is ignored. `status`, `daemon start` and `daemon stop` now tell a refused login from an absent daemon.
- **MCP arguments are checked, not coerced.** Every tool call is validated against the tool's own input schema before the daemon is contacted. Newly refused: argument names the schema does not list (including the old `id` alias of `checkpoint_create`), an explicit `null`, `arguments` that is not an object, values of the wrong type, missing required values, `kind` aliases and other spellings (`cursor`, `agent`, upper case), other spellings of `mode`, `signal` and `restart_policy` (`on-failure`), and in a swarm `spec`: unknown keys, `null`, `count: 0` and sizes outside 1 to 1000. All schemas now set `additionalProperties: false`; `swarm_launch.spec` declares every field. A line that is not valid UTF-8 no longer ends the MCP server.
- **Working directories belong to the caller.** The daemon resolved them itself: `harness spawn` started in the daemon's directory, a relative `--cwd` was resolved against it, and a directory that did not exist was silently replaced by the home directory. The CLI and the MCP server now send absolute paths (`harness spawn` without `--cwd`: the caller's directory; swarm manifests: relative to the caller's directory). The daemon refuses a relative path, a missing directory and a file, and starts nothing; the PTY layer fails on a missing directory. Over TCP the CLI, TUI and GUI name no directory unless one is given, and the session starts in the daemon user's home directory (an empty `cwd` in a request means "none given"). New errors to expect: a `--cwd`, a manifest `cwd` or an MCP `cwd` that does not exist, or cannot be entered, on the daemon's machine. A session restored or restarted by the daemon whose directory is gone starts in the data directory. `Registry::resolve_spawn` returns the directory as an `Option`; `aibterm_harness::default_cwd` is removed.
- The GUI opens new sessions in the focused session's directory only when that is an existing local directory, and otherwise falls back to the session's starting directory, its own directory or home.

### Verification
- `scripts/verify.sh`: a partial run could drop another stage's failure from the history, because rows were matched by substring; `--failed` then had nothing to re-run. Rows are now matched on the whole stage name. Unknown or empty tier names, unknown stages, `--match` without a pattern and `--failed` with no previous run exit with 2 before anything runs, instead of passing. A cargo test stage in which a `--match` pattern selects no test fails.
- `scripts/verify.sh` discovers every `crates/<crate>/tests/<name>.rs` file except `perf_*` as a stage (`smoke:<name>` for `smoke_*`, otherwise `integration:<name>`), so a new test file no longer needs a line in the script.
- Added crate-level QA tests (`crates/*/tests/qa_*.rs`) and black-box Python tiers under `tests/` (`system`, `security`, `stress`, `torture`, `perf`) with shared fixtures in `tests/conftest.py`.
- `scripts/ci-local.sh`, and so CI, now runs the whole integration tier on Linux and then the `system` and `security` tiers against the release binaries it builds.

### Added
- **Phase 5 live PTY survival (`aibterm-shim`, ADR 002):**
  - New Unix-only crate and binary `crates/aibterm-shim` (no `tokio`, no `ghostty-vt`) owning one PTY master fd + child process group (`setsid`), bounded drop-oldest ring buffer (`DEFAULT_RING_BYTES` 1 MiB) with sequence/truncation tracking, binary length-prefixed framing, `0o700` dir / `0o600` socket / exclusive `flock`, `SUN_LEN` validation, pipe-only startup config + 128-bit nonce (never on CLI argv), peer UID (`LOCAL_PEERCRED` / `SO_PEERCRED`) + constant-time nonce auth, startup attach timeout, and `fork()+setsid()` daemonization
  - Opt-in `--pty-backend direct|shim` (`AIBTERM_PTY_BACKEND`, default `direct`) in `aibtermd` with additive `shim_sock`/`shim_pid`/`shim_nonce` fields in `sessions.json`, automatic re-adoption on startup (replaying buffered output and inserting a truncation marker when bytes were dropped), `SIGTERM`/`SIGINT` detach (preserving live shims) vs `DaemonShutdown` kill (zero orphans), and `aibterm doctor` live/stale shim socket inspection
  - Added `crates/aibterm-shim/tests/shim_tests.rs` and `crates/aibterm-daemon/tests/shim_survival.rs` integration suites; wired `aibterm-shim` into `scripts/install.sh`, `scripts/verify.sh`, and `scripts/ci-local.sh`
- **Ops & diagnostics (2026-12-24 review suggested functionality):**
  - Read-only `MailboxHealth` (`pending`, `leased`, `dead_letters`, `oldest_pending_age_secs`, `persistence_failures`) on `DaemonHealth` (`aibterm health --json`, `aibterm doctor`, MCP `daemon_health`) without exposing message bodies, subjects, or lease tokens
  - Dead-letter replay by ID (`Command::MailboxDeadLetterReplay`, `aibterm mail replay <id> [--dry-run]`, MCP `mailbox_dead_letter_replay` — **27** total MCP tools) with dry-run preview, write-before-archive durability, restart-safe duplicate protection under `dead-letter/replayed/`, and `AuthScope` enforcement
  - Names-only inherited session-marker diagnostics (`aibterm_pty::scrubbed_inherited_marker_names()`, `DaemonHealth.scrubbed_env_markers`, `aibterm health`, `aibterm doctor`)
  - Added `crates/aibterm-daemon/tests/ops_diagnostics.rs`
- **Phase 3 real checkpoint/restore & Phase 4 multi-agent (Milestone 5):**
  - `VtEmulator::restore_snapshot` replay on `CheckpointRestore` with terminal resize reconciliation
  - Per-harness resume recipes (`claude`, `opencode`, `cursor-agent`, `shell` cwd-only) probing CLI `--help` before injecting `--resume`/`--continue`, with fallback warning
  - Best-effort `git_ref` capture (`HEAD`, branch) on checkpoints and `Command::CheckpointGc` / `aibterm checkpoint gc` / MCP `checkpoint_gc`
  - Periodic (`--autocheckpoint-secs` / `AIBTERM_AUTOCHECKPOINT_SECS`), pre-restart, and graceful shutdown autocheckpoint for changed sessions with retention GC (`--autocheckpoint-keep` / `AIBTERM_AUTOCHECKPOINT_KEEP`)
  - Extended `AgentMeta` lifecycle (`agent_id`, `parent`, `group`, `role`, `status`, `restart_policy`, `resume_id`, `restart_count`) with background `supervise_agents` and crash-loop breaker (`AIBTERM_CRASH_LOOP_MAX`, `AIBTERM_CRASH_LOOP_WINDOW_SECS`)
  - Durable Mailbox v2: leases, `ack`/`nack`, TTL expiry, dead-letter queue (`~/.aibterm/mail/dead-letter/`), and real `wait_ms` wakeup via `Notify`
  - Zero-dependency `swarm.toml` parser (`crates/aibterm-core/src/swarm.rs`) and staggered `SwarmLaunch` (`aibterm swarm launch|list`, `aibterm agent list`, MCP `agent_list` / `swarm_launch`)
  - Scoped auth tokens (`AuthScope`: `admin`, `agent`, `readonly`) via `--scoped-token SCOPE:TOKEN` / `AIBTERM_SCOPED_TOKENS`
  - **26** JSON-Schema-typed MCP tools (+6: `checkpoint_gc`, `mailbox_ack`, `mailbox_nack`, `mailbox_dead_letters`, `agent_list`, `swarm_launch`)
  - 5 new `daemon_roundtrip` integration tests covering VT snapshot replay & git ref, Mailbox v2 lease/ack/dead-letter, staggered swarm launch & filtering, crash-loop breaker, and scoped token boundaries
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
- **Session and checkpoint hardening:**
  - A program that stops reading its input no longer blocks its session, `session kill` or daemon shutdown. Input is written by a separate thread, at most 4 MiB of unread input is held per session with the default `direct` PTY backend (further writes, pastes, keys and pause/resume signals fail with an error), and the daemon waits a bounded time for a session worker to stop.
  - The daemon installs its `SIGTERM` and `SIGINT` handlers before it serves its first client. A signal sent right after startup used to kill the process and leave the socket file behind.
  - Terminal sizes are checked at the daemon boundary: each side must be 1 to 1000 cells on create, resize, harness spawn and swarm launch (a swarm with one bad size starts no agent). The MCP `session_create` schema states the same range. Sizes found in the session journal or in a checkpoint are clamped to that range on restore.
  - Checkpoints read the git commit and branch from the repository's files instead of running `git` in the session's directory, which could execute programs named in that repository's configuration. The reader takes bounded amounts from regular files only, does not follow a symlinked `HEAD`, ref or `packed-refs`, and ignores a ref file that resolves outside the git directory. `GitRef.dirty` is removed; checkpoints that carry it still load.
- **2026-12-24 review follow-ups:**
  - Surfaced mailbox persistence errors from `Mailbox::apply_disk_ops_in`, serialized mailbox disk operations with `mailbox_io_lock` across concurrent handlers, and added rollback/two-phase `prepare`/`commit` helpers so failed lease/ack/nack writes preserve in-memory state
  - Added checked integer parsing and aligned JSON Schema maxima in `aibterm-mcp`, validating arguments before connecting to `aibtermd`
  - Separated current-run verification verdict (`last.tsv`, `STATUS`, `junit.xml`) from cumulative history (`summary.tsv`) in `scripts/verify.sh`, added `VERIFY_OUT`, and placed Cargo `--no-fail-fast` before `-- <pattern>`
  - Consolidated duplicate `.github/CONTRIBUTING.md` and `.github/CODE_OF_CONDUCT.md` into the root community guides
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
