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

Phase 1 **spawn**: `shell`, `cursor-agent`, `claude`, `opencode` (when binary on PATH).  
Phase 1 **detect-only**: `grok`, `agy`, `pi`, `devin`.

## Supervision & swarms

`AgentMeta` tracks `agent_id`, `parent`, `group`, `role`, `status`, `restart_policy`, `resume_id`, and `restart_count`. A background supervisor automatically restarts exited sessions according to `restart_policy` and trips `CrashLoop` after `AIBTERM_CRASH_LOOP_MAX` (default `5`) restarts within `AIBTERM_CRASH_LOOP_WINDOW_SECS` (default `60`).

Launch a staggered group from a `swarm.toml` manifest:

```bash
aibterm swarm launch swarm.toml
aibterm swarm list [--group my-group]
aibterm agent list [--group my-group]
```

## Scoped tokens

Start `aibtermd` with repeatable `--scoped-token SCOPE:TOKEN` flags (or comma-separated `AIBTERM_SCOPED_TOKENS`) where `SCOPE` is `admin`, `agent`, or `readonly` to restrict remote or agent callers.

## MCP

```bash
aibterm-mcp   # stdio JSON-RPC 2.0 (26 typed tools)
```

`aibterm-mcp` exposes 26 JSON-Schema-typed tools (including `layout_get`, `daemon_health`, `checkpoint_gc`, `mailbox_ack`, `mailbox_nack`, `mailbox_dead_letters`, `agent_list`, and `swarm_launch`), lazy-connects to `aibtermd` on the first `tools/call` (so `initialize` and `tools/list` never block), and auto-reconnects after daemon restarts (idempotent reads replay; mutations are never replayed). Agents should prefer MCP/`session_screen` over scraping TTYs. Full driver rules: [AGENTS.md](../../AGENTS.md).
