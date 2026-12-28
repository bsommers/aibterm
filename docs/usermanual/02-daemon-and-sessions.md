# 2. Daemon & sessions

[← User manual](README.md)

`aibtermd` owns every PTY. Clients never hold the terminal process directly.

New PTYs drop the launcher's `CODEX_THREAD_ID`, `HERDR_ENV`, `HERDR_PANE_ID` and `HERDR_SOCKET_PATH`. This prevents a nested Codex session from reporting its session ID to the launcher's Herdr pane. Configuration such as `CODEX_HOME` is preserved. Explicit environment overrides still take precedence.

## Start / stop / restart

```bash
aibterm daemon start [--listen ADDR]
aibterm daemon status                         # exit 1 when not running
aibterm daemon stop [-y]                      # graceful; prompts if sessions active (-y skips)
aibterm daemon restart [--listen ADDR] [-y]   # stop + start; keeps previous --listen unless overridden
```

You can also run `aibtermd` directly in the foreground (`Ctrl-C` / `SIGTERM` removes the socket cleanly; a single-instance `flock` prevents a second daemon from hijacking a live socket).

Before stopping the daemon, save work inside each shell. The [recovery guide](../operations.md) explains what is restored after a restart and what is lost.

## Persistence & user service

- **Session journal:** `aibtermd` atomically writes `~/.aibterm/sessions.json` (`0o600`) after session and layout changes and on graceful shutdown, preserving `SessionId`, `cwd`/`pwd`, `argv`, allowlisted env, `cols`×`rows`, `AgentMeta`, and `LayoutSpec`. On restart (including after `SIGKILL`), sessions and layout are automatically restored with the same IDs (pass `--no-restore` or set `AIBTERM_NO_RESTORE=1` to start empty). The journal also records which sessions' programs had ended by themselves; those are run again only when their restart policy asks for it (see [Supervision & swarms](05-harnesses-and-agents.md#supervision--swarms)).
- **Log file:** Structured rotating logs (JSON lines by default, 10 MiB rotation to `.1`, mode `0o600`) are written to `~/.aibterm/aibtermd.log`. Override with `--log-file` / `AIBTERM_LOG_FILE`, `--log-format json|text` / `AIBTERM_LOG_FORMAT`, or `--no-log-file`.
- **Service units:**

```bash
aibterm daemon service print [--platform launchd|systemd]
aibterm daemon service install [--load]
aibterm daemon service status
aibterm daemon service uninstall [--unload]
```

Generates a `launchd` LaunchAgent (`KeepAlive` on non-zero exit) on macOS or a `systemd --user` unit (`Restart=on-failure`) on Linux.

Data directory: `~/.aibterm` (`0o700`, override with `AIBTERM_HOME`). Connections above `AIBTERM_MAX_CONNECTIONS` receive `Busy { retry_ms }` so clients back off and retry instead of hanging.

## Session lifecycle

```bash
aibterm session create [--cwd DIR] [--cols N] [--rows N] [--shell BIN]
aibterm session list
aibterm session write <id> "echo hi\n"
aibterm session screen <id>
aibterm session kill <id>
```

**Working directory.** A session starts in the directory you run the command from, or in `--cwd DIR`. The CLI resolves a relative `--cwd` against your current directory and sends an absolute path. The daemon refuses a path that is relative, does not exist or is not a directory, and starts nothing. When the daemon is reached over TCP (it may be on another machine), the CLI, TUI and GUI do not send your local directory: without `--cwd` the session starts in the home directory of the daemon's user, and the GUI passes on the focused session's directory as the daemon reported it. A `--cwd` you do give must exist on the daemon's machine (a relative one is still resolved against your local directory, so give an absolute path). `swarm launch` has no `--cwd`: set `cwd` in the manifest. The MCP server always resolves against its own directory, and `harness_spawn` without `cwd` sends that directory, so give an absolute `cwd` when the daemon is elsewhere. A session that the daemon starts again itself (journal restore, checkpoint restore, supervisor or harness restart) and whose directory has been removed starts in the daemon's data directory instead of being lost.

**Which program runs.** A program name without a slash (`--shell fish`, a custom harness name) is looked up in the `PATH` the program will run with: the daemon's `PATH`, or the one you pass in the request's environment. The session's working directory is not searched unless `PATH` names it. A name with a slash is used as given, relative to the working directory. If the file is missing, is not executable or starts with a `#!` line that names a missing interpreter, the daemon answers `cannot execute ...` and starts nothing. A binary for another machine type passes this check; it starts and ends at once.

**Local clients and `--listen`.** A daemon started with `--listen` requires its token on the Unix socket too. A local client that was given no token reads `auth.token` from the aibterm home directory, provided the file is a regular file owned by you with mode `0600` and the socket's peer runs as your user. Over TCP the token is never read from that file: set `AIBTERM_TOKEN`. The token goes to whatever listens on the socket path you configured, so do not point `AIBTERM_SOCK` at a socket forwarded from another machine unless that machine may have the token. A token file that fails these checks is ignored.

**Timeouts.** A client waits 30 seconds for a reply, plus any wait the request itself asks for (`mail recv --wait-ms`, a swarm's stagger). After a timeout the request may still have been carried out; the client drops that connection and opens a new one for the next call.

Screen output comes from `ghostty-vt` (plain viewport text by default; styled screens and `since_generation` / `ScreensRead` batching are used by TUI and GUI).

Limits:

- **Sessions:** the daemon holds at most 128 sessions. A session whose program has ended counts as long as it is listed. Beyond the limit `session create`, `harness spawn`, `swarm launch` and `checkpoint restore` fail with `session limit reached`, and a swarm that does not fit starts no agent. The error says how many sessions are held and how many of them have ended. Free a place with `aibterm session kill <id>`, or start the daemon with `AIBTERM_MAX_SESSIONS=N` in its environment (a value that is not a positive integer stops the start). Sessions that the daemon restores when it starts are never refused, also when there are more than the limit; new ones are then refused until enough are removed.
- **Size:** `--cols` and `--rows` must each be 1 to 1000. The same range applies to resize and to harness and swarm sizes; anything else is refused with an error.
- **Input:** the daemon holds at most 4 MiB of input that a session's program has not read yet. Further writes, pastes and keys for that session fail with `session input backlog is full` until the program reads again. Other sessions, `session kill` and daemon shutdown are not affected by a program that stops reading. With `--pty-backend shim` the shim process holds unread input instead and this limit does not apply to it.

## Status & health

```bash
aibterm status
aibterm health [--json]
```

`status` returns version, pid, socket path, optional TCP listen, session count, and uptime. `health` adds protocol version, round-trip latency, alive/exited/restored session counts, active/max connections, journal health, and log file path (exits `1` when unreachable or degraded).
