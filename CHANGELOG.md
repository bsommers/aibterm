# Changelog

All notable changes to this project are documented in this file.

## [0.1.0] — 2026-11-28

### Added
- Daemon-first terminal control plane (`aibtermd`) with PTY + `ghostty-vt`
- Uniform `Command` / `CommandResult` surface for CLI, TUI, GUI, and MCP
- Layout engine: Tile / Stack / Grid auto layouts with save/load
- Checkpoint create/restore and durable mailbox
- Harness adapters: shell, cursor-agent, claude, opencode (spawn); grok/agy/pi/devin (detect-only)
- Help screen, SSH remote via TCP+token, GUI right-click menus and drag/drop
- **Phase 1.5 GUI:** egui+wgpu, reconnect UI, write bar, layout load, themed panes
- `scripts/install.sh` multi-scope installer; CLI `init` / `doctor` / `guide`
- `scripts/ci-local.sh` + `.github/workflows/ci.yml` (quota-conserving)
- Documentation suite, neon-grid GitHub Pages site, and brand kit
- `scripts/verify.sh` and `scripts/render-graphics.py`

### Verified
- `./scripts/verify.sh --quick` → PASS
- `./scripts/ci-local.sh` → PASS (local)
- `cargo test -p aibterm-daemon --test daemon_roundtrip` → PASS
- `cargo clippy --workspace --all-targets -- -D warnings` → PASS
