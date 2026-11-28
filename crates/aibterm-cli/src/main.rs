use aibterm_client::{ssh_tunnel_command, Client, ConnectOpts};
use aibterm_core::*;
use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::Stdio;

#[derive(Parser, Debug)]
#[command(
    name = "aibterm",
    about = "AI-aware terminal control plane",
    long_about = help_text(),
    disable_help_subcommand = true
)]
struct Cli {
    #[arg(long, env = "AIBTERM_SOCK")]
    socket: Option<PathBuf>,
    #[arg(long, env = "AIBTERM_TCP")]
    tcp: Option<String>,
    #[arg(long, env = "AIBTERM_TOKEN")]
    token: Option<String>,
    #[command(subcommand)]
    cmd: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Print help (same as built-in help screen)
    Help,
    /// Daemon helpers
    Daemon {
        #[command(subcommand)]
        action: DaemonCmd,
    },
    /// Session commands
    Session {
        #[command(subcommand)]
        action: SessionCmd,
    },
    /// Layout commands
    Layout {
        #[command(subcommand)]
        action: LayoutCmd,
    },
    /// Checkpoint commands
    Checkpoint {
        #[command(subcommand)]
        action: CheckpointCmd,
    },
    /// Mailbox
    Mail {
        #[command(subcommand)]
        action: MailCmd,
    },
    /// Harness adapters
    Harness {
        #[command(subcommand)]
        action: HarnessCmd,
    },
    /// Daemon status
    Status,
    /// Open TUI (exec aibterm-tui if on PATH, else hint)
    Tui,
    /// Open GUI
    Gui,
    /// Remote SSH tunnel helper
    Remote {
        #[command(subcommand)]
        action: RemoteCmd,
    },
}

#[derive(Subcommand, Debug)]
enum DaemonCmd {
    /// Start aibtermd in background
    Start {
        #[arg(long)]
        listen: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
enum SessionCmd {
    Create {
        #[arg(long)]
        cwd: Option<PathBuf>,
        #[arg(long, default_value_t = 80)]
        cols: u16,
        #[arg(long, default_value_t = 24)]
        rows: u16,
        #[arg(long)]
        shell: Option<String>,
    },
    List,
    Kill { id: String },
    Screen { id: String },
    Write { id: String, text: String },
}

#[derive(Subcommand, Debug)]
enum LayoutCmd {
    Get,
    Auto { mode: String },
    Save { name: String },
    Load { name: String },
}

#[derive(Subcommand, Debug)]
enum CheckpointCmd {
    Create {
        id: String,
        #[arg(long)]
        label: String,
    },
    List {
        #[arg(long)]
        session: Option<String>,
    },
    Restore { id: String },
}

#[derive(Subcommand, Debug)]
enum MailCmd {
    Send {
        to: String,
        #[arg(long)]
        subject: String,
        #[arg(long)]
        body: String,
    },
    Recv {
        agent: String,
    },
}

#[derive(Subcommand, Debug)]
enum HarnessCmd {
    List,
    Spawn {
        kind: String,
        #[arg(long)]
        cwd: Option<PathBuf>,
    },
    Signal {
        id: String,
        signal: String,
    },
}

#[derive(Subcommand, Debug)]
enum RemoteCmd {
    /// ssh -N -L local:7422 → remote 127.0.0.1:7422
    Ssh {
        user_host: String,
        #[arg(long, default_value_t = 7422)]
        local_port: u16,
        #[arg(long, default_value_t = 7422)]
        remote_port: u16,
        /// After tunnel is up, run a local aibterm subcommand via TCP
        #[arg(long)]
        run_status: bool,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let opts = ConnectOpts {
        unix: cli.socket,
        tcp: cli.tcp,
        auth_token: cli.token,
    };

    match cli.cmd {
        Commands::Help => {
            println!("{}", help_text());
            Ok(())
        }
        Commands::Daemon { action } => match action {
            DaemonCmd::Start { listen } => {
                let mut cmd = std::process::Command::new("aibtermd");
                if let Some(addr) = listen {
                    cmd.arg("--listen").arg(addr);
                }
                cmd.stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                let child = cmd.spawn()?;
                println!("started aibtermd pid {}", child.id());
                Ok(())
            }
        },
        Commands::Tui => {
            let status = std::process::Command::new("aibterm-tui").status();
            match status {
                Ok(s) if s.success() => Ok(()),
                _ => {
                    bail!("run the aibterm-tui binary from this workspace: cargo run -p aibterm-tui");
                }
            }
        }
        Commands::Gui => {
            let status = std::process::Command::new("aibterm-gui").status();
            match status {
                Ok(s) if s.success() => Ok(()),
                _ => bail!("run: cargo run -p aibterm-gui"),
            }
        }
        Commands::Remote { action } => match action {
            RemoteCmd::Ssh {
                user_host,
                local_port,
                remote_port,
                run_status,
            } => {
                println!(
                    "Opening SSH tunnel: localhost:{local_port} -> {user_host}:127.0.0.1:{remote_port}"
                );
                println!("On the remote host run: aibtermd --listen 127.0.0.1:{remote_port}");
                println!(
                    "Then locally: AIBTERM_TCP=127.0.0.1:{local_port} AIBTERM_TOKEN=... aibterm status"
                );
                if run_status {
                    // Best-effort: spawn tunnel in background then query.
                    let mut tunnel = ssh_tunnel_command(&user_host, local_port, remote_port);
                    let mut child = tunnel.spawn()?;
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                    let mut client = Client::connect(ConnectOpts {
                        unix: None,
                        tcp: Some(format!("127.0.0.1:{local_port}")),
                        auth_token: opts.auth_token.clone(),
                    })
                    .await?;
                    print_result(client.call(Command::DaemonStatus).await?)?;
                    let _ = child.kill();
                } else {
                    let status = ssh_tunnel_command(&user_host, local_port, remote_port).status()?;
                    if !status.success() {
                        bail!("ssh exited with {status}");
                    }
                }
                Ok(())
            }
        },
        other => {
            let mut client = Client::connect(opts).await?;
            let cmd = match other {
                Commands::Status => Command::DaemonStatus,
                Commands::Session { action } => match action {
                    SessionCmd::Create {
                        cwd,
                        cols,
                        rows,
                        shell,
                    } => Command::SessionCreate {
                        cwd: cwd
                            .unwrap_or_else(|| std::env::current_dir().unwrap())
                            .display()
                            .to_string(),
                        cols,
                        rows,
                        shell,
                    },
                    SessionCmd::List => Command::SessionList,
                    SessionCmd::Kill { id } => Command::SessionKill {
                        id: id.parse().map_err(|e| anyhow::anyhow!("{e}"))?,
                    },
                    SessionCmd::Screen { id } => Command::SessionReadScreen {
                        id: id.parse().map_err(|e| anyhow::anyhow!("{e}"))?,
                        mode: ScreenMode::Plain,
                    },
                    SessionCmd::Write { id, text } => Command::SessionWrite {
                        id: id.parse().map_err(|e| anyhow::anyhow!("{e}"))?,
                        data: text.replace("\\n", "\n"),
                    },
                },
                Commands::Layout { action } => match action {
                    LayoutCmd::Get => Command::LayoutGet,
                    LayoutCmd::Auto { mode } => Command::LayoutAuto {
                        mode: match mode.as_str() {
                            "stack" => AutoLayoutMode::Stack,
                            "grid" => AutoLayoutMode::Grid,
                            _ => AutoLayoutMode::Tile,
                        },
                    },
                    LayoutCmd::Save { name } => Command::LayoutSave { name },
                    LayoutCmd::Load { name } => Command::LayoutLoad { name },
                },
                Commands::Checkpoint { action } => match action {
                    CheckpointCmd::Create { id, label } => Command::CheckpointCreate {
                        session_id: id.parse().map_err(|e| anyhow::anyhow!("{e}"))?,
                        label,
                        agent_meta: AgentMeta::default(),
                    },
                    CheckpointCmd::List { session } => Command::CheckpointList {
                        session_id: session
                            .map(|s| s.parse())
                            .transpose()
                            .map_err(|e| anyhow::anyhow!("{e}"))?,
                    },
                    CheckpointCmd::Restore { id } => Command::CheckpointRestore {
                        checkpoint_id: id.parse().map_err(|e| anyhow::anyhow!("{e}"))?,
                    },
                },
                Commands::Mail { action } => match action {
                    MailCmd::Send { to, subject, body } => Command::MailboxSend {
                        to: AgentAddr::named(to),
                        msg: MailMessage {
                            subject,
                            body,
                            from: None,
                        },
                    },
                    MailCmd::Recv { agent } => Command::MailboxRecv {
                        agent: AgentAddr::named(agent),
                        wait_ms: Some(200),
                    },
                },
                Commands::Harness { action } => match action {
                    HarnessCmd::List => Command::HarnessList,
                    HarnessCmd::Spawn { kind, cwd } => Command::HarnessSpawn {
                        kind: HarnessKind::parse(&kind),
                        opts: HarnessOpts {
                            cwd: cwd.map(|p| p.display().to_string()),
                            ..Default::default()
                        },
                    },
                    HarnessCmd::Signal { id, signal } => Command::HarnessSignal {
                        id: id.parse().map_err(|e| anyhow::anyhow!("{e}"))?,
                        signal: match signal.as_str() {
                            "pause" => HarnessSignal::Pause,
                            "resume" => HarnessSignal::Resume,
                            _ => HarnessSignal::Restart,
                        },
                    },
                },
                _ => unreachable!(),
            };
            print_result(client.call(cmd).await?)
        }
    }
}

fn print_result(r: CommandResult) -> Result<()> {
    match r {
        CommandResult::Error { message } => bail!("{message}"),
        CommandResult::Help { text } => println!("{text}"),
        CommandResult::Screen { text, .. } => print!("{text}"),
        other => println!("{}", serde_json::to_string_pretty(&other)?),
    }
    Ok(())
}
