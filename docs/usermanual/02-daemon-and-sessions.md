# 2. Daemon & sessions

[← User manual](README.md)

`aibtermd` owns every PTY. Clients never hold the terminal process directly.

## Start / stop / restart

```bash
aibterm daemon start [--listen ADDR]
aibterm daemon status                         # exit 1 when not running
aibterm daemon stop [-y]                      # graceful; prompts if sessions active (-y skips)
aibterm daemon restart [--listen ADDR] [-y]   # stop + start; keeps previous --listen unless overridden
```

You can also run `aibtermd` directly in the foreground (`Ctrl-C` / `SIGTERM` removes the socket cleanly; a single-instance `flock` prevents a second daemon from hijacking a live socket). Sessions currently end when the daemon stops.

Data directory: `~/.aibterm` (`0o700`, override with `AIBTERM_HOME`). Connections above `AIBTERM_MAX_CONNECTIONS` receive `Busy { retry_ms }` so clients back off and retry instead of hanging.

## Session lifecycle

```bash
aibterm session create [--cwd DIR] [--cols N] [--rows N] [--shell BIN]
aibterm session list
aibterm session write <id> "echo hi\n"
aibterm session screen <id>
aibterm session kill <id>
```

Screen output comes from `ghostty-vt` (plain viewport text by default; styled screens and `since_generation` / `ScreensRead` batching are used by TUI and GUI).

## Status

```bash
aibterm status
```

Returns version, pid, socket path, optional TCP listen, session count, uptime.
