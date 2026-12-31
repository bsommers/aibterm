use crate::ids::{AgentAddr, CheckpointId, SessionId};
use crate::layout::{AutoLayoutMode, LayoutSpec};
use serde::{Deserialize, Serialize};

fn default_true() -> bool {
    true
}

fn is_zero_u16(v: &u16) -> bool {
    *v == 0
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

pub const STYLE_BOLD: u16 = 1 << 0;
pub const STYLE_ITALIC: u16 = 1 << 1;
pub const STYLE_FAINT: u16 = 1 << 2;
pub const STYLE_UNDERLINE: u16 = 1 << 3;
pub const STYLE_STRIKETHROUGH: u16 = 1 << 4;
pub const STYLE_INVERSE: u16 = 1 << 5;
pub const STYLE_INVISIBLE: u16 = 1 << 6;
pub const STYLE_OVERLINE: u16 = 1 << 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenMode {
    Plain,
    Summary,
    Styled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScrollAction {
    Delta { lines: i32 },
    Top,
    Bottom,
    Row { row: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StyledSpan {
    pub col: u16,
    pub width: u16,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fg: Option<[u8; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg: Option<[u8; 3]>,
    #[serde(default, skip_serializing_if = "is_zero_u16")]
    pub flags: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct StyledRow {
    #[serde(default)]
    pub spans: Vec<StyledSpan>,
    #[serde(default)]
    pub wrapped: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenLink {
    pub row: u16,
    pub start: u16,
    /// Exclusive terminal column.
    pub end: u16,
    pub uri: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StyledScreen {
    /// OSC 8 runs in viewport coordinates.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<ScreenLink>,
    #[serde(default)]
    pub rows: Vec<StyledRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_fg: Option<[u8; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_bg: Option<[u8; 3]>,
    #[serde(default)]
    pub scroll_total: u64,
    #[serde(default)]
    pub scroll_offset: u64,
    #[serde(default)]
    pub scroll_len: u64,
    #[serde(default = "default_true")]
    pub viewport_active: bool,
    #[serde(default)]
    pub alt_screen: bool,
    #[serde(default)]
    pub app_cursor: bool,
    #[serde(default)]
    pub bracketed_paste: bool,
    #[serde(default)]
    pub mouse_tracking: bool,
    #[serde(default)]
    pub focus_reporting: bool,
    #[serde(default)]
    pub kitty_report_events: bool,
    #[serde(default)]
    pub bell_seq: u64,
    #[serde(default)]
    pub clipboard_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clipboard_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vt_cursor_shape: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_viewport: Option<(u16, u16)>,
}

impl Default for StyledScreen {
    fn default() -> Self {
        Self {
            links: Vec::new(),
            rows: Vec::new(),
            default_fg: None,
            default_bg: None,
            scroll_total: 0,
            scroll_offset: 0,
            scroll_len: 0,
            viewport_active: true,
            alt_screen: false,
            app_cursor: false,
            bracketed_paste: false,
            mouse_tracking: false,
            focus_reporting: false,
            kitty_report_events: false,
            bell_seq: 0,
            clipboard_seq: 0,
            clipboard_text: None,
            vt_cursor_shape: None,
            cursor_viewport: None,
        }
    }
}

impl StyledScreen {
    /// Render the visible viewport rows into plain text, preserving column gaps
    /// and trimming trailing spaces per line.
    pub fn plain_text(&self) -> String {
        let mut out = String::new();
        for (i, row) in self.rows.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            let mut line = String::new();
            let mut cur_col: u16 = 0;
            for span in &row.spans {
                if span.col > cur_col {
                    for _ in 0..(span.col - cur_col) {
                        line.push(' ');
                    }
                }
                line.push_str(&span.text);
                cur_col = span.col.saturating_add(span.width);
            }
            out.push_str(line.trim_end_matches(' '));
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TermKey {
    Escape,
    Enter,
    Tab,
    Backspace,
    Space,
    Insert,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Pause,
    PrintScreen,
    ScrollLock,
    ContextMenu,
    Help,
    A,
    B,
    C,
    D,
    E,
    F,
    G,
    H,
    I,
    J,
    K,
    L,
    M,
    N,
    O,
    P,
    Q,
    R,
    S,
    T,
    U,
    V,
    W,
    X,
    Y,
    Z,
    Digit0,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit5,
    Digit6,
    Digit7,
    Digit8,
    Digit9,
    Backquote,
    Minus,
    Equal,
    BracketLeft,
    BracketRight,
    Backslash,
    Semicolon,
    Quote,
    Comma,
    Period,
    Slash,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    F13,
    F14,
    F15,
    F16,
    F17,
    F18,
    F19,
    F20,
    F21,
    F22,
    F23,
    F24,
    Numpad0,
    Numpad1,
    Numpad2,
    Numpad3,
    Numpad4,
    Numpad5,
    Numpad6,
    Numpad7,
    Numpad8,
    Numpad9,
    NumpadAdd,
    NumpadSubtract,
    NumpadMultiply,
    NumpadDivide,
    NumpadDecimal,
    NumpadEnter,
    NumpadEqual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum KeyAction {
    #[default]
    Press,
    Repeat,
    Release,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct KeyMods {
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub alt: bool,
    #[serde(default)]
    pub super_key: bool,
    #[serde(default)]
    pub caps_lock: bool,
    #[serde(default)]
    pub num_lock: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalKeyEvent {
    pub key: TermKey,
    #[serde(default)]
    pub action: KeyAction,
    #[serde(default)]
    pub mods: KeyMods,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utf8: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unshifted_codepoint: Option<char>,
    #[serde(default)]
    pub option_as_alt: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseAction {
    Press,
    Release,
    Motion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    WheelUp,
    WheelDown,
    Button4,
    Button5,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TerminalMouseEvent {
    pub action: MouseAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub button: Option<MouseButton>,
    #[serde(default)]
    pub mods: KeyMods,
    pub x_px: f32,
    pub y_px: f32,
    pub screen_width_px: u32,
    pub screen_height_px: u32,
    pub cell_width_px: u32,
    pub cell_height_px: u32,
    #[serde(default)]
    pub any_button_pressed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessKind {
    // The wire names stay `cursor_agent` and `open_code` for older clients; the
    // names users type are read as well.
    #[serde(alias = "cursor-agent")]
    CursorAgent,
    Claude,
    #[serde(alias = "opencode")]
    OpenCode,
    Grok,
    Agy,
    Pi,
    Devin,
    Shell,
    Codex,
    /// `claude` with a configuration directory, and so an account, of its own:
    /// `claude-work` uses `~/.claude-work`. Holds the whole name.
    ClaudeProfile(String),
    Custom(String),
}

fn is_claude_profile(name: &str) -> bool {
    name.strip_prefix("claude-").is_some_and(|profile| {
        (1..=64).contains(&profile.len())
            && profile
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    })
}

impl HarnessKind {
    pub fn as_str(&self) -> &str {
        match self {
            Self::CursorAgent => "cursor-agent",
            Self::Claude => "claude",
            Self::OpenCode => "opencode",
            Self::Grok => "grok",
            Self::Agy => "agy",
            Self::Pi => "pi",
            Self::Devin => "devin",
            Self::Shell => "shell",
            Self::Codex => "codex",
            Self::ClaudeProfile(s) => s.as_str(),
            Self::Custom(s) => s.as_str(),
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "cursor-agent" | "cursor_agent" | "cursor" | "agent" => Self::CursorAgent,
            "claude" => Self::Claude,
            "opencode" | "open_code" => Self::OpenCode,
            "grok" => Self::Grok,
            "agy" => Self::Agy,
            "pi" => Self::Pi,
            "devin" => Self::Devin,
            "shell" => Self::Shell,
            "codex" => Self::Codex,
            name if is_claude_profile(name) => Self::ClaudeProfile(name.to_string()),
            _ => Self::Custom(s.to_string()),
        }
    }

    /// The profile part of a [`Self::ClaudeProfile`] name. `None` for a name that
    /// must not become part of a path: the wire format accepts any string.
    pub fn claude_profile(&self) -> Option<&str> {
        match self {
            Self::ClaudeProfile(name) if is_claude_profile(name) => name.strip_prefix("claude-"),
            _ => None,
        }
    }

    /// Like [`Self::parse`] for a name a user typed: a program that is not a
    /// known harness must be given as a path, so that a misspelled name is
    /// refused instead of being run.
    pub fn parse_name(s: &str) -> crate::error::AibResult<Self> {
        match Self::parse(s) {
            Self::Custom(program) if !program.contains(std::path::is_separator) => {
                Err(crate::error::AibError::msg(format!(
                    "unknown harness `{program}` (expected shell, claude, claude-PROFILE, codex, \
                     opencode, grok, agy, pi, cursor-agent, or the path of a program, for example `./{program}`)"
                )))
            }
            kind => Ok(kind),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessSignal {
    Pause,
    Resume,
    Restart,
}

impl HarnessSignal {
    pub fn parse(s: &str) -> crate::error::AibResult<Self> {
        match s.to_ascii_lowercase().as_str() {
            "pause" => Ok(Self::Pause),
            "resume" => Ok(Self::Resume),
            "restart" => Ok(Self::Restart),
            _ => Err(crate::error::AibError::msg(format!(
                "unknown harness signal `{s}` (expected pause, resume, or restart)"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    #[default]
    Running,
    Paused,
    Exited,
    CrashLoop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentRestartPolicy {
    #[default]
    Never,
    OnFailure,
    Always,
}

impl AgentRestartPolicy {
    pub fn parse(s: &str) -> crate::error::AibResult<Self> {
        match s.to_ascii_lowercase().as_str() {
            "never" => Ok(Self::Never),
            "on_failure" | "on-failure" => Ok(Self::OnFailure),
            "always" => Ok(Self::Always),
            _ => Err(crate::error::AibError::msg(format!(
                "unknown restart policy `{s}` (expected never, on_failure, or always)"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitRef {
    pub head: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointGcResult {
    pub kept: usize,
    pub removed: usize,
    pub corrupt_removed: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct HarnessOpts {
    pub cwd: Option<String>,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cols: Option<u16>,
    pub rows: Option<u16>,
    #[serde(default)]
    pub agent_meta: AgentMeta,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct AgentMeta {
    pub harness: Option<HarnessKind>,
    pub label: Option<String>,
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default)]
    pub status: AgentStatus,
    #[serde(default)]
    pub restart_policy: AgentRestartPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_id: Option<String>,
    #[serde(default)]
    pub restart_count: u32,
}

/// Changes to a session's agent metadata. Only the fields that are present
/// are changed; `status` and `restart_count` belong to the daemon.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct AgentMetaPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<HarnessKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart_policy: Option<AgentRestartPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MailMessage {
    pub subject: String,
    pub body: String,
    #[serde(default)]
    pub from: Option<AgentAddr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_deliveries: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: SessionId,
    pub title: String,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pwd: Option<String>,
    pub cols: u16,
    pub rows: u16,
    pub alive: bool,
    pub harness: Option<HarnessKind>,
    pub created_at: String,
    #[serde(default)]
    pub agent_meta: AgentMeta,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckpointInfo {
    pub id: CheckpointId,
    pub session_id: SessionId,
    pub label: String,
    pub created_at: String,
    pub agent_meta: AgentMeta,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<GitRef>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MailEnvelope {
    pub id: String,
    pub to: AgentAddr,
    pub from: Option<AgentAddr>,
    pub subject: String,
    pub body: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_expires_at: Option<String>,
    #[serde(default)]
    pub delivery_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_deliveries: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dead_letter_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replayed_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replayed_to: Option<String>,
    /// When the message became a dead letter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dead_lettered_at: Option<String>,
}

/// Read-only mailbox queue counts and persistence health.
/// Never contains message bodies, subjects, or lease tokens.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailboxHealth {
    pub pending: usize,
    pub leased: usize,
    pub dead_letters: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oldest_pending_age_secs: Option<u64>,
    #[serde(default)]
    pub persistence_failures: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailReplayResult {
    pub source_id: String,
    pub dry_run: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replayed_id: Option<String>,
    pub to: AgentAddr,
    pub subject: String,
    #[serde(default)]
    pub already_replayed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub version: String,
    pub pid: u32,
    pub socket: String,
    pub tcp_listen: Option<String>,
    pub session_count: usize,
    pub uptime_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonHealth {
    /// Cannot be named `ok` because `CommandResult` uses `#[serde(tag = "ok")]`.
    pub healthy: bool,
    pub version: String,
    pub protocol: u32,
    pub pid: u32,
    pub uptime_secs: u64,
    pub socket: String,
    pub tcp_listen: Option<String>,
    pub sessions_total: usize,
    pub sessions_alive: usize,
    pub sessions_exited: usize,
    pub restored_sessions: usize,
    pub connections_active: usize,
    pub connections_limit: usize,
    pub journal_path: String,
    pub journal_ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_file: Option<String>,
    #[serde(default)]
    pub mailbox: MailboxHealth,
    /// Names only of inherited session-marker env vars scrubbed from child PTYs.
    #[serde(default)]
    pub scrubbed_env_markers: Vec<String>,
}

/// One entry of a batched `ScreensRead`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScreenRead {
    pub id: SessionId,
    pub mode: ScreenMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_generation: Option<u64>,
}

/// Result slot for one `ScreenRead`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ScreenSlot {
    /// Full screen payload.
    Screen {
        id: SessionId,
        text: String,
        cols: u16,
        rows: u16,
        cursor_col: u16,
        cursor_row: u16,
        cursor_visible: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        styled: Option<StyledScreen>,
        generation: u64,
    },
    /// Nothing changed since `since_generation`.
    Unchanged { id: SessionId, generation: u64 },
    /// Session no longer exists.
    Gone { id: SessionId },
}

/// UI / pointer interaction hints (GUI + TUI mouse).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiAction {
    ShowHelp,
    ContextMenu {
        session_id: Option<SessionId>,
        x: u16,
        y: u16,
    },
    DragSession {
        session_id: SessionId,
        target_index: usize,
    },
    DropPaths {
        session_id: SessionId,
        paths: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    DaemonStatus,
    /// Structured daemon health, session liveness, journal, and log report.
    DaemonHealth,
    /// Gracefully stop the daemon (sessions end; socket is removed).
    DaemonShutdown,
    Help,
    SessionCreate {
        cwd: String,
        cols: u16,
        rows: u16,
        shell: Option<String>,
    },
    SessionList,
    SessionAttach {
        id: SessionId,
    },
    SessionKill {
        id: SessionId,
    },
    SessionWrite {
        id: SessionId,
        /// UTF-8 or base64-ish raw; clients send plain UTF-8 text for keys.
        data: String,
    },
    SessionWriteBytes {
        id: SessionId,
        /// Base64-encoded raw PTY bytes.
        data_b64: String,
    },
    SessionReadScreen {
        id: SessionId,
        mode: ScreenMode,
        /// When set and the screen's generation still equals it, the daemon
        /// answers `ScreenUnchanged` instead of re-sending the payload.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since_generation: Option<u64>,
    },
    /// Read many screens in one round trip (one lock acquisition on the daemon).
    ScreensRead {
        reads: Vec<ScreenRead>,
    },
    /// Handshake: reports protocol/daemon version and readiness. Never needs a session.
    Hello {
        #[serde(default)]
        client: String,
    },
    SessionResize {
        id: SessionId,
        cols: u16,
        rows: u16,
        #[serde(default)]
        cell_width_px: u32,
        #[serde(default)]
        cell_height_px: u32,
    },
    SessionScroll {
        id: SessionId,
        action: ScrollAction,
    },
    SessionKey {
        id: SessionId,
        event: TerminalKeyEvent,
    },
    SessionMouse {
        id: SessionId,
        event: TerminalMouseEvent,
    },
    SessionPaste {
        id: SessionId,
        text: String,
    },
    SessionFocus {
        id: SessionId,
        focused: bool,
    },
    LayoutApply {
        layout: LayoutSpec,
    },
    LayoutSave {
        name: String,
    },
    LayoutLoad {
        name: String,
    },
    LayoutAuto {
        mode: AutoLayoutMode,
    },
    LayoutGet,
    CheckpointCreate {
        session_id: SessionId,
        label: String,
        agent_meta: AgentMeta,
    },
    CheckpointList {
        session_id: Option<SessionId>,
    },
    CheckpointRestore {
        checkpoint_id: CheckpointId,
    },
    CheckpointGc {
        max_per_session: usize,
        #[serde(default)]
        max_age_secs: Option<u64>,
    },
    MailboxSend {
        to: AgentAddr,
        msg: MailMessage,
    },
    MailboxRecv {
        agent: AgentAddr,
        wait_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lease_ms: Option<u64>,
    },
    MailboxAck {
        id: String,
        #[serde(default)]
        lease_token: Option<String>,
    },
    MailboxNack {
        id: String,
        #[serde(default)]
        lease_token: Option<String>,
        #[serde(default = "default_true")]
        requeue: bool,
    },
    MailboxDeadLetters {
        #[serde(default)]
        agent: Option<AgentAddr>,
        /// Page size (default 100, at most 500).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
        /// `next_cursor` of the previous page.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<String>,
    },
    /// Delete the dead letters of one recipient, or all of them.
    MailboxDeadLetterPurge {
        #[serde(default)]
        agent: Option<AgentAddr>,
    },
    MailboxDeadLetterReplay {
        id: String,
        #[serde(default)]
        dry_run: bool,
    },
    AgentList {
        #[serde(default)]
        group: Option<String>,
    },
    AgentMetaUpdate {
        id: SessionId,
        agent_meta: AgentMetaPatch,
    },
    SwarmLaunch {
        spec: crate::SwarmSpec,
    },
    HarnessSpawn {
        kind: HarnessKind,
        opts: HarnessOpts,
    },
    HarnessSignal {
        id: SessionId,
        signal: HarnessSignal,
    },
    HarnessList,
    Ui {
        action: UiAction,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "ok", rename_all = "snake_case")]
pub enum CommandResult {
    Empty,
    Help {
        text: String,
    },
    DaemonStatus(DaemonStatus),
    DaemonHealth(DaemonHealth),
    Session(SessionInfo),
    SessionList {
        sessions: Vec<SessionInfo>,
    },
    Screen {
        id: SessionId,
        text: String,
        cols: u16,
        rows: u16,
        /// 0-based cursor column within the active screen.
        #[serde(default)]
        cursor_col: u16,
        /// 0-based cursor row within the active screen.
        #[serde(default)]
        cursor_row: u16,
        /// DEC mode 25 — cursor visible.
        #[serde(default = "default_true")]
        cursor_visible: bool,
        /// Rich cell/style/scrollback snapshot when requested with `ScreenMode::Styled`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        styled: Option<StyledScreen>,
        /// Monotonic screen update generation for change detection.
        #[serde(default, skip_serializing_if = "is_zero_u64")]
        generation: u64,
    },
    /// The screen has not changed since the requested generation.
    ScreenUnchanged {
        id: SessionId,
        generation: u64,
    },
    Screens {
        items: Vec<ScreenSlot>,
    },
    Hello {
        protocol: u32,
        daemon_version: String,
        pid: u32,
        ready: bool,
    },
    /// The daemon is shedding load; retry after `retry_ms`.
    Busy {
        retry_ms: u64,
    },
    Layout(LayoutSpec),
    Checkpoint(CheckpointInfo),
    CheckpointList {
        checkpoints: Vec<CheckpointInfo>,
    },
    CheckpointGc(CheckpointGcResult),
    Mail(MailEnvelope),
    MailList {
        messages: Vec<MailEnvelope>,
        /// Present when more dead letters follow this page.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next_cursor: Option<String>,
    },
    MailPurged {
        removed: u64,
    },
    MailReplay(MailReplayResult),
    MailEmpty,
    HarnessList {
        harnesses: Vec<HarnessListEntry>,
    },
    UiAck {
        detail: String,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HarnessListEntry {
    pub kind: HarnessKind,
    pub available: bool,
    pub binary: Option<String>,
    /// False for detect-only adapters the daemon cannot launch yet.
    #[serde(default = "default_true")]
    pub spawnable: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harness_signal_parse_rejects_unknown() {
        assert_eq!(HarnessSignal::parse("pause").unwrap(), HarnessSignal::Pause);
        assert_eq!(
            HarnessSignal::parse("RESTART").unwrap(),
            HarnessSignal::Restart
        );
        assert!(HarnessSignal::parse("kill").is_err());
    }

    #[test]
    fn styled_screen_plain_text_preserves_columns_and_rows() {
        let screen = StyledScreen {
            rows: vec![
                StyledRow {
                    spans: vec![
                        StyledSpan {
                            col: 0,
                            width: 2,
                            text: "hi".into(),
                            fg: None,
                            bg: None,
                            flags: 0,
                        },
                        StyledSpan {
                            col: 5,
                            width: 2,
                            text: "字".into(),
                            fg: None,
                            bg: None,
                            flags: 0,
                        },
                        StyledSpan {
                            col: 7,
                            width: 1,
                            text: "!".into(),
                            fg: None,
                            bg: None,
                            flags: 0,
                        },
                    ],
                    wrapped: false,
                },
                StyledRow::default(),
                StyledRow {
                    spans: vec![StyledSpan {
                        col: 2,
                        width: 4,
                        text: "next".into(),
                        fg: None,
                        bg: None,
                        flags: 0,
                    }],
                    wrapped: false,
                },
            ],
            ..Default::default()
        };
        assert_eq!(screen.plain_text(), "hi   字!\n\n  next");
    }

    #[test]
    fn daemon_health_roundtrips_inside_tagged_command_result() {
        let r = CommandResult::DaemonHealth(DaemonHealth {
            healthy: true,
            version: "0.1.0".into(),
            protocol: crate::PROTOCOL_VERSION,
            pid: 1,
            uptime_secs: 2,
            socket: "/tmp/aibtermd.sock".into(),
            tcp_listen: None,
            sessions_total: 0,
            sessions_alive: 0,
            sessions_exited: 0,
            restored_sessions: 0,
            connections_active: 1,
            connections_limit: 256,
            journal_path: "/tmp/sessions.json".into(),
            journal_ok: true,
            journal_error: None,
            log_file: Some("/tmp/aibtermd.log".into()),
            mailbox: MailboxHealth {
                pending: 2,
                leased: 1,
                dead_letters: 3,
                oldest_pending_age_secs: Some(12),
                persistence_failures: 1,
            },
            scrubbed_env_markers: vec!["CODEX_THREAD_ID".into(), "TMUX".into()],
        });
        let json = serde_json::to_string(&r).unwrap();
        let back: CommandResult = serde_json::from_str(&json).unwrap();
        assert_eq!(back, r);

        // Legacy DaemonHealth without mailbox or scrubbed_env_markers still deserializes.
        let legacy_health: DaemonHealth = serde_json::from_str(
            r#"{"healthy":true,"version":"0.1.0","protocol":1,"pid":1,"uptime_secs":0,"socket":"/tmp/s","tcp_listen":null,"sessions_total":0,"sessions_alive":0,"sessions_exited":0,"restored_sessions":0,"connections_active":0,"connections_limit":10,"journal_path":"/tmp/j","journal_ok":true}"#,
        )
        .unwrap();
        assert_eq!(legacy_health.mailbox, MailboxHealth::default());
        assert!(legacy_health.scrubbed_env_markers.is_empty());
    }

    #[test]
    fn phase3_4_results_roundtrip_and_legacy_structs_deserialize() {
        let gc = CommandResult::CheckpointGc(CheckpointGcResult {
            kept: 4,
            removed: 2,
            corrupt_removed: 1,
        });
        let gc_back: CommandResult =
            serde_json::from_str(&serde_json::to_string(&gc).unwrap()).unwrap();
        assert_eq!(gc_back, gc);

        let list = CommandResult::MailList {
            messages: vec![],
            next_cursor: None,
        };
        let list_back: CommandResult =
            serde_json::from_str(&serde_json::to_string(&list).unwrap()).unwrap();
        assert_eq!(list_back, list);

        let legacy_meta: AgentMeta =
            serde_json::from_str(r#"{"harness":"claude","label":"w","notes":null}"#).unwrap();
        assert_eq!(legacy_meta.status, AgentStatus::Running);
        assert_eq!(legacy_meta.restart_policy, AgentRestartPolicy::Never);
        assert_eq!(legacy_meta.restart_count, 0);

        let sid = SessionId::new();
        let cid = CheckpointId::new();
        let legacy_cp: CheckpointInfo = serde_json::from_str(&format!(
            r#"{{"id":"{cid}","session_id":"{sid}","label":"old","created_at":"2026-01-01T00:00:00Z","agent_meta":{{}}}}"#
        ))
        .unwrap();
        assert!(legacy_cp.git_ref.is_none());

        let legacy_mail: MailEnvelope = serde_json::from_str(
            r#"{"id":"m1","to":"a","from":null,"subject":"s","body":"b","created_at":"2026-01-01T00:00:00Z"}"#,
        )
        .unwrap();
        assert_eq!(legacy_mail.delivery_count, 0);
        assert!(legacy_mail.lease_token.is_none());
        assert!(legacy_mail.replayed_from.is_none());
        assert!(legacy_mail.replayed_to.is_none());

        let replay = CommandResult::MailReplay(MailReplayResult {
            source_id: "src-1".into(),
            dry_run: false,
            replayed_id: Some("new-1".into()),
            to: AgentAddr::named("worker"),
            subject: "retry".into(),
            already_replayed: false,
        });
        let replay_json = serde_json::to_string(&replay).unwrap();
        let replay_back: CommandResult = serde_json::from_str(&replay_json).unwrap();
        assert_eq!(replay_back, replay);

        assert_eq!(
            AgentRestartPolicy::parse("on-failure").unwrap(),
            AgentRestartPolicy::OnFailure
        );
        assert!(AgentRestartPolicy::parse("bogus").is_err());
    }
}
