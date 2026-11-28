# 1. Getting started

[← User manual](README.md) · [← Project README](../../README.md)

## Prerequisites

- macOS or Linux
- Rust (`rust-toolchain.toml`)
- Optional agent binaries on PATH (`claude`, `opencode`, `agent`/`cursor-agent`)

## Bootstrap

```bash
git clone https://github.com/bsommers/aibterm.git
cd aibterm
cargo build --workspace
cargo run -p aibterm-daemon
```

In another terminal:

```bash
cargo run -p aibterm-cli -- help
cargo run -p aibterm-cli -- status
cargo run -p aibterm-cli -- session create
```

## First verify

```bash
./scripts/verify.sh --quick
```

## Next

Continue to [Daemon & sessions](02-daemon-and-sessions.md).
