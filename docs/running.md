# Running & configuration

[← Docs hub](README.md) · [← Project README](../README.md)

## Prerequisites

Use Git, a native compiler and rustup with the repository's [pinned toolchain](../rust-toolchain.toml). On macOS install the Command Line Tools. On Linux install Zig 0.17.x for libghostty-vt and the GUI development libraries. On Ubuntu the library installation is

```bash
sudo apt-get install build-essential pkg-config libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libwayland-dev
```

The first build downloads dependencies. Linux compiles the terminal library from source. macOS uses its prebuilt archive. Python 3 with pytest is needed for [local CI](TESTING.md). A desktop session is needed to display the GUI.

## macOS app

With the build prerequisites above and Python 3 available, run these commands from the checkout on a Mac.

```bash
./scripts/build-macos-app.sh
open target/aibterm.app
```

The script uses Cargo's configured release directory and writes the application under the checkout's `target/`. It converts the project logo into a Dock icon, signs the bundle locally and checks its signature. This build is for your own Mac. It has no Developer ID or notarization. Drag the app into your user Applications folder to keep it outside the build directory. Quit the GUI before replacing an installed copy.

Opening the bundle reuses a running daemon. With the default local connection it starts the included `aibtermd` if needed. A new workspace opens a shell in your home directory. The app includes `aibterm-shim`, but the default PTY backend is still direct. Quitting the GUI leaves sessions running. Stopping the daemon explicitly keeps it stopped until a new launch or manual start.

If `AIBTERM_TCP`, `AIBTERM_SOCK`, `AIBTERM_LISTEN` or token settings are present, start the configured daemon yourself. Finder may have a different environment from your shell. For custom endpoints use the command-line launcher with the environment you want. The standalone GUI binary retains its manual start behavior.

The app does not install shell commands, modify PATH or add a login item. Follow the instructions below for the CLI, TUI and MCP server. Avoid switching daemon versions while work is in progress. The existing daemon continues to own sessions until you stop it.

## Build and install

From the checkout, pick one scope. Preview with `--dry-run`. The default local workflow is

```bash
cargo build --locked --release --bins
./scripts/install.sh --local --skip-build
export PATH="$HOME/.local/bin:$PATH"
aibterm init
aibterm daemon start
aibterm doctor
aibterm health --json
aibterm session create
aibterm gui
```

The shorter `./scripts/install.sh --local` builds and installs in one step. If `aibterm daemon status` reports a running daemon, skip start. `doctor` checks the connection as well as the files. See [first launch](usermanual/01-getting-started.md) for the GUI walkthrough.

| Scope | Commands on PATH | Installed executable files |
|---|---|---|
| `--local` | `~/.local/bin` | `~/.local/share/aibterm/bin` |
| `--prefix "$HOME/opt/aibterm"` | `~/opt/aibterm/bin` | `~/opt/aibterm/share/aibterm/bin` |
| `--global` | `/usr/local/bin` | `/usr/local/share/aibterm/bin` |

Each command is a symlink to an installed copy. `XDG_BIN_HOME` overrides the local command directory and `XDG_DATA_HOME` replaces `~/.local/share`. An exported `PREFIX` selects a custom prefix even with `--local`. For a system install, build as an ordinary user before running `sudo ./scripts/install.sh --global --skip-build`. Ensure the privileged process sees the same target directory.

| Executable | Use |
|---|---|
| `aibterm` | CLI, including `gui` and `tui` launchers |
| `aibtermd` | Session daemon, foreground when run directly |
| `aibterm-gui` | Native desktop window |
| `aibterm-tui` | Interactive terminal client |
| `aibterm-mcp` | Agent server over standard input and output |
| `aibterm-shim` | Unix-only per-PTY shim for live survival across daemon restarts (`--pty-backend shim`) |

```bash
command -v aibterm-gui
ls -l "$(command -v aibterm-gui)"
```

Cargo builds under `target/debug` or `target/release` by default. Set `CARGO_TARGET_DIR` in the environment for both the build and installer when using a separate drive. If only Cargo configuration specifies the target directory, export that same path explicitly for installation.

## Upgrade or remove

Rerun the installer with the original scope to upgrade. Existing processes retain their loaded code. Save work in all shells before restarting the daemon. Launch new clients to pick up the updated files.

To remove an installation, first check `aibterm daemon service status`. If you installed the user service, use `aibterm daemon service uninstall --unload`. Stop a manually started daemon with `aibterm daemon stop`. Then run `./scripts/install.sh --local --uninstall` or substitute the original scope. The installer removes the managed share directory and command links. Runtime data under `AIBTERM_HOME` remains separate.

## Run without installing

Run `cargo run -p aibterm-daemon` in one terminal. In a second terminal in the checkout run `cargo run -p aibterm-cli -- session create` followed by `cargo run -p aibterm-gui`. Use an unused data directory for a second daemon and set `AIBTERM_HOME` consistently in both terminals.

## Environment

| Variable | Purpose |
|----------|---------|
| `AIBTERM_HOME` | Data root (default `~/.aibterm`) |
| `AIBTERM_SOCK` | Unix socket path |
| `AIBTERM_LISTEN` | Daemon TCP listen address, disabled by default |
| `AIBTERM_MAX_CONNECTIONS` | Positive concurrent connection limit for each listener (Unix socket and TCP), default 256 |
| `AIBTERM_TCP` | Client TCP address (`127.0.0.1:7422`) |
| `AIBTERM_TOKEN` | Primary auth token, also used by local clients when authentication is enabled |
| `AIBTERM_TOKEN_FILE` | Daemon only: private file holding the primary auth token; see [token files](#token-files) |
| `AIBTERM_LOG_FILE` | Daemon rotating log file path (default `~/.aibterm/aibtermd.log`) |
| `AIBTERM_LOG_FORMAT` | Daemon log file format: `json` (default) or `text` |
| `AIBTERM_NO_RESTORE` | Set to `true`/`1` to skip restoring `sessions.json` on startup |
| `AIBTERM_PTY_BACKEND` | PTY ownership backend: `direct` (default) or `shim` (Unix per-PTY `aibterm-shim`) |
| `AIBTERM_SHIM_BIN` | Optional explicit path to `aibterm-shim` binary |
| `AIBTERM_SHIM_RING_BYTES` | Per-shim output ring buffer size in bytes (default `1048576`, minimum `1024`) |
| `AIBTERM_SCOPED_TOKENS` | Comma-separated `SCOPE:TOKEN` entries (`admin`, `agent`, `readonly`) |
| `AIBTERM_SCOPED_TOKENS_FILE` | Daemon only: private file of `SCOPE:TOKEN` entries; see [token files](#token-files) |
| `AIBTERM_AUTOCHECKPOINT_SECS` | Periodic autocheckpoint interval in seconds (default `300`, `0` disables) |
| `AIBTERM_AUTOCHECKPOINT_KEEP` | Automatic checkpoints kept per session by the background cleanup, which also removes those older than 30 days (default `20`; `0` removes nothing) |
| `AIBTERM_MAX_SESSIONS` | Daemon only: most sessions the daemon holds, running or ended (default `128`). A value that is not a positive integer is refused at the start; `aibterm daemon start` and `restart` check it in their own environment before they stop or start anything |
| `AIBTERM_CRASH_LOOP_MAX` | Max restarts within crash-loop window before tripping (default `5`) |
| `AIBTERM_CRASH_LOOP_WINDOW_SECS` | Crash-loop breaker window in seconds (default `60`) |
| `RUST_LOG` | Tracing filter for daemon |

Programs that the daemon starts (sessions, harnesses, swarm agents, restarted and restored sessions, and resume probes) do not inherit `AIBTERM_TOKEN`, `AIBTERM_SCOPED_TOKENS`, `AIBTERM_TOKEN_FILE` or `AIBTERM_SCOPED_TOKENS_FILE`, with either PTY backend. `aibterm health` lists the names of withheld variables, never their values. Sessions kept alive by `aibterm-shim` from an older daemon keep the environment they were started with. See [access and data boundaries](interfaces.md#access-and-data-boundaries) for what token scopes do and do not protect.

An `aibterm` or `aibterm-mcp` client that runs inside a session therefore no longer gets the daemon's token from its environment. Whether it can still log in depends on how the daemon got its token:

- No token configured: nothing changes.
- `--listen` without a token: the daemon generates one and writes `auth.token`, which a local client reads by itself.
- A token given with `--auth-token`, `AIBTERM_TOKEN`, `--auth-token-file` or `AIBTERM_TOKEN_FILE`: the daemon writes no `auth.token`, so a client inside a session is refused until it is given a token. Name one in the `env` of the request that starts the session (harness options or a swarm agent's `env`), preferably a `readonly` or `agent` token from `--scoped-token`. A token named this way is kept in memory only: it survives a supervisor restart, and it is gone when the daemon restores the session after its own restart.

With `--listen`, a TCP connection that has not sent a request with a valid token within 10 seconds is closed. The deadline does not apply to the Unix socket, which only the daemon's user can open. TCP and the Unix socket each have their own limit of 256 connections (`AIBTERM_MAX_CONNECTIONS` changes both), so TCP peers cannot use up the local slots. `aibterm health` reports the sum of both.

### Token files

`aibtermd --auth-token-file PATH` (`AIBTERM_TOKEN_FILE`) reads the primary token from a file, and `--scoped-tokens-file PATH` (`AIBTERM_SCOPED_TOKENS_FILE`) reads scoped tokens, so that no token appears in the process list. The daemon reads each file once, at start.

On Unix a token file must be a regular file (not a symlink or FIFO), owned by the daemon's user, with no permission bits for group or others (for example `0600`), at most 4096 bytes of UTF-8 text. A byte-order mark at the start of the file is ignored.

- Primary token file: exactly one non-empty line, the token. Surrounding whitespace and blank lines are ignored. There are no comments: a `#` line counts as a line.
- Scoped tokens file: one `SCOPE:TOKEN` entry per line (`admin`, `agent` or `readonly`), at least one. Blank lines and lines starting with `#` are ignored. The entries are added to those from `--scoped-token` and `AIBTERM_SCOPED_TOKENS`.

The daemon refuses to start if a named file fails these rules, even when other tokens are configured. When a token file cannot be opened, the error does not show its path, because a name under which nothing can be opened may be a token that was given in place of a path. The daemon also refuses to start when `AIBTERM_SCOPED_TOKENS` is not valid UTF-8. It also refuses `--auth-token-file` or `AIBTERM_TOKEN_FILE` together with `--auth-token` or `AIBTERM_TOKEN`; this includes an `AIBTERM_TOKEN` exported for the clients in the same shell.

Clients do not read `AIBTERM_TOKEN_FILE`, and with a primary token file the daemon writes no `auth.token`, also with `--listen`. Give a client the token with `AIBTERM_TOKEN` or `--token`. Otherwise it uses an `auth.token` it finds in `AIBTERM_HOME`: one left from an earlier run holds another token, and the daemon refuses it with `auth failed`. Delete that file, or name `auth.token` itself (holding the token) as the primary token file, and local clients read it. `aibterm daemon start` passes `AIBTERM_TOKEN_FILE` on to the daemon, but reports an error if it cannot log in to it, although the daemon keeps running.

## CLI reference

Place client connection flags before the command, for example `aibterm --socket "$HOME/.aibterm/aibtermd.sock" status`. Other connection flags are `--tcp` and `--token`. `aibterm tui` and `aibterm gui` connect to the daemon that these flags name. `aibterm daemon start` starts the daemon on the socket given with `--socket`, and a `--token` becomes that daemon's primary token, as if it had been started with `AIBTERM_TOKEN`. Use `aibtermd --help` for daemon-only options and `aibterm daemon service install --help` for service file, executable and load options. In this synopsis angle brackets indicate values to replace, square brackets indicate optional flags and vertical bars separate alternatives.

```text
aibterm help | guide | init [--force] | doctor
aibterm status
aibterm health [--json]
aibterm daemon start [--listen ADDR]
aibterm daemon status                  # exit 1 when not running
aibterm daemon stop [-y]               # graceful; running sessions end (prompts unless -y / non-tty needs -y)
aibterm daemon restart [--listen ADDR] [-y]   # stop + start; keeps previous --listen unless overridden
aibterm daemon service print|install|uninstall|status [--platform launchd|systemd]
aibterm session create [--cwd PATH] [--cols N] [--rows N] [--shell BIN]
aibterm session list
aibterm session screen <id>
aibterm session write <id> <text>
aibterm session kill <id>
aibterm layout get | auto <tile|stack|grid> | save <name> | load <name>
aibterm checkpoint create <id> --label <label>
aibterm checkpoint list [--session <id>]
aibterm checkpoint restore <checkpoint-id>
aibterm checkpoint gc [--keep N] [--max-age-secs S]
aibterm mail send session:<id> --subject S --body B [--ttl-secs S] [--max-deliveries N]
aibterm mail recv session:<id> [--wait-ms MS] [--lease-ms MS]
aibterm mail ack <id> [--token TOKEN]        # the token is required for a leased message
aibterm mail nack <id> [--token TOKEN] [--no-requeue]
aibterm mail dead-letters [--agent AGENT] [--limit N] [--after CURSOR]
aibterm mail purge [--agent AGENT]
aibterm mail replay <id> [--dry-run]
aibterm harness list | spawn <kind> [--cwd PATH] | signal <id> <pause|resume|restart>
aibterm agent list [--group GROUP]
aibterm swarm launch <file>
aibterm swarm list [--group GROUP]
aibterm remote ssh user@host [--local-port N] [--remote-port N] [--run-status]
aibterm tui | gui
aibterm-mcp
```

## Exit codes

| Code | Meaning |
|------|---------|
| 0 | Success |
| 1 | Runtime / protocol error |
| 2 | Usage / clap parse error (where applicable) |

## Verify / local CI

```bash
./scripts/verify.sh --quick
./scripts/ci-local.sh
./scripts/verify.sh --only integration:daemon_roundtrip
cargo clippy --workspace --all-targets -- -D warnings
```

## MCP

Run `aibterm-mcp` directly or `cargo run -p aibterm-mcp` from the checkout. See [all 28 tools, arguments and access scopes](interfaces.md).
