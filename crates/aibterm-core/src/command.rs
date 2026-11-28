use crate::ids::{AgentAddr, CheckpointId, SessionId};
use crate::layout::{AutoLayoutMode, LayoutSpec};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenMode {
    Plain,
    Summary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessKind {
    CursorAgent,
    Claude,
    OpenCode,
    Grok,
    Agy,
    Pi,
    Devin,
    Shell,
    Custom(String),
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
            Self::Custom(s) => s.as_str(),
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "cursor-agent" | "cursor" | "agent" => Self::CursorAgent,
            "claude" => Self::Claude,
            "opencode" => Self::OpenCode,
            "grok" => Self::Grok,
            "agy" => Self::Agy,
            "pi" => Self::Pi,
            "devin" => Self::Devin,
            "shell" => Self::Shell,
            other => Self::Custom(other.to_string()),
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct HarnessOpts {
    pub cwd: Option<String>,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cols: Option<u16>,
    pub rows: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct AgentMeta {
    pub harness: Option<HarnessKind>,
    pub label: Option<String>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MailMessage {
    pub subject: String,
    pub body: String,
    #[serde(default)]
    pub from: Option<AgentAddr>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: SessionId,
    pub title: String,
    pub cwd: String,
    pub cols: u16,
    pub rows: u16,
    pub alive: bool,
    pub harness: Option<HarnessKind>,
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckpointInfo {
    pub id: CheckpointId,
    pub session_id: SessionId,
    pub label: String,
    pub created_at: String,
    pub agent_meta: AgentMeta,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MailEnvelope {
    pub id: String,
    pub to: AgentAddr,
    pub from: Option<AgentAddr>,
    pub subject: String,
    pub body: String,
    pub created_at: String,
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
    },
    SessionResize {
        id: SessionId,
        cols: u16,
        rows: u16,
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
    MailboxSend {
        to: AgentAddr,
        msg: MailMessage,
    },
    MailboxRecv {
        agent: AgentAddr,
        wait_ms: Option<u64>,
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
    Session(SessionInfo),
    SessionList {
        sessions: Vec<SessionInfo>,
    },
    Screen {
        id: SessionId,
        text: String,
        cols: u16,
        rows: u16,
    },
    Layout(LayoutSpec),
    Checkpoint(CheckpointInfo),
    CheckpointList {
        checkpoints: Vec<CheckpointInfo>,
    },
    Mail(MailEnvelope),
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
}
