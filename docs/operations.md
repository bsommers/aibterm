# Operating aibterm

[Docs hub](README.md) · [Configuration](running.md) · [User services](usermanual/02-daemon-and-sessions.md) · [Troubleshooting](usermanual/07-troubleshooting-and-faq.md)

## Check a running system

```bash
aibterm daemon status
aibterm doctor
aibterm health --json
aibterm session list
aibterm agent list
```

Compare the socket and PID with the instance you intended to reach. A healthy daemon can have zero sessions. Check `sessions_alive`, `sessions_exited` and `restored_sessions` separately. If connection usage is near the limit, reuse clients and respect retry delays. A failed journal check warrants inspecting the log and available disk space before restarting.

## Where state lives

Paths below are relative to `AIBTERM_HOME`, normally `~/.aibterm`. Installer copies live elsewhere. A custom socket or log path can also point outside this directory.

| Path | Contents and recovery behavior |
|---|---|
| `aibtermd.sock` and its lock | Live local endpoint and single-instance protection. Check for a live daemon before attempting recovery. |
| `sessions.json` | Session launch metadata and layout for automatic startup restore |
| `layouts/` | Named layout trees. Saving a layout does not capture process state. |
| `checkpoints/` | Screen snapshots, launch metadata and best-effort Git references |
| `mail/` and `mail/dead-letter/` | Queued, leased, failed, and replayed (`dead-letter/replayed/`) messages |
| `shims/` | Private Unix control sockets and locks for opt-in `aibterm-shim` sessions (`--pty-backend shim`) |
| `gui-prefs.json` | GUI preferences |
| `aibtermd.log` and `aibtermd.log.1` | Current and rotated logs when file logging is enabled |
| `auth.token` | Generated TCP credential when no primary token is supplied |

Protect this directory and backups as private data. Terminal output, shell arguments, mail and logs may contain sensitive information even when environment entries are filtered. Avoid attaching raw files to public bug reports.

## Choose a recovery method

- **Lost the window.** Leave the daemon running. Reopen `aibterm gui` or `aibterm tui`. Use `aibterm session list` to locate the original shell.
- **Daemon restarted.** In default `direct` mode, the journal relaunches sessions with their IDs and reconstructs the layout (new process state). With opt-in `--pty-backend shim`, `aibtermd` re-adopts live `aibterm-shim` processes on `SIGTERM`/`SIGINT`/`SIGKILL` so shells and running commands stay alive, replaying buffered output (with a truncation marker if output exceeded the ring cap while offline). `aibterm daemon stop` ends shims cleanly.
- **Need an earlier screen.** List checkpoints, then use `aibterm checkpoint restore CHECKPOINT_ID`. Inspect the new session ID. Screen replay does not rerun the commands shown. A recorded Git reference does not roll back files. Harness resume depends on the installed agent.
- **Investigating a bad journal.** On normal startup, the daemon moves a malformed or unsupported journal to `sessions.json.rejected-<uuid>` and starts empty unless it can recover current-schema sessions by dropping only the invalid layout. If it cannot read or move the original, it disables journal writes to protect that copy. If only some processes fail to start, their records remain in the journal for another attempt on the next restart. Check `journal_error` for the cause. The warning remains for that daemon run even after successful saves.
- **Recovering manually.** Preserve the data directory with the daemon stopped before trying `aibtermd --no-restore`. Starting empty and shutting down can replace the journal. Use a separate `AIBTERM_HOME` for experiments.

## Planned maintenance

1. List sessions, save editor buffers and allow active jobs to finish. Create a labeled checkpoint for each important session. Background retention preserves manual snapshots. Explicit `aibterm checkpoint gc` can remove them.
2. Inspect `aibterm daemon service status`. Use a single launch method so a service and a manually launched daemon do not compete for the socket.
3. For a manual instance, run `aibterm daemon stop` and read the confirmation. This ends running processes. Copy persistent data to a private backup location while the daemon is stopped. Exclude runtime sockets and lock files.
4. Upgrade the binaries, start the daemon and check `aibterm health --json`. Verify the expected sessions and layout. If restoring a backup, inspect the saved launch commands first.

## Mail delivery

For recoverable work request a lease. Keep the message ID and lease token together: `ack` and `nack` of a leased message fail without the token. Acknowledge after processing. If processing fails, use `nack` to requeue or `--no-requeue` to dead-letter it. Receiving without a lease removes the message once the daemon has written the reply to the connection; if that write fails, the message goes back to the queue. A written reply is not proof that the receiver read it (over TCP even a write to a peer that has just vanished can succeed), so only a lease with `ack` protects a message against a receiver that dies at that moment. Delivery is at least once: after a daemon crash, a failed delete or an expired lease the same message ID can arrive again, so handle duplicate IDs. A message file that cannot be deleted is retried by the same recipient's next receive, which fails with the error until the delete works; check `aibterm health` and the daemon log after storage failures. See [mailbox commands](usermanual/04-checkpoints-and-mailbox.md).
