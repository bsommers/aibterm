# Running & configuration

[← Docs hub](README.md) · [← Project README](../README.md)

## Prerequisites

- Rust toolchain (see `rust-toolchain.toml`)
- macOS or Linux
- Optional: ImageMagick/`rsvg-convert` for `scripts/render-graphics.py`

## Build

```bash
cargo build --workspace
cargo build -p aibterm-daemon -p aibterm-cli -p aibterm-tui -p aibterm-mcp -p aibterm-gui
```

Binaries land in `target/debug/`: `aibtermd`, `aibterm`, `aibterm-tui`, `aibterm-mcp`, `aibterm-gui`.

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
| `RUST_LOG` | Tracing filter for daemon |

## CLI reference

```text
aibterm help
aibterm status
aibterm daemon start [--listen ADDR]
aibterm session create [--cwd PATH] [--cols N] [--rows N] [--shell BIN]
aibterm session list
aibterm session screen <id>
aibterm session write <id> <text>
aibterm session kill <id>
aibterm layout get | auto <tile|stack|grid> | save <name> | load <name>
aibterm checkpoint create <id> --label <label>
aibterm checkpoint list [--session <id>]
aibterm checkpoint restore <checkpoint-id>
aibterm mail send session:<id> --subject S --body B
aibterm mail recv session:<id>
aibterm harness list | spawn <kind> [--cwd PATH] | signal <id> <pause|resume|restart>
aibterm remote ssh user@host [--local-port N] [--remote-port N]
aibterm tui | gui
```

## Exit codes

| Code | Meaning |
|------|---------|
| 0 | Success |
| 1 | Runtime / protocol error |
| 2 | Usage / clap parse error (where applicable) |

## Verify

```bash
./scripts/verify.sh --quick
./scripts/verify.sh --only integration:daemon_roundtrip
cargo clippy --workspace --all-targets -- -D warnings
```

## MCP

```bash
# daemon must be running
cargo run -p aibterm-mcp
```

Tools mirror commands 1:1 (`daemon_status`, `session_*`, `layout_*`, `checkpoint_*`, `mailbox_*`, `harness_*`, `help`). See [AGENTS.md](../AGENTS.md).
