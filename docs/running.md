# Running & configuration

[← Docs hub](README.md) · [← Project README](../README.md)

## Prerequisites

- Rust toolchain (see `rust-toolchain.toml`)
- macOS or Linux
- Optional: ImageMagick/`rsvg-convert` for `scripts/render-graphics.py`

## Install

```bash
./scripts/install.sh --local          # default: ~/.local/bin + ~/.local/share/aibterm
./scripts/install.sh --prefix "$HOME/opt/aibterm"
# sudo ./scripts/install.sh --global
./scripts/install.sh --uninstall --local
```

Then:

```bash
export PATH="${XDG_BIN_HOME:-$HOME/.local/bin}:$PATH"
aibterm init
aibterm doctor
aibterm guide
```

## Build (from source)

```bash
cargo build --workspace
cargo build -p aibterm-daemon -p aibterm-cli -p aibterm-tui -p aibterm-mcp -p aibterm-gui
```

Binaries land in `target/debug/` (or `target/release/` via the installer).

## Start the daemon

```bash
cargo run -p aibterm-daemon
# or
./target/debug/aibtermd
# TCP for SSH tunnels:
./target/debug/aibtermd --listen 127.0.0.1:7422
```

## Environment

| Variable | Purpose |
|----------|---------|
| `AIBTERM_HOME` | Data root (default `~/.aibterm`) |
| `AIBTERM_SOCK` | Unix socket path |
| `AIBTERM_TCP` | Client TCP address (`127.0.0.1:7422`) |
| `AIBTERM_TOKEN` | TCP auth token |
| `AIBTERM_LOG_FILE` | Daemon rotating log file path (default `~/.aibterm/aibtermd.log`) |
| `AIBTERM_LOG_FORMAT` | Daemon log file format: `json` (default) or `text` |
| `AIBTERM_NO_RESTORE` | Set to `true`/`1` to skip restoring `sessions.json` on startup |
| `AIBTERM_SCOPED_TOKENS` | Comma-separated `SCOPE:TOKEN` entries (`admin`, `agent`, `readonly`) |
| `AIBTERM_AUTOCHECKPOINT_SECS` | Periodic autocheckpoint interval in seconds (default `300`, `0` disables) |
| `AIBTERM_AUTOCHECKPOINT_KEEP` | Checkpoints retained per session by autocheckpoint GC (default `20`) |
| `AIBTERM_CRASH_LOOP_MAX` | Max restarts within crash-loop window before tripping (default `5`) |
| `AIBTERM_CRASH_LOOP_WINDOW_SECS` | Crash-loop breaker window in seconds (default `60`) |
| `RUST_LOG` | Tracing filter for daemon |

## CLI reference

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
aibterm mail ack <id> [--token TOKEN]
aibterm mail nack <id> [--token TOKEN] [--no-requeue]
aibterm mail dead-letters [--agent AGENT]
aibterm harness list | spawn <kind> [--cwd PATH] | signal <id> <pause|resume|restart>
aibterm agent list [--group GROUP]
aibterm swarm launch <file>
aibterm swarm list [--group GROUP]
aibterm remote ssh user@host [--local-port N] [--remote-port N]
aibterm tui | gui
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

```bash
# daemon must be running
cargo run -p aibterm-mcp
```

Tools mirror commands 1:1 (`daemon_status`, `daemon_health`, `session_*`, `layout_*`, `checkpoint_*`, `mailbox_*`, `harness_*`, `agent_list`, `swarm_launch`, `help` — **26** typed tools). See [AGENTS.md](../AGENTS.md).
