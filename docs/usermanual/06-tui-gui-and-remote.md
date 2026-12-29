# 6. TUI, GUI & remote SSH

[← User manual](README.md)

## TUI (`aibterm-tui`)

| Key | Action |
|-----|--------|
| `Ctrl-b` then `: / p` | Command palette (type to filter, Enter runs) |
| `Ctrl-b` then `?` | Help overlay |
| `Ctrl-b` then `q` | Quit client (daemon keeps running) |
| `Ctrl-b` then `n` | New shell session |
| `Ctrl-b` then `Tab` | Focus next / previous pane |
| `Ctrl-b` then `%` / `"` | Split vertical (tile) / split horizontal |
| `Ctrl-b` then `s` / `g` | Auto-stack / auto-grid sessions |
| `Ctrl-b` then `w` | Save layout as `"default"` |
| `Ctrl-b` then `c` | Checkpoint focused session |
| `Ctrl-b` then `R` / `X` | Restart / stop daemon (confirms; sessions end) |
| Right-click | Context menu (when mouse enabled) |

TUI automatically sends `SessionResize` on terminal resize, handles `Busy` backpressure, periodically refreshes the session list, and reconnects automatically after daemon restarts.

## GUI (`aibterm-gui`)

| Shortcut / interaction | Action |
|------------------------|--------|
| Click + type | Direct PTY keyboard input (VT100+/xterm/Kitty + mouse) |
| `⌘N` / `⌘T` | New shell tab |
| `⌘W` | Close / kill focused session |
| `⌘D` / `⌘⇧D` | Split right / split down |
| `⌘1–⌘9` / `⌘[` `⌘]` | Switch tab / previous–next tab |
| `⌘K` / `⌘⇧P` | Command Palette (incl. daemon restart/stop) |
| `⌘C` / `⌘V` | Copy selection (or screen) / paste |
| `⌘+` / `⌘-` / `⌘0` | Zoom font in / out / reset |
| `⌘⇧K` | Clear terminal screen |
| Scroll / `⇧PgUp` | Scrollback history (`Shift+drag` selects when mouse tracked) |
| Drop files | Paste shell-quoted paths into focused session |
| Drag splitters / chips | Resize panes / reorder layout |
| Right-click | Context menu (Copy, Paste, Split, Checkpoint, Restart harness, Kill) |
| Right-click a link or file path | Open, Open With…, Copy Link |
| `⌘/` | Help window (`F1` reaches terminal apps like vim) |
| `View → Input` | Switch between Terminal (direct) and Command line + output |
| `Daemon` menu | Restart / stop daemon |

Right-click a web address, email address, file path, or labeled terminal link (OSC 8). Check the destination at the top of the menu. Hover over a shortened destination to see it in full. **Open** uses the GUI computer’s default handler. **Open With…** lets you choose a Mac application or browse for an executable on Linux or Windows. **Copy Link** copies the original address or path. For an OSC 8 label, it copies the underlying destination.

Relative paths use the pane’s reported working directory, falling back to its starting directory. With remote sessions, files still open locally. Quoting a path such as `"./project notes/plan.pdf"` keeps spaces together. Right-clicking a link works even when the terminal program captures the mouse. Hold Shift to get the pane menu elsewhere.

GUI uses `Arc<PaneScreen>` snapshots with adaptive polling (`since_generation` / `ScreensRead`), surfaces daemon errors, and reconnects with jittered exponential backoff.

## SSH remote

![SSH workflow](../assets/examples/workflow-ssh-remote.svg)

1. Remote: `aibtermd --listen 127.0.0.1:7422`
2. Local: `aibterm remote ssh user@host` (or `--run-status`, or `ssh -L 7422:127.0.0.1:7422 user@host`)
3. In a second local terminal, supply the remote token through `AIBTERM_TOKEN` and run `AIBTERM_TCP=127.0.0.1:7422 aibterm status`.
