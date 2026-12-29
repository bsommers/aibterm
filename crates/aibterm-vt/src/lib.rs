//! libghostty-vt wrapper: screen text, styled render state, scrollback,
//! native key/mouse/paste/focus encoding, and binary snapshots.
//!
//! `ghostty_vt::Terminal` is `!Send`/`!Sync`. Keep a [`VtEmulator`] on the
//! thread that feeds PTY bytes; export text/styled/snapshot state through owned buffers.

use aibterm_core::{
    KeyAction, KeyMods, MouseAction, MouseButton, ScrollAction, StyledRow, StyledScreen,
    StyledSpan, TermKey, TerminalKeyEvent, TerminalMouseEvent, STYLE_BOLD, STYLE_FAINT,
    STYLE_INVERSE, STYLE_INVISIBLE, STYLE_ITALIC, STYLE_OVERLINE, STYLE_STRIKETHROUGH,
    STYLE_UNDERLINE, VERSION,
};
use ghostty_vt::fmt::{Formatter, FormatterOptions};
use ghostty_vt::focus;
use ghostty_vt::key::{self, KittyKeyFlags, Mods, OptionAsAlt};
use ghostty_vt::mouse;
use ghostty_vt::paste;
use ghostty_vt::render::{CellIterator, CursorVisualStyle, RowIterator};
use ghostty_vt::screen::{CellWide, Screen};
use ghostty_vt::snapshot;
use ghostty_vt::style::{Palette, PaletteIndex, RgbColor, Style, Underline};
use ghostty_vt::terminal::{
    ClipboardWritePolicy, ColorScheme, DeviceAttributes, Mode, Point, PointCoordinate,
    ScrollViewport,
};
use ghostty_vt::{Error as GhosttyError, Event, RenderState, Terminal, TerminalOptions};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum VtError {
    #[error("vt: {0}")]
    Message(String),
}

pub type VtResult<T> = Result<T, VtError>;

fn map_err(e: impl std::fmt::Display) -> VtError {
    VtError::Message(e.to_string())
}

pub struct VtEmulator {
    terminal: Terminal,
    render_state: RenderState,
    row_iter: RowIterator,
    cell_iter: CellIterator,
    key_encoder: key::Encoder,
    key_event: key::Event,
    mouse_encoder: mouse::Encoder,
    mouse_event: mouse::Event,
    pub cols: u16,
    pub rows: u16,
    /// Bytes the VT wants written back to the PTY (DSR, DA, XTVERSION, DECRQM, OSC 10/11, etc.).
    pub pending_pty_write: Vec<u8>,
    pub title: Option<String>,
    last_pwd: Option<String>,
    bell_seq: u64,
    clipboard_seq: u64,
    clipboard_text: Option<String>,
}

fn configure_terminal_defaults(terminal: &mut Terminal, cols: u16, rows: u16) -> VtResult<()> {
    let fg = RgbColor {
        r: 214,
        g: 222,
        b: 235,
    };
    let bg = RgbColor { r: 9, g: 12, b: 18 };
    let mut base = Palette::default();
    let ansi_16 = [
        (
            PaletteIndex::BLACK,
            RgbColor {
                r: 21,
                g: 25,
                b: 34,
            },
        ),
        (
            PaletteIndex::RED,
            RgbColor {
                r: 247,
                g: 118,
                b: 142,
            },
        ),
        (
            PaletteIndex::GREEN,
            RgbColor {
                r: 158,
                g: 206,
                b: 106,
            },
        ),
        (
            PaletteIndex::YELLOW,
            RgbColor {
                r: 224,
                g: 175,
                b: 104,
            },
        ),
        (
            PaletteIndex::BLUE,
            RgbColor {
                r: 122,
                g: 162,
                b: 247,
            },
        ),
        (
            PaletteIndex::MAGENTA,
            RgbColor {
                r: 187,
                g: 154,
                b: 247,
            },
        ),
        (
            PaletteIndex::CYAN,
            RgbColor {
                r: 125,
                g: 207,
                b: 255,
            },
        ),
        (
            PaletteIndex::WHITE,
            RgbColor {
                r: 192,
                g: 202,
                b: 245,
            },
        ),
        (
            PaletteIndex::BRIGHT_BLACK,
            RgbColor {
                r: 86,
                g: 95,
                b: 137,
            },
        ),
        (
            PaletteIndex::BRIGHT_RED,
            RgbColor {
                r: 255,
                g: 137,
                b: 157,
            },
        ),
        (
            PaletteIndex::BRIGHT_GREEN,
            RgbColor {
                r: 175,
                g: 222,
                b: 124,
            },
        ),
        (
            PaletteIndex::BRIGHT_YELLOW,
            RgbColor {
                r: 242,
                g: 197,
                b: 126,
            },
        ),
        (
            PaletteIndex::BRIGHT_BLUE,
            RgbColor {
                r: 144,
                g: 182,
                b: 255,
            },
        ),
        (
            PaletteIndex::BRIGHT_MAGENTA,
            RgbColor {
                r: 206,
                g: 177,
                b: 255,
            },
        ),
        (
            PaletteIndex::BRIGHT_CYAN,
            RgbColor {
                r: 153,
                g: 220,
                b: 255,
            },
        ),
        (
            PaletteIndex::BRIGHT_WHITE,
            RgbColor {
                r: 235,
                g: 240,
                b: 250,
            },
        ),
    ];
    for (idx, color) in ansi_16 {
        base.set(idx, color);
    }
    let palette = Palette::generate(Some(&base), None, bg, fg, true);
    terminal.set_default_fg_color(Some(fg)).map_err(map_err)?;
    terminal.set_default_bg_color(Some(bg)).map_err(map_err)?;
    terminal
        .set_default_color_palette(Some(palette))
        .map_err(map_err)?;
    terminal.set_device_attributes(Some(DeviceAttributes::default()));
    terminal.set_xtversion(Some(format!("aibterm {VERSION}")));
    terminal.set_color_scheme(Some(ColorScheme::Dark));
    terminal.set_size_reports(true);
    terminal.set_clipboard_write_policy(ClipboardWritePolicy::Allow);
    // Seed initial cell pixel size for CSI 14/16/18 t queries prior to GUI resize.
    let _ = terminal.resize(cols, rows, 8, 16);
    Ok(())
}

impl VtEmulator {
    pub fn new(cols: u16, rows: u16, max_scrollback: usize) -> VtResult<Self> {
        let mut terminal = Terminal::new(TerminalOptions {
            cols,
            rows,
            max_scrollback,
        })
        .map_err(map_err)?;
        configure_terminal_defaults(&mut terminal, cols, rows)?;
        Self::from_terminal(terminal, cols, rows)
    }

    fn from_terminal(terminal: Terminal, cols: u16, rows: u16) -> VtResult<Self> {
        Ok(Self {
            terminal,
            render_state: RenderState::new().map_err(map_err)?,
            row_iter: RowIterator::new().map_err(map_err)?,
            cell_iter: CellIterator::new().map_err(map_err)?,
            key_encoder: key::Encoder::new().map_err(map_err)?,
            key_event: key::Event::new().map_err(map_err)?,
            mouse_encoder: mouse::Encoder::new().map_err(map_err)?,
            mouse_event: mouse::Event::new().map_err(map_err)?,
            cols,
            rows,
            pending_pty_write: Vec::new(),
            title: None,
            last_pwd: None,
            bell_seq: 0,
            clipboard_seq: 0,
            clipboard_text: None,
        })
    }

    pub fn feed(&mut self, data: &[u8]) {
        self.terminal.vt_write(data);
        self.drain_events();
    }

    fn drain_events(&mut self) {
        let events: Vec<Event> = self.terminal.events().collect();
        for ev in events {
            match ev {
                Event::PtyWrite(bytes) => {
                    self.pending_pty_write.extend_from_slice(&bytes);
                }
                Event::TitleChanged(t) => {
                    self.title = (!t.is_empty()).then_some(t);
                }
                Event::PwdChanged(raw) => {
                    if let Some(decoded) = decode_osc7_pwd(&raw) {
                        self.last_pwd = Some(decoded);
                    }
                }
                Event::Bell => {
                    self.bell_seq = self.bell_seq.wrapping_add(1);
                }
                Event::ClipboardWrite(cb) => {
                    if let Some(item) = cb
                        .contents
                        .iter()
                        .find(|c| c.mime.starts_with("text/plain"))
                        .or_else(|| cb.contents.first())
                    {
                        let text = String::from_utf8_lossy(&item.data).into_owned();
                        self.clipboard_text = Some(text);
                        self.clipboard_seq = self.clipboard_seq.wrapping_add(1);
                    }
                }
                _ => {}
            }
        }
    }

    pub fn take_pty_write(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pending_pty_write)
    }

    pub fn resize(&mut self, cols: u16, rows: u16) -> VtResult<()> {
        self.resize_px(cols, rows, 0, 0)
    }

    pub fn resize_px(
        &mut self,
        cols: u16,
        rows: u16,
        cell_width_px: u32,
        cell_height_px: u32,
    ) -> VtResult<()> {
        self.terminal
            .resize(cols, rows, cell_width_px, cell_height_px)
            .map_err(map_err)?;
        self.cols = cols;
        self.rows = rows;
        self.drain_events();
        Ok(())
    }

    pub fn scroll_viewport(&mut self, action: ScrollAction) {
        let target = match action {
            ScrollAction::Delta { lines } => ScrollViewport::Delta(lines as isize),
            ScrollAction::Top => ScrollViewport::Top,
            ScrollAction::Bottom => ScrollViewport::Bottom,
            ScrollAction::Row { row } => ScrollViewport::Row(row as usize),
        };
        self.terminal.scroll_viewport(target);
    }

    pub fn is_viewport_active(&self) -> bool {
        self.terminal.is_viewport_active().unwrap_or(true)
    }

    pub fn pwd(&self) -> Option<String> {
        self.last_pwd
            .clone()
            .or_else(|| self.terminal.pwd().ok().and_then(decode_osc7_pwd))
    }

    pub fn current_title(&self) -> Option<String> {
        self.terminal
            .title()
            .ok()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| self.title.clone())
    }

    /// Encode a structured key event using the live terminal modes (`DECCKM`, `DECBKM`,
    /// `DECNKM`, `DEC 1036`, xterm `modifyOtherKeys=2`, Kitty keyboard protocol).
    pub fn encode_key(&mut self, ev: &TerminalKeyEvent) -> VtResult<Vec<u8>> {
        self.key_encoder.set_options_from_terminal(&self.terminal);
        self.key_encoder
            .set_macos_option_as_alt(if ev.option_as_alt {
                OptionAsAlt::True
            } else {
                OptionAsAlt::False
            });

        self.key_event.set_action(match ev.action {
            KeyAction::Press => key::Action::Press,
            KeyAction::Repeat => key::Action::Repeat,
            KeyAction::Release => key::Action::Release,
        });
        self.key_event.set_key(map_term_key(ev.key));
        self.key_event.set_mods(map_key_mods(ev.mods));
        self.key_event.set_consumed_mods(Mods::empty());
        self.key_event.set_composing(false);

        let clean_utf8 = ev.utf8.as_deref().filter(|s| {
            !s.is_empty()
                && !s
                    .chars()
                    .any(|c| c.is_control() || ('\u{F700}'..='\u{F8FF}').contains(&c))
        });
        self.key_event.set_utf8(clean_utf8);
        self.key_event
            .set_unshifted_codepoint(ev.unshifted_codepoint.unwrap_or('\0'));

        let mut out = Vec::with_capacity(16);
        self.key_encoder
            .encode_to_vec(&self.key_event, &mut out)
            .map_err(map_err)?;
        if out.is_empty() && ev.key == TermKey::Escape && ev.action != KeyAction::Release {
            out.push(0x1b);
        }
        Ok(out)
    }

    /// Encode a mouse event when mouse tracking mode is active on the terminal.
    pub fn encode_mouse(&mut self, ev: &TerminalMouseEvent) -> VtResult<Vec<u8>> {
        if !self.terminal.is_mouse_tracking().unwrap_or(false) {
            return Ok(Vec::new());
        }
        self.mouse_encoder.set_options_from_terminal(&self.terminal);
        self.mouse_encoder
            .set_size(mouse::EncoderSize {
                screen_width: ev.screen_width_px.max(1),
                screen_height: ev.screen_height_px.max(1),
                cell_width: ev.cell_width_px.max(1),
                cell_height: ev.cell_height_px.max(1),
                padding_top: 0,
                padding_bottom: 0,
                padding_right: 0,
                padding_left: 0,
            })
            .set_any_button_pressed(ev.any_button_pressed)
            .set_track_last_cell(true);

        self.mouse_event
            .set_action(match ev.action {
                MouseAction::Press => mouse::Action::Press,
                MouseAction::Release => mouse::Action::Release,
                MouseAction::Motion => mouse::Action::Motion,
            })
            .set_button(ev.button.map(|b| match b {
                MouseButton::Left => mouse::Button::Left,
                MouseButton::Right => mouse::Button::Right,
                MouseButton::Middle => mouse::Button::Middle,
                MouseButton::WheelUp => mouse::Button::Four,
                MouseButton::WheelDown => mouse::Button::Five,
                MouseButton::Button4 => mouse::Button::Six,
                MouseButton::Button5 => mouse::Button::Seven,
            }))
            .set_mods(map_key_mods(ev.mods))
            .set_position(mouse::Position {
                x: ev.x_px.max(0.0),
                y: ev.y_px.max(0.0),
            });

        let mut out = Vec::with_capacity(32);
        self.mouse_encoder
            .encode_to_vec(&self.mouse_event, &mut out)
            .map_err(map_err)?;
        Ok(out)
    }

    /// Encode clipboard paste bytes safely, honoring `DEC 2004` bracketed paste.
    pub fn encode_paste(&self, text: &str) -> Vec<u8> {
        let bracketed = self.terminal.mode(Mode::BRACKETED_PASTE).unwrap_or(false);
        let mut raw = text.as_bytes().to_vec();
        let mut buf = vec![0u8; raw.len() + 32];
        match paste::encode(&mut raw, bracketed, &mut buf) {
            Ok(n) => {
                buf.truncate(n);
                buf
            }
            Err(GhosttyError::OutOfSpace { required }) => {
                buf.resize(required, 0);
                let mut raw_retry = text.as_bytes().to_vec();
                match paste::encode(&mut raw_retry, bracketed, &mut buf) {
                    Ok(n) => {
                        buf.truncate(n);
                        buf
                    }
                    Err(_) => Vec::new(),
                }
            }
            Err(_) => Vec::new(),
        }
    }

    /// Encode focus gained/lost sequence when `DEC 1004` focus reporting is enabled.
    pub fn encode_focus(&self, focused: bool) -> Vec<u8> {
        if !self.terminal.mode(Mode::FOCUS_EVENT).unwrap_or(false) {
            return Vec::new();
        }
        let ev = if focused {
            focus::Event::Gained
        } else {
            focus::Event::Lost
        };
        let mut buf = [0u8; 16];
        match ev.encode(&mut buf) {
            Ok(n) => buf[..n].to_vec(),
            Err(_) => Vec::new(),
        }
    }

    pub fn screen_text(&self) -> VtResult<String> {
        self.screen_text_opts(true)
    }

    /// Full grid text (no trim) — better for cursor overlays.
    pub fn screen_text_full(&self) -> VtResult<String> {
        self.screen_text_opts(false)
    }

    fn screen_text_opts(&self, trim: bool) -> VtResult<String> {
        let mut formatter = Formatter::new(&self.terminal, FormatterOptions::new().with_trim(trim))
            .map_err(map_err)?;
        let bytes = formatter.format_alloc().map_err(map_err)?;
        Ok(String::from_utf8_lossy(bytes.as_ref()).into_owned())
    }

    /// Cursor column, row (0-based), and visibility (DEC mode 25).
    pub fn cursor(&self) -> VtResult<(u16, u16, bool)> {
        Ok((
            self.terminal.cursor_x().map_err(map_err)?,
            self.terminal.cursor_y().map_err(map_err)?,
            self.terminal.is_cursor_visible().map_err(map_err)?,
        ))
    }

    /// Extract a rich styled cell/span grid, cursor metadata, and scrollback state.
    pub fn styled_screen(&mut self) -> VtResult<StyledScreen> {
        let viewport_active = self.terminal.is_viewport_active().unwrap_or(true);
        let scrollbar = self.terminal.scrollbar().ok();
        let alt_screen = matches!(self.terminal.active_screen(), Ok(Screen::Alternate));
        let app_cursor = self.terminal.mode(Mode::DECCKM).unwrap_or(false);
        let bracketed_paste = self.terminal.mode(Mode::BRACKETED_PASTE).unwrap_or(false);
        let mouse_tracking = self.terminal.is_mouse_tracking().unwrap_or(false);
        let focus_reporting = self.terminal.mode(Mode::FOCUS_EVENT).unwrap_or(false);
        let kitty_report_events = self
            .terminal
            .kitty_keyboard_flags()
            .map(|f| f.contains(KittyKeyFlags::REPORT_EVENTS))
            .unwrap_or(false);

        let snapshot = self.render_state.update(&self.terminal).map_err(map_err)?;
        let colors = snapshot.colors().ok();
        let cursor = snapshot.cursor().ok();
        // Bound the added response size even for output with a different URI per cell.
        let mut links: Vec<aibterm_core::ScreenLink> = Vec::new();
        let mut link_budget = 64 * 1024;
        let mut uri_buf = [0u8; 8192];
        let mut rows_out = Vec::with_capacity(self.rows as usize);

        {
            let mut rows_it = self.row_iter.update(&snapshot).map_err(map_err)?;
            while let Some(row) = rows_it.next() {
                let raw = row.raw_row().ok();
                let wrapped = raw.is_some_and(|r| r.is_wrapped().unwrap_or(false));
                let has_links = raw.is_some_and(|r| r.has_hyperlink().unwrap_or(false));
                let mut spans = Vec::new();
                let mut pending: Option<StyledSpan> = None;
                let mut col: u16 = 0;

                let mut cells_it = self.cell_iter.update(row).map_err(map_err)?;
                while let Some(cell) = cells_it.next() {
                    let wide = cell
                        .raw_cell()
                        .ok()
                        .and_then(|c| c.wide().ok())
                        .unwrap_or(CellWide::Narrow);
                    if matches!(wide, CellWide::SpacerTail | CellWide::SpacerHead) {
                        col = col.saturating_add(1);
                        continue;
                    }
                    let cell_width = if wide == CellWide::Wide { 2 } else { 1 };

                    if has_links
                        && link_budget > 0
                        && cell
                            .raw_cell()
                            .is_ok_and(|c| c.has_hyperlink().unwrap_or(false))
                    {
                        let y = rows_out.len() as u16;
                        let point = Point::Viewport(PointCoordinate {
                            x: col,
                            y: y.into(),
                        });
                        if let Some(uri) = self
                            .terminal
                            .grid_ref(point)
                            .ok()
                            .and_then(|r| r.hyperlink_uri(&mut uri_buf).ok())
                            .and_then(|n| std::str::from_utf8(&uri_buf[..n]).ok())
                            .filter(|s| !s.is_empty())
                        {
                            let end = col.saturating_add(cell_width);
                            if let Some(last) = links
                                .last_mut()
                                .filter(|l| l.row == y && l.end == col && l.uri == uri)
                            {
                                last.end = end;
                            } else if uri.len() + 64 <= link_budget {
                                link_budget -= uri.len() + 64;
                                links.push(aibterm_core::ScreenLink {
                                    row: y,
                                    start: col,
                                    end,
                                    uri: uri.into(),
                                });
                            }
                        }
                    }
                    let mut text = String::new();
                    let _ = cell.graphemes_utf8(&mut text);

                    let fg = cell.fg_color().ok().flatten().map(|c| [c.r, c.g, c.b]);
                    let bg = cell.bg_color().ok().flatten().map(|c| [c.r, c.g, c.b]);
                    let style = if cell.has_styling().unwrap_or(false) {
                        cell.style().unwrap_or_default()
                    } else {
                        Style::default()
                    };
                    let flags = pack_style_flags(&style);

                    let visual_blank = (text.is_empty() || text == " ")
                        && bg.is_none()
                        && (flags
                            & (STYLE_INVERSE
                                | STYLE_UNDERLINE
                                | STYLE_STRIKETHROUGH
                                | STYLE_OVERLINE))
                            == 0;
                    if visual_blank {
                        if let Some(p) = pending.take() {
                            spans.push(p);
                        }
                        col = col.saturating_add(1);
                        continue;
                    }

                    if text.is_empty() {
                        text.push(' ');
                    }

                    let is_narrow_ascii = cell_width == 1 && text.len() == 1 && text.is_ascii();
                    let coalesced = if is_narrow_ascii {
                        if let Some(p) = pending.as_mut() {
                            if p.col + p.width == col
                                && p.fg == fg
                                && p.bg == bg
                                && p.flags == flags
                                && p.text.is_ascii()
                                && p.width as usize == p.text.len()
                            {
                                p.text.push_str(&text);
                                p.width += 1;
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    };

                    if !coalesced {
                        if let Some(p) = pending.take() {
                            spans.push(p);
                        }
                        pending = Some(StyledSpan {
                            col,
                            width: cell_width,
                            text,
                            fg,
                            bg,
                            flags,
                        });
                    }

                    col = col.saturating_add(1);
                }

                if let Some(p) = pending.take() {
                    spans.push(p);
                }
                rows_out.push(StyledRow { spans, wrapped });
            }
        }

        snapshot.clean().map_err(map_err)?;

        let vt_cursor_shape = cursor.as_ref().map(|c| match c.visual_style {
            CursorVisualStyle::Block => "block".to_string(),
            CursorVisualStyle::Bar => "bar".to_string(),
            CursorVisualStyle::Underline => "underline".to_string(),
            CursorVisualStyle::BlockHollow => "hollow".to_string(),
            _ => "block".to_string(),
        });
        let cursor_viewport = cursor
            .as_ref()
            .and_then(|c| c.viewport.map(|vp| (vp.x, vp.y)));

        Ok(StyledScreen {
            links,
            rows: rows_out,
            default_fg: colors
                .as_ref()
                .map(|c| [c.foreground.r, c.foreground.g, c.foreground.b]),
            default_bg: colors
                .as_ref()
                .map(|c| [c.background.r, c.background.g, c.background.b]),
            scroll_total: scrollbar
                .as_ref()
                .map(|s| s.total)
                .unwrap_or(self.rows as u64),
            scroll_offset: scrollbar.as_ref().map(|s| s.offset).unwrap_or(0),
            scroll_len: scrollbar
                .as_ref()
                .map(|s| s.len)
                .unwrap_or(self.rows as u64),
            viewport_active,
            alt_screen,
            app_cursor,
            bracketed_paste,
            mouse_tracking,
            focus_reporting,
            kitty_report_events,
            bell_seq: self.bell_seq,
            clipboard_seq: self.clipboard_seq,
            clipboard_text: self.clipboard_text.clone(),
            vt_cursor_shape,
            cursor_viewport,
        })
    }

    pub fn snapshot(&self) -> VtResult<Vec<u8>> {
        let bytes = snapshot::encode(&self.terminal).map_err(map_err)?;
        Ok(bytes.as_ref().to_vec())
    }

    pub fn restore_snapshot(bytes: &[u8]) -> VtResult<Self> {
        let mut terminal = snapshot::Decoder::from_slice(bytes)
            .decode()
            .map_err(map_err)?;
        let cols = terminal.cols().map_err(map_err)?;
        let rows = terminal.rows().map_err(map_err)?;
        let _ = configure_terminal_defaults(&mut terminal, cols, rows);
        Self::from_terminal(terminal, cols, rows)
    }
}

fn decode_osc7_pwd(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path_part = if let Some(rest) = trimmed.strip_prefix("file://") {
        let idx = rest.find('/')?;
        &rest[idx..]
    } else {
        trimmed
    };
    let decoded = percent_decode(path_part);
    (!decoded.is_empty()).then_some(decoded)
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn map_key_mods(m: KeyMods) -> Mods {
    let mut out = Mods::empty();
    if m.shift {
        out |= Mods::SHIFT;
    }
    if m.ctrl {
        out |= Mods::CTRL;
    }
    if m.alt {
        out |= Mods::ALT;
    }
    if m.super_key {
        out |= Mods::SUPER;
    }
    if m.caps_lock {
        out |= Mods::CAPS_LOCK;
    }
    if m.num_lock {
        out |= Mods::NUM_LOCK;
    }
    out
}

fn map_term_key(k: TermKey) -> key::Key {
    match k {
        TermKey::Escape => key::Key::Escape,
        TermKey::Enter => key::Key::Enter,
        TermKey::Tab => key::Key::Tab,
        TermKey::Backspace => key::Key::Backspace,
        TermKey::Space => key::Key::Space,
        TermKey::Insert => key::Key::Insert,
        TermKey::Delete => key::Key::Delete,
        TermKey::Home => key::Key::Home,
        TermKey::End => key::Key::End,
        TermKey::PageUp => key::Key::PageUp,
        TermKey::PageDown => key::Key::PageDown,
        TermKey::ArrowUp => key::Key::ArrowUp,
        TermKey::ArrowDown => key::Key::ArrowDown,
        TermKey::ArrowLeft => key::Key::ArrowLeft,
        TermKey::ArrowRight => key::Key::ArrowRight,
        TermKey::Pause => key::Key::Pause,
        TermKey::PrintScreen => key::Key::PrintScreen,
        TermKey::ScrollLock => key::Key::ScrollLock,
        TermKey::ContextMenu => key::Key::ContextMenu,
        TermKey::Help => key::Key::Help,
        TermKey::A => key::Key::A,
        TermKey::B => key::Key::B,
        TermKey::C => key::Key::C,
        TermKey::D => key::Key::D,
        TermKey::E => key::Key::E,
        TermKey::F => key::Key::F,
        TermKey::G => key::Key::G,
        TermKey::H => key::Key::H,
        TermKey::I => key::Key::I,
        TermKey::J => key::Key::J,
        TermKey::K => key::Key::K,
        TermKey::L => key::Key::L,
        TermKey::M => key::Key::M,
        TermKey::N => key::Key::N,
        TermKey::O => key::Key::O,
        TermKey::P => key::Key::P,
        TermKey::Q => key::Key::Q,
        TermKey::R => key::Key::R,
        TermKey::S => key::Key::S,
        TermKey::T => key::Key::T,
        TermKey::U => key::Key::U,
        TermKey::V => key::Key::V,
        TermKey::W => key::Key::W,
        TermKey::X => key::Key::X,
        TermKey::Y => key::Key::Y,
        TermKey::Z => key::Key::Z,
        TermKey::Digit0 => key::Key::Digit0,
        TermKey::Digit1 => key::Key::Digit1,
        TermKey::Digit2 => key::Key::Digit2,
        TermKey::Digit3 => key::Key::Digit3,
        TermKey::Digit4 => key::Key::Digit4,
        TermKey::Digit5 => key::Key::Digit5,
        TermKey::Digit6 => key::Key::Digit6,
        TermKey::Digit7 => key::Key::Digit7,
        TermKey::Digit8 => key::Key::Digit8,
        TermKey::Digit9 => key::Key::Digit9,
        TermKey::Backquote => key::Key::Backquote,
        TermKey::Minus => key::Key::Minus,
        TermKey::Equal => key::Key::Equal,
        TermKey::BracketLeft => key::Key::BracketLeft,
        TermKey::BracketRight => key::Key::BracketRight,
        TermKey::Backslash => key::Key::Backslash,
        TermKey::Semicolon => key::Key::Semicolon,
        TermKey::Quote => key::Key::Quote,
        TermKey::Comma => key::Key::Comma,
        TermKey::Period => key::Key::Period,
        TermKey::Slash => key::Key::Slash,
        TermKey::F1 => key::Key::F1,
        TermKey::F2 => key::Key::F2,
        TermKey::F3 => key::Key::F3,
        TermKey::F4 => key::Key::F4,
        TermKey::F5 => key::Key::F5,
        TermKey::F6 => key::Key::F6,
        TermKey::F7 => key::Key::F7,
        TermKey::F8 => key::Key::F8,
        TermKey::F9 => key::Key::F9,
        TermKey::F10 => key::Key::F10,
        TermKey::F11 => key::Key::F11,
        TermKey::F12 => key::Key::F12,
        TermKey::F13 => key::Key::F13,
        TermKey::F14 => key::Key::F14,
        TermKey::F15 => key::Key::F15,
        TermKey::F16 => key::Key::F16,
        TermKey::F17 => key::Key::F17,
        TermKey::F18 => key::Key::F18,
        TermKey::F19 => key::Key::F19,
        TermKey::F20 => key::Key::F20,
        TermKey::F21 => key::Key::F21,
        TermKey::F22 => key::Key::F22,
        TermKey::F23 => key::Key::F23,
        TermKey::F24 => key::Key::F24,
        TermKey::Numpad0 => key::Key::Numpad0,
        TermKey::Numpad1 => key::Key::Numpad1,
        TermKey::Numpad2 => key::Key::Numpad2,
        TermKey::Numpad3 => key::Key::Numpad3,
        TermKey::Numpad4 => key::Key::Numpad4,
        TermKey::Numpad5 => key::Key::Numpad5,
        TermKey::Numpad6 => key::Key::Numpad6,
        TermKey::Numpad7 => key::Key::Numpad7,
        TermKey::Numpad8 => key::Key::Numpad8,
        TermKey::Numpad9 => key::Key::Numpad9,
        TermKey::NumpadAdd => key::Key::NumpadAdd,
        TermKey::NumpadSubtract => key::Key::NumpadSubtract,
        TermKey::NumpadMultiply => key::Key::NumpadMultiply,
        TermKey::NumpadDivide => key::Key::NumpadDivide,
        TermKey::NumpadDecimal => key::Key::NumpadDecimal,
        TermKey::NumpadEnter => key::Key::NumpadEnter,
        TermKey::NumpadEqual => key::Key::NumpadEqual,
    }
}

fn pack_style_flags(s: &Style) -> u16 {
    let mut flags = 0u16;
    if s.bold {
        flags |= STYLE_BOLD;
    }
    if s.italic {
        flags |= STYLE_ITALIC;
    }
    if s.faint {
        flags |= STYLE_FAINT;
    }
    if s.underline != Underline::None {
        flags |= STYLE_UNDERLINE;
    }
    if s.strikethrough {
        flags |= STYLE_STRIKETHROUGH;
    }
    if s.inverse {
        flags |= STYLE_INVERSE;
    }
    if s.invisible {
        flags |= STYLE_INVISIBLE;
    }
    if s.overline {
        flags |= STYLE_OVERLINE;
    }
    flags
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_ev(key: TermKey, mods: KeyMods) -> TerminalKeyEvent {
        TerminalKeyEvent {
            key,
            action: KeyAction::Press,
            mods,
            utf8: None,
            unshifted_codepoint: None,
            option_as_alt: true,
        }
    }

    #[test]
    fn osc8_links_cover_cells_not_bytes() {
        let mut vt = VtEmulator::new(40, 10, 200).unwrap();
        vt.feed("x\x1b]8;;https://example.org\x07A界B\x1b]8;;\x07!".as_bytes());
        let screen = vt.styled_screen().unwrap();
        assert_eq!(
            screen.links,
            [aibterm_core::ScreenLink {
                row: 0,
                start: 1,
                end: 5,
                uri: "https://example.org".into()
            }]
        );
    }

    #[test]
    fn feed_and_read_plain() {
        let mut vt = VtEmulator::new(40, 10, 200).unwrap();
        vt.feed(b"hello\r\nworld\r\n");
        let text = vt.screen_text().unwrap();
        assert!(text.contains("hello"));
        assert!(text.contains("world"));
    }

    #[test]
    fn snapshot_roundtrip() {
        let mut vt = VtEmulator::new(40, 10, 200).unwrap();
        vt.feed(b"checkpoint-me\r\n");
        let snap = vt.snapshot().unwrap();
        let restored = VtEmulator::restore_snapshot(&snap).unwrap();
        let text = restored.screen_text().unwrap();
        assert!(text.contains("checkpoint-me"));
    }

    #[test]
    fn cursor_advances_on_print() {
        let mut vt = VtEmulator::new(40, 10, 200).unwrap();
        vt.feed(b"hi");
        let (x, y, vis) = vt.cursor().unwrap();
        assert!(vis);
        assert_eq!((x, y), (2, 0));
    }

    #[test]
    fn styled_screen_captures_ansi_colors_and_flags() {
        let mut vt = VtEmulator::new(40, 5, 1000).unwrap();
        vt.feed(b"\x1b[1;3;38;2;10;200;150mhi\x1b[0m \x1b[7minv\x1b[0m");
        let s = vt.styled_screen().unwrap();
        assert_eq!(s.rows.len(), 5);
        let spans = &s.rows[0].spans;
        assert_eq!(spans.len(), 2);
        assert_eq!(spans[0].text, "hi");
        assert_eq!(spans[0].col, 0);
        assert_eq!(spans[0].fg, Some([10, 200, 150]));
        assert_ne!(spans[0].flags & STYLE_BOLD, 0);
        assert_ne!(spans[0].flags & STYLE_ITALIC, 0);
        assert_eq!(spans[1].text, "inv");
        assert_eq!(spans[1].col, 3);
        assert_ne!(spans[1].flags & STYLE_INVERSE, 0);
    }

    #[test]
    fn styled_screen_wide_char_column_alignment() {
        let mut vt = VtEmulator::new(40, 5, 1000).unwrap();
        vt.feed("A中B".as_bytes());
        let s = vt.styled_screen().unwrap();
        let spans = &s.rows[0].spans;
        assert_eq!(spans.len(), 3);
        assert_eq!(
            (spans[0].col, spans[0].width, spans[0].text.as_str()),
            (0, 1, "A")
        );
        assert_eq!(
            (spans[1].col, spans[1].width, spans[1].text.as_str()),
            (1, 2, "中")
        );
        assert_eq!(
            (spans[2].col, spans[2].width, spans[2].text.as_str()),
            (3, 1, "B")
        );
    }

    #[test]
    fn scrollback_and_viewport_navigation() {
        let mut vt = VtEmulator::new(40, 5, 1_000_000).unwrap();
        for i in 0..40 {
            vt.feed(format!("line-{i:02}\r\n").as_bytes());
        }
        let bottom = vt.styled_screen().unwrap();
        assert!(bottom.viewport_active);
        assert!(bottom.scroll_total > 5);

        vt.scroll_viewport(ScrollAction::Top);
        let top = vt.styled_screen().unwrap();
        assert!(!top.viewport_active);
        assert_eq!(top.scroll_offset, 0);
        assert_eq!(top.rows[0].spans[0].text, "line-00");

        vt.scroll_viewport(ScrollAction::Bottom);
        let back = vt.styled_screen().unwrap();
        assert!(back.viewport_active);
    }

    #[test]
    fn modes_alt_screen_and_decckm() {
        let mut vt = VtEmulator::new(40, 5, 1000).unwrap();
        vt.feed(b"\x1b[?1049h\x1b[?1h\x1b[?2004h");
        let s = vt.styled_screen().unwrap();
        assert!(s.alt_screen);
        assert!(s.app_cursor);
        assert!(s.bracketed_paste);
    }

    #[test]
    fn key_encoder_escape_legacy_and_kitty() {
        let mut vt = VtEmulator::new(80, 24, 1000).unwrap();
        let esc = vt
            .encode_key(&key_ev(TermKey::Escape, KeyMods::default()))
            .unwrap();
        assert_eq!(esc, b"\x1b");

        // Enable Kitty keyboard disambiguate mode (like Vim/Neovim).
        vt.feed(b"\x1b[>1u");
        let esc_kitty = vt
            .encode_key(&key_ev(TermKey::Escape, KeyMods::default()))
            .unwrap();
        assert_eq!(esc_kitty, b"\x1b[27u");
    }

    #[test]
    fn key_encoder_vt100_decckm_decbkm_modify_other_keys() {
        let mut vt = VtEmulator::new(80, 24, 1000).unwrap();
        assert_eq!(
            vt.encode_key(&key_ev(TermKey::ArrowUp, KeyMods::default()))
                .unwrap(),
            b"\x1b[A"
        );
        assert_eq!(
            vt.encode_key(&key_ev(TermKey::Backspace, KeyMods::default()))
                .unwrap(),
            b"\x7f"
        );
        assert_eq!(
            vt.encode_key(&key_ev(TermKey::F1, KeyMods::default()))
                .unwrap(),
            b"\x1bOP"
        );

        let mut ctrl_c = key_ev(
            TermKey::C,
            KeyMods {
                ctrl: true,
                ..Default::default()
            },
        );
        ctrl_c.unshifted_codepoint = Some('c');
        assert_eq!(vt.encode_key(&ctrl_c).unwrap(), b"\x03");

        // Enable DECCKM + DECBKM + modifyOtherKeys=2
        vt.feed(b"\x1b[?1h\x1b[?67h\x1b[>4;2m");
        assert_eq!(
            vt.encode_key(&key_ev(TermKey::ArrowUp, KeyMods::default()))
                .unwrap(),
            b"\x1bOA"
        );
        assert_eq!(
            vt.encode_key(&key_ev(TermKey::Backspace, KeyMods::default()))
                .unwrap(),
            b"\x08"
        );
        let shift_enter = vt
            .encode_key(&key_ev(
                TermKey::Enter,
                KeyMods {
                    shift: true,
                    ..Default::default()
                },
            ))
            .unwrap();
        assert_eq!(shift_enter, b"\x1b[27;2;13~");
    }

    #[test]
    fn vt100_queries_da_dsr_xtversion_osc11() {
        let mut vt = VtEmulator::new(80, 24, 1000).unwrap();
        vt.feed(b"\x1b[c\x1b[>c\x1b[6n\x1b[>q\x1b[?996n\x1b]11;?\x1b\\");
        let reply = String::from_utf8_lossy(&vt.take_pty_write()).into_owned();
        assert!(reply.contains("\x1b[?62;"), "missing DA1 in {reply:?}");
        assert!(reply.contains("\x1b[>1;"), "missing DA2 in {reply:?}");
        assert!(reply.contains("\x1b[1;1R"), "missing CPR in {reply:?}");
        assert!(reply.contains("aibterm"), "missing XTVERSION in {reply:?}");
        assert!(
            reply.contains("\x1b[?997;1n"),
            "missing color scheme in {reply:?}"
        );
        assert!(
            reply.contains("11;rgb:"),
            "missing OSC 11 reply in {reply:?}"
        );
    }

    #[test]
    fn mouse_encoder_sgr() {
        let mut vt = VtEmulator::new(80, 24, 1000).unwrap();
        vt.feed(b"\x1b[?1000h\x1b[?1006h");
        let press = vt
            .encode_mouse(&TerminalMouseEvent {
                action: MouseAction::Press,
                button: Some(MouseButton::Left),
                mods: KeyMods::default(),
                x_px: 12.0,
                y_px: 20.0,
                screen_width_px: 800,
                screen_height_px: 480,
                cell_width_px: 10,
                cell_height_px: 20,
                any_button_pressed: true,
            })
            .unwrap();
        assert_eq!(press, b"\x1b[<0;2;2M");
    }

    #[test]
    fn focus_paste_osc52_and_osc7() {
        let mut vt = VtEmulator::new(80, 24, 1000).unwrap();
        vt.feed(b"\x1b[?1004h\x1b[?2004h");
        assert_eq!(vt.encode_focus(true), b"\x1b[I");
        assert_eq!(vt.encode_focus(false), b"\x1b[O");
        assert_eq!(vt.encode_paste("hi\n"), b"\x1b[200~hi\n\x1b[201~");

        // Base64 "hello" = "aGVsbG8="
        vt.feed(b"\x1b]52;c;aGVsbG8=\x07");
        vt.feed(b"\x1b]7;file://localhost/tmp/my%20dir\x07");
        vt.feed(b"\x07");
        let s = vt.styled_screen().unwrap();
        assert_eq!(s.clipboard_text.as_deref(), Some("hello"));
        assert!(s.clipboard_seq >= 1);
        assert!(s.bell_seq >= 1);
        assert_eq!(vt.pwd().as_deref(), Some("/tmp/my dir"));
    }
}
