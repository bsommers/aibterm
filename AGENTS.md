# AGENTS.md — Driving aibterm

aibterm is a **daemon-first** terminal control plane. Do not scrape a local TTY if you can use MCP or the CLI against `aibtermd`.

Human docs: [README.md](README.md) · [docs/](docs/README.md) · [Pages showcase](docs/index.html) · [User manual](docs/usermanual/README.md).

## Start

```bash
# preferred after ./scripts/install.sh --local
aibterm init
aibterm daemon start                 # Unix socket ~/.aibterm/aibtermd.sock
aibterm doctor
# or from checkout:
cargo run -p aibterm-daemon
# remote-capable:
aibtermd --listen 127.0.0.1:7422
# token written to ~/.aibterm/auth.token
```

## Prefer MCP tools

Run `aibterm-mcp` as an MCP stdio server (lazy-connects to `aibtermd` on first `tools/call`; 28 typed JSON-Schema tools). Tools:

| Tool | Purpose |
|------|---------|
| `daemon_status` / `daemon_health` | Status & health (liveness, journal, log file, mailbox health, scrubbed env markers) |
| `help` | Full help text |
| `session_create` / `session_list` / `session_screen` / `session_write` / `session_kill` | PTY control |
| `layout_get` / `layout_auto` / `layout_save` / `layout_load` | Pane layouts |
| `checkpoint_create` / `checkpoint_list` / `checkpoint_restore` / `checkpoint_gc` | Agent-aware checkpoints, VT replay, git ref, retention GC |
| `mailbox_send` / `mailbox_recv` / `mailbox_ack` / `mailbox_nack` / `mailbox_dead_letters` / `mailbox_dead_letter_replay` / `mailbox_dead_letter_purge` | Durable leased Mailbox v2 (TTL, ack/nack with the lease token, paged dead letters, replay & purge) |
| `harness_spawn` / `harness_signal` / `harness_list` | claude, claude-PROFILE, codex, opencode, grok, agy, pi, cursor-agent |
| `agent_list` / `swarm_launch` | Agent supervision listing & `swarm.toml` staggered launch |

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
aibterm checkpoint gc [--keep 20] [--max-age-secs S]
aibterm mail send session:<id> --subject ping --body hello [--ttl-secs S] [--max-deliveries N]
aibterm mail recv session:<id> [--wait-ms MS] [--lease-ms MS]
aibterm mail ack <id> [--token TOKEN]          # token required for a leased message
aibterm mail nack <id> [--token TOKEN] [--no-requeue]
aibterm mail dead-letters [--agent AGENT] [--limit N] [--after CURSOR]
aibterm mail replay <id> [--dry-run]
aibterm mail purge [--agent AGENT]
aibterm harness spawn claude
aibterm agent list [--group GROUP]
aibterm swarm launch swarm.toml
aibterm swarm list [--group GROUP]
aibterm remote ssh user@host   # SSH -L tunnel helper
```

Daemon flags: `aibtermd --scoped-token readonly:<tok>` (repeatable; `admin|agent|readonly`, or `AIBTERM_SCOPED_TOKENS`), `--auth-token-file PATH` / `--scoped-tokens-file PATH` (private `0600` files; or `AIBTERM_TOKEN_FILE` / `AIBTERM_SCOPED_TOKENS_FILE`; clients do not read them), `--autocheckpoint-secs 300` (`0` disables), `--autocheckpoint-keep 20` (`0` removes nothing), `--pty-backend direct|shim` (default `direct`, or `AIBTERM_PTY_BACKEND`; opt-in live PTY survival across `kill -9` on macOS/Linux via `aibterm-shim`).

Limits: 128 sessions, ended ones included (`AIBTERM_MAX_SESSIONS`); mail body 512 KiB, subject 1 KiB, 1,000 waiting messages per recipient, lifetime 30 days; 500 checkpoints of at most 16 MiB. A request over a limit fails with an error that names it, except that a full checkpoint store replaces its oldest automatic checkpoint. Details: [sessions](docs/usermanual/02-daemon-and-sessions.md#session-lifecycle), [checkpoints and mail](docs/usermanual/04-checkpoints-and-mailbox.md).

## SSH remote

1. On remote: `aibtermd --listen 127.0.0.1:7422`
2. Local: `aibterm remote ssh user@host` (or `ssh -L 7422:127.0.0.1:7422 user@host`)
3. Local: `AIBTERM_TCP=127.0.0.1:7422 AIBTERM_TOKEN=<token> aibterm status`

## Coordination rules

1. Create or attach a session; record its `id`.
2. Before risky edits, `checkpoint_create`.
3. Use `mailbox_*` to hand off work between agents/sessions — do not rely on shared chat alone. Receive with a lease and keep the `lease_token`: `mailbox_ack` and `mailbox_nack` of a leased message fail without it.
4. Read `session_screen` instead of assuming command success.
5. Press/`help` tool for keybindings; GUI supports right-click menus and file drag/drop onto the focused session.

## Harnesses

Spawn: `shell`, `claude`, `claude-PROFILE` (account in `~/.claude-PROFILE`), `codex`, `opencode`, `grok`, `agy`, `pi`, `cursor-agent`. Detect-only: `devin`.

Each agent session keeps its own conversation (`agent_meta.resume_id`). A supervised restart, `harness signal <id> restart`, a daemon restart and `checkpoint_restore` continue it; restoring while it is open makes a copy. Details: [conversations](docs/usermanual/05-harnesses-and-agents.md#conversations).
