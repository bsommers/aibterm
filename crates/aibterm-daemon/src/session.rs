//! Per-session PTY + VT worker thread.

use aibterm_core::{
    HarnessKind, KeyAction, ScrollAction, SessionId, SessionInfo, StyledScreen, TerminalKeyEvent,
    TerminalMouseEvent,
};
use aibterm_pty::PtySession;
use aibterm_vt::VtEmulator;
use chrono::Utc;
use std::io::Read;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub struct SharedScreen {
    pub text: String,
    pub styled: StyledScreen,
    pub generation: u64,
    pub cols: u16,
    pub rows: u16,
    pub title: String,
    pub pwd: Option<String>,
    pub alive: bool,
    pub last_snapshot: Option<Vec<u8>>,
    pub cursor_col: u16,
    pub cursor_row: u16,
    pub cursor_visible: bool,
}

enum WorkerMsg {
    PtyData(Vec<u8>),
    Write(Vec<u8>),
    Key(TerminalKeyEvent),
    Mouse(TerminalMouseEvent),
    Paste(String),
    Focus(bool),
    Resize {
        cols: u16,
        rows: u16,
        cell_width_px: u32,
        cell_height_px: u32,
    },
    Scroll(ScrollAction),
    Snapshot(Sender<Option<Vec<u8>>>),
    ChildExited,
    Kill,
}

pub struct Session {
    pub id: SessionId,
    pub cwd: String,
    pub cols: u16,
    pub rows: u16,
    pub harness: Option<HarnessKind>,
    pub created_at: String,
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
    screen: Arc<Mutex<SharedScreen>>,
    tx: Sender<WorkerMsg>,
    join: Option<JoinHandle<()>>,
}

impl Session {
    pub fn spawn(
        cwd: &Path,
        program: &str,
        args: &[&str],
        cols: u16,
        rows: u16,
        env: &[(String, String)],
        harness: Option<HarnessKind>,
    ) -> anyhow::Result<Self> {
        let id = SessionId::new();
        let pty = PtySession::spawn(cwd, program, args, cols, rows, env)?;
        let argv = pty.argv.clone();
        let cwd_s = pty.cwd.clone();

        let screen = Arc::new(Mutex::new(SharedScreen {
            text: String::new(),
            styled: StyledScreen::default(),
            generation: 0,
            cols,
            rows,
            title: format!("session-{id}"),
            pwd: None,
            alive: true,
            last_snapshot: None,
            cursor_col: 0,
            cursor_row: 0,
            cursor_visible: true,
        }));
        let (tx, rx) = mpsc::channel::<WorkerMsg>();
        let screen_w = screen.clone();

        // Reader thread: blocking PTY read → worker.
        let reader = pty.reader_handle();
        let tx_r = tx.clone();
        thread::Builder::new()
            .name(format!("sess-r-{id}"))
            .spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    let n = {
                        let mut r = match reader.lock() {
                            Ok(g) => g,
                            Err(_) => break,
                        };
                        match r.read(&mut buf) {
                            Ok(0) => 0,
                            Ok(n) => n,
                            Err(_) => break,
                        }
                    };
                    if n == 0 {
                        let _ = tx_r.send(WorkerMsg::ChildExited);
                        break;
                    }
                    if tx_r.send(WorkerMsg::PtyData(buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
            })?;

        let join = thread::Builder::new()
            .name(format!("sess-{id}"))
            .spawn(move || worker_loop(pty, rx, screen_w, cols, rows))?;

        Ok(Self {
            id,
            cwd: cwd_s,
            cols,
            rows,
            harness,
            created_at: Utc::now().to_rfc3339(),
            argv,
            env: env.to_vec(),
            screen,
            tx,
            join: Some(join),
        })
    }

    pub fn info(&self) -> SessionInfo {
        let g = self.screen.lock().unwrap_or_else(|e| e.into_inner());
        SessionInfo {
            id: self.id,
            title: g.title.clone(),
            cwd: self.cwd.clone(),
            pwd: g.pwd.clone(),
            cols: g.cols,
            rows: g.rows,
            alive: g.alive,
            harness: self.harness.clone(),
            created_at: self.created_at.clone(),
        }
    }

    pub fn write_bytes(&self, data: &[u8]) -> anyhow::Result<()> {
        self.tx
            .send(WorkerMsg::Write(data.to_vec()))
            .map_err(|_| anyhow::anyhow!("session worker dead"))
    }

    pub fn send_key(&self, event: TerminalKeyEvent) -> anyhow::Result<()> {
        self.tx
            .send(WorkerMsg::Key(event))
            .map_err(|_| anyhow::anyhow!("session worker dead"))
    }

    pub fn send_mouse(&self, event: TerminalMouseEvent) -> anyhow::Result<()> {
        self.tx
            .send(WorkerMsg::Mouse(event))
            .map_err(|_| anyhow::anyhow!("session worker dead"))
    }

    pub fn send_paste(&self, text: String) -> anyhow::Result<()> {
        self.tx
            .send(WorkerMsg::Paste(text))
            .map_err(|_| anyhow::anyhow!("session worker dead"))
    }

    pub fn send_focus(&self, focused: bool) -> anyhow::Result<()> {
        self.tx
            .send(WorkerMsg::Focus(focused))
            .map_err(|_| anyhow::anyhow!("session worker dead"))
    }

    pub fn resize_px(
        &mut self,
        cols: u16,
        rows: u16,
        cell_width_px: u32,
        cell_height_px: u32,
    ) -> anyhow::Result<()> {
        self.cols = cols;
        self.rows = rows;
        self.tx
            .send(WorkerMsg::Resize {
                cols,
                rows,
                cell_width_px,
                cell_height_px,
            })
            .map_err(|_| anyhow::anyhow!("session worker dead"))
    }

    pub fn scroll(&self, action: ScrollAction) -> anyhow::Result<()> {
        self.tx
            .send(WorkerMsg::Scroll(action))
            .map_err(|_| anyhow::anyhow!("session worker dead"))
    }

    pub fn screen_text(&self) -> (String, u16, u16) {
        let g = self.screen.lock().unwrap_or_else(|e| e.into_inner());
        (g.text.clone(), g.cols, g.rows)
    }

    pub fn screen_state(&self) -> (String, u16, u16, u16, u16, bool, u64) {
        let g = self.screen.lock().unwrap_or_else(|e| e.into_inner());
        (
            g.text.clone(),
            g.cols,
            g.rows,
            g.cursor_col,
            g.cursor_row,
            g.cursor_visible,
            g.generation,
        )
    }

    pub fn screen_state_full(&self) -> (String, u16, u16, u16, u16, bool, StyledScreen, u64) {
        let g = self.screen.lock().unwrap_or_else(|e| e.into_inner());
        (
            g.text.clone(),
            g.cols,
            g.rows,
            g.cursor_col,
            g.cursor_row,
            g.cursor_visible,
            g.styled.clone(),
            g.generation,
        )
    }

    pub fn snapshot_bytes(&self) -> anyhow::Result<Vec<u8>> {
        let (resp_tx, resp_rx) = mpsc::channel();
        self.tx
            .send(WorkerMsg::Snapshot(resp_tx))
            .map_err(|_| anyhow::anyhow!("session worker dead"))?;
        match resp_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Some(b)) => Ok(b),
            Ok(None) => Err(anyhow::anyhow!("snapshot failed")),
            Err(_) => Err(anyhow::anyhow!("snapshot timeout")),
        }
    }

    pub fn kill(&mut self) {
        let _ = self.tx.send(WorkerMsg::Kill);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        if let Ok(mut g) = self.screen.lock() {
            g.alive = false;
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.kill();
    }
}

fn worker_loop(
    mut pty: PtySession,
    rx: Receiver<WorkerMsg>,
    screen: Arc<Mutex<SharedScreen>>,
    cols: u16,
    rows: u16,
) {
    let mut vt = match VtEmulator::new(cols, rows, 10_000_000) {
        Ok(v) => v,
        Err(e) => {
            tracing::error!("vt init: {e}");
            return;
        }
    };

    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(msg) => {
                if !handle_msg(msg, &mut pty, &mut vt, &rx, &screen) {
                    return;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                if !pty.alive() {
                    if let Ok(mut g) = screen.lock() {
                        g.alive = false;
                    }
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                let _ = pty.kill();
                return;
            }
        }
    }
}

fn handle_msg(
    msg: WorkerMsg,
    pty: &mut PtySession,
    vt: &mut VtEmulator,
    rx: &Receiver<WorkerMsg>,
    screen: &Arc<Mutex<SharedScreen>>,
) -> bool {
    match msg {
        WorkerMsg::PtyData(data) => {
            vt.feed(&data);
            let mut deferred = None;
            for _ in 0..64 {
                match rx.try_recv() {
                    Ok(WorkerMsg::PtyData(more)) => vt.feed(&more),
                    Ok(other) => {
                        deferred = Some(other);
                        break;
                    }
                    Err(_) => break,
                }
            }
            let reply = vt.take_pty_write();
            if !reply.is_empty() {
                let _ = pty.write_all(&reply);
            }
            refresh_screen(vt, screen);
            if let Some(next_msg) = deferred {
                return handle_msg(next_msg, pty, vt, rx, screen);
            }
            true
        }
        WorkerMsg::Write(data) => {
            if !vt.is_viewport_active() {
                vt.scroll_viewport(ScrollAction::Bottom);
                refresh_screen(vt, screen);
            }
            let _ = pty.write_all(&data);
            true
        }
        WorkerMsg::Key(ev) => {
            if ev.action != KeyAction::Release && !vt.is_viewport_active() {
                vt.scroll_viewport(ScrollAction::Bottom);
                refresh_screen(vt, screen);
            }
            if let Ok(bytes) = vt.encode_key(&ev) {
                if !bytes.is_empty() {
                    let _ = pty.write_all(&bytes);
                }
            }
            true
        }
        WorkerMsg::Mouse(ev) => {
            if let Ok(bytes) = vt.encode_mouse(&ev) {
                if !bytes.is_empty() {
                    let _ = pty.write_all(&bytes);
                }
            }
            true
        }
        WorkerMsg::Paste(text) => {
            if !vt.is_viewport_active() {
                vt.scroll_viewport(ScrollAction::Bottom);
                refresh_screen(vt, screen);
            }
            let bytes = vt.encode_paste(&text);
            if !bytes.is_empty() {
                let _ = pty.write_all(&bytes);
            }
            true
        }
        WorkerMsg::Focus(focused) => {
            let bytes = vt.encode_focus(focused);
            if !bytes.is_empty() {
                let _ = pty.write_all(&bytes);
            }
            true
        }
        WorkerMsg::Resize {
            cols,
            rows,
            cell_width_px,
            cell_height_px,
        } => {
            let pw = (u32::from(cols) * cell_width_px).min(u32::from(u16::MAX)) as u16;
            let ph = (u32::from(rows) * cell_height_px).min(u32::from(u16::MAX)) as u16;
            let _ = pty.resize_px(cols, rows, pw, ph);
            let _ = vt.resize_px(cols, rows, cell_width_px, cell_height_px);
            let reply = vt.take_pty_write();
            if !reply.is_empty() {
                let _ = pty.write_all(&reply);
            }
            refresh_screen(vt, screen);
            true
        }
        WorkerMsg::Scroll(action) => {
            vt.scroll_viewport(action);
            refresh_screen(vt, screen);
            true
        }
        WorkerMsg::Snapshot(resp) => {
            let snap = vt.snapshot().ok();
            if let Ok(mut g) = screen.lock() {
                g.last_snapshot = snap.clone();
            }
            let _ = resp.send(snap);
            true
        }
        WorkerMsg::ChildExited => {
            if let Ok(mut g) = screen.lock() {
                g.alive = false;
            }
            true
        }
        WorkerMsg::Kill => {
            let _ = pty.kill();
            if let Ok(mut g) = screen.lock() {
                g.alive = false;
            }
            false
        }
    }
}

fn refresh_screen(vt: &mut VtEmulator, screen: &Arc<Mutex<SharedScreen>>) {
    let text = vt.screen_text_full().or_else(|_| vt.screen_text());
    let styled = vt.styled_screen().ok();
    let title = vt.current_title();
    let pwd = vt.pwd();
    if let Ok(text) = text {
        if let Ok(mut g) = screen.lock() {
            g.text = text;
            if let Some(s) = styled {
                g.styled = s;
            }
            g.cols = vt.cols;
            g.rows = vt.rows;
            if let Some(t) = title {
                g.title = t;
            }
            if pwd.is_some() {
                g.pwd = pwd;
            }
            if let Ok((cx, cy, vis)) = vt.cursor() {
                g.cursor_col = cx;
                g.cursor_row = cy;
                g.cursor_visible = vis;
            }
            g.generation = g.generation.wrapping_add(1);
        }
    }
}
