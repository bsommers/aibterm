//! Minimal JSON-RPC MCP-style stdio server mapping tools → aibterm commands.
//!
//! Speaks newline-delimited JSON-RPC 2.0 on stdin/stdout (compatible with
//! common agent harness MCP adapters that expect tools/list + tools/call).

use aibterm_client::{Client, ConnectOpts};
use aibterm_core::*;
use anyhow::Result;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[tokio::main]
async fn main() -> Result<()> {
    serve_io(tokio::io::stdin(), tokio::io::stdout()).await
}

async fn serve_io<R, W>(r: R, mut w: W) -> Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut client: Option<Client> = None;
    let mut lines = BufReader::new(r).lines();

    while let Some(line) = lines.next_line().await? {
        if let Some(resp) = handle_request_line(&line, &mut client).await {
            write_json(&mut w, &resp).await?;
        }
    }
    Ok(())
}

async fn handle_request_line(line: &str, client: &mut Option<Client>) -> Option<Value> {
    if line.trim().is_empty() {
        return None;
    }
    let req: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": { "code": -32700, "message": e.to_string() }
            }));
        }
    };
    let Some(id) = req.get("id").cloned() else {
        // JSON-RPC 2.0 notifications carry no `id` and must receive no response.
        return None;
    };
    let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
    if matches!(method, "notifications/initialized" | "initialized") {
        return None;
    }
    let params = req.get("params").cloned().unwrap_or(json!({}));

    let resp = match method {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "aibterm", "version": VERSION }
            }
        }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "tools": tool_defs() }
        }),
        "tools/call" => {
            let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            match call_tool(client, name, args).await {
                Ok(out) if out.is_error => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": out.text }],
                        "isError": true
                    }
                }),
                Ok(out) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": out.text }]
                    }
                }),
                Err(e) => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": e.to_string() }],
                        "isError": true
                    }
                }),
            }
        }
        "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
        other => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("method not found: {other}") }
        }),
    };
    Some(resp)
}

async fn write_json<W: tokio::io::AsyncWrite + Unpin>(out: &mut W, v: &Value) -> Result<()> {
    let mut s = serde_json::to_string(v)?;
    s.push('\n');
    out.write_all(s.as_bytes()).await?;
    out.flush().await?;
    Ok(())
}

fn tool_def(name: &str, desc: &str, properties: Value, required: &[&str]) -> Value {
    let mut schema = json!({
        "type": "object",
        "properties": properties
    });
    if !required.is_empty() {
        schema["required"] = json!(required);
    }
    json!({
        "name": name,
        "description": desc,
        "inputSchema": schema
    })
}

fn tool_defs() -> Vec<Value> {
    vec![
        tool_def("daemon_status", "Daemon status", json!({}), &[]),
        tool_def(
            "daemon_health",
            "Daemon health, session liveness, journal & log status",
            json!({}),
            &[],
        ),
        tool_def("help", "aibterm help text", json!({}), &[]),
        tool_def(
            "session_create",
            "Create a shell session",
            json!({
                "cwd": { "type": "string", "description": "Working directory for the shell" },
                "cols": { "type": "integer", "minimum": 1, "maximum": aibterm_core::MAX_TERM_CELLS, "description": "Initial columns (default 80)" },
                "rows": { "type": "integer", "minimum": 1, "maximum": aibterm_core::MAX_TERM_CELLS, "description": "Initial rows (default 24)" },
                "shell": { "type": "string", "description": "Shell binary path override" }
            }),
            &[],
        ),
        tool_def("session_list", "List sessions", json!({}), &[]),
        tool_def(
            "session_screen",
            "Read session screen text",
            json!({
                "id": { "type": "string", "description": "Session UUID" }
            }),
            &["id"],
        ),
        tool_def(
            "session_write",
            "Write text to a session PTY",
            json!({
                "id": { "type": "string", "description": "Session UUID" },
                "data": { "type": "string", "description": "UTF-8 text to write to PTY stdin" }
            }),
            &["id", "data"],
        ),
        tool_def(
            "session_kill",
            "Kill a session",
            json!({
                "id": { "type": "string", "description": "Session UUID" }
            }),
            &["id"],
        ),
        tool_def("layout_get", "Get current pane layout", json!({}), &[]),
        tool_def(
            "layout_auto",
            "Auto layout: tile|stack|grid",
            json!({
                "mode": { "type": "string", "enum": ["tile", "stack", "grid"], "description": "Layout mode (default tile)" }
            }),
            &[],
        ),
        tool_def(
            "layout_save",
            "Save named layout",
            json!({
                "name": { "type": "string", "description": "Layout name (default \"default\")" }
            }),
            &[],
        ),
        tool_def(
            "layout_load",
            "Load named layout",
            json!({
                "name": { "type": "string", "description": "Layout name (default \"default\")" }
            }),
            &[],
        ),
        tool_def(
            "checkpoint_create",
            "Checkpoint a session",
            json!({
                "session_id": { "type": "string", "description": "Session UUID" },
                "label": { "type": "string", "description": "Human-readable label (default \"mcp\")" }
            }),
            &["session_id"],
        ),
        tool_def(
            "checkpoint_list",
            "List checkpoints",
            json!({
                "session_id": { "type": "string", "description": "Optional session UUID filter" }
            }),
            &[],
        ),
        tool_def(
            "checkpoint_restore",
            "Restore a checkpoint (replays VT snapshot and resolves per-harness resume)",
            json!({
                "id": { "type": "string", "description": "Checkpoint UUID" }
            }),
            &["id"],
        ),
        tool_def(
            "checkpoint_gc",
            "Garbage-collect old, over-quota, and corrupt checkpoints",
            json!({
                "max_per_session": { "type": "integer", "minimum": 0, "maximum": 4294967295u64, "description": "Max checkpoints to keep per session (default 20)" },
                "max_age_secs": { "type": "integer", "minimum": 1, "description": "Optional max age in seconds" }
            }),
            &[],
        ),
        tool_def(
            "mailbox_send",
            "Send mailbox message",
            json!({
                "to": { "type": "string", "description": "Recipient agent address (default \"broadcast\")" },
                "subject": { "type": "string", "description": "Message subject" },
                "body": { "type": "string", "description": "Message body" },
                "ttl_secs": { "type": "integer", "minimum": 1, "description": "Optional message TTL in seconds" },
                "max_deliveries": { "type": "integer", "minimum": 1, "maximum": 4294967295u64, "description": "Optional max delivery attempts before dead-letter (default 3)" }
            }),
            &[],
        ),
        tool_def(
            "mailbox_recv",
            "Receive mailbox message (optionally leased)",
            json!({
                "agent": { "type": "string", "description": "Recipient agent address (default \"broadcast\")" },
                "wait_ms": { "type": "integer", "minimum": 0, "maximum": 30000, "description": "Long-poll duration in ms (0..30000, default 200)" },
                "lease_ms": { "type": "integer", "minimum": 1, "description": "Optional lease duration in ms; requires mailbox_ack or mailbox_nack" }
            }),
            &[],
        ),
        tool_def(
            "mailbox_ack",
            "Acknowledge and delete a leased mailbox message",
            json!({
                "id": { "type": "string", "description": "Message UUID" },
                "lease_token": { "type": "string", "description": "Lease token returned by mailbox_recv" }
            }),
            &["id"],
        ),
        tool_def(
            "mailbox_nack",
            "Negative-acknowledge a leased mailbox message (requeue or dead-letter)",
            json!({
                "id": { "type": "string", "description": "Message UUID" },
                "lease_token": { "type": "string", "description": "Lease token returned by mailbox_recv" },
                "requeue": { "type": "boolean", "description": "Requeue message if retries remain (default true)" }
            }),
            &["id"],
        ),
        tool_def(
            "mailbox_dead_letters",
            "List dead-lettered mailbox messages",
            json!({
                "agent": { "type": "string", "description": "Optional recipient agent filter" }
            }),
            &[],
        ),
        tool_def(
            "mailbox_dead_letter_replay",
            "Preview or replay a dead-lettered mailbox message by ID",
            json!({
                "id": { "type": "string", "description": "Dead-letter message UUID" },
                "dry_run": { "type": "boolean", "description": "Preview replay without mutating queues (default false)" }
            }),
            &["id"],
        ),
        tool_def(
            "agent_list",
            "List sessions with agent lifecycle metadata",
            json!({
                "group": { "type": "string", "description": "Optional swarm/group filter" }
            }),
            &[],
        ),
        tool_def(
            "swarm_launch",
            "Launch a multi-agent swarm from swarm.toml text or a SwarmSpec object",
            json!({
                "toml": { "type": "string", "description": "Inline swarm.toml content" },
                "spec": { "type": "object", "description": "SwarmSpec JSON object (alternative to toml)" }
            }),
            &[],
        ),
        tool_def(
            "harness_spawn",
            "Spawn an AI harness",
            json!({
                "kind": { "type": "string", "enum": ["shell", "cursor-agent", "claude", "opencode"], "description": "Harness kind (default \"shell\")" },
                "cwd": { "type": "string", "description": "Working directory for the harness" },
                "agent_id": { "type": "string", "description": "Optional logical agent id" },
                "group": { "type": "string", "description": "Optional agent group name" },
                "role": { "type": "string", "description": "Optional agent role" },
                "parent": { "type": "string", "description": "Optional parent agent id" },
                "restart_policy": { "type": "string", "enum": ["never", "on_failure", "always"], "description": "Restart policy (default \"never\")" }
            }),
            &[],
        ),
        tool_def(
            "harness_signal",
            "pause|resume|restart harness",
            json!({
                "id": { "type": "string", "description": "Session UUID" },
                "signal": { "type": "string", "enum": ["pause", "resume", "restart"], "description": "Signal to send (default \"restart\")" }
            }),
            &["id"],
        ),
        tool_def("harness_list", "List harness adapters", json!({}), &[]),
    ]
}

async fn connect(deadline: Duration) -> Result<Client> {
    let opts = ConnectOpts::default();
    if opts.tcp.is_none() {
        // Single-flight daemon start; harmless if one is already up.
        let _ = aibterm_client::daemon::ensure(&opts, deadline.min(Duration::from_secs(5))).await;
    }
    Client::connect_retry_as(opts, deadline, "mcp").await
}

fn is_connection_error(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<std::io::Error>().is_some()
            || c.downcast_ref::<aibterm_client::Busy>().is_some()
            || c.to_string().contains("daemon closed connection")
    })
}

/// Tools that are safe to repeat after a reconnect (pure reads).
fn is_idempotent(name: &str) -> bool {
    matches!(
        name,
        "daemon_status"
            | "daemon_health"
            | "help"
            | "session_list"
            | "session_screen"
            | "layout_get"
            | "checkpoint_list"
            | "mailbox_dead_letters"
            | "agent_list"
            | "harness_list"
    )
}

struct ToolOutput {
    text: String,
    is_error: bool,
}

/// Validate arguments before connecting, then run the tool with transparent reconnect
/// if the daemon restarted. Mutating tools are never replayed (the first attempt may
/// have been applied); the next call just works.
async fn call_tool(client: &mut Option<Client>, name: &str, args: Value) -> Result<ToolOutput> {
    let cmd = build_command(name, &args)?;
    if client.is_none() {
        *client = Some(connect(Duration::from_secs(10)).await?);
    }
    let first = dispatch_command(client.as_mut().expect("connected"), cmd).await;
    match first {
        Err(e) if is_connection_error(&e) => {
            *client = connect(Duration::from_secs(10)).await.ok();
            if is_idempotent(name) {
                if let Some(c) = client.as_mut() {
                    let retry_cmd = build_command(name, &args)?;
                    match dispatch_command(c, retry_cmd).await {
                        Ok(out) => return Ok(out),
                        Err(retry_err) => {
                            if is_connection_error(&retry_err) {
                                *client = None;
                            }
                            return Err(retry_err);
                        }
                    }
                }
            }
            if client.is_none() {
                Err(e.context("daemon connection lost; reconnect failed"))
            } else {
                Err(e.context("daemon connection lost; reconnected for the next call"))
            }
        }
        other => other,
    }
}

fn parse_opt_u64(args: &Value, key: &str, min: u64, max: u64) -> Result<Option<u64>> {
    let Some(v) = args.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let n = v
        .as_u64()
        .ok_or_else(|| anyhow::anyhow!("{key} must be an integer between {min} and {max}"))?;
    if n < min || n > max {
        anyhow::bail!("{key} must be between {min} and {max} (got {n})");
    }
    Ok(Some(n))
}

fn parse_opt_u16(args: &Value, key: &str, min: u16, max: u16) -> Result<Option<u16>> {
    parse_opt_u64(args, key, u64::from(min), u64::from(max))?
        .map(|n| u16::try_from(n).map_err(|_| anyhow::anyhow!("{key} out of range for u16")))
        .transpose()
}

fn parse_opt_u32(args: &Value, key: &str, min: u32, max: u32) -> Result<Option<u32>> {
    parse_opt_u64(args, key, u64::from(min), u64::from(max))?
        .map(|n| u32::try_from(n).map_err(|_| anyhow::anyhow!("{key} out of range for u32")))
        .transpose()
}

fn parse_opt_usize(args: &Value, key: &str, min: u64, max: u64) -> Result<Option<usize>> {
    parse_opt_u64(args, key, min, max)?
        .map(|n| usize::try_from(n).map_err(|_| anyhow::anyhow!("{key} out of range for usize")))
        .transpose()
}

fn parse_opt_bool(args: &Value, key: &str) -> Result<Option<bool>> {
    let Some(v) = args.get(key) else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    v.as_bool()
        .map(Some)
        .ok_or_else(|| anyhow::anyhow!("{key} must be a boolean"))
}

fn build_command(name: &str, args: &Value) -> Result<Command> {
    let cmd = match name {
        "daemon_status" => Command::DaemonStatus,
        "daemon_health" => Command::DaemonHealth,
        "help" => Command::Help,
        "session_create" => Command::SessionCreate {
            cwd: args
                .get("cwd")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| std::env::current_dir().unwrap().display().to_string()),
            cols: parse_opt_u16(args, "cols", 1, aibterm_core::MAX_TERM_CELLS)?.unwrap_or(80),
            rows: parse_opt_u16(args, "rows", 1, aibterm_core::MAX_TERM_CELLS)?.unwrap_or(24),
            shell: args
                .get("shell")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
        },
        "session_list" => Command::SessionList,
        "session_screen" => Command::SessionReadScreen {
            id: parse_id(args.get("id"))?,
            mode: ScreenMode::Plain,
            since_generation: None,
        },
        "session_write" => Command::SessionWrite {
            id: parse_id(args.get("id"))?,
            data: args
                .get("data")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        },
        "session_kill" => Command::SessionKill {
            id: parse_id(args.get("id"))?,
        },
        "layout_get" => Command::LayoutGet,
        "layout_auto" => Command::LayoutAuto {
            mode: AutoLayoutMode::parse(
                args.get("mode").and_then(|v| v.as_str()).unwrap_or("tile"),
            )?,
        },
        "layout_save" => Command::LayoutSave {
            name: args
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("default")
                .to_string(),
        },
        "layout_load" => Command::LayoutLoad {
            name: args
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("default")
                .to_string(),
        },
        "checkpoint_create" => Command::CheckpointCreate {
            session_id: parse_id(args.get("session_id").or_else(|| args.get("id")))?,
            label: args
                .get("label")
                .and_then(|v| v.as_str())
                .unwrap_or("mcp")
                .to_string(),
            agent_meta: AgentMeta::default(),
        },
        "checkpoint_list" => Command::CheckpointList {
            session_id: args
                .get("session_id")
                .and_then(|v| v.as_str())
                .map(|s| s.parse())
                .transpose()
                .map_err(|e: uuid::Error| anyhow::anyhow!(e))?,
        },
        "checkpoint_restore" => Command::CheckpointRestore {
            checkpoint_id: args
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("id required"))?
                .parse()
                .map_err(|e: uuid::Error| anyhow::anyhow!(e))?,
        },
        "checkpoint_gc" => Command::CheckpointGc {
            max_per_session: parse_opt_usize(args, "max_per_session", 0, u64::from(u32::MAX))?
                .unwrap_or(20),
            max_age_secs: parse_opt_u64(args, "max_age_secs", 1, u64::MAX)?,
        },
        "mailbox_send" => Command::MailboxSend {
            to: AgentAddr::named(
                args.get("to")
                    .and_then(|v| v.as_str())
                    .unwrap_or("broadcast")
                    .to_string(),
            ),
            msg: MailMessage {
                subject: args
                    .get("subject")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                body: args
                    .get("body")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                from: None,
                ttl_secs: parse_opt_u64(args, "ttl_secs", 1, u64::MAX)?,
                max_deliveries: parse_opt_u32(args, "max_deliveries", 1, u32::MAX)?,
            },
        },
        "mailbox_recv" => Command::MailboxRecv {
            agent: AgentAddr::named(
                args.get("agent")
                    .and_then(|v| v.as_str())
                    .unwrap_or("broadcast")
                    .to_string(),
            ),
            wait_ms: Some(parse_opt_u64(args, "wait_ms", 0, 30_000)?.unwrap_or(200)),
            lease_ms: parse_opt_u64(args, "lease_ms", 1, u64::MAX)?,
        },
        "mailbox_ack" => Command::MailboxAck {
            id: args
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("id required"))?
                .to_string(),
            lease_token: args
                .get("lease_token")
                .and_then(|v| v.as_str())
                .map(str::to_string),
        },
        "mailbox_nack" => Command::MailboxNack {
            id: args
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("id required"))?
                .to_string(),
            lease_token: args
                .get("lease_token")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            requeue: parse_opt_bool(args, "requeue")?.unwrap_or(true),
        },
        "mailbox_dead_letters" => Command::MailboxDeadLetters {
            agent: args
                .get("agent")
                .and_then(|v| v.as_str())
                .map(AgentAddr::named),
        },
        "mailbox_dead_letter_replay" => Command::MailboxDeadLetterReplay {
            id: args
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("id required"))?
                .to_string(),
            dry_run: parse_opt_bool(args, "dry_run")?.unwrap_or(false),
        },
        "agent_list" => Command::AgentList {
            group: args
                .get("group")
                .and_then(|v| v.as_str())
                .map(str::to_string),
        },
        "swarm_launch" => {
            let spec = if let Some(toml) = args.get("toml").and_then(|v| v.as_str()) {
                SwarmSpec::from_toml_str(toml).map_err(|e| anyhow::anyhow!("{e}"))?
            } else if let Some(obj) = args.get("spec") {
                serde_json::from_value::<SwarmSpec>(obj.clone())?
            } else {
                anyhow::bail!("either `toml` or `spec` is required")
            };
            Command::SwarmLaunch { spec }
        }
        "harness_spawn" => Command::HarnessSpawn {
            kind: HarnessKind::parse(args.get("kind").and_then(|v| v.as_str()).unwrap_or("shell")),
            opts: HarnessOpts {
                cwd: args
                    .get("cwd")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                agent_meta: AgentMeta {
                    agent_id: args
                        .get("agent_id")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    group: args
                        .get("group")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    role: args
                        .get("role")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    parent: args
                        .get("parent")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                    restart_policy: args
                        .get("restart_policy")
                        .and_then(|v| v.as_str())
                        .map(AgentRestartPolicy::parse)
                        .transpose()
                        .map_err(|e| anyhow::anyhow!("{e}"))?
                        .unwrap_or_default(),
                    ..Default::default()
                },
                ..Default::default()
            },
        },
        "harness_signal" => Command::HarnessSignal {
            id: parse_id(args.get("id"))?,
            signal: HarnessSignal::parse(
                args.get("signal")
                    .and_then(|v| v.as_str())
                    .unwrap_or("restart"),
            )?,
        },
        "harness_list" => Command::HarnessList,
        other => anyhow::bail!("unknown tool: {other}"),
    };
    Ok(cmd)
}

async fn dispatch_command(client: &mut Client, cmd: Command) -> Result<ToolOutput> {
    let result = client.call(cmd).await?;
    let is_error = matches!(result, CommandResult::Error { .. });
    Ok(ToolOutput {
        text: serde_json::to_string_pretty(&result)?,
        is_error,
    })
}

#[cfg(test)]
async fn dispatch_tool(client: &mut Client, name: &str, args: Value) -> Result<ToolOutput> {
    let cmd = build_command(name, &args)?;
    dispatch_command(client, cmd).await
}

fn parse_id(v: Option<&Value>) -> Result<SessionId> {
    let s = v
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("id required"))?;
    Ok(s.parse()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documented_tool_arguments_match_discovery() {
        let reference = include_str!("../../../docs/interfaces.md");
        for tool in tool_defs() {
            let schema = &tool["inputSchema"];
            let name = tool["name"].as_str().unwrap();
            let required = schema["required"].as_array().into_iter().flatten();
            let mut optional = Vec::new();
            let mut mandatory = Vec::new();
            for key in schema["properties"].as_object().unwrap().keys() {
                if required.clone().any(|field| field == key.as_str()) {
                    mandatory.push(key.as_str());
                } else {
                    optional.push(key.as_str());
                }
            }
            let prefix = format!("| `{name}` |");
            let row = reference
                .lines()
                .find(|line| line.starts_with(&prefix))
                .unwrap_or_else(|| panic!("missing tool {name}"));
            for (column, mut expected) in [(2, mandatory), (3, optional)] {
                let mut fields: Vec<_> = row
                    .split('|')
                    .nth(column)
                    .unwrap()
                    .split('`')
                    .skip(1)
                    .step_by(2)
                    .collect();
                fields.sort_unstable();
                expected.sort_unstable();
                assert_eq!(fields, expected, "{name} column {column}");
            }
        }
    }

    #[tokio::test]
    async fn initialize_and_tools_list_work_without_daemon() {
        let mut client = None;
        let init = handle_request_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            &mut client,
        )
        .await
        .expect("initialize response");
        assert_eq!(init["id"], 1);
        assert_eq!(init["result"]["serverInfo"]["name"], "aibterm");

        let list = handle_request_line(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
            &mut client,
        )
        .await
        .expect("tools/list response");
        let tools = list["result"]["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 27);
        assert!(tools.iter().any(|t| t["name"] == "layout_get"));
        assert!(tools.iter().any(|t| t["name"] == "daemon_health"));
        assert!(tools.iter().any(|t| t["name"] == "checkpoint_gc"));
        assert!(tools.iter().any(|t| t["name"] == "mailbox_ack"));
        assert!(tools.iter().any(|t| t["name"] == "mailbox_nack"));
        assert!(tools.iter().any(|t| t["name"] == "mailbox_dead_letters"));
        assert!(tools
            .iter()
            .any(|t| t["name"] == "mailbox_dead_letter_replay"));
        assert!(tools.iter().any(|t| t["name"] == "agent_list"));
        assert!(tools.iter().any(|t| t["name"] == "swarm_launch"));
        for tool in tools {
            assert_eq!(tool["inputSchema"]["type"], "object");
            assert!(tool["inputSchema"]["properties"].is_object());
        }
        let screen = tools
            .iter()
            .find(|t| t["name"] == "session_screen")
            .unwrap();
        assert_eq!(screen["inputSchema"]["required"], json!(["id"]));
        let write = tools.iter().find(|t| t["name"] == "session_write").unwrap();
        assert_eq!(write["inputSchema"]["required"], json!(["id", "data"]));
    }

    #[tokio::test]
    async fn notifications_without_id_emit_nothing() {
        let mut client = None;
        assert!(handle_request_line(
            r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{}}"#,
            &mut client,
        )
        .await
        .is_none());
        assert!(handle_request_line(
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            &mut client,
        )
        .await
        .is_none());
        assert!(handle_request_line("   ", &mut client).await.is_none());
    }

    #[tokio::test]
    async fn tool_validation_errors_return_is_error_true() {
        let (io, _peer) = tokio::io::duplex(256);
        let (r, w) = tokio::io::split(io);
        // Unknown tool & invalid enum fail inside dispatch_tool before touching the stream.
        let mut client = Some(Client::from_io(Box::new(r), Box::new(w), None));

        let unknown = handle_request_line(
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"bogus","arguments":{}}}"#,
            &mut client,
        )
        .await
        .unwrap();
        assert!(unknown.get("error").is_none());
        assert_eq!(unknown["result"]["isError"], true);
        assert!(unknown["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("unknown tool"));

        let bad_mode = handle_request_line(
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"layout_auto","arguments":{"mode":"tabs"}}}"#,
            &mut client,
        )
        .await
        .unwrap();
        assert!(bad_mode.get("error").is_none());
        assert_eq!(bad_mode["result"]["isError"], true);
        assert!(bad_mode["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("unknown layout mode"));
    }

    #[tokio::test]
    async fn ping_and_unknown_method() {
        let mut client = None;
        let ping = handle_request_line(r#"{"jsonrpc":"2.0","id":5,"method":"ping"}"#, &mut client)
            .await
            .unwrap();
        assert_eq!(ping["result"], json!({}));

        let missing = handle_request_line(
            r#"{"jsonrpc":"2.0","id":6,"method":"resources/list"}"#,
            &mut client,
        )
        .await
        .unwrap();
        assert_eq!(missing["error"]["code"], -32601);
    }

    #[tokio::test]
    async fn serve_io_handles_session_stream_and_parse_error() {
        let input = [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
            "{bad",
            r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#,
        ]
        .join("\n")
            + "\n";
        let mut out = Vec::new();
        serve_io(std::io::Cursor::new(input.into_bytes()), &mut out)
            .await
            .unwrap();

        let lines: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).expect("valid json response"))
            .collect();
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0]["id"], 1);
        assert_eq!(lines[0]["result"]["serverInfo"]["name"], "aibterm");
        assert_eq!(lines[1]["id"], 2);
        assert_eq!(lines[1]["result"]["tools"].as_array().unwrap().len(), 27);
        assert_eq!(lines[2]["error"]["code"], -32700);
        assert_eq!(lines[3]["id"], 3);
        assert_eq!(lines[3]["result"], json!({}));
    }

    #[tokio::test]
    async fn dispatch_tool_roundtrips_mock_daemon_and_flags_daemon_errors() {
        let (client_io, server_io) = tokio::io::duplex(4096);
        let mock = tokio::spawn(async move {
            let (sr, mut sw) = tokio::io::split(server_io);
            let mut lines = BufReader::new(sr).lines();
            let mut count = 0;
            while let Some(line) = lines.next_line().await.unwrap() {
                let req: Request = decode_line(line.as_bytes()).unwrap();
                count += 1;
                let result = match (count, req.cmd) {
                    (1, Command::DaemonStatus) => CommandResult::DaemonStatus(DaemonStatus {
                        version: VERSION.into(),
                        pid: 42,
                        socket: "/tmp/mock.sock".into(),
                        tcp_listen: None,
                        session_count: 0,
                        uptime_secs: 5,
                    }),
                    (2, Command::DaemonHealth) => CommandResult::DaemonHealth(DaemonHealth {
                        healthy: true,
                        version: VERSION.into(),
                        protocol: PROTOCOL_VERSION,
                        pid: 42,
                        uptime_secs: 5,
                        socket: "/tmp/mock.sock".into(),
                        tcp_listen: None,
                        sessions_total: 1,
                        sessions_alive: 1,
                        sessions_exited: 0,
                        restored_sessions: 0,
                        connections_active: 1,
                        connections_limit: 256,
                        journal_path: "/tmp/sessions.json".into(),
                        journal_ok: true,
                        journal_error: None,
                        log_file: Some("/tmp/aibtermd.log".into()),
                        mailbox: MailboxHealth::default(),
                        scrubbed_env_markers: vec![],
                    }),
                    (3, Command::LayoutGet) => CommandResult::Layout(LayoutSpec::default()),
                    _ => CommandResult::Error {
                        message: "denied".into(),
                    },
                };
                let resp = Response::ok(req.id, result);
                sw.write_all(&encode_line(&resp).unwrap()).await.unwrap();
                sw.flush().await.unwrap();
                if count == 4 {
                    break;
                }
            }
        });

        let (cr, cw) = tokio::io::split(client_io);
        let mut client = Client::from_io(Box::new(cr), Box::new(cw), None);

        let status = dispatch_tool(&mut client, "daemon_status", json!({}))
            .await
            .unwrap();
        assert!(!status.is_error);
        assert!(status.text.contains("42"));

        let health = dispatch_tool(&mut client, "daemon_health", json!({}))
            .await
            .unwrap();
        assert!(!health.is_error);
        assert!(health.text.contains("journal_ok"));

        let layout = dispatch_tool(&mut client, "layout_get", json!({}))
            .await
            .unwrap();
        assert!(!layout.is_error);

        let denied = dispatch_tool(&mut client, "session_list", json!({}))
            .await
            .unwrap();
        assert!(denied.is_error);
        assert!(denied.text.contains("denied"));

        let bad_sig = dispatch_tool(
            &mut client,
            "harness_signal",
            json!({ "id": SessionId::new().to_string(), "signal": "explode" }),
        )
        .await;
        assert!(bad_sig.is_err());

        mock.await.unwrap();
    }

    #[tokio::test]
    async fn invalid_numeric_args_fail_before_contacting_daemon() {
        let mut client = None;
        let cases = [
            ("session_create", json!({ "cols": 0 })),
            ("session_create", json!({ "cols": 65536 })),
            ("session_create", json!({ "cols": -1 })),
            ("session_create", json!({ "cols": 80.5 })),
            ("session_create", json!({ "cols": "80" })),
            ("session_create", json!({ "rows": 0 })),
            ("session_create", json!({ "rows": 65536 })),
            ("session_create", json!({ "rows": -2 })),
            ("session_create", json!({ "rows": 24.5 })),
            ("mailbox_send", json!({ "max_deliveries": 0 })),
            ("mailbox_send", json!({ "max_deliveries": 4294967296u64 })),
            ("mailbox_send", json!({ "max_deliveries": -1 })),
            ("mailbox_send", json!({ "max_deliveries": 1.5 })),
            ("mailbox_send", json!({ "ttl_secs": 0 })),
            ("mailbox_send", json!({ "ttl_secs": -1 })),
            ("mailbox_send", json!({ "ttl_secs": 2.5 })),
            ("mailbox_recv", json!({ "wait_ms": 30001 })),
            ("mailbox_recv", json!({ "wait_ms": -1 })),
            ("mailbox_recv", json!({ "wait_ms": 10.5 })),
            ("mailbox_recv", json!({ "lease_ms": 0 })),
            ("mailbox_recv", json!({ "lease_ms": -5 })),
            ("mailbox_recv", json!({ "lease_ms": 1.5 })),
            ("checkpoint_gc", json!({ "max_per_session": 4294967296u64 })),
            ("checkpoint_gc", json!({ "max_per_session": -1 })),
            ("checkpoint_gc", json!({ "max_per_session": 2.5 })),
            ("checkpoint_gc", json!({ "max_age_secs": 0 })),
            ("checkpoint_gc", json!({ "max_age_secs": -1 })),
            ("checkpoint_gc", json!({ "max_age_secs": 1.5 })),
            ("mailbox_nack", json!({ "id": "abc", "requeue": "yes" })),
            (
                "mailbox_dead_letter_replay",
                json!({ "id": "abc", "dry_run": "yes" }),
            ),
        ];

        for (i, (name, args)) in cases.iter().enumerate() {
            let req = json!({
                "jsonrpc": "2.0",
                "id": i + 1,
                "method": "tools/call",
                "params": { "name": name, "arguments": args }
            })
            .to_string();
            let resp = handle_request_line(&req, &mut client).await.unwrap();
            assert_eq!(resp["result"]["isError"], true, "{name} {args}");
            assert!(
                client.is_none(),
                "must not connect to daemon for invalid {name} {args}"
            );
        }

        // Valid boundaries succeed in build_command.
        assert!(build_command("session_create", &json!({ "cols": 1, "rows": 1000 })).is_ok());
        assert!(build_command("session_create", &json!({ "cols": 1001 })).is_err());
        assert!(build_command(
            "mailbox_send",
            &json!({ "ttl_secs": 1, "max_deliveries": 4294967295u64 })
        )
        .is_ok());
        assert!(build_command("mailbox_recv", &json!({ "wait_ms": 0, "lease_ms": 1 })).is_ok());
        assert!(build_command("mailbox_recv", &json!({ "wait_ms": 30000 })).is_ok());
        assert!(build_command("checkpoint_gc", &json!({ "max_per_session": 0 })).is_ok());
        assert!(build_command(
            "checkpoint_gc",
            &json!({ "max_per_session": 4294967295u64 })
        )
        .is_ok());
    }

    #[tokio::test]
    async fn mcp_daemon_wire_error_recovers_on_next_call() {
        let (client_io, server_io) = tokio::io::duplex(4096);
        let mock = tokio::spawn(async move {
            let (sr, mut sw) = tokio::io::split(server_io);
            let mut lines = BufReader::new(sr).lines();
            let mut count = 0;
            while let Some(line) = lines.next_line().await.unwrap() {
                let req: Request = decode_line(line.as_bytes()).unwrap();
                count += 1;
                let result = match (count, req.cmd) {
                    (1, Command::MailboxSend { .. }) => CommandResult::Error {
                        message: "ttl_secs exceeds supported timestamp range".into(),
                    },
                    (2, Command::DaemonStatus) => CommandResult::DaemonStatus(DaemonStatus {
                        version: VERSION.into(),
                        pid: 99,
                        socket: "/tmp/mock.sock".into(),
                        tcp_listen: None,
                        session_count: 0,
                        uptime_secs: 1,
                    }),
                    other => panic!("unexpected request: {other:?}"),
                };
                let resp = Response::ok(req.id, result);
                sw.write_all(&encode_line(&resp).unwrap()).await.unwrap();
                sw.flush().await.unwrap();
                if count == 2 {
                    break;
                }
            }
        });

        let (cr, cw) = tokio::io::split(client_io);
        let mut client = Some(Client::from_io(Box::new(cr), Box::new(cw), None));

        let err_resp = handle_request_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"mailbox_send","arguments":{"ttl_secs":300000000000000}}}"#,
            &mut client,
        )
        .await
        .unwrap();
        assert_eq!(err_resp["result"]["isError"], true);
        assert!(err_resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("ttl_secs"));

        let ok_resp = handle_request_line(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"daemon_status","arguments":{}}}"#,
            &mut client,
        )
        .await
        .unwrap();
        assert!(ok_resp["result"].get("isError").is_none());
        assert!(ok_resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("99"));

        mock.await.unwrap();
    }
}
