# HANDOFF — aibterm GUI input / cursor (2026-11-29)

**Audience:** reviewing / continuing agent  
**Repo:** `/Users/bill/src/terminals/aibterm`  
**Branch:** `main` (tracks `origin/main`)  
**Do not commit unless the user asks.**

---

## 1. One-line status

Daemon-first terminal (`aibtermd` + CLI/TUI/GUI/MCP) is at **v0.1.0 / Phase 1.5**. Latest work is GUI: **normal click-to-type terminal**, optional **command-line + output** mode, **VT-backed cursor styles**, and fixes for **Enter not submitting** and **cursor drawn too far ahead**. Verify Interactively with `aibterm gui` after reinstall.

---

## 2. Product intent (locked)

- **Daemon owns PTYs** — clients never own the shell process.
- **VT:** `ghostty-vt` (libghostty-vt prebuilt) — no Zig required on this machine.
- **IPC:** NDJSON over Unix socket (`~/.aibterm/aibtermd.sock`); optional TCP + token for SSH tunnels.
- **Surfaces:** `aibtermd`, `aibterm` CLI, `aibterm tui`, `aibterm gui` (egui+wgpu), `aibterm-mcp`.
- Plan file at `~/.cursor/plans/…` must **not** be edited (historical constraint from Phase 1).

Human docs: `README.md`, `AGENTS.md`, `docs/README.md`, `docs/architecture.md`, `docs/CHECKPOINT.md` (Phase 1 complete snapshot — partially stale on GUI details).

---

## 3. What the user just asked for (this session arc)

| Ask | Outcome |
|-----|---------|
| Typing into GUI | Works (hidden IME TextEdit → PTY in Terminal mode) |
| Visible cursor + styles | Implemented (`View → Cursor`) |
| Bottom “click here” bar felt fake | Removed as default; **Terminal (direct)** is default |
| Optional split: command line vs output | `View → Input → Command line + output` |
| Cursor too far ahead | Fixed by aligning caret to **galley width of line prefix**, not `col * glyph_width('M')` |
| Enter doesn’t run commands | Root cause: single-line `TextEdit` **drops focus on Enter** before flush; flush now keys off **focus at frame start** and sends `\r` |

---

## 4. Architecture (relevant slice)

```
aibterm-gui  --NDJSON-->  aibtermd  -->  PTY (shell)
                              |
                              +-->  aibterm-vt (ghostty-vt) screen + cursor
```

**Screen protocol** (`aibterm-core::CommandResult::Screen`):

- `text`, `cols`, `rows`
- `cursor_col`, `cursor_row` (0-based)
- `cursor_visible` (DEC 25; serde default `true`)

Daemon refreshes cursor in `crates/aibterm-daemon/src/session.rs` → `refresh_screen` via `VtEmulator::cursor()`.

**GUI prefs:** `~/.aibterm/gui-prefs.json` (`aibterm_core::gui_prefs_path()`).

```json
{
  "cursor_style": "blink_block",
  "blink_hz": 1.8,
  "interaction": "terminal"
}
```

`interaction`: `terminal` | `command_split`.

---

## 5. GUI input model (critical for reviewers)

### 5.1 Terminal (direct) — default

- Click pane → focus hidden 1px `TextEdit` (`id = aibterm_pty_ime`).
- Printable chars: TextEdit buffer drained each frame → `SessionWrite`.
- Controls (Enter, arrows, Ctrl-C, …): scanned from `ctx.input().events` → mapped in `control_key()` → PTY.
- **Enter must be `\r` (CR)**, not `\n`, for typical shells/PTY line discipline.

**Enter bug (fixed 2026-11-29):**

1. Frame start: snapshot `ctx.memory(|m| m.focused()) == Some(input_id)`.
2. Widgets run; egui single-line TextEdit **releases focus on Enter**.
3. End of frame: old code used `resp.has_focus()` → **false** → flush skipped → **Enter never sent**.
4. Fix: `flush_terminal_input(ctx, term_focus_at_start)` uses the **start-of-frame** flag; on `\r`, set `term_wants_focus` so the next frame reclaims the IME widget.

Same pattern for **CommandSplit** via `command_id` + `handle_command_keys`.

### 5.2 Command line + output

- Bottom ❯ `TextEdit` **keeps** text until Enter.
- Enter → `write_pty(line + "\r")` and clear buffer.
- Ctrl-C → `\u{03}` to PTY and clear buffer.
- Output remains the VT screen pane above (not a separate scrollback store).

### 5.3 Resize

Focused pane size → `CellMetrics::grid_size` → `SessionResize` (debounced via `last_resize`).

---

## 6. Cursor rendering

**File:** `crates/aibterm-gui/src/cursor.rs`

Styles: Block, Blink block, Bar, Blink bar, Underline, Hollow block, Spinner.

**Misalignment bug (fixed):** caret at `origin.x + cursor_col * cell_w` sat **ahead** of painted text because:

- Full-line `painter.text` uses per-glyph advances.
- `glyph_width('M')` is often wider than the advances of the prompt/typed ASCII.
- Screen text may be shorter than `cursor_col` (trim / no padding spaces).

**Fix:** build a prefix of `cursor_col` characters (pad with spaces if short), measure with `layout_no_wrap`, place caret at that width.

**Remaining cursor debt (not done):**

- VT **cell columns** ≠ Unicode scalar indices for wide/emoji/powerline edge cases; true fix is cell-grid paint from VT attributes, not string layout.
- `Formatter` with `trim=false` still often returns **one content line**, not a full `rows` grid — GUI pads empty rows.
- No true color / glyph cell attrs yet (plain text dump only).

---

## 7. Key files (review these first)

| Path | Why |
|------|-----|
| `crates/aibterm-gui/src/main.rs` | GUI chrome, focus snapshot, IME flush, command split, resize |
| `crates/aibterm-gui/src/cursor.rs` | Prefs, styles, `paint_terminal_grid`, interaction mode |
| `crates/aibterm-gui/Cargo.toml` | `serde` / `serde_json` for prefs |
| `crates/aibterm-core/src/command.rs` | `Screen { cursor_* }` |
| `crates/aibterm-core/src/paths.rs` | `gui_prefs_path()` |
| `crates/aibterm-vt/src/lib.rs` | `cursor()`, `screen_text_full()` |
| `crates/aibterm-daemon/src/session.rs` | `SharedScreen` + `refresh_screen` |
| `crates/aibterm-daemon/src/state.rs` | `SessionReadScreen` result fields |

---

## 8. Uncommitted working tree (as of handoff)

```
 M Cargo.lock
 M crates/aibterm-cli/src/main.rs
 M crates/aibterm-core/src/command.rs
 M crates/aibterm-core/src/paths.rs
 M crates/aibterm-daemon/src/session.rs
 M crates/aibterm-daemon/src/state.rs
 M crates/aibterm-gui/Cargo.toml
 M crates/aibterm-gui/src/main.rs
 M crates/aibterm-vt/src/lib.rs
?? crates/aibterm-gui/src/cursor.rs
?? HANDOFF.md
```

Last pushed tip was roughly `12bc6ac` (Phase 1.5 GUI/installer/CI). **All cursor/input work above is local / uncommitted.**

---

## 9. How to run / verify

```bash
cd /Users/bill/src/terminals/aibterm

# Build + install GUI/daemon into ~/.local
cargo build --release -p aibterm-gui -p aibterm-daemon -p aibterm-cli
./scripts/install.sh --local --force --skip-build

# Daemon
pkill -f aibtermd || true
aibterm daemon start
aibterm status

# GUI
aibterm gui
```

**Manual GUI checklist**

1. **Terminal mode (default):** click pane, type `echo hello`, press **Enter** → should see command run and output.
2. Caret should sit on/just after the last typed glyph (not several cells ahead).
3. `View → Cursor` cycles styles; blink styles animate (~80ms repaint).
4. `View → Input → Command line + output`: type in ❯ bar (text stays visible), Enter runs; pane shows output.
5. Resize window → pane title / `session list` cols×rows should update after resize IPC.

**Automated**

```bash
./scripts/verify.sh --quick
cargo test -p aibterm-vt --lib
cargo test -p aibterm-daemon --test daemon_roundtrip
```

IPC cursor smoke (optional): create session, `SessionReadScreen`, assert `cursor_col` / `cursor_row` / `cursor_visible` present (see prior probe under `/tmp/aibprobe` if still around).

---

## 10. Known issues / dead ends (do not regress)

| Item | Notes |
|------|-------|
| **Enter + TextEdit focus** | Always treat focus **at frame start** for submit keys. End-of-frame `has_focus()` lies after Enter. |
| **Hidden IME TextEdit** | Required on macOS so `Event::Text` / IME is delivered; zero-chrome overlay, not a second UX surface. |
| **`\n` vs `\r`** | PTY write path is raw bytes; shells expect `\r` for “Enter”. |
| **System Zig / libghostty** | Not used; stick to crates.io `ghostty-vt` prebuilts. |
| **Blocking PTY on control thread** | Already fixed: reader thread → worker channel. |
| **CLI subcommands** | Prefer `aibterm session create|write|screen|kill` (not bare `new`). |
| **Screen text ≠ cell grid** | Plain formatter string; no per-cell RGB yet. |
| **Powerline / Nerd Font** | Glyphs may still desync cell columns vs char indices; needs VT cell paint. |

---

## 11. Suggested review focus for the next agent

1. **Confirm Enter** in both interaction modes on macOS (primary user environment).
2. **Cursor alignment** with a fancy starship/powerline prompt and with plain `PS1='$ '`.
3. Decide whether to invest in **cell-grid rendering** (correct cursor + colors) vs keep string blit.
4. Consider replacing hidden TextEdit with a dedicated egui input path if upstream improves raw key delivery.
5. Sync `docs/CHECKPOINT.md` / user manual chapter on GUI (`docs/usermanual/06-tui-gui-and-remote.md`) — they still mention older “bottom bar always” UX.
6. Commit only if user requests; include **new** `crates/aibterm-gui/src/cursor.rs`.

---

## 12. Exact next commands (resume)

```bash
cd /Users/bill/src/terminals/aibterm
aibterm daemon start
aibterm gui
# If Enter or cursor still wrong: read flush_terminal_input + paint_terminal_grid first.
./scripts/verify.sh --quick
```

---

## 13. Authorizations

- Implement / fix GUI + daemon/VT plumbing in-tree: **yes**
- Edit Phase 1 plan file: **no**
- Commit / push: **only if user explicitly asks**
- Destructive git: **no**

---

*Generated for handoff after Enter-focus + cursor-prefix-width fixes. Prefer this file over `docs/CHECKPOINT.md` for GUI input/cursor context.*
