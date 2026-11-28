//! libghostty-vt wrapper: screen text + binary snapshots.
//!
//! `ghostty_vt::Terminal` is `!Send`/`!Sync`. Keep an [`VtEmulator`] on the
//! thread that feeds PTY bytes; export text/snapshots through owned buffers.

use ghostty_vt::fmt::{Formatter, FormatterOptions};
use ghostty_vt::snapshot;
use ghostty_vt::{Event, Terminal, TerminalOptions};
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
    pub cols: u16,
    pub rows: u16,
    /// Bytes the VT wants written back to the PTY (DSR, etc.).
    pub pending_pty_write: Vec<u8>,
    pub title: Option<String>,
}

impl VtEmulator {
    pub fn new(cols: u16, rows: u16, max_scrollback: usize) -> VtResult<Self> {
        let terminal = Terminal::new(TerminalOptions {
            cols,
            rows,
            max_scrollback,
        })
        .map_err(map_err)?;
        Ok(Self {
            terminal,
            cols,
            rows,
            pending_pty_write: Vec::new(),
            title: None,
        })
    }

    pub fn feed(&mut self, data: &[u8]) {
        self.terminal.vt_write(data);
        for ev in self.terminal.events() {
            match ev {
                Event::PtyWrite(bytes) => {
                    self.pending_pty_write.extend_from_slice(&bytes);
                }
                Event::TitleChanged(t) => {
                    self.title = Some(t);
                }
                _ => {}
            }
        }
    }

    pub fn take_pty_write(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pending_pty_write)
    }

    pub fn resize(&mut self, cols: u16, rows: u16) -> VtResult<()> {
        self.terminal.resize(cols, rows, 0, 0).map_err(map_err)?;
        self.cols = cols;
        self.rows = rows;
        Ok(())
    }

    pub fn screen_text(&self) -> VtResult<String> {
        let mut formatter =
            Formatter::new(&self.terminal, FormatterOptions::new().with_trim(true))
                .map_err(map_err)?;
        let bytes = formatter.format_alloc().map_err(map_err)?;
        Ok(String::from_utf8_lossy(bytes.as_ref()).into_owned())
    }

    pub fn snapshot(&self) -> VtResult<Vec<u8>> {
        let bytes = snapshot::encode(&self.terminal).map_err(map_err)?;
        Ok(bytes.as_ref().to_vec())
    }

    pub fn restore_snapshot(bytes: &[u8]) -> VtResult<Self> {
        let terminal = snapshot::Decoder::from_slice(bytes)
            .decode()
            .map_err(map_err)?;
        let cols = terminal.cols().map_err(map_err)?;
        let rows = terminal.rows().map_err(map_err)?;
        Ok(Self {
            terminal,
            cols,
            rows,
            pending_pty_write: Vec::new(),
            title: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
