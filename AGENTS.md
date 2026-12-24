# AGENTS.md — Driving aibterm

aibterm is a **daemon-first** terminal control plane. Do not scrape a local TTY if you can use MCP or the CLI against `aibtermd`.

Human docs: [README.md](README.md) · [docs/](docs/README.md) · [Pages showcase](docs/index.html) · [User manual](docs/usermanual/README.md).

## Start

```bash
# preferred after ./scripts/install.sh --local
aibterm init && aibterm doctor
aibterm daemon start                 # Unix socket ~/.aibterm/aibtermd.sock
# or from checkout:
cargo run -p aibterm-daemon
# remote-capable:
aibtermd --listen 127.0.0.1:7422
# token written to ~/.aibterm/auth.token
```

## Prefer MCP tools

Run `aibterm-mcp` as an MCP stdio server (lazy-connects to `aibtermd` on first `tools/call`; 20 typed JSON-Schema tools). Tools:

| Tool | Purpose |
|------|---------|
| `daemon_status` / `daemon_health` | Status & health (liveness, journal, log file) |
| `help` | Full help text |
| `session_create` / `session_list` / `session_screen` / `session_write` / `session_kill` | PTY control |
| `layout_get` / `layout_auto` / `layout_save` / `layout_load` | Pane layouts |
| `checkpoint_create` / `checkpoint_list` / `checkpoint_restore` | Agent-aware checkpoints |
| `mailbox_send` / `mailbox_recv` | Cross-session messages |
| `harness_spawn` / `harness_signal` / `harness_list` | cursor-agent, claude, opencode, … |

## CLI equivalents

```bash
aibterm help
aibterm status
aibterm health [--json]
aibterm daemon service print | install | uninstall | status
aibterm session create
aibterm session screen <id>
aibterm session write <id> "echo hi\n"
aibterm layout auto tile
aibterm checkpoint create <id> --label before
aibterm mail send session:<id> --subject ping --body hello
aibterm harness spawn claude
aibterm remote ssh user@host   # SSH -L tunnel helper
```

## SSH remote

1. On remote: `aibtermd --listen 127.0.0.1:7422`
2. Local: `aibterm remote ssh user@host` (or `ssh -L 7422:127.0.0.1:7422 user@host`)
3. Local: `AIBTERM_TCP=127.0.0.1:7422 AIBTERM_TOKEN=<token> aibterm status`

## Coordination rules

1. Create or attach a session; record its `id`.
2. Before risky edits, `checkpoint_create`.
3. Use `mailbox_*` to hand off work between agents/sessions — do not rely on shared chat alone.
4. Read `session_screen` instead of assuming command success.
5. Press/`help` tool for keybindings; GUI supports right-click menus and file drag/drop onto the focused session.

## Harnesses

Phase 1 spawn: `shell`, `cursor-agent`, `claude`, `opencode`. Detect-only stubs: `grok`, `agy`, `pi`, `devin`.
