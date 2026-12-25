//! Direct keyboard, IME, and paste capture mapped to native VT key events.

use aibterm_core::{KeyAction, KeyMods, TermKey, TerminalKeyEvent};
use eframe::egui::{self, ImeEvent, Key, Modifiers};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalInputItem {
    Key(TerminalKeyEvent),
    Text(String),
    Paste(String),
}

/// Platform modifier used for GUI chrome shortcuts (tabs, splits, palette).
/// On macOS this is `Cmd` (leaving `Ctrl` free for terminal apps); on Linux/Windows
/// this is `Ctrl+Shift` so bare `Ctrl+*` always reaches the terminal.
pub fn gui_shortcut_mod(m: Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        m.mac_cmd
    } else {
        m.ctrl && m.shift
    }
}

pub fn to_key_mods(m: Modifiers) -> KeyMods {
    KeyMods {
        shift: m.shift,
        ctrl: m.ctrl,
        alt: m.alt,
        super_key: m.mac_cmd,
        caps_lock: false,
        num_lock: false,
    }
}

/// Collect keyboard, IME, and paste items from the current frame's egui events.
pub fn collect_terminal_inputs(
    ctx: &egui::Context,
    kitty_report_events: bool,
    option_as_alt: bool,
) -> Vec<TerminalInputItem> {
    ctx.input(|i| collect_from_events(&i.events, i.modifiers, kitty_report_events, option_as_alt))
}

pub fn collect_from_events(
    events: &[egui::Event],
    frame_modifiers: Modifiers,
    kitty_report_events: bool,
    option_as_alt: bool,
) -> Vec<TerminalInputItem> {
    let mut text_consumed = vec![false; events.len()];
    let mut out = Vec::new();

    for (idx, ev) in events.iter().enumerate() {
        match ev {
            egui::Event::Paste(text) => {
                if !text.is_empty() {
                    out.push(TerminalInputItem::Paste(text.clone()));
                }
            }
            egui::Event::Ime(ImeEvent::Commit(text)) => {
                if !text.is_empty() && text != "\n" && text != "\r" {
                    out.push(TerminalInputItem::Text(text.clone()));
                }
            }
            egui::Event::Key {
                key,
                physical_key,
                pressed,
                repeat,
                modifiers,
            } => {
                if gui_shortcut_mod(*modifiers) {
                    continue;
                }
                if modifiers.shift && matches!(key, Key::PageUp | Key::PageDown) {
                    continue;
                }
                if !pressed && !kitty_report_events {
                    continue;
                }
                let Some((term_key, unshifted)) = map_egui_key(*key, *physical_key) else {
                    continue;
                };
                let action = if !*pressed {
                    KeyAction::Release
                } else if *repeat {
                    KeyAction::Repeat
                } else {
                    KeyAction::Press
                };

                let mut utf8 = None;
                // Windows AltGr arrives as Ctrl+Alt plus a Text event. Treat that as
                // text, not a chord. A Ctrl+Alt key with no Text stays a chord.
                let altgr = is_altgr(*modifiers);
                let allow_text = *pressed
                    && (!modifiers.ctrl || altgr)
                    && !(option_as_alt && modifiers.alt && !altgr)
                    && (is_printable_key(term_key) || altgr);
                if allow_text {
                    for (t_idx, cand) in events.iter().enumerate().skip(idx) {
                        if text_consumed[t_idx] {
                            continue;
                        }
                        if let egui::Event::Text(t) = cand {
                            if is_valid_utf8_text(t) {
                                utf8 = Some(t.clone());
                                text_consumed[t_idx] = true;
                            }
                            break;
                        }
                        if t_idx > idx && matches!(cand, egui::Event::Key { .. }) {
                            break;
                        }
                    }
                }

                if altgr {
                    if let Some(text) = utf8 {
                        out.push(TerminalInputItem::Text(text));
                        continue;
                    }
                }

                out.push(TerminalInputItem::Key(TerminalKeyEvent {
                    key: term_key,
                    action,
                    mods: to_key_mods(*modifiers),
                    utf8,
                    unshifted_codepoint: unshifted,
                    option_as_alt,
                }));
            }
            _ => {}
        }
    }

    let frame_altgr = is_altgr(frame_modifiers);
    let suppress_loose_text = (frame_modifiers.ctrl && !frame_altgr)
        || gui_shortcut_mod(frame_modifiers)
        || (option_as_alt && frame_modifiers.alt && !frame_altgr);
    if !suppress_loose_text {
        for (idx, ev) in events.iter().enumerate() {
            if !text_consumed[idx] {
                if let egui::Event::Text(t) = ev {
                    if is_valid_utf8_text(t) {
                        out.push(TerminalInputItem::Text(t.clone()));
                    }
                }
            }
        }
    }

    out
}

fn is_altgr(m: Modifiers) -> bool {
    m.ctrl && m.alt
}

fn is_valid_utf8_text(t: &str) -> bool {
    !t.is_empty()
        && !t
            .chars()
            .any(|c| c.is_control() || ('\u{F700}'..='\u{F8FF}').contains(&c))
}

fn is_printable_key(k: TermKey) -> bool {
    matches!(
        k,
        TermKey::Space
            | TermKey::A
            | TermKey::B
            | TermKey::C
            | TermKey::D
            | TermKey::E
            | TermKey::F
            | TermKey::G
            | TermKey::H
            | TermKey::I
            | TermKey::J
            | TermKey::K
            | TermKey::L
            | TermKey::M
            | TermKey::N
            | TermKey::O
            | TermKey::P
            | TermKey::Q
            | TermKey::R
            | TermKey::S
            | TermKey::T
            | TermKey::U
            | TermKey::V
            | TermKey::W
            | TermKey::X
            | TermKey::Y
            | TermKey::Z
            | TermKey::Digit0
            | TermKey::Digit1
            | TermKey::Digit2
            | TermKey::Digit3
            | TermKey::Digit4
            | TermKey::Digit5
            | TermKey::Digit6
            | TermKey::Digit7
            | TermKey::Digit8
            | TermKey::Digit9
            | TermKey::Backquote
            | TermKey::Minus
            | TermKey::Equal
            | TermKey::BracketLeft
            | TermKey::BracketRight
            | TermKey::Backslash
            | TermKey::Semicolon
            | TermKey::Quote
            | TermKey::Comma
            | TermKey::Period
            | TermKey::Slash
            | TermKey::Numpad0
            | TermKey::Numpad1
            | TermKey::Numpad2
            | TermKey::Numpad3
            | TermKey::Numpad4
            | TermKey::Numpad5
            | TermKey::Numpad6
            | TermKey::Numpad7
            | TermKey::Numpad8
            | TermKey::Numpad9
            | TermKey::NumpadAdd
            | TermKey::NumpadSubtract
            | TermKey::NumpadMultiply
            | TermKey::NumpadDivide
            | TermKey::NumpadDecimal
            | TermKey::NumpadEqual
    )
}

/// Map an egui key to a terminal key. The *logical* key wins so Ctrl/Alt chords
/// follow the typed letter on Dvorak/AZERTY/Colemak (Ctrl+C must stay 0x03); the
/// physical key is only a fallback for keys with no logical mapping.
pub fn map_egui_key(key: Key, physical: Option<Key>) -> Option<(TermKey, Option<char>)> {
    map_key_one(key).or_else(|| physical.and_then(map_key_one))
}

fn map_key_one(chosen: Key) -> Option<(TermKey, Option<char>)> {
    Some(match chosen {
        Key::Escape => (TermKey::Escape, None),
        Key::Enter => (TermKey::Enter, None),
        Key::Tab => (TermKey::Tab, None),
        Key::Backspace => (TermKey::Backspace, None),
        Key::Space => (TermKey::Space, Some(' ')),
        Key::Insert => (TermKey::Insert, None),
        Key::Delete => (TermKey::Delete, None),
        Key::Home => (TermKey::Home, None),
        Key::End => (TermKey::End, None),
        Key::PageUp => (TermKey::PageUp, None),
        Key::PageDown => (TermKey::PageDown, None),
        Key::ArrowUp => (TermKey::ArrowUp, None),
        Key::ArrowDown => (TermKey::ArrowDown, None),
        Key::ArrowLeft => (TermKey::ArrowLeft, None),
        Key::ArrowRight => (TermKey::ArrowRight, None),
        Key::A => (TermKey::A, Some('a')),
        Key::B => (TermKey::B, Some('b')),
        Key::C => (TermKey::C, Some('c')),
        Key::D => (TermKey::D, Some('d')),
        Key::E => (TermKey::E, Some('e')),
        Key::F => (TermKey::F, Some('f')),
        Key::G => (TermKey::G, Some('g')),
        Key::H => (TermKey::H, Some('h')),
        Key::I => (TermKey::I, Some('i')),
        Key::J => (TermKey::J, Some('j')),
        Key::K => (TermKey::K, Some('k')),
        Key::L => (TermKey::L, Some('l')),
        Key::M => (TermKey::M, Some('m')),
        Key::N => (TermKey::N, Some('n')),
        Key::O => (TermKey::O, Some('o')),
        Key::P => (TermKey::P, Some('p')),
        Key::Q => (TermKey::Q, Some('q')),
        Key::R => (TermKey::R, Some('r')),
        Key::S => (TermKey::S, Some('s')),
        Key::T => (TermKey::T, Some('t')),
        Key::U => (TermKey::U, Some('u')),
        Key::V => (TermKey::V, Some('v')),
        Key::W => (TermKey::W, Some('w')),
        Key::X => (TermKey::X, Some('x')),
        Key::Y => (TermKey::Y, Some('y')),
        Key::Z => (TermKey::Z, Some('z')),
        Key::Num0 => (TermKey::Digit0, Some('0')),
        Key::Num1 | Key::Exclamationmark => (TermKey::Digit1, Some('1')),
        Key::Num2 => (TermKey::Digit2, Some('2')),
        Key::Num3 => (TermKey::Digit3, Some('3')),
        Key::Num4 => (TermKey::Digit4, Some('4')),
        Key::Num5 => (TermKey::Digit5, Some('5')),
        Key::Num6 => (TermKey::Digit6, Some('6')),
        Key::Num7 => (TermKey::Digit7, Some('7')),
        Key::Num8 => (TermKey::Digit8, Some('8')),
        Key::Num9 => (TermKey::Digit9, Some('9')),
        Key::Backtick => (TermKey::Backquote, Some('`')),
        Key::Minus => (TermKey::Minus, Some('-')),
        Key::Equals | Key::Plus => (TermKey::Equal, Some('=')),
        Key::OpenBracket | Key::OpenCurlyBracket => (TermKey::BracketLeft, Some('[')),
        Key::CloseBracket | Key::CloseCurlyBracket => (TermKey::BracketRight, Some(']')),
        Key::Backslash | Key::Pipe => (TermKey::Backslash, Some('\\')),
        Key::Semicolon | Key::Colon => (TermKey::Semicolon, Some(';')),
        Key::Quote => (TermKey::Quote, Some('\'')),
        Key::Comma => (TermKey::Comma, Some(',')),
        Key::Period => (TermKey::Period, Some('.')),
        Key::Slash | Key::Questionmark => (TermKey::Slash, Some('/')),
        Key::F1 => (TermKey::F1, None),
        Key::F2 => (TermKey::F2, None),
        Key::F3 => (TermKey::F3, None),
        Key::F4 => (TermKey::F4, None),
        Key::F5 => (TermKey::F5, None),
        Key::F6 => (TermKey::F6, None),
        Key::F7 => (TermKey::F7, None),
        Key::F8 => (TermKey::F8, None),
        Key::F9 => (TermKey::F9, None),
        Key::F10 => (TermKey::F10, None),
        Key::F11 => (TermKey::F11, None),
        Key::F12 => (TermKey::F12, None),
        Key::F13 => (TermKey::F13, None),
        Key::F14 => (TermKey::F14, None),
        Key::F15 => (TermKey::F15, None),
        Key::F16 => (TermKey::F16, None),
        Key::F17 => (TermKey::F17, None),
        Key::F18 => (TermKey::F18, None),
        Key::F19 => (TermKey::F19, None),
        Key::F20 => (TermKey::F20, None),
        Key::F21 => (TermKey::F21, None),
        Key::F22 => (TermKey::F22, None),
        Key::F23 => (TermKey::F23, None),
        Key::F24 => (TermKey::F24, None),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_maps_to_term_key_escape() {
        let items = collect_from_events(
            &[egui::Event::Key {
                key: Key::Escape,
                physical_key: Some(Key::Escape),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            Modifiers::NONE,
            false,
            true,
        );
        assert_eq!(items.len(), 1);
        match &items[0] {
            TerminalInputItem::Key(ev) => {
                assert_eq!(ev.key, TermKey::Escape);
                assert_eq!(ev.action, KeyAction::Press);
                assert_eq!(ev.utf8, None);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn printable_key_pairs_with_text_without_duplication() {
        let items = collect_from_events(
            &[
                egui::Event::Key {
                    key: Key::A,
                    physical_key: Some(Key::A),
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                },
                egui::Event::Text("a".into()),
            ],
            Modifiers::NONE,
            false,
            true,
        );
        assert_eq!(items.len(), 1);
        match &items[0] {
            TerminalInputItem::Key(ev) => {
                assert_eq!(ev.key, TermKey::A);
                assert_eq!(ev.utf8.as_deref(), Some("a"));
                assert_eq!(ev.unshifted_codepoint, Some('a'));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn shifted_colon_preserves_physical_semicolon_and_text() {
        let items = collect_from_events(
            &[
                egui::Event::Key {
                    key: Key::Colon,
                    physical_key: Some(Key::Semicolon),
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::SHIFT,
                },
                egui::Event::Text(":".into()),
            ],
            Modifiers::SHIFT,
            false,
            true,
        );
        assert_eq!(items.len(), 1);
        match &items[0] {
            TerminalInputItem::Key(ev) => {
                assert_eq!(ev.key, TermKey::Semicolon);
                assert!(ev.mods.shift);
                assert_eq!(ev.utf8.as_deref(), Some(":"));
                assert_eq!(ev.unshifted_codepoint, Some(';'));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn altgr_text_is_inserted_not_a_ctrl_chord() {
        let mods = Modifiers {
            ctrl: true,
            alt: true,
            command: true,
            ..Modifiers::NONE
        };
        let items = collect_from_events(
            &[
                egui::Event::Key {
                    key: Key::Q,
                    physical_key: Some(Key::Q),
                    pressed: true,
                    repeat: false,
                    modifiers: mods,
                },
                egui::Event::Text("@".into()),
            ],
            mods,
            false,
            false,
        );
        assert_eq!(items, vec![TerminalInputItem::Text("@".into())]);
    }

    #[test]
    fn ctrl_alt_without_text_stays_a_chord() {
        let mods = Modifiers {
            ctrl: true,
            alt: true,
            ..Modifiers::NONE
        };
        let items = collect_from_events(
            &[egui::Event::Key {
                key: Key::A,
                physical_key: Some(Key::A),
                pressed: true,
                repeat: false,
                modifiers: mods,
            }],
            mods,
            false,
            false,
        );
        match &items[0] {
            TerminalInputItem::Key(ev) => {
                assert!(ev.mods.ctrl && ev.mods.alt);
                assert!(ev.utf8.is_none());
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn ctrl_c_does_not_emit_text() {
        let mods = Modifiers {
            ctrl: true,
            command: true,
            ..Modifiers::NONE
        };
        let items = collect_from_events(
            &[
                egui::Event::Key {
                    key: Key::C,
                    physical_key: Some(Key::C),
                    pressed: true,
                    repeat: false,
                    modifiers: mods,
                },
                egui::Event::Text("c".into()),
            ],
            mods,
            false,
            true,
        );
        assert_eq!(items.len(), 1);
        match &items[0] {
            TerminalInputItem::Key(ev) => {
                assert_eq!(ev.key, TermKey::C);
                assert!(ev.mods.ctrl);
                assert!(ev.utf8.is_none());
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn ctrl_brackets_and_f1_mapped() {
        let (k, ch) = map_egui_key(Key::OpenBracket, Some(Key::OpenBracket)).unwrap();
        assert_eq!((k, ch), (TermKey::BracketLeft, Some('[')));
        let (f1, f1_ch) = map_egui_key(Key::F1, Some(Key::F1)).unwrap();
        assert_eq!((f1, f1_ch), (TermKey::F1, None));
    }
}
