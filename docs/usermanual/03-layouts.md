# 3. Layouts

[← User manual](README.md)

Layouts are trees of panes stored under `~/.aibterm/layouts/`.

Saving a layout records pane placement. Use [checkpoints](04-checkpoints-and-mailbox.md) to save a screen and launch metadata. To try the modes below, open two or more sessions first.

## Auto modes

| Mode | Behavior |
|------|----------|
| `tile` | Side-by-side (and recursive) tiling |
| `stack` | Focused stack of panes |
| `grid` | Rough grid of sessions |

```bash
aibterm layout auto tile
aibterm layout auto stack
aibterm layout auto grid
aibterm layout get
aibterm layout save default
aibterm layout load default
```

## TUI shortcuts

- `Ctrl-b` then `%` — tile
- `Ctrl-b` then `"` — horizontal split intent / grid
- `Ctrl-b` then `s` / `g` — stack / grid
- `Ctrl-b` then `w` — save as `default`

## GUI

Drag session chips to reorder (`UiAction::DragSession`). Layout menu applies auto modes and save.
