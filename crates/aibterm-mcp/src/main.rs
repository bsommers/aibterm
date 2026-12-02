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
    // Connect lazily-tolerant: a daemon that is still starting must not kill the bridge.
    let mut client: Option<Client> = connect(Duration::from_secs(10)).await.ok();
    let stdin = BufReader::new(tokio::io::stdin());
    let mut lines = stdin.lines();
    let mut stdout = tokio::io::stdout();

    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                write_json(
                    &mut stdout,
                    &json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":e.to_string()}}),
                )
                .await?;
                continue;
            }
        };
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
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
            "notifications/initialized" | "initialized" => continue,
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "tools": tool_defs() }
            }),
            "tools/call" => {
                let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                match call_tool(&mut client, name, args).await {
                    Ok(text) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [{ "type": "text", "text": text }]
                        }
                    }),
                    Err(e) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32000, "message": e.to_string() }
                    }),
                }
            }
            "ping" => json!({"jsonrpc":"2.0","id":id,"result":{}}),
            other => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("method not found: {other}") }
            }),
        };
        write_json(&mut stdout, &resp).await?;
    }
    Ok(())
}

async fn write_json(out: &mut tokio::io::Stdout, v: &Value) -> Result<()> {
    let mut s = serde_json::to_string(v)?;
    s.push('\n');
    out.write_all(s.as_bytes()).await?;
    out.flush().await?;
    Ok(())
}

fn tool_defs() -> Vec<Value> {
    [
        ("daemon_status", "Daemon status"),
        ("help", "aibterm help text"),
        ("session_create", "Create a shell session"),
        ("session_list", "List sessions"),
        ("session_screen", "Read session screen text"),
        ("session_write", "Write text to a session PTY"),
        ("session_kill", "Kill a session"),
        ("layout_auto", "Auto layout: tile|stack|grid"),
        ("layout_save", "Save named layout"),
        ("layout_load", "Load named layout"),
        ("checkpoint_create", "Checkpoint a session"),
        ("checkpoint_list", "List checkpoints"),
        ("checkpoint_restore", "Restore a checkpoint"),
        ("mailbox_send", "Send mailbox message"),
        ("mailbox_recv", "Receive mailbox message"),
        ("harness_spawn", "Spawn an AI harness"),
        ("harness_signal", "pause|resume|restart harness"),
        ("harness_list", "List harness adapters"),
    ]
    .into_iter()
    .map(|(name, desc)| {
        json!({
            "name": name,
            "description": desc,
            "inputSchema": { "type": "object", "properties": {} }
        })
    })
    .collect()
}

async fn connect(deadline: Duration) -> Result<Client> {
    let opts = ConnectOpts::default();
    if opts.tcp.is_none() {
        // Single-flight daemon start; harmless if one is already up.
        let _ = aibterm_client::daemon::ensure(&opts, deadline.min(Duration::from_secs(5))).await;
    }
    Client::connect_retry(opts, deadline).await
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
            | "help"
            | "session_list"
            | "session_screen"
            | "checkpoint_list"
            | "harness_list"
    )
}

/// Run a tool, transparently reconnecting if the daemon restarted. Mutating tools are
/// never replayed (the first attempt may have been applied); the next call just works.
async fn call_tool(client: &mut Option<Client>, name: &str, args: Value) -> Result<String> {
    if client.is_none() {
        *client = Some(connect(Duration::from_secs(10)).await?);
    }
    let first = dispatch_tool(client.as_mut().expect("connected"), name, args.clone()).await;
    match first {
        Err(e) if is_connection_error(&e) => {
            *client = connect(Duration::from_secs(10)).await.ok();
            if is_idempotent(name) {
                if let Some(c) = client.as_mut() {
                    return dispatch_tool(c, name, args).await;
                }
            }
            Err(e.context("daemon connection lost; reconnected for the next call"))
        }
        other => other,
    }
}

async fn dispatch_tool(client: &mut Client, name: &str, args: Value) -> Result<String> {
    let cmd = match name {
        "daemon_status" => Command::DaemonStatus,
        "help" => Command::Help,
        "session_create" => Command::SessionCreate {
            cwd: args
                .get("cwd")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| std::env::current_dir().unwrap().display().to_string()),
            cols: args.get("cols").and_then(|v| v.as_u64()).unwrap_or(80) as u16,
            rows: args.get("rows").and_then(|v| v.as_u64()).unwrap_or(24) as u16,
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
        "layout_auto" => Command::LayoutAuto {
            mode: match args.get("mode").and_then(|v| v.as_str()).unwrap_or("tile") {
                "stack" => AutoLayoutMode::Stack,
                "grid" => AutoLayoutMode::Grid,
                _ => AutoLayoutMode::Tile,
            },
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
            },
        },
        "mailbox_recv" => Command::MailboxRecv {
            agent: AgentAddr::named(
                args.get("agent")
                    .and_then(|v| v.as_str())
                    .unwrap_or("broadcast")
                    .to_string(),
            ),
            wait_ms: Some(200),
        },
        "harness_spawn" => Command::HarnessSpawn {
            kind: HarnessKind::parse(args.get("kind").and_then(|v| v.as_str()).unwrap_or("shell")),
            opts: HarnessOpts {
                cwd: args
                    .get("cwd")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                ..Default::default()
            },
        },
        "harness_signal" => Command::HarnessSignal {
            id: parse_id(args.get("id"))?,
            signal: match args
                .get("signal")
                .and_then(|v| v.as_str())
                .unwrap_or("restart")
            {
                "pause" => HarnessSignal::Pause,
                "resume" => HarnessSignal::Resume,
                _ => HarnessSignal::Restart,
            },
        },
        "harness_list" => Command::HarnessList,
        other => anyhow::bail!("unknown tool: {other}"),
    };
    let result = client.call(cmd).await?;
    Ok(serde_json::to_string_pretty(&result)?)
}

fn parse_id(v: Option<&Value>) -> Result<SessionId> {
    let s = v
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("id required"))?;
    Ok(s.parse()?)
}
