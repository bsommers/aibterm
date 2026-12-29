# Agent and protocol reference

[Docs hub](README.md) · [CLI and environment](running.md) · [Driver instructions](../AGENTS.md)

## Connect an MCP client

Configure a stdio server with `aibterm-mcp` as its executable and an empty argument list. If a desktop client does not inherit your shell PATH, use the absolute path printed by `command -v aibterm-mcp`. Configure the same `AIBTERM_HOME` or `AIBTERM_SOCK` as the daemon. Use the client's secret configuration for `AIBTERM_TOKEN` when required.

The server exchanges one JSON-RPC object per line. Initialization and discovery work before the daemon starts. Actual operations require a reachable daemon. To inspect discovery and a read-only call from a shell, run the following with a local daemon running.

```bash
aibterm-mcp <<'JSON'
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"example","version":"1"}}}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"daemon_health","arguments":{}}}
JSON
```

Inspect `result.content` and `result.isError` as well as JSON-RPC errors. After a disconnect, check state before repeating a write, launch or restore. A missing reply can mean the daemon already performed the operation.

## MCP tools

The following inventory comes from `tools/list`. Check each tool's `inputSchema` for types and constraints. A dash means no fields in that category.

Arguments are checked against the tool's `inputSchema` before the daemon is contacted. A call is refused with `isError: true`, naming the argument, when it has an argument the schema does not list, a value of the wrong JSON type (an explicit `null` included), a number out of range, a value outside an enumeration (enumerations are case-sensitive and take no aliases; the `kind` of `harness_spawn` lists both spellings of two harnesses, `cursor-agent` or `cursor_agent` and `opencode` or `open_code`) or a missing required argument. A relative `cwd` is resolved against the MCP server's own working directory; `harness_spawn` without `cwd` uses that directory.

| Tool | Required fields | Optional fields |
|---|---|---|
| `daemon_status` | — | — |
| `daemon_health` | — | — |
| `help` | — | — |
| `session_create` | — | `cols`, `cwd`, `rows`, `shell` |
| `session_list` | — | — |
| `session_screen` | `id` | — |
| `session_write` | `id`, `data` | — |
| `session_kill` | `id` | — |
| `layout_get` | — | — |
| `layout_auto` | — | `mode` |
| `layout_save` | — | `name` |
| `layout_load` | — | `name` |
| `checkpoint_create` | `session_id` | `label` |
| `checkpoint_list` | — | `session_id` |
| `checkpoint_restore` | `id` | — |
| `checkpoint_gc` | — | `max_age_secs`, `max_per_session` |
| `mailbox_send` | — | `body`, `max_deliveries`, `subject`, `to`, `ttl_secs` |
| `mailbox_recv` | — | `agent`, `lease_ms`, `wait_ms` |
| `mailbox_ack` | `id` | `lease_token` |
| `mailbox_nack` | `id` | `lease_token`, `requeue` |
| `mailbox_dead_letters` | — | `after`, `agent`, `limit` |
| `mailbox_dead_letter_purge` | — | `agent` |
| `mailbox_dead_letter_replay` | `id` | `dry_run` |
| `agent_list` | — | `group` |
| `swarm_launch` | — | `spec`, `toml` |
| `harness_spawn` | — | `agent_id`, `cwd`, `group`, `kind`, `parent`, `restart_policy`, `role` |
| `harness_signal` | `id` | `signal` |
| `harness_list` | — | — |

`mailbox_ack` and `mailbox_nack` need `lease_token` when the message is leased: pass the `lease_token` of the `mailbox_recv` reply. `mailbox_dead_letters` returns one page (`limit`, default 100, at most 500) and a `next_cursor` while more follow; pass it as `after`. Sizes and counts that the daemon refuses are listed in [the manual](usermanual/04-checkpoints-and-mailbox.md#mailbox-v2).

For `swarm_launch` provide a structured `spec` or a `toml` string. In `spec`, an agent's `harness` is `shell`, `claude`, `cursor-agent` or `cursor_agent`, `opencode` or `open_code`, or `{"custom": "PROGRAM"}` for another program. The daemon checks every agent before it starts the first one. If a start still fails after that, the error lists the agents that are running, with their session ids, and the agents that were not started; read it before you launch again. For a new terminal, call `session_create`, store the returned ID, and use it for `session_write` and `session_screen`. Send an actual newline at the end of a command in the JSON string using `\n`. Poll for expected output with a deadline. A terminal echo alone does not prove a command completed.

## Daemon wire format

The [Rust client](../crates/aibterm-client/src/lib.rs) and daemon exchange newline-delimited JSON over a Unix socket or TCP. The daemon protocol is separate from the MCP stdio protocol. A minimal status request on an unauthenticated local socket is

```json
{"v":1,"id":1,"cmd":{"cmd":"daemon_status"}}
```

The response echoes `id` and includes `v` and `result`. The `result.ok` discriminator identifies a result variant such as `daemon_status` or `error`. Include `auth` at the request root when configured. Use the client's Hello handshake for long-lived connections. The [protocol constants](../crates/aibterm-core/src/protocol.rs) cap requests at 1 MiB, replies at 32 MiB and batch screen reads at 256 sessions. On `Busy`, back off using the suggested delay. On `ScreenUnchanged`, retain the last screen.

## Access and data boundaries

| Scope | Allowed operations |
|---|---|
| `readonly` | Hello, help, status, health, session and screen reads, current layout, checkpoint, harness and agent listings |
| `agent` | Read operations plus session creation, attachment, input, resizing and scrolling, checkpoint creation, mailbox operations including dead-letter listing and replay preview (not live replay or purge), metadata updates and UI requests |
| `admin` | All commands, including shutdown, session kill, restore, garbage collection, live dead-letter replay, dead-letter purge and swarm launch |

See [the permission match](../crates/aibterm-daemon/src/server.rs). Scopes limit which commands a token may send. They protect against mistakes by a well-meaning caller. They are not a security boundary against a hostile one:

- An `agent` token can start programs and type into any session, so it can do anything the daemon's user can do.
- Every program running as the daemon's user, including the program in every session, can reach the Unix socket and can get hold of a token: from the token file (`auth.token`, which holds the admin token when the daemon generated it), from the daemon's command line in the process list, on Linux from the daemon's environment under `/proc`, or from a [token file](running.md#token-files) given to the daemon. A client on the Unix socket that has no token of its own uses the token file.
- Sessions have no owners and no operating-system isolation from each other. Screen reads and dead-letter listings can expose sensitive content.

Mutually untrusted users need separate OS accounts and separate daemons.

Programs that the daemon starts do not inherit `AIBTERM_TOKEN`, `AIBTERM_SCOPED_TOKENS`, `AIBTERM_TOKEN_FILE` or `AIBTERM_SCOPED_TOKENS_FILE` from it. This avoids handing a token to a program by accident; it does not stop a program from finding one as described above. A caller that wants a session's program to hold a token names it in the request's `env` (harness options or a swarm agent's `env`): that value is the caller's own and reaches the program. Prefer a `readonly` or `agent` token there. See [environment](running.md#environment) for what this means for `aibterm` clients run inside a session.

Local clients on the Unix socket that were given no token use the token in `auth.token` automatically (the file must be a regular file owned by the caller with mode `0600`); TCP clients must be given the token (`AIBTERM_TOKEN`). Clients do not read the daemon's [token files](running.md#token-files).

Without primary or scoped tokens, the local socket grants administrative access to callers that can reach it. With TCP enabled and no explicit primary token (flag, variable or file), the daemon generates one in `auth.token`. Keep TCP on loopback and use [SSH forwarding](how-to.md#ssh-remote).
