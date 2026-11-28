# ADR 001: Daemon IPC and VT core

## Decision

- **VT:** `ghostty-vt` (libghostty-vt 1.0.x prebuilt) for parse/state/snapshot.
- **IPC:** NDJSON over Unix socket (`~/.aibterm/aibtermd.sock`, mode 0600). Optional TCP listen with auth token for SSH tunnels.
- **Clients:** CLI, TUI (ratatui), GUI (egui), MCP — all call the same `Command` enum.

## Rejected

- Embedding full Ghostty app renderer (too heavy for Phase 1).
- Network bind without auth.
- Per-client PTY ownership (prevents agent/human coordination).
