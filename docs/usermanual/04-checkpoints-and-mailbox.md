# 4. Checkpoints & mailbox

[← User manual](README.md)

## Checkpoints

```bash
aibterm checkpoint create <session-id> --label before-refactor
aibterm checkpoint list --session <session-id>
aibterm checkpoint restore <checkpoint-id>
```

A checkpoint records VT snapshot, screen text, cwd/argv/env (secrets scrubbed), size, and agent meta. Restore spawns a fresh session with a banner and prior screen context.

TUI: `Ctrl-b` then `c` checkpoints the focused session. GUI: right-click → Checkpoint.

## Mailbox

Durable FIFO for agent/session handoff:

```bash
aibterm mail send session:<id> --subject ping --body hello
aibterm mail recv session:<id>
```

Prefer mailbox over relying on shared chat alone ([AGENTS.md](../../AGENTS.md)).
