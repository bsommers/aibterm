# Architecture

[← Docs hub](README.md) · [← Project README](../README.md)

![Architecture overview](assets/examples/architecture-overview.svg)

*Clients speak one Command protocol to `aibtermd`, which owns PTY + ghostty-vt + harnesses.*

## Layers

| Layer | Crate(s) | Role |
|-------|----------|------|
| Core contracts | `aibterm-core` | `Command`, layout IR, IDs, help text, protocol framing |
| PTY | `aibterm-pty` | `portable-pty` spawn/resize/IO; dedicated reader thread |
| VT | `aibterm-vt` | `ghostty-vt` wrapper: screen text + snapshot encode/decode |
| Harness | `aibterm-harness` | Detect/spawn adapters; Phase 1 spawn vs detect-only stubs |
| Daemon | `aibterm-daemon` (`aibtermd`) | Socket/TCP server, sessions, layout, checkpoint, mailbox |
| Client lib | `aibterm-client` | NDJSON client + SSH tunnel helper |
| Surfaces | `aibterm-cli`, `aibterm-tui`, `aibterm-gui`, `aibterm-mcp` | Human and agent frontends |

## Data flow

```mermaid
flowchart LR
  CLI[CLI] --> Sock[Unix / TCP]
  TUI[TUI] --> Sock
  GUI[GUI] --> Sock
  MCP[MCP] --> Sock
  Sock --> Disp[CommandDispatcher]
  Disp --> Sess[SessionManager]
  Disp --> Lay[LayoutEngine]
  Disp --> Cp[CheckpointStore]
  Disp --> Mail[Mailbox]
  Disp --> Har[HarnessRegistry]
  Sess --> PTY[portable-pty]
  Sess --> VT[ghostty-vt]
```

## IPC

- **Framing:** newline-delimited JSON request/response (`aibterm-core` protocol).
- **Unix:** `~/.aibterm/aibtermd.sock` (override `AIBTERM_SOCK` / `AIBTERM_HOME`).
- **TCP:** `aibtermd --listen 127.0.0.1:7422`; token in `~/.aibterm/auth.token`.

## Layout IR

Tree of Split | Pane | Stack persisted as JSON under `~/.aibterm/layouts/`. Auto modes: **Tile**, **Stack**, **Grid**.

## Checkpoint & mailbox

- Checkpoints store VT snapshot (base64), screen text, cwd/argv/env (scrubbed), cols/rows, agent meta.
- Restore relaunches a process and injects a banner + prior screen context.
- Mailbox is a durable per-agent FIFO under `~/.aibterm/mail/`.

## Harnesses

| Kind | Phase 1 |
|------|---------|
| `shell`, `cursor-agent`, `claude`, `opencode` | Spawn when binary on PATH |
| `grok`, `agy`, `pi`, `devin` | Detect-only stubs |

## Related graphics

- [Capability matrix](assets/examples/capability-matrix.svg)
- [Session workflow](assets/examples/workflow-session-roundtrip.svg)
- [SSH workflow](assets/examples/workflow-ssh-remote.svg)
