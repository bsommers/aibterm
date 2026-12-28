use aibterm_client::{Client, ConnectOpts};
use aibterm_core::*;
use anyhow::Result;
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, Paragraph, Wrap};
use ratatui::{Frame, Terminal};
use std::io::{self, Stdout};
use std::time::{Duration, Instant};

struct App {
    client: Client,
    sessions: Vec<SessionInfo>,
    focus: usize,
    screens: Vec<String>,
    help: bool,
    context_menu: Option<(u16, u16)>,
    status: String,
    prefix: bool,
    /// Pending daemon action awaiting y/n confirmation.
    confirm: Option<DaemonOp>,
    /// Command palette (Ctrl-b : or Ctrl-b p).
    palette: Option<Palette>,
    /// Last screen text per session with its generation (for `since_generation`).
    cache: std::collections::HashMap<SessionId, (u64, String)>,
    /// Current terminal dimensions (cols, rows).
    term_size: (u16, u16),
    /// Last fetched daemon layout tree, when available.
    layout: Option<LayoutSpec>,
    /// Last sent size per session so `SessionResize` only fires on change.
    last_sizes: std::collections::HashMap<SessionId, (u16, u16)>,
    /// Timestamp of the last `SessionList` poll.
    last_session_list: Instant,
}

#[derive(Default)]
struct Palette {
    query: String,
    sel: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PalAction {
    NewSession,
    NextPane,
    PrevPane,
    Layout(AutoLayoutMode),
    SaveLayout,
    Checkpoint,
    KillFocused,
    Help,
    Daemon(DaemonOp),
    Quit,
}

const PALETTE: &[(&str, &str, PalAction)] = &[
    ("New Session", "^b n", PalAction::NewSession),
    ("Focus Next Pane", "^b o", PalAction::NextPane),
    ("Focus Previous Pane", "^b S-Tab", PalAction::PrevPane),
    (
        "Layout: Tile",
        "^b %",
        PalAction::Layout(AutoLayoutMode::Tile),
    ),
    (
        "Layout: Grid",
        "^b \"",
        PalAction::Layout(AutoLayoutMode::Grid),
    ),
    (
        "Layout: Stack",
        "^b s",
        PalAction::Layout(AutoLayoutMode::Stack),
    ),
    ("Layout: Save Default", "^b w", PalAction::SaveLayout),
    ("Create Checkpoint", "^b c", PalAction::Checkpoint),
    ("Kill Focused Session", "menu k", PalAction::KillFocused),
    ("Show Help", "^b ?", PalAction::Help),
    (
        "Daemon: Restart",
        "^b R",
        PalAction::Daemon(DaemonOp::Restart),
    ),
    ("Daemon: Stop", "^b X", PalAction::Daemon(DaemonOp::Stop)),
    ("Quit TUI", "^b q", PalAction::Quit),
];

/// Entries matching `query` (case-insensitive subsequence match).
fn palette_matches(query: &str) -> Vec<&'static (&'static str, &'static str, PalAction)> {
    let q: Vec<char> = query
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    PALETTE
        .iter()
        .filter(|(label, _, _)| {
            let mut it = label.to_lowercase().chars().collect::<Vec<_>>().into_iter();
            q.iter().all(|c| it.any(|x| x == *c))
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DaemonOp {
    Restart,
    Stop,
}

impl App {
    fn ask_daemon_op(&mut self, op: DaemonOp) {
        let verb = if op == DaemonOp::Restart {
            "Restart"
        } else {
            "Stop"
        };
        self.status = format!(
            "{verb} daemon? {} session(s) will end — press y to confirm, any other key cancels",
            self.sessions.len()
        );
        self.confirm = Some(op);
    }

    /// Execute a palette action. Returns true when the TUI should exit.
    async fn run_action(&mut self, a: PalAction) -> Result<bool> {
        match a {
            PalAction::NewSession => self.create_session().await?,
            PalAction::NextPane => {
                if !self.sessions.is_empty() {
                    self.focus = (self.focus + 1) % self.sessions.len();
                }
            }
            PalAction::PrevPane => {
                if !self.sessions.is_empty() {
                    self.focus = (self.focus + self.sessions.len() - 1) % self.sessions.len();
                }
            }
            PalAction::Layout(mode) => {
                self.set_auto_layout(mode, "layout updated").await?;
            }
            PalAction::SaveLayout => {
                let _ = self
                    .client
                    .call(Command::LayoutSave {
                        name: "default".into(),
                    })
                    .await?;
                self.status = "layout saved as default".into();
            }
            PalAction::Checkpoint => self.checkpoint_focused().await?,
            PalAction::KillFocused => self.kill_focused().await?,
            PalAction::Help => self.help = true,
            PalAction::Daemon(op) => self.ask_daemon_op(op),
            PalAction::Quit => return Ok(true),
        }
        Ok(false)
    }

    /// Returns true when the TUI should exit (daemon stopped).
    async fn run_daemon_op(&mut self, op: DaemonOp) -> Result<bool> {
        use aibterm_client::daemon;
        let opts = ConnectOpts::default();
        let t = Duration::from_secs(8);
        match op {
            DaemonOp::Stop => match daemon::stop(&opts, t).await {
                Ok(_) => {
                    eprintln!("daemon stopped");
                    Ok(true)
                }
                Err(e) => {
                    self.status = format!("stop failed: {e}");
                    Ok(false)
                }
            },
            DaemonOp::Restart => match daemon::restart(&opts, None, t).await {
                Ok((_, pid)) => {
                    self.client = Client::connect_retry_as(
                        ConnectOpts::default(),
                        Duration::from_secs(5),
                        "tui",
                    )
                    .await?;
                    self.focus = 0;
                    self.layout = None;
                    self.cache.clear();
                    self.last_sizes.clear();
                    self.refresh().await?;
                    self.sync_sizes().await?;
                    self.status = format!("daemon restarted (pid {pid})");
                    Ok(false)
                }
                Err(e) => {
                    self.status = format!("restart failed: {e}");
                    Ok(false)
                }
            },
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let opts = ConnectOpts::default();
    let client = Client::connect_retry_as(opts, Duration::from_secs(5), "tui").await?;
    let term_size = crossterm::terminal::size().unwrap_or((80, 24));
    let mut app = App {
        client,
        sessions: vec![],
        focus: 0,
        screens: vec![],
        help: false,
        context_menu: None,
        status: "connected — press ? for help".into(),
        prefix: false,
        palette: None,
        cache: Default::default(),
        confirm: None,
        term_size,
        layout: None,
        last_sizes: Default::default(),
        last_session_list: Instant::now(),
    };
    app.refresh().await?;
    app.sync_sizes().await?;

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    if let Err(e) = set_terminal_modes(&mut stdout, true) {
        let _ = disable_raw_mode();
        return Err(e.into());
    }
    let _terminal_guard = TerminalGuard;
    let backend = ratatui::backend::CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let result = run_loop(&mut terminal, &mut app).await;
    drop(terminal);
    drop(_terminal_guard);
    result
}

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let mut stdout = io::stdout();
        let _ = set_terminal_modes(&mut stdout, false);
        let _ = execute!(stdout, crossterm::cursor::Show);
    }
}

fn set_terminal_modes(w: &mut impl io::Write, enable: bool) -> io::Result<()> {
    if enable {
        execute!(
            w,
            EnterAlternateScreen,
            EnableMouseCapture,
            EnableBracketedPaste
        )
    } else {
        execute!(
            w,
            LeaveAlternateScreen,
            DisableMouseCapture,
            DisableBracketedPaste
        )
    }
}

fn is_connection_error(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<std::io::Error>().is_some()
            || c.downcast_ref::<aibterm_client::Busy>().is_some()
            || c.to_string().contains("daemon closed connection")
    })
}

/// Run the UI; if the daemon connection drops, reconnect with backoff and resume.
async fn run_loop(
    terminal: &mut Terminal<ratatui::backend::CrosstermBackend<Stdout>>,
    app: &mut App,
) -> Result<()> {
    loop {
        match run_loop_inner(terminal, app).await {
            Ok(()) => return Ok(()),
            Err(e) if is_connection_error(&e) => {
                if app.reconnect(terminal).await? {
                    return Ok(());
                }
            }
            Err(e) => return Err(e),
        }
    }
}

async fn run_loop_inner(
    terminal: &mut Terminal<ratatui::backend::CrosstermBackend<Stdout>>,
    app: &mut App,
) -> Result<()> {
    loop {
        terminal.draw(|f| ui(f, app))?;
        if event::poll(Duration::from_millis(200))? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    if app.help {
                        if matches!(key.code, KeyCode::Char('?') | KeyCode::Esc | KeyCode::F(1)) {
                            app.help = false;
                        }
                        continue;
                    }
                    if app.context_menu.is_some() {
                        match key.code {
                            KeyCode::Esc => app.context_menu = None,
                            KeyCode::Char('c') => {
                                app.checkpoint_focused().await?;
                                app.context_menu = None;
                            }
                            KeyCode::Char('k') => {
                                app.kill_focused().await?;
                                app.context_menu = None;
                            }
                            KeyCode::Char('h') | KeyCode::Char('?') => {
                                app.help = true;
                                app.context_menu = None;
                            }
                            _ => {}
                        }
                        continue;
                    }
                    if let Some(pal) = app.palette.as_mut() {
                        let n = palette_matches(&pal.query).len();
                        match key.code {
                            KeyCode::Esc => app.palette = None,
                            KeyCode::Up => pal.sel = pal.sel.saturating_sub(1),
                            KeyCode::Down => pal.sel = (pal.sel + 1).min(n.saturating_sub(1)),
                            KeyCode::Backspace => {
                                pal.query.pop();
                                pal.sel = 0;
                            }
                            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                                pal.query.push(c);
                                pal.sel = 0;
                            }
                            KeyCode::Enter => {
                                let act = palette_matches(&pal.query).get(pal.sel).map(|e| e.2);
                                app.palette = None;
                                if let Some(a) = act {
                                    if app.run_action(a).await? {
                                        break;
                                    }
                                }
                            }
                            _ => {}
                        }
                        continue;
                    }
                    if let Some(op) = app.confirm.take() {
                        if matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
                            if app.run_daemon_op(op).await? {
                                break;
                            }
                        } else {
                            app.status = "cancelled".into();
                        }
                        continue;
                    }
                    if app.prefix {
                        app.prefix = false;
                        match key.code {
                            KeyCode::Char(':') | KeyCode::Char('p') => {
                                app.palette = Some(Palette::default())
                            }
                            KeyCode::Char('R') => app.ask_daemon_op(DaemonOp::Restart),
                            KeyCode::Char('X') => app.ask_daemon_op(DaemonOp::Stop),
                            KeyCode::Char('q') | KeyCode::Char('d') => break,
                            KeyCode::Char('n') => app.create_session().await?,
                            KeyCode::Char('?') | KeyCode::F(1) => app.help = true,
                            KeyCode::Tab | KeyCode::Char('o') => {
                                if !app.sessions.is_empty() {
                                    app.focus = (app.focus + 1) % app.sessions.len();
                                }
                            }
                            KeyCode::BackTab => {
                                if !app.sessions.is_empty() {
                                    app.focus =
                                        (app.focus + app.sessions.len() - 1) % app.sessions.len();
                                }
                            }
                            KeyCode::Char('%') => {
                                app.set_auto_layout(AutoLayoutMode::Tile, "layout: tile")
                                    .await?;
                            }
                            KeyCode::Char('"') => {
                                app.set_auto_layout(AutoLayoutMode::Grid, "layout: grid")
                                    .await?;
                            }
                            KeyCode::Char('s') => {
                                app.set_auto_layout(AutoLayoutMode::Stack, "layout: stack")
                                    .await?;
                            }
                            KeyCode::Char('g') => {
                                app.set_auto_layout(AutoLayoutMode::Grid, "layout: grid")
                                    .await?;
                            }
                            KeyCode::Char('w') => {
                                let _ = app
                                    .client
                                    .call(Command::LayoutSave {
                                        name: "default".into(),
                                    })
                                    .await?;
                                app.status = "layout saved as default".into();
                            }
                            KeyCode::Char('c') => app.checkpoint_focused().await?,
                            KeyCode::Char('b') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                                if let Some(s) = app.sessions.get(app.focus) {
                                    let _ = app
                                        .client
                                        .call(Command::SessionWrite {
                                            id: s.id,
                                            data: "\x02".into(),
                                        })
                                        .await?;
                                }
                            }
                            _ => {}
                        }
                        continue;
                    }
                    if key.code == KeyCode::Char('b')
                        && key.modifiers.contains(KeyModifiers::CONTROL)
                    {
                        app.prefix = true;
                        continue;
                    }
                    if app.sessions.is_empty() {
                        match key.code {
                            KeyCode::Char('q') => break,
                            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                                break
                            }
                            KeyCode::Char('?') | KeyCode::F(1) => app.help = true,
                            KeyCode::Char('n') => app.create_session().await?,
                            _ => {}
                        }
                        continue;
                    }
                    if let Some(s) = app.sessions.get(app.focus) {
                        if let Some(ev) = map_crossterm_key(key.code, key.modifiers) {
                            let _ = app
                                .client
                                .call(Command::SessionKey {
                                    id: s.id,
                                    event: ev,
                                })
                                .await?;
                        } else if let KeyCode::Char(c) = key.code {
                            let _ = app
                                .client
                                .call(Command::SessionWrite {
                                    id: s.id,
                                    data: c.to_string(),
                                })
                                .await?;
                        }
                    }
                }
                Event::Paste(text) => {
                    let focused = app.sessions.get(app.focus).map(|s| s.id);
                    let action = plan_paste(
                        app.help,
                        app.context_menu.is_some(),
                        app.confirm.is_some(),
                        app.palette.is_some(),
                        focused,
                        text,
                    );
                    if !matches!(action, PasteAction::Ignore) {
                        app.prefix = false;
                    }
                    match action {
                        PasteAction::Ignore => {}
                        PasteAction::PaletteQuery(sanitized) => {
                            if let Some(pal) = app.palette.as_mut() {
                                pal.query.push_str(&sanitized);
                                pal.sel = 0;
                            }
                        }
                        PasteAction::SessionPaste { id, text } => {
                            let _ = app.client.call(Command::SessionPaste { id, text }).await?;
                        }
                    }
                }
                Event::Mouse(m) => match m.kind {
                    MouseEventKind::Down(MouseButton::Right) => {
                        app.context_menu = Some((m.column, m.row));
                    }
                    MouseEventKind::Down(MouseButton::Left) => {
                        app.context_menu = None;
                        let size = terminal.size()?;
                        let area = Rect::new(0, 0, size.width, size.height);
                        let panes = app.visible_panes(area);
                        if let Some(id) = pane_at(&panes, m.column, m.row) {
                            if let Some(idx) = app.sessions.iter().position(|s| s.id == id) {
                                app.focus = idx;
                            }
                        }
                    }
                    _ => {}
                },
                Event::Resize(w, h) => {
                    app.term_size = (w, h);
                    app.sync_sizes().await?;
                }
                _ => {}
            }
        }
        if app.last_session_list.elapsed() >= Duration::from_secs(2) {
            app.refresh_session_list().await?;
        }
        app.refresh_screens().await?;
    }
    Ok(())
}

impl App {
    async fn set_auto_layout(&mut self, mode: AutoLayoutMode, label: &str) -> Result<()> {
        if let CommandResult::Layout(spec) = self.client.call(Command::LayoutAuto { mode }).await? {
            self.layout = Some(spec);
            self.sync_sizes().await?;
        }
        self.status = label.into();
        Ok(())
    }

    fn visible_panes(&self, area: Rect) -> Vec<(SessionId, Rect)> {
        layout_panes(self.layout.as_ref(), &self.sessions, area)
    }

    async fn refresh_session_list(&mut self) -> Result<bool> {
        self.last_session_list = Instant::now();
        let prev_ids: Vec<SessionId> = self.sessions.iter().map(|s| s.id).collect();
        match self.client.call(Command::SessionList).await? {
            CommandResult::SessionList { sessions } => {
                self.sessions = sessions;
                if self.focus >= self.sessions.len() {
                    self.focus = self.sessions.len().saturating_sub(1);
                }
                self.screens.resize(self.sessions.len(), String::new());
                self.cache
                    .retain(|id, _| self.sessions.iter().any(|s| s.id == *id));
                self.last_sizes
                    .retain(|id, _| self.sessions.iter().any(|s| s.id == *id));
            }
            CommandResult::Error { message } => self.status = message,
            _ => {}
        }
        let mut layout_changed = false;
        if let CommandResult::Layout(spec) = self.client.call(Command::LayoutGet).await? {
            if self.layout.as_ref() != Some(&spec) {
                self.layout = Some(spec);
                layout_changed = true;
            }
        }
        let next_ids: Vec<SessionId> = self.sessions.iter().map(|s| s.id).collect();
        let changed = prev_ids != next_ids || layout_changed;
        if changed {
            self.sync_sizes().await?;
        }
        Ok(changed)
    }

    async fn refresh(&mut self) -> Result<()> {
        let _ = self.refresh_session_list().await?;
        self.refresh_screens().await
    }

    async fn sync_sizes(&mut self) -> Result<()> {
        let live_ids: Vec<SessionId> = self.sessions.iter().map(|s| s.id).collect();
        self.last_sizes.retain(|id, _| live_ids.contains(id));
        if live_ids.is_empty() {
            return Ok(());
        }
        let area = Rect::new(0, 0, self.term_size.0, self.term_size.1);
        for (id, rect) in self.visible_panes(area) {
            let (cols, rows) = inner_grid_size(rect);
            if self.last_sizes.get(&id) != Some(&(cols, rows)) {
                let _ = self
                    .client
                    .call(Command::SessionResize {
                        id,
                        cols,
                        rows,
                        cell_width_px: 0,
                        cell_height_px: 0,
                    })
                    .await?;
                self.last_sizes.insert(id, (cols, rows));
            }
        }
        Ok(())
    }

    /// One batched round trip; sessions whose generation is unchanged cost almost nothing.
    async fn refresh_screens(&mut self) -> Result<()> {
        let reads: Vec<ScreenRead> = self
            .sessions
            .iter()
            .map(|s| ScreenRead {
                id: s.id,
                mode: ScreenMode::Plain,
                since_generation: self.cache.get(&s.id).map(|(g, _)| *g),
            })
            .collect();
        if reads.is_empty() {
            self.screens.clear();
            return Ok(());
        }
        if let CommandResult::Screens { items } =
            self.client.call(Command::ScreensRead { reads }).await?
        {
            for it in items {
                match it {
                    ScreenSlot::Screen {
                        id,
                        text,
                        generation,
                        ..
                    } => {
                        self.cache.insert(id, (generation, text));
                    }
                    ScreenSlot::Gone { id } => {
                        self.cache.remove(&id);
                    }
                    ScreenSlot::Unchanged { .. } => {}
                }
            }
        }
        self.screens = self
            .sessions
            .iter()
            .map(|s| {
                self.cache
                    .get(&s.id)
                    .map(|(_, t)| t.clone())
                    .unwrap_or_default()
            })
            .collect();
        Ok(())
    }

    /// Daemon went away: retry with jittered backoff, keeping the UI alive.
    /// Returns Ok(true) if the user quit while waiting.
    async fn reconnect(
        &mut self,
        terminal: &mut Terminal<ratatui::backend::CrosstermBackend<Stdout>>,
    ) -> Result<bool> {
        let mut backoff = aibterm_client::Backoff::interactive();
        loop {
            self.status = format!(
                "daemon connection lost — reconnecting (attempt {}) · q quits",
                backoff.attempts() + 1
            );
            terminal.draw(|f| ui(f, self))?;
            // Make sure a daemon exists (no-op if one is up), then reconnect.
            let opts = ConnectOpts::default();
            if opts.tcp.is_none() {
                let _ = aibterm_client::daemon::ensure(&opts, Duration::from_secs(3)).await;
            }
            let connect_res = async {
                let mut c = Client::connect(opts).await?;
                c.hello("tui").await?;
                anyhow::Ok(c)
            }
            .await;
            let wait = match connect_res {
                Ok(c) => {
                    self.client = c;
                    self.layout = None;
                    self.cache.clear();
                    self.last_sizes.clear();
                    self.refresh().await?;
                    self.sync_sizes().await?;
                    self.status = "reconnected".into();
                    return Ok(false);
                }
                Err(e) => match e.downcast_ref::<aibterm_client::Busy>() {
                    Some(b) => backoff.busy_delay(*b),
                    None => backoff.next_delay(),
                },
            };
            if event::poll(wait)? {
                if let Event::Key(k) = event::read()? {
                    if k.kind == KeyEventKind::Press
                        && (k.code == KeyCode::Char('q')
                            || (k.code == KeyCode::Char('c')
                                && k.modifiers.contains(KeyModifiers::CONTROL)))
                    {
                        return Ok(true);
                    }
                }
            }
        }
    }

    async fn create_session(&mut self) -> Result<()> {
        // A daemon on another machine is not sent this machine's directory:
        // an empty one makes it use the home directory there.
        let cwd = if ConnectOpts::default().tcp.is_some() {
            String::new()
        } else {
            std::env::current_dir()?.display().to_string()
        };
        let next_count = self.sessions.len() + 1;
        let area = Rect::new(0, 0, self.term_size.0, self.term_size.1);
        let (cols, rows) = pane_rects(area, next_count)
            .last()
            .copied()
            .map(inner_grid_size)
            .unwrap_or((80, 24));
        match self
            .client
            .call(Command::SessionCreate {
                cwd,
                cols,
                rows,
                shell: None,
            })
            .await?
        {
            CommandResult::Session(info) => {
                self.status = format!("created {}", info.id);
                self.refresh().await?;
                self.sync_sizes().await?;
            }
            CommandResult::Error { message } => self.status = message,
            _ => {}
        }
        Ok(())
    }

    async fn checkpoint_focused(&mut self) -> Result<()> {
        if let Some(s) = self.sessions.get(self.focus) {
            match self
                .client
                .call(Command::CheckpointCreate {
                    session_id: s.id,
                    label: "tui".into(),
                    agent_meta: AgentMeta::default(),
                })
                .await?
            {
                CommandResult::Checkpoint(c) => self.status = format!("checkpoint {}", c.id),
                CommandResult::Error { message } => self.status = message,
                _ => {}
            }
        }
        Ok(())
    }

    async fn kill_focused(&mut self) -> Result<()> {
        if let Some(s) = self.sessions.get(self.focus).cloned() {
            let _ = self.client.call(Command::SessionKill { id: s.id }).await?;
            self.refresh().await?;
            self.sync_sizes().await?;
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
enum PasteAction {
    Ignore,
    PaletteQuery(String),
    SessionPaste { id: SessionId, text: String },
}

fn plan_paste(
    help: bool,
    context_menu: bool,
    confirm: bool,
    palette_open: bool,
    focused: Option<SessionId>,
    text: String,
) -> PasteAction {
    if text.is_empty() || help || context_menu || confirm {
        return PasteAction::Ignore;
    }
    if palette_open {
        let sanitized: String = text.chars().filter(|c| *c != '\r' && *c != '\n').collect();
        if sanitized.is_empty() {
            PasteAction::Ignore
        } else {
            PasteAction::PaletteQuery(sanitized)
        }
    } else if let Some(id) = focused {
        PasteAction::SessionPaste { id, text }
    } else {
        PasteAction::Ignore
    }
}

fn content_area(area: Rect) -> Rect {
    Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(3), Constraint::Length(1)])
        .split(area)[0]
}

fn split_rect(rect: Rect, dir: SplitDir, ratio: f32) -> (Rect, Rect) {
    let r = if ratio.is_finite() {
        ratio.clamp(0.05, 0.95)
    } else {
        0.5
    };
    let (direction, total) = match dir {
        // Match the GUI layout view: Horizontal splits top/bottom; Vertical splits left/right.
        SplitDir::Horizontal => (Direction::Vertical, rect.height),
        SplitDir::Vertical => (Direction::Horizontal, rect.width),
    };
    let first = if total <= 1 {
        total
    } else {
        ((total as f32 * r).round() as u16).clamp(1, total - 1)
    };
    let parts = Layout::default()
        .direction(direction)
        .constraints([Constraint::Length(first), Constraint::Min(0)])
        .split(rect);
    (parts[0], parts[1])
}

fn collect_layout_panes(
    node: &LayoutNode,
    rect: Rect,
    live: &[SessionId],
    out: &mut Vec<(SessionId, Rect)>,
) {
    match node {
        LayoutNode::Pane { session_id } => {
            if let Some(id) = session_id {
                if live.contains(id) {
                    out.push((*id, rect));
                }
            }
        }
        LayoutNode::Split {
            dir,
            ratio,
            children,
        } => {
            let (first, second) = split_rect(rect, *dir, *ratio);
            collect_layout_panes(&children.0, first, live, out);
            collect_layout_panes(&children.1, second, live, out);
        }
        LayoutNode::Stack { panes, active } => {
            if !panes.is_empty() {
                let idx = (*active).min(panes.len() - 1);
                collect_layout_panes(&panes[idx], rect, live, out);
            }
        }
    }
}

/// Resolve visible session panes from the daemon layout, falling back to equal columns.
fn layout_panes(
    layout: Option<&LayoutSpec>,
    sessions: &[SessionInfo],
    area: Rect,
) -> Vec<(SessionId, Rect)> {
    if sessions.is_empty() {
        return Vec::new();
    }
    if let Some(spec) = layout {
        let live: Vec<SessionId> = sessions.iter().map(|s| s.id).collect();
        let mut out = Vec::new();
        collect_layout_panes(&spec.root, content_area(area), &live, &mut out);
        if !out.is_empty() {
            return out;
        }
    }
    sessions
        .iter()
        .zip(pane_rects(area, sessions.len()))
        .map(|(s, r)| (s.id, r))
        .collect()
}

fn pane_at(panes: &[(SessionId, Rect)], col: u16, row: u16) -> Option<SessionId> {
    panes
        .iter()
        .find(|(_, r)| {
            col >= r.x
                && col < r.x.saturating_add(r.width)
                && row >= r.y
                && row < r.y.saturating_add(r.height)
        })
        .map(|(id, _)| *id)
}

fn pane_rects(area: Rect, n: usize) -> Vec<Rect> {
    if n == 0 {
        return Vec::new();
    }
    let content = content_area(area);
    let constraints: Vec<Constraint> = (0..n).map(|_| Constraint::Ratio(1, n as u32)).collect();
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints(constraints)
        .split(content)
        .to_vec()
}

fn inner_grid_size(rect: Rect) -> (u16, u16) {
    (
        rect.width.saturating_sub(2).max(1),
        rect.height.saturating_sub(2).max(1),
    )
}

fn ui(f: &mut Frame, app: &App) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(3), Constraint::Length(1)])
        .split(f.area());

    if app.sessions.is_empty() {
        let p = Paragraph::new("No sessions. Press n to create, ? for help.")
            .block(Block::default().borders(Borders::ALL).title("aibterm"));
        f.render_widget(p, chunks[0]);
    } else {
        let panes = app.visible_panes(f.area());
        for (id, area) in panes {
            let idx = app.sessions.iter().position(|s| s.id == id);
            let focused = idx == Some(app.focus);
            let title = format!(
                "{}{}",
                if focused { "▶ " } else { "" },
                &id.to_string()[..8]
            );
            let border = if focused {
                Style::default().fg(Color::Cyan)
            } else {
                Style::default()
            };
            let body = idx
                .and_then(|i| app.screens.get(i))
                .cloned()
                .unwrap_or_default();
            let p = Paragraph::new(body).wrap(Wrap { trim: false }).block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(title)
                    .border_style(border),
            );
            f.render_widget(p, area);
        }
    }

    let status = Paragraph::new(Line::from(vec![
        Span::styled(" aibterm ", Style::default().add_modifier(Modifier::BOLD)),
        Span::raw(app.status.clone()),
        Span::raw(
            "  |  Ctrl-b : palette  Ctrl-b ? help  Ctrl-b n new  Ctrl-b o focus  Ctrl-b q quit",
        ),
    ]));
    f.render_widget(status, chunks[1]);

    if app.help {
        draw_help(f);
    }
    if let Some((x, y)) = app.context_menu {
        draw_context_menu(f, x, y);
    }
    if let Some(p) = &app.palette {
        draw_palette(f, p);
    }
}

fn draw_palette(f: &mut Frame, p: &Palette) {
    let area = centered_rect(60, 60, f.area());
    f.render_widget(Clear, area);
    let matches = palette_matches(&p.query);
    let mut items: Vec<ListItem> = matches
        .iter()
        .enumerate()
        .map(|(i, (label, keys, _))| {
            let style = if i == p.sel {
                Style::default().fg(Color::Black).bg(Color::Cyan)
            } else {
                Style::default()
            };
            ListItem::new(format!("{label:<28} {keys}")).style(style)
        })
        .collect();
    if items.is_empty() {
        items.push(ListItem::new("no matches"));
    }
    let list = List::new(items).block(
        Block::default()
            .borders(Borders::ALL)
            .title(format!("> {}_  (Enter run · Esc close)", p.query))
            .border_style(Style::default().fg(Color::Yellow)),
    );
    f.render_widget(list, area);
}

fn draw_help(f: &mut Frame) {
    let area = centered_rect(70, 80, f.area());
    f.render_widget(Clear, area);
    let p = Paragraph::new(help_text())
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title("Help — Esc/? to close")
                .border_style(Style::default().fg(Color::Yellow)),
        );
    f.render_widget(p, area);
}

fn draw_context_menu(f: &mut Frame, x: u16, y: u16) {
    let items: Vec<ListItem> = context_menu_items()
        .iter()
        .enumerate()
        .map(|(i, label)| {
            let hint = match i {
                2 => " [c]",
                4 => " [k]",
                7 => " [?]",
                _ => "",
            };
            ListItem::new(format!("{label}{hint}"))
        })
        .collect();
    let width = 28u16;
    let height = (items.len() as u16 + 2).min(12);
    let area = Rect {
        x: x.min(f.area().width.saturating_sub(width)),
        y: y.min(f.area().height.saturating_sub(height)),
        width,
        height,
    };
    f.render_widget(Clear, area);
    let list = List::new(items).block(
        Block::default()
            .borders(Borders::ALL)
            .title("Menu")
            .border_style(Style::default().fg(Color::Green)),
    );
    f.render_widget(list, area);
}

fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let popup = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(r);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(popup[1])[1]
}

fn map_crossterm_key(code: KeyCode, mods: KeyModifiers) -> Option<TerminalKeyEvent> {
    let key_mods = KeyMods {
        shift: mods.contains(KeyModifiers::SHIFT) || code == KeyCode::BackTab,
        ctrl: mods.contains(KeyModifiers::CONTROL),
        alt: mods.contains(KeyModifiers::ALT),
        super_key: mods.contains(KeyModifiers::SUPER),
        caps_lock: false,
        num_lock: false,
    };

    let (term_key, utf8, unshifted) = match code {
        KeyCode::Esc => (TermKey::Escape, None, None),
        KeyCode::Enter => (TermKey::Enter, None, None),
        KeyCode::Tab | KeyCode::BackTab => (TermKey::Tab, None, None),
        KeyCode::Backspace => (TermKey::Backspace, None, None),
        KeyCode::Delete => (TermKey::Delete, None, None),
        KeyCode::Insert => (TermKey::Insert, None, None),
        KeyCode::Home => (TermKey::Home, None, None),
        KeyCode::End => (TermKey::End, None, None),
        KeyCode::PageUp => (TermKey::PageUp, None, None),
        KeyCode::PageDown => (TermKey::PageDown, None, None),
        KeyCode::Up => (TermKey::ArrowUp, None, None),
        KeyCode::Down => (TermKey::ArrowDown, None, None),
        KeyCode::Left => (TermKey::ArrowLeft, None, None),
        KeyCode::Right => (TermKey::ArrowRight, None, None),
        KeyCode::F(1) => (TermKey::F1, None, None),
        KeyCode::F(2) => (TermKey::F2, None, None),
        KeyCode::F(3) => (TermKey::F3, None, None),
        KeyCode::F(4) => (TermKey::F4, None, None),
        KeyCode::F(5) => (TermKey::F5, None, None),
        KeyCode::F(6) => (TermKey::F6, None, None),
        KeyCode::F(7) => (TermKey::F7, None, None),
        KeyCode::F(8) => (TermKey::F8, None, None),
        KeyCode::F(9) => (TermKey::F9, None, None),
        KeyCode::F(10) => (TermKey::F10, None, None),
        KeyCode::F(11) => (TermKey::F11, None, None),
        KeyCode::F(12) => (TermKey::F12, None, None),
        KeyCode::Char(' ') => (TermKey::Space, Some(" ".into()), Some(' ')),
        KeyCode::Char(c) => {
            let tk = char_to_term_key(c)?;
            let send_utf8 = !key_mods.ctrl && !key_mods.alt && !c.is_control();
            (
                tk,
                send_utf8.then(|| c.to_string()),
                Some(unshifted_ascii(c)),
            )
        }
        _ => return None,
    };

    Some(TerminalKeyEvent {
        key: term_key,
        action: KeyAction::Press,
        mods: key_mods,
        utf8,
        unshifted_codepoint: unshifted,
        option_as_alt: true,
    })
}

/// US-layout base character for a shifted crossterm `KeyCode::Char`.
/// Crossterm reports the produced glyph (`:`), not the physical key (`;`).
fn unshifted_ascii(c: char) -> char {
    match c {
        '!' => '1',
        '@' => '2',
        '#' => '3',
        '$' => '4',
        '%' => '5',
        '^' => '6',
        '&' => '7',
        '*' => '8',
        '(' => '9',
        ')' => '0',
        '_' => '-',
        '+' => '=',
        '{' => '[',
        '}' => ']',
        '|' => '\\',
        ':' => ';',
        '"' => '\'',
        '<' => ',',
        '>' => '.',
        '?' => '/',
        '~' => '`',
        other => other.to_ascii_lowercase(),
    }
}

fn char_to_term_key(c: char) -> Option<TermKey> {
    Some(match c.to_ascii_lowercase() {
        'a' => TermKey::A,
        'b' => TermKey::B,
        'c' => TermKey::C,
        'd' => TermKey::D,
        'e' => TermKey::E,
        'f' => TermKey::F,
        'g' => TermKey::G,
        'h' => TermKey::H,
        'i' => TermKey::I,
        'j' => TermKey::J,
        'k' => TermKey::K,
        'l' => TermKey::L,
        'm' => TermKey::M,
        'n' => TermKey::N,
        'o' => TermKey::O,
        'p' => TermKey::P,
        'q' => TermKey::Q,
        'r' => TermKey::R,
        's' => TermKey::S,
        't' => TermKey::T,
        'u' => TermKey::U,
        'v' => TermKey::V,
        'w' => TermKey::W,
        'x' => TermKey::X,
        'y' => TermKey::Y,
        'z' => TermKey::Z,
        '0' => TermKey::Digit0,
        '1' => TermKey::Digit1,
        '2' => TermKey::Digit2,
        '3' => TermKey::Digit3,
        '4' => TermKey::Digit4,
        '5' => TermKey::Digit5,
        '6' => TermKey::Digit6,
        '7' => TermKey::Digit7,
        '8' => TermKey::Digit8,
        '9' => TermKey::Digit9,
        '-' | '_' => TermKey::Minus,
        '=' | '+' => TermKey::Equal,
        '[' | '{' => TermKey::BracketLeft,
        ']' | '}' => TermKey::BracketRight,
        '\\' | '|' => TermKey::Backslash,
        ';' | ':' => TermKey::Semicolon,
        '\'' | '"' => TermKey::Quote,
        ',' | '<' => TermKey::Comma,
        '.' | '>' => TermKey::Period,
        '/' | '?' => TermKey::Slash,
        '`' | '~' => TermKey::Backquote,
        _ => return None,
    })
}

#[cfg(test)]
mod palette_tests {
    use super::*;

    #[test]
    fn filters_by_subsequence_and_lists_daemon_actions() {
        assert_eq!(palette_matches("").len(), PALETTE.len());
        let m = palette_matches("dmn rest");
        assert_eq!(m.len(), 1);
        assert!(m[0].2 == PalAction::Daemon(DaemonOp::Restart));
        assert!(palette_matches("zzzz").is_empty());
    }

    #[test]
    fn shifted_punctuation_reports_the_unshifted_key() {
        let ev = map_crossterm_key(KeyCode::Char(':'), KeyModifiers::SHIFT).unwrap();
        assert_eq!(ev.key, TermKey::Semicolon);
        assert_eq!(ev.utf8.as_deref(), Some(":"));
        assert_eq!(ev.unshifted_codepoint, Some(';'));

        let letter = map_crossterm_key(KeyCode::Char('C'), KeyModifiers::SHIFT).unwrap();
        assert_eq!(letter.unshifted_codepoint, Some('c'));
        assert_eq!(letter.utf8.as_deref(), Some("C"));
    }

    #[test]
    fn is_connection_error_matches_busy() {
        let busy_err: anyhow::Error = aibterm_client::Busy { retry_ms: 500 }.into();
        assert!(is_connection_error(&busy_err));
        let other_err = anyhow::anyhow!("unrelated error");
        assert!(!is_connection_error(&other_err));
    }

    #[test]
    fn pane_rects_splits_horizontally_and_inner_size_strips_borders() {
        let area = Rect::new(0, 0, 100, 30);
        assert!(pane_rects(area, 0).is_empty());
        let two = pane_rects(area, 2);
        assert_eq!(two.len(), 2);
        assert_eq!(two[0].width + two[1].width, 100);
        assert_eq!(two[0].height, 29);
        assert_eq!(inner_grid_size(two[0]), (48, 27));
    }

    fn fake_session(id: SessionId) -> SessionInfo {
        SessionInfo {
            id,
            title: String::new(),
            cwd: "/tmp".into(),
            pwd: None,
            cols: 80,
            rows: 24,
            alive: true,
            harness: None,
            created_at: String::new(),
            agent_meta: AgentMeta::default(),
        }
    }

    #[test]
    fn layout_panes_renders_split_directions_and_ratio() {
        let a = SessionId::new();
        let b = SessionId::new();
        let sessions = vec![fake_session(a), fake_session(b)];
        let area = Rect::new(0, 0, 100, 21);

        // Horizontal split divides top/bottom (matches GUI layout view).
        let h_spec = LayoutSpec {
            name: None,
            root: LayoutNode::Split {
                dir: SplitDir::Horizontal,
                ratio: 0.4,
                children: Box::new((
                    LayoutNode::Pane {
                        session_id: Some(a),
                    },
                    LayoutNode::Pane {
                        session_id: Some(b),
                    },
                )),
            },
            focused: Some(a),
        };
        let h_panes = layout_panes(Some(&h_spec), &sessions, area);
        assert_eq!(h_panes.len(), 2);
        assert_eq!(h_panes[0], (a, Rect::new(0, 0, 100, 8)));
        assert_eq!(h_panes[1], (b, Rect::new(0, 8, 100, 12)));
        assert_eq!(pane_at(&h_panes, 50, 3), Some(a));
        assert_eq!(pane_at(&h_panes, 50, 15), Some(b));

        // Vertical split divides left/right.
        let v_spec = LayoutSpec {
            name: None,
            root: LayoutNode::Split {
                dir: SplitDir::Vertical,
                ratio: 0.3,
                children: Box::new((
                    LayoutNode::Pane {
                        session_id: Some(a),
                    },
                    LayoutNode::Pane {
                        session_id: Some(b),
                    },
                )),
            },
            focused: Some(b),
        };
        let v_panes = layout_panes(Some(&v_spec), &sessions, area);
        assert_eq!(v_panes.len(), 2);
        assert_eq!(v_panes[0], (a, Rect::new(0, 0, 30, 20)));
        assert_eq!(v_panes[1], (b, Rect::new(30, 0, 70, 20)));
        assert_eq!(pane_at(&v_panes, 10, 5), Some(a));
        assert_eq!(pane_at(&v_panes, 80, 5), Some(b));
    }

    #[test]
    fn layout_panes_shows_active_stack_pane_and_falls_back_when_stale() {
        let a = SessionId::new();
        let b = SessionId::new();
        let stale = SessionId::new();
        let sessions = vec![fake_session(a), fake_session(b)];
        let area = Rect::new(0, 0, 80, 25);

        let stack = LayoutSpec {
            name: None,
            root: LayoutNode::Stack {
                panes: vec![
                    LayoutNode::Pane {
                        session_id: Some(a),
                    },
                    LayoutNode::Pane {
                        session_id: Some(b),
                    },
                ],
                active: 99,
            },
            focused: Some(b),
        };
        let panes = layout_panes(Some(&stack), &sessions, area);
        assert_eq!(panes, vec![(b, Rect::new(0, 0, 80, 24))]);

        let stale_layout = LayoutSpec::single_pane(stale);
        let fallback = layout_panes(Some(&stale_layout), &sessions, area);
        assert_eq!(fallback.len(), 2);
        assert_eq!(fallback[0].0, a);
        assert_eq!(fallback[1].0, b);
    }

    #[test]
    fn plan_paste_routes_multiline_text_and_respects_modals() {
        let id = SessionId::new();
        assert_eq!(
            plan_paste(false, false, false, false, Some(id), "line1\nline2".into()),
            PasteAction::SessionPaste {
                id,
                text: "line1\nline2".into(),
            }
        );
        assert_eq!(
            plan_paste(false, false, false, false, Some(id), String::new()),
            PasteAction::Ignore
        );
        assert_eq!(
            plan_paste(true, false, false, false, Some(id), "ls\n".into()),
            PasteAction::Ignore
        );
        assert_eq!(
            plan_paste(false, true, false, false, Some(id), "ls\n".into()),
            PasteAction::Ignore
        );
        assert_eq!(
            plan_paste(false, false, true, false, Some(id), "ls\n".into()),
            PasteAction::Ignore
        );
        assert_eq!(
            plan_paste(false, false, false, true, Some(id), "foo\r\nbar".into()),
            PasteAction::PaletteQuery("foobar".into())
        );
        assert_eq!(
            plan_paste(false, false, false, false, None, "hello".into()),
            PasteAction::Ignore
        );
    }

    #[test]
    fn terminal_modes_toggle_bracketed_paste() {
        let mut enabled = Vec::new();
        set_terminal_modes(&mut enabled, true).unwrap();
        let enabled_str = String::from_utf8(enabled).unwrap();
        assert!(enabled_str.contains("\x1b[?2004h"));

        let mut disabled = Vec::new();
        set_terminal_modes(&mut disabled, false).unwrap();
        let disabled_str = String::from_utf8(disabled).unwrap();
        assert!(disabled_str.contains("\x1b[?2004l"));
    }

    #[test]
    fn split_rect_handles_tiny_areas_and_bad_ratios() {
        let zero = split_rect(Rect::new(0, 0, 0, 0), SplitDir::Vertical, 0.5);
        assert_eq!(zero, (Rect::new(0, 0, 0, 0), Rect::new(0, 0, 0, 0)));

        let one = split_rect(Rect::new(2, 3, 1, 1), SplitDir::Horizontal, 0.5);
        assert_eq!(one, (Rect::new(2, 3, 1, 1), Rect::new(2, 4, 1, 0)));

        let nan = split_rect(Rect::new(0, 0, 100, 20), SplitDir::Vertical, f32::NAN);
        assert_eq!(nan, (Rect::new(0, 0, 50, 20), Rect::new(50, 0, 50, 20)));

        let low = split_rect(Rect::new(0, 0, 100, 20), SplitDir::Vertical, -2.0);
        assert_eq!(low, (Rect::new(0, 0, 5, 20), Rect::new(5, 0, 95, 20)));

        let high = split_rect(Rect::new(0, 0, 100, 20), SplitDir::Vertical, 5.0);
        assert_eq!(high, (Rect::new(0, 0, 95, 20), Rect::new(95, 0, 5, 20)));

        let max_rect = Rect::new(u16::MAX - 2, u16::MAX - 2, 10, 10);
        let id = SessionId::new();
        assert_eq!(pane_at(&[(id, max_rect)], u16::MAX, u16::MAX), None);
    }
}
