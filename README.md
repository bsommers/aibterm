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

```bash
cargo build --workspace
cargo run -p aibterm-daemon
# other terminal:
cargo run -p aibterm-cli -- session create
cargo run -p aibterm-cli -- status
cargo run -p aibterm-tui
cargo run -p aibterm-gui   # right-click menus, drag/drop
```

Help: `aibterm help` or `?` / F1 in the TUI, Help menu in the GUI.

SSH: start daemon with `--listen 127.0.0.1:7422`, then `aibterm remote ssh user@host`.

## Docs map

| Doc | Contents |
|-----|----------|
| [docs/purpose.md](docs/purpose.md) | Problem, tenets, threat model |
| [docs/architecture.md](docs/architecture.md) | Layers, IPC, VT, harnesses |
| [docs/running.md](docs/running.md) | Install, env, CLI reference |
| [docs/how-to.md](docs/how-to.md) | Operational recipes + diagrams |
| [docs/usermanual/](docs/usermanual/README.md) | Seven-chapter user guide |
| [docs/TESTING.md](docs/TESTING.md) / [EVIDENCE.md](docs/EVIDENCE.md) | Gates & evidence log |
| [docs/adr/001-daemon-ipc-vt.md](docs/adr/001-daemon-ipc-vt.md) | Locked IPC/VT decisions |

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

## Verify

```bash
./scripts/verify.sh --quick
python3 scripts/render-graphics.py
```

**Status:** Phase 1 complete on macOS/Linux (`./scripts/verify.sh --quick` green).

## License

MIT — see [LICENSE](LICENSE).
