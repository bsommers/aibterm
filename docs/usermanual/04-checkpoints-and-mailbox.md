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

`aibtermd` automatically checkpoints changed sessions periodically (`--autocheckpoint-secs`, default `300`, `0` disables), before harness restart, and on graceful shutdown, then runs retention GC: it keeps the newest automatic checkpoints of each session (`--autocheckpoint-keep`, default `20`) and removes automatic checkpoints that are older than 30 days. With `--autocheckpoint-keep 0` it removes nothing. Background cleanup counts only snapshots the daemon marked automatic. It preserves manual checkpoints even if you label one `auto`. Older snapshots without an origin field also remain until explicit cleanup.

Running `aibterm checkpoint gc` yourself applies the count and age limits to **all supported checkpoints**, including manual ones. It can also remove malformed JSON. Both cleanup modes leave unsupported schema versions alone.

**Limits.** A label may have at most 256 bytes and no control characters. A checkpoint of more than 16 MiB is not written; a very large screen with a colour per cell (about 1000x1000) can exceed that, and the daemon log then says once that the session gets no automatic checkpoints. The store holds at most 500 checkpoints, of all sessions together. When it is full, the daemon first runs the automatic cleanup described above; if that frees no place, the new checkpoint, manual or automatic, replaces the oldest automatic checkpoint of any session; an automatic one replaces the oldest of its own session when that session already has its `--autocheckpoint-keep` share. Manual checkpoints are never replaced. When no automatic checkpoint is left to replace, or with `--autocheckpoint-keep 0`, `checkpoint create` fails, and automatic checkpoints are skipped with a warning in the daemon log. Make room with `aibterm checkpoint gc --keep N` or `--max-age-secs S`; the default of 20 per session frees nothing when many sessions have a few checkpoints each. Checkpoints that were written before these limits stay readable and restorable, also when one is larger. The 30-day cleanup of automatic checkpoints runs after each periodic pass, when the store is full, and at a graceful shutdown that saved a checkpoint; with `--autocheckpoint-secs 0` there are no periodic passes.

TUI: `Ctrl-b` then `c` checkpoints the focused session. GUI: right-click → Checkpoint.

See [recovery procedures](../operations.md) for the difference between restoring a screen and restarting a process.

## Mailbox v2

Durable per-agent queue persisted under `~/.aibterm/mail/` (with dead-letter storage under `~/.aibterm/mail/dead-letter/`). Supports leases, `ack`/`nack`, TTL expiry, delivery caps, automatic reload/reclaim on daemon restart, and real `wait_ms` wakeup via `Notify`:

```bash
aibterm mail send session:<id> --subject ping --body hello [--ttl-secs 300] [--max-deliveries 3]
aibterm mail recv session:<id> [--wait-ms 5000] [--lease-ms 30000]
aibterm mail ack <msg-id> [--token <lease-token>]
aibterm mail nack <msg-id> [--token <lease-token>] [--no-requeue]
aibterm mail dead-letters [--agent session:<id>] [--limit N] [--after CURSOR]
aibterm mail replay <msg-id> [--dry-run]
aibterm mail purge [--agent session:<id>]
```

Use `--dry-run` to preview a dead-letter replay without mutating disk or queue state. A live replay writes the new pending message first, then archives the original under `~/.aibterm/mail/dead-letter/replayed/` so duplicate replays are rejected even across daemon restarts. If the original dead-letter file cannot be removed, the replay still stands and the command returns an error that names the new message, so that you do not replay it twice.

**Delivery is at least once.** A message stays stored until it has been delivered, has expired (`--ttl-secs`) or has used up its deliveries (`--max-deliveries`); in the last two cases it moves to the dead letters. The same message can arrive twice: after a daemon crash, after a message file could not be deleted, or after a lease expired. Receivers must tolerate duplicate message IDs.

- With `--lease-ms`, the message stays stored until you `ack` it. `ack` and `nack` of a leased message need `--token` with the `lease_token` of the receive reply; without it, or with another token, the call fails and the message stays leased. An expired lease puts it back in the queue. A leased receive counts as a delivery even when its reply could not be written.
- Without a lease, the message is removed once the reply has been written to your connection. If that write fails, or you do not read the reply within 30 seconds, it goes back to the queue. The daemon cannot know whether you read a reply that it could write, and over TCP a write to a peer that has just vanished can still succeed: use a lease when a lost message matters.
- A waiting receive (`--wait-ms`) ends when the daemon sees its client close the connection, and then takes nothing. The daemon does not see that when the client had already sent another request on the same connection, or when a TCP peer vanishes without closing; then the rule for the reply applies. A client that closes only its sending side while it waits gets an empty reply at once.
- If the file of a delivered message cannot be deleted, the same recipient's next receive retries the delete and fails with that error until it works. That recipient gets nothing else meanwhile.
- `mail send` refuses an empty recipient.

**Limits.** A request over a limit is refused with an error that names the limit, and nothing is stored.

| What | Limit |
|------|-------|
| Body | 512 KiB |
| Subject | 1 KiB |
| Recipient, sender or agent name | 256 bytes; not empty, not only white space, no control characters |
| Messages waiting for one recipient | 1,000 |
| Messages waiting in total | 10,000, and 256 MiB of subjects and bodies |
| Lifetime of a message | 30 days: the default, and the most that `--ttl-secs` accepts |
| Dead letters | 1,000 and 64 MiB; each for 7 days |
| Replayed originals kept | 1,000 |
| One page of `mail dead-letters` | 100 by default, at most 500, and at most 16 MiB |

Leased messages count as waiting. When a queue is full, `mail send` fails with `mail queue is full`; send again when the receiver has caught up. A replay obeys the same queue limits. A request as a whole must fit in 1 MiB once it is encoded, so a body with very many line breaks or control characters can be too large below 512 KiB; the client then refuses to send it and gives its size.

**Dead letters.** `aibterm mail dead-letters` returns one page. While more letters follow, the reply holds `next_cursor`; pass it with `--after` to get the next page. The daemon removes the oldest dead letters when there are more than 1,000 or more than 64 MiB of them, and each letter 7 days after it became one. It does that when it starts and at the next mail command, and it logs how many it removed. A letter whose file cannot be deleted is still dropped from the list; the failure is logged and counted in `aibterm health`, and the delete is tried again at the next start. `aibterm mail purge` deletes all dead letters, or with `--agent` those of one recipient; if some files cannot be deleted, it reports how many, and those letters stay listed. A dead letter whose recipient name is not valid under the limits above, which only mail from an earlier version can have, cannot be replayed; pruning or a purge without `--agent` removes it. Listing and the replay preview need the `agent` scope; replay and purge need `admin`.

Prefer mailbox over relying on shared chat alone ([AGENTS.md](../../AGENTS.md)).

The daemon rejects TTLs and leases that would exceed the four-digit year range of persisted timestamps. An invalid lease leaves the message available. If a dead-letter write fails, the daemon logs a warning and retains the original file for recovery. A restart can redeliver that original, so consumers should handle repeated message IDs.
