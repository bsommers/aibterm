# 4. Checkpoints & mailbox

[← User manual](README.md)

## Checkpoints

```bash
aibterm checkpoint create <session-id> --label before-refactor
aibterm checkpoint list --session <session-id>
aibterm checkpoint restore <checkpoint-id>
```

A checkpoint is stored atomically (`0o600`) with `schema_version`, VT snapshot, screen text, cwd/argv, allowlisted env (secrets and unknown vars excluded), size, and `AgentMeta`. `list` skips corrupt files and unsupported schema versions with a warning; `load` validates `schema_version`. Restore respawns the recorded process in `cwd` at the saved `cols`×`rows` with its allowlisted env and harness metadata, and adds the new session to the active layout.

TUI: `Ctrl-b` then `c` checkpoints the focused session. GUI: right-click → Checkpoint.

## Mailbox

Durable per-agent FIFO persisted under `~/.aibterm/mail/` (reloaded on daemon restart; `wait_ms` waiters wake via `Notify`):

```bash
aibterm mail send session:<id> --subject ping --body hello
aibterm mail recv session:<id>
```

Prefer mailbox over relying on shared chat alone ([AGENTS.md](../../AGENTS.md)).
