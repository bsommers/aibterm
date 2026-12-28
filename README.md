# aibterm

![aibterm](docs/assets/logo.svg)

**AI-aware terminal control plane** — daemon-owned sessions (PTY + libghostty-vt), layouts, checkpoints, mailbox, MCP, TUI, and GUI.

[Documentation hub](docs/README.md) · [GitHub Pages showcase](docs/index.html) · [User manual](docs/usermanual/README.md) · [AGENTS.md](AGENTS.md)

## Visual architecture & workflows

| | |
|---|---|
| ![Architecture](docs/assets/examples/architecture-overview.svg) | ![Session roundtrip](docs/assets/examples/workflow-session-roundtrip.svg) |
| *Clients → aibtermd → PTY / VT / harness* | *create → write → screen → checkpoint* |
| ![SSH remote](docs/assets/examples/workflow-ssh-remote.svg) | ![Capabilities](docs/assets/examples/capability-matrix.svg) |
| *TCP + token over SSH tunnel* | *Phase 1 capability gates* |

## Quickstart (macOS/Linux)

**On a Mac**, you can [build a Finder application](docs/running.md#macos-app) with `./scripts/build-macos-app.sh` and open it with `open target/aibterm.app`. The app includes the daemon and PTY shim. For the CLI, TUI and MCP server, use the installer below.

Install Rust through rustup and the [platform build prerequisites](docs/running.md#prerequisites). Linux needs Zig 0.17. Run these commands from the checkout. If the daemon is already running, skip the start command.

```bash
./scripts/install.sh --local
export PATH="${XDG_BIN_HOME:-$HOME/.local/bin}:$PATH"
aibterm init
aibterm daemon start
aibterm doctor
aibterm health
aibterm session create
aibterm gui          # or: aibterm tui
```

The default GUI launcher is `~/.local/bin/aibterm-gui`. Its installed executable is `~/.local/share/aibterm/bin/aibterm-gui`. [Try a split and a checkpoint](docs/usermanual/01-getting-started.md) or [check custom installation paths](docs/running.md).

From a checkout without installing, start the daemon in one terminal and run the client commands in another.

```bash
cargo build --workspace
cargo run -p aibterm-daemon
# second terminal
cargo run -p aibterm-cli -- session create
cargo run -p aibterm-gui
```

Help: `aibterm help` / `aibterm guide`, or Ctrl-b then ? in the TUI and ⌘/ in the macOS GUI.

SSH: start daemon with `--listen 127.0.0.1:7422`, then `aibterm remote ssh user@host`.

## Docs map

| Doc | Contents |
|-----|----------|
| [docs/purpose.md](docs/purpose.md) | Problem, tenets, threat model |
| [Repository guide](docs/repository.md) | All eleven crates, change workflow and Rust API docs |
| [Agent interfaces](docs/interfaces.md) | MCP tool arguments, wire protocol and permissions |
| [docs/architecture.md](docs/architecture.md) | Layers, IPC, VT, harnesses |
| [docs/running.md](docs/running.md) | Install, env, CLI reference |
| [docs/how-to.md](docs/how-to.md) | Operational recipes + diagrams |
| [docs/usermanual/](docs/usermanual/README.md) | Seven-chapter user guide |
| [docs/TESTING.md](docs/TESTING.md) / [EVIDENCE.md](docs/EVIDENCE.md) | Gates & evidence log |
| [docs/adr/001-daemon-ipc-vt.md](docs/adr/001-daemon-ipc-vt.md) | Locked IPC/VT decisions |
| [docs/adr/002-pty-shim-ownership.md](docs/adr/002-pty-shim-ownership.md) | Accepted Phase 5 per-PTY shim ownership (ADR 002) |

## Layout

| Path | Role |
|------|------|
| `crates/aibterm-core` | Commands, layout IR, protocol |
| `crates/aibterm-vt` | libghostty-vt wrapper |
| `crates/aibterm-daemon` | `aibtermd` |
| `crates/aibterm-cli` / `tui` / `gui` / `mcp` | Clients |
| `assets/logo.svg` | Square brand icon |
| `docs/assets/` | Hero banner, icons, graphic examples |
| `scripts/verify.sh` | Hierarchical verify runner |
| `scripts/render-graphics.py` | Deterministic SVG/PNG generator |

## Verify / local CI

```bash
./scripts/verify.sh --quick
./scripts/ci-local.sh          # pre-push gate (./scripts/verify.sh runs every tier)
python3 scripts/render-graphics.py
```

**Status:** Phases 0–5 (journal & service units, `aibterm health` with mailbox & env-scrub diagnostics, VT snapshot replay & per-harness resume, autocheckpoint/GC, Mailbox v2 + dead-letter replay, agent supervision, `swarm.toml`, scoped tokens, 27 MCP tools, and opt-in `aibterm-shim` live PTY survival via `--pty-backend shim`) + Phase 1.5 (egui+wgpu GUI) on macOS/Linux; `./scripts/ci-local.sh` is the push gate.

## Contributing & security

See [CONTRIBUTING.md](CONTRIBUTING.md), [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md), and [SECURITY.md](SECURITY.md).

## License

MIT — see [LICENSE](LICENSE).
