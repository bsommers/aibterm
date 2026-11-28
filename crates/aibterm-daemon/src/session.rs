//! Per-session PTY + VT worker thread.

use aibterm_core::{HarnessKind, SessionId, SessionInfo};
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
    pub cols: u16,
    pub rows: u16,
    pub title: String,
    pub alive: bool,
    pub last_snapshot: Option<Vec<u8>>,
}

enum WorkerMsg {
    PtyData(Vec<u8>),
    Write(Vec<u8>),
    Resize { cols: u16, rows: u16 },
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
            cols,
            rows,
            title: format!("session-{id}"),
            alive: true,
            last_snapshot: None,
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
        let g = self.screen.lock().unwrap();
        SessionInfo {
            id: self.id,
            title: g.title.clone(),
            cwd: self.cwd.clone(),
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

    pub fn resize(&mut self, cols: u16, rows: u16) -> anyhow::Result<()> {
        self.cols = cols;
        self.rows = rows;
        self.tx
            .send(WorkerMsg::Resize { cols, rows })
            .map_err(|_| anyhow::anyhow!("session worker dead"))
    }

    pub fn screen_text(&self) -> (String, u16, u16) {
        let g = self.screen.lock().unwrap();
        (g.text.clone(), g.cols, g.rows)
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
    let mut vt = match VtEmulator::new(cols, rows, 10_000) {
        Ok(v) => v,
        Err(e) => {
            tracing::error!("vt init: {e}");
            return;
        }
    };

    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(WorkerMsg::PtyData(data)) => {
                vt.feed(&data);
                let reply = vt.take_pty_write();
                if !reply.is_empty() {
                    let _ = pty.write_all(&reply);
                }
                refresh_screen(&vt, &screen);
            }
            Ok(WorkerMsg::Write(data)) => {
                let _ = pty.write_all(&data);
            }
            Ok(WorkerMsg::Resize { cols, rows }) => {
                let _ = pty.resize(cols, rows);
                let _ = vt.resize(cols, rows);
                refresh_screen(&vt, &screen);
            }
            Ok(WorkerMsg::Snapshot(resp)) => {
                let snap = vt.snapshot().ok();
                if let Ok(mut g) = screen.lock() {
                    g.last_snapshot = snap.clone();
                }
                let _ = resp.send(snap);
            }
            Ok(WorkerMsg::ChildExited) => {
                if let Ok(mut g) = screen.lock() {
                    g.alive = false;
                }
            }
            Ok(WorkerMsg::Kill) => {
                let _ = pty.kill();
                if let Ok(mut g) = screen.lock() {
                    g.alive = false;
                }
                return;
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

fn refresh_screen(vt: &VtEmulator, screen: &Arc<Mutex<SharedScreen>>) {
    if let Ok(text) = vt.screen_text() {
        if let Ok(mut g) = screen.lock() {
            g.text = text;
            g.cols = vt.cols;
            g.rows = vt.rows;
            if let Some(t) = &vt.title {
                g.title = t.clone();
            }
        }
    }
}
