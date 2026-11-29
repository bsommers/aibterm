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
./scripts/install.sh --local
export PATH="${XDG_BIN_HOME:-$HOME/.local/bin}:$PATH"
aibterm init
aibterm doctor
aibterm daemon start
aibterm session create
aibterm gui    # Phase 1.5 egui+wgpu
```

## First verify

```bash
./scripts/ci-local.sh
```

## Next

Continue to [Daemon & sessions](02-daemon-and-sessions.md).
