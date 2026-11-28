# 2. Daemon & sessions

[← User manual](README.md)

`aibtermd` owns every PTY. Clients never hold the terminal process directly.

## Start / stop

```bash
aibtermd
# Ctrl-C stops the daemon (sessions die with it in Phase 1)
```

Data directory: `~/.aibterm` (override with `AIBTERM_HOME`).

## Session lifecycle

```bash
aibterm session create [--cwd DIR] [--cols N] [--rows N] [--shell BIN]
aibterm session list
aibterm session write <id> "echo hi\n"
aibterm session screen <id>
aibterm session kill <id>
```

Screen text comes from `ghostty-vt` (plain mode by default).

## Status

```bash
aibterm status
```

Returns version, pid, socket path, optional TCP listen, session count, uptime.
