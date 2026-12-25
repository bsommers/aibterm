# Purpose

[← Docs hub](README.md) · [← Project README](../README.md)

## Problem

Engineers running multiple AI coding agents need a **terminal control plane** that can spawn, layout, checkpoint, and coordinate sessions — locally and over SSH — from humans (TUI/GUI) and agents (MCP/CLI). Scraping a local TTY does not scale across agents, restores, or remote hosts.

## Outcome

On macOS/Linux, `aibtermd` owns PTYs + `libghostty-vt`; CLI/TUI/GUI/MCP share one typed `Command` protocol; help is always available; TCP+token enables SSH tunnels; GUI supports right-click menus and file drag/drop.

## Core tenets

1. **Daemon-first** — sessions live in `aibtermd`, not in a client process.
2. **Uniform surfaces** — every capability is one `Command` / `CommandResult` in `aibterm-core`.
3. **Agent-aware checkpoints** — VT snapshot, working directory, arguments, selected environment and harness metadata. Mail persists independently.
4. **Coordination via mailbox** — durable FIFO between sessions/agents.
5. **Local trust by default** — Unix socket `0600`; TCP is opt-in with an auth token.

## Threat model

| Asset | Threat | Mitigation |
|-------|--------|------------|
| Local Unix socket | Same-user peer abuse | Mode `0600`, path under `~/.aibterm` |
| Optional TCP | Network exposure | Bind loopback; require auth token |
| Checkpoint env | Secret leakage | Allowlist environment keys. Protect screen text and command arguments separately |
| PTY input | Untrusted agent writes | Agents go through Command API; operator can kill/checkpoint |
| SSH tunnel | Misconfigured remote bind | Document `127.0.0.1` listen only |

Out of scope for Phase 1: multi-tenant hosts, Windows production hardening, multi-host mesh auth.

## Provenance

- Intent brief: [intent/2026-11-28-aibterm.md](intent/2026-11-28-aibterm.md)
- ADR: [adr/001-daemon-ipc-vt.md](adr/001-daemon-ipc-vt.md)
- Agent driver notes: [../AGENTS.md](../AGENTS.md)
