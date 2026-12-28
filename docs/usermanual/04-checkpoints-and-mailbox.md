# 4. Checkpoints & mailbox

[← User manual](README.md)

## Checkpoints

```bash
aibterm checkpoint create <session-id> --label before-refactor
aibterm checkpoint list --session <session-id>
aibterm checkpoint restore <checkpoint-id>
aibterm checkpoint gc --keep 20 [--max-age-secs 86400]
```

A checkpoint is stored atomically (`0o600`) with `schema_version`, VT snapshot, screen text, cwd/argv, allowlisted env (secrets and unknown vars excluded), size, `AgentMeta`, and best-effort `git_ref` (`HEAD`, branch). The daemon reads the commit and branch from the repository's files (a repository whose `HEAD`, refs or `packed-refs` are symbolic links gets no `git_ref`) and never runs `git` in a session's directory, so the checkpoint does not record whether the work tree had uncommitted changes. `list` skips corrupt files and unsupported schema versions with a warning; `load` validates `schema_version`. Restore replays the VT snapshot via `VtEmulator::restore_snapshot` (resizing if needed), resolves per-harness resume flags off-lock (`claude`, `opencode`, `cursor-agent` probe `--help` before injecting `--resume`/`--continue` and warn on fallback; `shell` is cwd-only), and adds the session to the active layout. A resumed agent gets a fixed list of its saved options, such as the model and the permission options, and not its prompt: see [Arguments of a resumed session](05-harnesses-and-agents.md#supervision--swarms).

`aibtermd` automatically checkpoints changed sessions periodically (`--autocheckpoint-secs`, default `300`, `0` disables), before harness restart, and on graceful shutdown, then runs retention GC (`--autocheckpoint-keep`, default `20`). Background cleanup counts only snapshots the daemon marked automatic. It preserves manual checkpoints even if you label one `auto`. Older snapshots without an origin field also remain until explicit cleanup.

Running `aibterm checkpoint gc` yourself applies the count and age limits to **all supported checkpoints**, including manual ones. It can also remove malformed JSON. Both cleanup modes leave unsupported schema versions alone.

TUI: `Ctrl-b` then `c` checkpoints the focused session. GUI: right-click → Checkpoint.

See [recovery procedures](../operations.md) for the difference between restoring a screen and restarting a process.

## Mailbox v2

Durable per-agent queue persisted under `~/.aibterm/mail/` (with dead-letter storage under `~/.aibterm/mail/dead-letter/`). Supports leases, `ack`/`nack`, TTL expiry, delivery caps, automatic reload/reclaim on daemon restart, and real `wait_ms` wakeup via `Notify`:

```bash
aibterm mail send session:<id> --subject ping --body hello [--ttl-secs 300] [--max-deliveries 3]
aibterm mail recv session:<id> [--wait-ms 5000] [--lease-ms 30000]
aibterm mail ack <msg-id> [--token <lease-token>]
aibterm mail nack <msg-id> [--token <lease-token>] [--no-requeue]
aibterm mail dead-letters [--agent session:<id>]
aibterm mail replay <msg-id> [--dry-run]
```

Use `--dry-run` to preview a dead-letter replay without mutating disk or queue state. A live replay writes the new pending message first, then archives the original under `~/.aibterm/mail/dead-letter/replayed/` so duplicate replays are rejected even across daemon restarts. If the original dead-letter file cannot be removed, the replay still stands and the command returns an error that names the new message, so that you do not replay it twice.

**Delivery is at least once.** A message stays stored until it has been delivered, has expired (`--ttl-secs`) or has used up its deliveries (`--max-deliveries`); in the last two cases it moves to the dead letters. The same message can arrive twice: after a daemon crash, after a message file could not be deleted, or after a lease expired. Receivers must tolerate duplicate message IDs.

- With `--lease-ms`, the message stays stored until you `ack` it. An expired lease puts it back in the queue. A leased receive counts as a delivery even when its reply could not be written.
- Without a lease, the message is removed once the reply has been written to your connection. If that write fails, or you do not read the reply within 30 seconds, it goes back to the queue. The daemon cannot know whether you read a reply that it could write, and over TCP a write to a peer that has just vanished can still succeed: use a lease when a lost message matters.
- A waiting receive (`--wait-ms`) ends when the daemon sees its client close the connection, and then takes nothing. The daemon does not see that when the client had already sent another request on the same connection, or when a TCP peer vanishes without closing; then the rule for the reply applies. A client that closes only its sending side while it waits gets an empty reply at once.
- If the file of a delivered message cannot be deleted, the same recipient's next receive retries the delete and fails with that error until it works. That recipient gets nothing else meanwhile.
- `mail send` refuses an empty recipient.

Prefer mailbox over relying on shared chat alone ([AGENTS.md](../../AGENTS.md)).

The daemon rejects TTLs and leases that would exceed the four-digit year range of persisted timestamps. An invalid lease leaves the message available. If a dead-letter write fails, the daemon logs a warning and retains the original file for recovery. A restart can redeliver that original, so consumers should handle repeated message IDs.
