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

## Layout limits

Split ratios must be greater than zero and less than one. Layouts can nest up to 32 levels below the root. The daemon rejects deeper layouts on apply or load and leaves the current layout in place. If a journal contains a decodable layout over this limit, the daemon rebuilds the layout from the sessions it successfully restores.
