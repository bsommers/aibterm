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
./scripts/install.sh --local
export PATH="${XDG_BIN_HOME:-$HOME/.local/bin}:$PATH"
aibterm init
aibterm doctor
aibterm daemon start
aibterm health
aibterm session create
aibterm tui          # or: aibterm gui  (Phase 1.5 egui+wgpu)
```

From a checkout without installing:

```bash
cargo build --workspace
cargo run -p aibterm-daemon
cargo run -p aibterm-cli -- session create
```

Help: `aibterm help` / `aibterm guide`, or `?` / F1 in the TUI/GUI.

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

## Verify / local CI

```bash
./scripts/verify.sh --quick
./scripts/ci-local.sh          # full local gate before push
python3 scripts/render-graphics.py
```

**Status:** Phases 0–4 (persistence, `sessions.json` journal, `launchd`/`systemd` service units, `aibterm health`, rotating JSON log file, VT snapshot replay & per-harness resume, autocheckpoint/GC, Mailbox v2, agent supervision, `swarm.toml`, scoped tokens, 26 MCP tools) + Phase 1.5 (egui+wgpu GUI) on macOS/Linux; `./scripts/ci-local.sh` is the push gate.

## Contributing & security

See [CONTRIBUTING.md](CONTRIBUTING.md), [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md), and [SECURITY.md](SECURITY.md).

## License

MIT — see [LICENSE](LICENSE).
