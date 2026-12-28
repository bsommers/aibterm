# 5. Harnesses & agents

[← User manual](README.md)

## List & spawn

```bash
aibterm harness list
aibterm harness spawn shell
aibterm harness spawn claude
aibterm harness spawn opencode
aibterm harness spawn cursor-agent
aibterm harness signal <id> restart
```

`aibterm harness spawn <kind> [--cwd DIR]` starts the harness in the directory you run the command from, or in `--cwd DIR` (resolved against your directory; see [Working directory](02-daemon-and-sessions.md#session-lifecycle)). In a swarm manifest, a relative `cwd` is resolved against the directory you run `aibterm swarm launch` from, not against the manifest's location. A request that names no directory at all (a raw protocol client) starts in the home directory.

Phase 1 **spawn**: `shell`, `cursor-agent`, `claude`, `opencode` (when binary on PATH).  
Phase 1 **detect-only**: `grok`, `agy`, `pi`, `devin`.

**Harness names.** `aibterm harness spawn` and the `harness` key of a swarm manifest take a harness name or the path of a program. The names are `shell`, `cursor-agent` (also `cursor_agent`, `cursor`, `agent`), `claude` and `opencode` (also `open_code`), in any letter case. A program must be written with a slash, for example `./tool` or `/usr/bin/htop`. A word that is neither a harness name nor a path is refused as an unknown harness, so a misspelled name is not run as a program. The detect-only names are known but cannot be started. The MCP tool `harness_spawn` takes only the names its schema lists and no path. A JSON swarm spec names a program as `{"custom": "PROGRAM"}`; there the slash is not required, and a program that cannot be executed is refused (see [Which program runs](02-daemon-and-sessions.md#session-lifecycle)). Replies and `--json` output show the names `cursor_agent` and `open_code`.

## Supervision & swarms

`AgentMeta` tracks `agent_id`, `parent`, `group`, `role`, `status`, `restart_policy`, `resume_id`, and `restart_count`. A background supervisor acts when a session's program ends by itself, according to `restart_policy`, and trips `CrashLoop` after `AIBTERM_CRASH_LOOP_MAX` (default `5`) restarts within `AIBTERM_CRASH_LOOP_WINDOW_SECS` (default `60`).

| `restart_policy` | When the program ends |
|---|---|
| `never` (default) | The session is marked `Exited` and stays listed until you kill it. |
| `on_failure` | Restarted only after a failure: a non-zero exit code or a signal (with the shim backend, also a shim that went away). After exit code 0 it is marked `Exited`. While the exit status is not yet known, nothing is restarted. |
| `always` | Restarted whatever the exit status. |

A restart keeps the session id. A session that you kill while its restart is in flight stays killed, and a policy that you set to `never` in that moment cancels the restart. A metadata update changes only the fields it names, so an update without `restart_policy` leaves the policy as it is.

**Restart on request.** `aibterm harness signal <id> restart` stops the session's program and starts it again as a new session with a new id, in the same pane. The program is checked first: if it can no longer be executed (see [Which program runs](02-daemon-and-sessions.md#session-lifecycle)), the command fails with `cannot execute ...`, the running program is not touched and no checkpoint is made. If the start fails after that check, the old program has already been stopped: the session is removed, as after `aibterm session kill`, and the error says so. Its checkpoints remain, including the one that is made just before a restart while automatic checkpoints are on.

**Resume probe.** When a checkpoint of an agent session is restored, the daemon first runs the agent CLI with `--help` to see whether its resume option exists. The run is looked up in the daemon's own `PATH`, gets no terminal and no token variables, and is stopped after 5 seconds or 8 MiB of output, together with anything it started. A CLI that is stopped this way counts as not supporting resume: the session is started with its saved arguments unchanged and no added resume option, and the daemon logs a warning that the CLI does not advertise the option.

**Arguments of a resumed session.** When the CLI supports resume, the session is started with a selection of its saved arguments, followed by the resume option. An option is kept, exactly as it was given, if losing it could change what the agent may do, where it works or which server it talks to:

| CLI | Options kept on resume |
|-----|------------------------|
| `claude` | Model: `--model`, `--fallback-model`. Permissions and tools: `--permission-mode`, `--permission-prompts`, `--dangerously-skip-permissions`, `--allow-dangerously-skip-permissions`, `--allowedTools` / `--allowed-tools`, `--disallowedTools` / `--disallowed-tools`, `--tools`, `--restricted`, `--no-chrome`, `--disable-slash-commands`. Settings and extensions: `--settings`, `--setting-sources`, `--safe-mode`, `--bare`, `--mcp-config`, `--strict-mcp-config`, `--plugin-dir`, `--plugin-url`, `--agent`, `--agents`, `--system-prompt`, `--system-prompt-file`, `--append-system-prompt`, `--append-system-prompt-file`. Where it works: `--add-dir`, `-w` / `--worktree` |
| `cursor-agent` | Model: `--model`. Permissions: `--mode`, `--plan`, `-f` / `--force`, `--yolo`, `--auto-review`, `--sandbox`, `--approve-mcps`, `--trust`. Extensions: `--plugin-dir`. Where it works: `--add-dir`, `--workspace`, `-w` / `--worktree`, `--worktree-base`, `--skip-worktree-setup`. Server: `-e` / `--endpoint`, `-H` / `--header`, `--api-key` |
| `opencode` | `--auto`, `--no-auto`, `--server`, `--standalone`, `--no-standalone`, and the directory argument |

Everything else is left out: the prompt and other positional arguments, options that select or name a conversation (`--resume`, `--continue`, `--session-id` and the like), the options of one-shot runs such as `--print`, debugging options, and every other option, for example `--effort`. The daemon then logs a warning. It names the options it left out when it knows them from the CLI's help, and it counts the words it does not know and the positional arguments. It never logs a value or an unknown word, because a prompt or a value can hold a secret. If a resumed agent needs an option that was left out, start a new session with it instead of restoring.

Arguments are read the way each CLI reads them. With `claude` and `cursor-agent`, an option with a required value takes the next word whatever it looks like, so in `--model --dangerously-skip-permissions` the second word is a model name and gives no permission. In some cases none of the arguments is kept: the session gets only the resume option, as it did before this list existed, and the warning says so. That happens when:

- the arguments cannot be read with certainty: combined short options such as `-pc`, a required value that is followed by `--`, a value given to a `claude` or `cursor-agent` switch that takes none (`--plan=no`), an `opencode` directory that cannot be told from the value of an option, or an `opencode` argument after `--`;
- the arguments start one of the CLI's subcommands, such as `opencode run`, or a `claude --cloud` session, which did not run on this machine;
- the saved working directory no longer exists, so that relative paths among the arguments would point elsewhere. The program then starts in the daemon's data directory (`~/.aibterm`).

**Restrictions are lost too in these cases:** a session that was started with, for example, `--restricted` or `--sandbox enabled` resumes with the CLI's own defaults. Check the daemon log for the warning after you restore such a session, or start a new session with the options you need.

Nothing after a `--` is kept.

The lists were taken from the `--help` of `claude` 2.1.358, `cursor-agent` 2026.11.30 and `opencode` 2.6.5. An option that a later version adds is left out until the list names it. A kept worktree option makes the CLI choose its worktree again: whether it finds the earlier one by its name is the CLI's matter, and without a name it will probably create a new one, isolated but without the earlier changes.

**After a daemon restart.** A session whose program had already ended is run again only if its policy asks for that (`always`, or `on_failure` after a failure). Otherwise it is not restored and no longer appears in the session list; its checkpoints remain. With the shim backend, a session whose shim is still running is attached again and stays listed, whatever the state of its program. A session that runs again starts as `Running`: a `CrashLoop` stop holds only for the daemon run that made it, so such a session is supervised afresh. A program that ended during shutdown, or about a second or less before it began, is treated as stopped together with the daemon and is run again on the next start, because a service manager stops the daemon and its sessions at the same moment. Nothing is restarted while the daemon shuts down.

Save this example as `swarm.toml`. Launching it creates two real shell sessions in the same daemon.

```toml
[swarm]
name = "my-group"
stagger_ms = 250
layout = "tile"

[[agents]]
id = "worker"
harness = "shell"
role = "reviewer"
count = 2
restart_policy = "never"
```

The [manifest parser](../../crates/aibterm-core/src/swarm.rs) supports a subset of TOML. Use quoted strings and unique IDs. The example expands to `worker-1` and `worker-2`. At most 64 agents may be expanded. Optional agent fields include `parent`, `group`, `cwd`, `args`, `env` (an array of `KEY=value` strings), `cols` and `rows`. Keep secrets out of saved manifests.

A manifest is refused, and nothing is started, when it has a key the parser does not know, a key given twice in one table, an empty array element such as `[,]`, an unescaped quote inside a string, `count = 0`, two agents with the same id after expansion, or no agents. A manifest written for an earlier version may need a correction, most often `harness = "bash"`, which is now written as a path (`harness = "/bin/bash"`). A parse error names the line. When the parser cannot read a value (a string, an array, a number or an `env` entry), the error does not repeat it, because it could be a token. An unknown harness, layout or restart policy is named in the error.

**What a launch checks.** Before the first agent is started, the daemon checks every agent: terminal size, working directory, harness and program. If one of them cannot be started, nothing is started and the error names the agent. If an agent still fails to start after this check (for example because its program was removed in the meantime), the launch stops there. The agents that did start keep running, and the error names them with their session ids and lists the agents that were not started. Stop those sessions, or correct the manifest and launch only the missing agents; launching the whole manifest again starts the running agents a second time.

Launch and inspect the group with the following commands. To clean up, match each agent to its session and use `aibterm session kill ID` for those shells.

```bash
aibterm swarm launch swarm.toml
aibterm swarm list [--group my-group]
aibterm agent list [--group my-group]
```

## Scoped tokens

Start `aibtermd` with repeatable `--scoped-token SCOPE:TOKEN` flags (or comma-separated `AIBTERM_SCOPED_TOKENS`) where `SCOPE` is `admin`, `agent`, or `readonly` to limit which commands a caller's token may send. To keep tokens out of the process list, put them in a private file and use `--scoped-tokens-file` ([token files](../running.md#token-files)).

Scopes guard against mistakes. They are not a security boundary against a hostile caller. An `agent` token can start programs and type into any session, so it can do anything the daemon's user can do. Every program running as that user, including every session, can reach the Unix socket and can get hold of a token (the token file, the daemon's command line, its environment). Give mutually untrusted users separate OS accounts and separate daemons.

Session programs do not inherit `AIBTERM_TOKEN`, `AIBTERM_SCOPED_TOKENS`, `AIBTERM_TOKEN_FILE` or `AIBTERM_SCOPED_TOKENS_FILE` from the daemon, so an agent is not handed the admin token by accident. To let an agent call the daemon with a limited token, name it yourself in the harness or swarm `env`, for example `AIBTERM_TOKEN=<readonly token>`. When the daemon's own token came from `--auth-token`, `AIBTERM_TOKEN` or a token file, the daemon writes no `auth.token`, and an `aibterm` client inside a session is refused unless you do this ([details](../running.md#environment)).

See [permissions and tool arguments](../interfaces.md) before assigning scopes.

## MCP

```bash
aibterm-mcp   # stdio JSON-RPC 2.0 (28 typed tools)
```

`aibterm-mcp` exposes 28 JSON-Schema-typed tools (including `layout_get`, `daemon_health`, `checkpoint_gc`, `mailbox_ack`, `mailbox_nack`, `mailbox_dead_letters`, `mailbox_dead_letter_replay`, `mailbox_dead_letter_purge`, `agent_list`, and `swarm_launch`), lazy-connects to `aibtermd` on the first `tools/call` (so `initialize` and `tools/list` never block), and auto-reconnects after daemon restarts (idempotent reads replay; mutations are never replayed). Agents should prefer MCP/`session_screen` over scraping TTYs. Full driver rules: [AGENTS.md](../../AGENTS.md).
