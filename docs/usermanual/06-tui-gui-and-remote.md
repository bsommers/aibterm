# 6. TUI, GUI & remote SSH

[← User manual](README.md)

## TUI (`aibterm-tui`)

| Key | Action |
|-----|--------|
| `?` / F1 | Help overlay |
| Tab / Shift-Tab | Focus panes |
| `Ctrl-b` chords | Layout / checkpoint (see help) |
| Right-click | Context menu (mouse enabled) |
| q / Ctrl-c | Quit client (daemon keeps running) |

## GUI (`aibterm-gui`)

- Session / Layout / Help menus
- Right-click chips: checkpoint, kill, restart harness, copy screen, split intents
- Drag chips to reorder panes
- Drop files onto the focused session (paths pasted via `UiAction::DropPaths`)

## SSH remote

![SSH workflow](../assets/examples/workflow-ssh-remote.svg)

1. Remote: `aibtermd --listen 127.0.0.1:7422`
2. Local: `aibterm remote ssh user@host` or `ssh -L 7422:127.0.0.1:7422 user@host`
3. Local: `AIBTERM_TCP=127.0.0.1:7422 AIBTERM_TOKEN=<token> aibterm status`
