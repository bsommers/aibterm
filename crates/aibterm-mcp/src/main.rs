//! Minimal JSON-RPC MCP-style stdio server mapping tools → aibterm commands.
//!
//! Speaks newline-delimited JSON-RPC 2.0 on stdin/stdout (compatible with
//! common agent harness MCP adapters that expect tools/list + tools/call).

mod schema;

use aibterm_client::{Client, ConnectOpts};
use aibterm_core::*;
use anyhow::{Context, Result};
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
    let mut reader = BufReader::new(r);
    let mut line = Vec::new();

    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line).await? == 0 {
            break;
        }
        // A line that is not UTF-8 is a parse error, not the end of the server.
        let resp = match std::str::from_utf8(&line) {
            Ok(text) => handle_request_line(text.trim_end(), &mut client).await,
            Err(e) => Some(parse_error(e.to_string())),
        };
        if let Some(resp) = resp {
            write_json(&mut w, &resp).await?;
        }
    }
    Ok(())
}

fn parse_error(message: String) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": null,
        "error": { "code": -32700, "message": message }
    })
}

async fn handle_request_line(line: &str, client: &mut Option<Client>) -> Option<Value> {
    if line.trim().is_empty() {
        return None;
    }
    let req: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return Some(parse_error(e.to_string())),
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
        "properties": properties,
        "additionalProperties": false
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
                "cwd": { "type": "string", "minLength": 1, "description": "Working directory for the shell; a relative path is resolved against the MCP server's directory" },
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
                "to": { "type": "string", "maxLength": aibterm_core::MAIL_MAX_AGENT_NAME_BYTES, "description": "Recipient agent address (default \"broadcast\")" },
                "subject": { "type": "string", "maxLength": aibterm_core::MAIL_MAX_SUBJECT_BYTES, "description": "Message subject (at most 1 KiB)" },
                "body": { "type": "string", "maxLength": aibterm_core::MAIL_MAX_BODY_BYTES, "description": "Message body (at most 512 KiB)" },
                "ttl_secs": { "type": "integer", "minimum": 1, "description": "Message TTL in seconds (default and maximum 2592000, 30 days)" },
                "max_deliveries": { "type": "integer", "minimum": 1, "maximum": 4294967295u64, "description": "Optional max delivery attempts before dead-letter (default 3)" }
            }),
            &[],
        ),
        tool_def(
            "mailbox_recv",
            "Receive mailbox message (optionally leased)",
            json!({
                "agent": { "type": "string", "maxLength": aibterm_core::MAIL_MAX_AGENT_NAME_BYTES, "description": "Recipient agent address (default \"broadcast\")" },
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
                "agent": { "type": "string", "maxLength": aibterm_core::MAIL_MAX_AGENT_NAME_BYTES, "description": "Optional recipient agent filter" },
                "limit": { "type": "integer", "minimum": 1, "maximum": aibterm_core::DEAD_LETTER_PAGE_MAX, "description": "Page size (default 100)" },
                "after": { "type": "string", "description": "next_cursor of the previous page" }
            }),
            &[],
        ),
        tool_def(
            "mailbox_dead_letter_purge",
            "Delete dead-lettered mailbox messages",
            json!({
                "agent": { "type": "string", "maxLength": aibterm_core::MAIL_MAX_AGENT_NAME_BYTES, "description": "Only those of this recipient (default: all)" }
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
                "spec": swarm_spec_schema()
            }),
            &[],
        ),
        tool_def(
            "harness_spawn",
            "Spawn an AI harness",
            json!({
                "kind": { "type": "string", "description": "Harness kind (default \"shell\"): shell, claude, codex, opencode, grok, agy, pi, cursor-agent, or claude-PROFILE for the account in ~/.claude-PROFILE. \"cursor_agent\" and \"open_code\", as harness_list reports them, are accepted too" },
                "cwd": { "type": "string", "minLength": 1, "description": "Working directory for the harness (default: the MCP server's directory)" },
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

/// Schema of `swarm_launch`'s `spec`. Without it, serde would drop a misspelled
/// key and launch with the default instead.
/// The tool starts harnesses only, no other programs.
fn harness_name(name: &str) -> anyhow::Result<HarnessKind> {
    match HarnessKind::parse(name) {
        HarnessKind::Custom(_) | HarnessKind::Devin => anyhow::bail!(
            "`kind` must be one of shell, claude, claude-PROFILE, codex, opencode, grok, agy, pi, \
             cursor-agent"
        ),
        kind => Ok(kind),
    }
}

fn swarm_spec_schema() -> Value {
    let strings = json!({ "type": "array", "items": { "type": "string" } });
    let side = json!({ "type": "integer", "minimum": 1, "maximum": aibterm_core::MAX_TERM_CELLS });
    json!({
        "type": "object",
        "description": "SwarmSpec JSON object (alternative to toml)",
        "additionalProperties": false,
        "properties": {
            "name": { "type": "string" },
            "stagger_ms": { "type": "integer", "minimum": 0 },
            "layout": { "type": "string", "enum": ["tile", "stack", "grid"] },
            "agents": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["id"],
                    "properties": {
                        "id": { "type": "string" },
                        "harness": { "description": "Harness kind: \"shell\", \"claude\", \"codex\", \"opencode\", \"grok\", \"agy\", \"pi\" or \"cursor-agent\"; {\"claude_profile\": \"claude-NAME\"} for the account in ~/.claude-NAME" },
                        "role": { "type": "string" },
                        "group": { "type": "string" },
                        "parent": { "type": "string" },
                        "cwd": { "type": "string", "minLength": 1 },
                        "args": strings,
                        "env": {
                            "type": "array",
                            "items": { "type": "array", "items": { "type": "string" }, "minItems": 2, "maxItems": 2 }
                        },
                        "cols": side,
                        "rows": side,
                        "restart_policy": { "type": "string", "enum": ["never", "on_failure", "always"] },
                        "count": { "type": "integer", "minimum": 1 }
                    }
                }
            }
        }
    })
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

fn str_arg(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(str::to_string)
}

fn required_str(args: &Value, key: &str) -> Result<String> {
    str_arg(args, key).ok_or_else(|| anyhow::anyhow!("missing required argument `{key}`"))
}

fn uuid_arg<T>(args: &Value, key: &str) -> Result<T>
where
    T: std::str::FromStr<Err = uuid::Error>,
{
    required_str(args, key)?
        .parse()
        .map_err(|e: uuid::Error| anyhow::anyhow!("`{key}` must be a UUID: {e}"))
}

fn int_arg<T: TryFrom<u64>>(args: &Value, key: &str) -> Result<Option<T>> {
    args.get(key)
        .and_then(Value::as_u64)
        .map(|n| T::try_from(n).map_err(|_| anyhow::anyhow!("`{key}` is out of range (got {n})")))
        .transpose()
}

fn server_dir() -> Result<std::path::PathBuf> {
    std::env::current_dir().context("cannot read the MCP server's working directory")
}

/// The daemon has its own working directory, so a relative path must be resolved
/// here, where the caller's idea of "relative" holds.
fn absolute_dir(cwd: Option<String>) -> Result<String> {
    let path = match cwd {
        Some(cwd) if std::path::Path::new(&cwd).is_absolute() => return Ok(cwd),
        Some(cwd) => server_dir()?.join(cwd).components().collect(),
        None => server_dir()?,
    };
    path.into_os_string()
        .into_string()
        .map_err(|p| anyhow::anyhow!("working directory {p:?} is not valid UTF-8"))
}

/// Check `args` against the tool's advertised schema.
fn check_args(name: &str, args: &Value) -> Result<()> {
    let tools = tool_defs();
    let tool = tools
        .iter()
        .find(|t| t["name"] == name)
        .ok_or_else(|| anyhow::anyhow!("unknown tool: {name}"))?;
    schema::validate(&tool["inputSchema"], args, "").map_err(|e| anyhow::anyhow!("{e}"))
}

fn build_command(name: &str, args: &Value) -> Result<Command> {
    // A client may send `"arguments": null` for a tool that takes none.
    let none = json!({});
    let args = if args.is_null() { &none } else { args };
    check_args(name, args)?;
    let cmd = match name {
        "daemon_status" => Command::DaemonStatus,
        "daemon_health" => Command::DaemonHealth,
        "help" => Command::Help,
        "session_create" => Command::SessionCreate {
            cwd: absolute_dir(str_arg(args, "cwd"))?,
            cols: int_arg(args, "cols")?.unwrap_or(80),
            rows: int_arg(args, "rows")?.unwrap_or(24),
            shell: str_arg(args, "shell"),
        },
        "session_list" => Command::SessionList,
        "session_screen" => Command::SessionReadScreen {
            id: uuid_arg(args, "id")?,
            mode: ScreenMode::Plain,
            since_generation: None,
        },
        "session_write" => Command::SessionWrite {
            id: uuid_arg(args, "id")?,
            data: required_str(args, "data")?,
        },
        "session_kill" => Command::SessionKill {
            id: uuid_arg(args, "id")?,
        },
        "layout_get" => Command::LayoutGet,
        "layout_auto" => Command::LayoutAuto {
            mode: AutoLayoutMode::parse(args["mode"].as_str().unwrap_or("tile"))?,
        },
        "layout_save" => Command::LayoutSave {
            name: str_arg(args, "name").unwrap_or_else(|| "default".into()),
        },
        "layout_load" => Command::LayoutLoad {
            name: str_arg(args, "name").unwrap_or_else(|| "default".into()),
        },
        "checkpoint_create" => Command::CheckpointCreate {
            session_id: uuid_arg(args, "session_id")?,
            label: str_arg(args, "label").unwrap_or_else(|| "mcp".into()),
            agent_meta: AgentMeta::default(),
        },
        "checkpoint_list" => Command::CheckpointList {
            session_id: match args.get("session_id") {
                Some(_) => Some(uuid_arg(args, "session_id")?),
                None => None,
            },
        },
        "checkpoint_restore" => Command::CheckpointRestore {
            checkpoint_id: uuid_arg(args, "id")?,
        },
        "checkpoint_gc" => Command::CheckpointGc {
            max_per_session: int_arg(args, "max_per_session")?.unwrap_or(20),
            max_age_secs: int_arg(args, "max_age_secs")?,
        },
        "mailbox_send" => Command::MailboxSend {
            to: AgentAddr::named(str_arg(args, "to").unwrap_or_else(|| "broadcast".into())),
            msg: MailMessage {
                subject: str_arg(args, "subject").unwrap_or_default(),
                body: str_arg(args, "body").unwrap_or_default(),
                from: None,
                ttl_secs: int_arg(args, "ttl_secs")?,
                max_deliveries: int_arg(args, "max_deliveries")?,
            },
        },
        "mailbox_recv" => Command::MailboxRecv {
            agent: AgentAddr::named(str_arg(args, "agent").unwrap_or_else(|| "broadcast".into())),
            wait_ms: Some(int_arg(args, "wait_ms")?.unwrap_or(200)),
            lease_ms: int_arg(args, "lease_ms")?,
        },
        "mailbox_ack" => Command::MailboxAck {
            id: required_str(args, "id")?,
            lease_token: str_arg(args, "lease_token"),
        },
        "mailbox_nack" => Command::MailboxNack {
            id: required_str(args, "id")?,
            lease_token: str_arg(args, "lease_token"),
            requeue: args["requeue"].as_bool().unwrap_or(true),
        },
        "mailbox_dead_letters" => Command::MailboxDeadLetters {
            agent: str_arg(args, "agent").map(AgentAddr::named),
            limit: int_arg(args, "limit")?,
            after: str_arg(args, "after"),
        },
        "mailbox_dead_letter_purge" => Command::MailboxDeadLetterPurge {
            agent: str_arg(args, "agent").map(AgentAddr::named),
        },
        "mailbox_dead_letter_replay" => Command::MailboxDeadLetterReplay {
            id: required_str(args, "id")?,
            dry_run: args["dry_run"].as_bool().unwrap_or(false),
        },
        "agent_list" => Command::AgentList {
            group: str_arg(args, "group"),
        },
        "swarm_launch" => {
            let mut spec = if let Some(toml) = args["toml"].as_str() {
                SwarmSpec::from_toml_str(toml).map_err(|e| anyhow::anyhow!("`toml`: {e}"))?
            } else if let Some(obj) = args.get("spec") {
                serde_json::from_value::<SwarmSpec>(obj.clone()).context("`spec`")?
            } else {
                anyhow::bail!("either `toml` or `spec` is required")
            };
            for agent in &mut spec.agents {
                if let Some(cwd) = agent.cwd.take() {
                    agent.cwd = Some(absolute_dir(Some(cwd))?);
                }
            }
            Command::SwarmLaunch { spec }
        }
        "harness_spawn" => Command::HarnessSpawn {
            kind: harness_name(args["kind"].as_str().unwrap_or("shell"))?,
            opts: HarnessOpts {
                cwd: Some(absolute_dir(str_arg(args, "cwd"))?),
                agent_meta: AgentMeta {
                    agent_id: str_arg(args, "agent_id"),
                    group: str_arg(args, "group"),
                    role: str_arg(args, "role"),
                    parent: str_arg(args, "parent"),
                    restart_policy: args["restart_policy"]
                        .as_str()
                        .map(AgentRestartPolicy::parse)
                        .transpose()?
                        .unwrap_or_default(),
                    ..Default::default()
                },
                ..Default::default()
            },
        },
        "harness_signal" => Command::HarnessSignal {
            id: uuid_arg(args, "id")?,
            signal: HarnessSignal::parse(args["signal"].as_str().unwrap_or("restart"))?,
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
        assert_eq!(tools.len(), 28);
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
            .contains("`mode` must be one of"));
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
        assert_eq!(lines[1]["result"]["tools"].as_array().unwrap().len(), 28);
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

    fn build_err(name: &str, args: Value) -> String {
        build_command(name, &args).unwrap_err().to_string()
    }

    #[test]
    fn arguments_that_break_the_schema_are_named() {
        let sid = SessionId::new().to_string();
        for (name, args, expected) in [
            (
                "session_create",
                json!({ "cwd": 5 }),
                "`cwd` must be of type string",
            ),
            (
                "session_create",
                json!({ "cwd": "" }),
                "`cwd` must have at least 1",
            ),
            (
                "session_create",
                json!({ "cols": 1001 }),
                "`cols` must be at most 1000",
            ),
            (
                "session_create",
                json!({ "colums": 80 }),
                "unknown argument `colums`",
            ),
            (
                "session_write",
                json!({ "id": sid }),
                "missing required argument `data`",
            ),
            (
                "session_screen",
                json!({ "id": "junk" }),
                "`id` must be a UUID",
            ),
            (
                "session_list",
                json!([]),
                "`arguments` must be of type object",
            ),
            (
                "daemon_status",
                json!({ "x": 1 }),
                "unknown argument `x` (expected: none)",
            ),
            (
                "layout_auto",
                json!({ "mode": "spiral" }),
                "`mode` must be one of",
            ),
            (
                "mailbox_send",
                json!({ "to": null }),
                "`to` must be of type string (got null)",
            ),
            (
                "mailbox_send",
                json!({ "subject": "s".repeat(1025) }),
                "`subject` must have at most 1024",
            ),
            (
                "mailbox_dead_letters",
                json!({ "limit": 501 }),
                "`limit` must be at most 500",
            ),
            (
                "mailbox_recv",
                json!({ "lease_ms": 0 }),
                "`lease_ms` must be at least 1",
            ),
            (
                "mailbox_nack",
                json!({ "id": "a", "requeue": 1 }),
                "`requeue` must be of type boolean",
            ),
            (
                "checkpoint_create",
                json!({ "id": sid }),
                "missing required argument `session_id`",
            ),
            (
                "harness_spawn",
                json!({ "kind": "devin" }),
                "`kind` must be one of",
            ),
            (
                "swarm_launch",
                json!({ "spec": { "agents": [{ "id": "a", "restart_polcy": "always" }] } }),
                "unknown argument `spec.agents[0].restart_polcy`",
            ),
            (
                "swarm_launch",
                json!({ "spec": { "agents": [{ "id": "a", "count": 0 }] } }),
                "`spec.agents[0].count` must be at least 1",
            ),
            (
                "swarm_launch",
                json!({ "spec": { "agents": [{ "id": "a", "env": [["K"]] }] } }),
                "`spec.agents[0].env[0]` has the wrong number of items",
            ),
        ] {
            let err = build_err(name, args.clone());
            assert!(err.contains(expected), "{name} {args}: {err}");
        }
    }

    #[test]
    fn every_tool_accepts_its_documented_arguments() {
        let id = SessionId::new().to_string();
        let calls = [
            ("daemon_status", json!({})),
            ("daemon_health", Value::Null),
            ("help", json!({})),
            (
                "session_create",
                json!({ "cwd": "/", "cols": 80, "rows": 24, "shell": "/bin/sh" }),
            ),
            ("session_list", json!({})),
            ("session_screen", json!({ "id": id })),
            ("session_write", json!({ "id": id, "data": "ls\n" })),
            ("session_kill", json!({ "id": id })),
            ("layout_get", json!({})),
            ("layout_auto", json!({ "mode": "stack" })),
            ("layout_save", json!({ "name": "n" })),
            ("layout_load", json!({ "name": "n" })),
            (
                "checkpoint_create",
                json!({ "session_id": id, "label": "l" }),
            ),
            ("checkpoint_list", json!({ "session_id": id })),
            ("checkpoint_restore", json!({ "id": id })),
            (
                "checkpoint_gc",
                json!({ "max_per_session": 1, "max_age_secs": 1 }),
            ),
            (
                "mailbox_send",
                json!({ "to": "a", "subject": "s", "body": "b", "ttl_secs": 1, "max_deliveries": 1 }),
            ),
            (
                "mailbox_recv",
                json!({ "agent": "a", "wait_ms": 0, "lease_ms": 1 }),
            ),
            ("mailbox_ack", json!({ "id": id, "lease_token": "t" })),
            (
                "mailbox_nack",
                json!({ "id": id, "lease_token": "t", "requeue": false }),
            ),
            (
                "mailbox_dead_letters",
                json!({ "agent": "a", "limit": 500, "after": "1:2:x" }),
            ),
            ("mailbox_dead_letter_purge", json!({ "agent": "a" })),
            (
                "mailbox_dead_letter_replay",
                json!({ "id": id, "dry_run": true }),
            ),
            ("agent_list", json!({ "group": "g" })),
            (
                "swarm_launch",
                json!({ "toml": "[[agents]]\nid = \"a\"\n" }),
            ),
            (
                "swarm_launch",
                json!({ "spec": {
                "name": "s", "stagger_ms": 0, "layout": "grid",
                "agents": [{ "id": "a", "harness": "cursor_agent", "role": "r", "group": "g",
                    "parent": "p", "cwd": "/", "args": ["-l"], "env": [["K", "V"]],
                    "cols": 80, "rows": 24, "restart_policy": "on_failure", "count": 2 }]
            } }),
            ),
            (
                "harness_spawn",
                json!({ "kind": "cursor-agent", "cwd": "/", "agent_id": "a",
                "group": "g", "role": "r", "parent": "p", "restart_policy": "always" }),
            ),
            ("harness_spawn", json!({ "kind": "cursor_agent" })),
            ("harness_spawn", json!({ "kind": "open_code" })),
            ("harness_signal", json!({ "id": id, "signal": "pause" })),
            ("harness_list", json!({})),
        ];
        for (name, args) in &calls {
            build_command(name, args).unwrap_or_else(|e| panic!("{name} {args}: {e}"));
        }
        for tool in tool_defs() {
            let name = tool["name"].as_str().unwrap();
            for key in tool["inputSchema"]["properties"]
                .as_object()
                .unwrap()
                .keys()
            {
                assert!(
                    calls
                        .iter()
                        .any(|(n, a)| *n == name && a.get(key).is_some()),
                    "no accepted call covers {name}.{key}"
                );
            }
            assert!(calls.iter().any(|(n, _)| *n == name), "no call for {name}");
        }
    }

    #[test]
    fn tool_schemas_use_only_implemented_keywords() {
        fn walk(node: &Value, at: &str) {
            for (key, value) in node
                .as_object()
                .unwrap_or_else(|| panic!("{at}: not a schema"))
            {
                assert!(
                    schema::KEYWORDS.contains(&key.as_str()),
                    "{at}: keyword {key}"
                );
                match key.as_str() {
                    "type" => assert!(
                        ["object", "array", "string", "integer", "boolean"]
                            .iter()
                            .any(|t| value == t),
                        "{at}: type {value}"
                    ),
                    "properties" => {
                        assert_eq!(node["additionalProperties"], false, "{at}");
                        for (name, child) in value.as_object().unwrap() {
                            walk(child, &format!("{at}.{name}"));
                        }
                    }
                    "additionalProperties" => assert_eq!(value, false, "{at}"),
                    "items" => walk(value, &format!("{at}[]")),
                    _ => {}
                }
            }
        }
        for tool in tool_defs() {
            walk(&tool["inputSchema"], tool["name"].as_str().unwrap());
        }
    }

    #[test]
    fn working_directories_are_sent_absolute() {
        let here = std::env::current_dir().unwrap();
        let text = |p: &std::path::Path| p.to_str().unwrap().to_string();
        let session = |args| match build_command("session_create", &args).unwrap() {
            Command::SessionCreate { cwd, .. } => cwd,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            session(json!({ "cwd": "sub/dir" })),
            text(&here.join("sub/dir"))
        );
        assert_eq!(session(json!({ "cwd": "." })), text(&here));
        assert_eq!(session(json!({ "cwd": "/srv" })), "/srv");

        let harness = |args| match build_command("harness_spawn", &args).unwrap() {
            Command::HarnessSpawn { opts, .. } => opts.cwd,
            other => panic!("{other:?}"),
        };
        assert_eq!(harness(json!({})), Some(text(&here)));
        assert_eq!(
            harness(json!({ "cwd": "sub" })),
            Some(text(&here.join("sub")))
        );

        let toml = "[[agents]]\nid = \"a\"\ncwd = \"sub\"\n[[agents]]\nid = \"b\"\n";
        for args in [
            json!({ "toml": toml }),
            json!({ "spec": { "agents": [{ "id": "a", "cwd": "sub" }, { "id": "b" }] } }),
        ] {
            let Command::SwarmLaunch { spec } = build_command("swarm_launch", &args).unwrap()
            else {
                panic!("not a swarm launch");
            };
            assert_eq!(spec.agents[0].cwd, Some(text(&here.join("sub"))));
            assert_eq!(spec.agents[1].cwd, None);
        }
    }
}
