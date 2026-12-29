mod service;

use aibterm_client::{ssh_tunnel_command, Client, ConnectOpts};
use aibterm_core::*;
use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use std::path::{Path, PathBuf};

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
    #[arg(long, env = "AIBTERM_TOKEN", hide_env_values = true)]
    token: Option<String>,
    #[command(subcommand)]
    cmd: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Print help (same as built-in help screen)
    Help,
    /// Initialize ~/.aibterm data directories (idempotent)
    Init {
        /// Overwrite marker / recreate dirs aggressively
        #[arg(long)]
        force: bool,
        /// Non-interactive (CI/agents)
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Verify binaries, data dirs, and daemon reachability
    Doctor,
    /// Print install → init → verify → run workflow guide
    Guide,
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
    /// Agent lifecycle commands
    Agent {
        #[command(subcommand)]
        action: AgentCmd,
    },
    /// Multi-agent swarm launcher (`swarm.toml`)
    Swarm {
        #[command(subcommand)]
        action: SwarmCmd,
    },
    /// Daemon status
    Status,
    /// Structured daemon health, session liveness, journal & log check
    Health {
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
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
    /// Gracefully stop the daemon (running sessions end)
    Stop {
        /// Do not ask for confirmation when sessions are running
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Stop then start the daemon (running sessions end)
    Restart {
        /// TCP listen address for the new daemon (default: keep the previous one)
        #[arg(long)]
        listen: Option<String>,
        /// Do not ask for confirmation when sessions are running
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Show whether the daemon is running
    Status,
    /// Generate or manage launchd / systemd user service unit
    Service {
        #[command(subcommand)]
        action: ServiceCmd,
    },
}

#[derive(Subcommand, Debug)]
enum ServiceCmd {
    /// Print the generated launchd plist or systemd unit to stdout
    Print {
        #[arg(long, value_enum)]
        platform: Option<service::ServicePlatform>,
        #[arg(long)]
        listen: Option<String>,
        #[arg(long)]
        bin: Option<PathBuf>,
    },
    /// Install the user service unit file (optionally load it immediately)
    Install {
        #[arg(long, value_enum)]
        platform: Option<service::ServicePlatform>,
        #[arg(long)]
        listen: Option<String>,
        #[arg(long)]
        bin: Option<PathBuf>,
        #[arg(long)]
        output: Option<PathBuf>,
        #[arg(long)]
        load: bool,
    },
    /// Remove the installed user service unit file
    Uninstall {
        #[arg(long, value_enum)]
        platform: Option<service::ServicePlatform>,
        #[arg(long)]
        output: Option<PathBuf>,
        #[arg(long)]
        unload: bool,
    },
    /// Show whether the service unit is installed and active
    Status {
        #[arg(long, value_enum)]
        platform: Option<service::ServicePlatform>,
        #[arg(long)]
        output: Option<PathBuf>,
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
    Kill {
        id: String,
    },
    Screen {
        id: String,
    },
    Write {
        id: String,
        text: String,
    },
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
    Restore {
        id: String,
    },
    Gc {
        #[arg(long, default_value_t = 20)]
        keep: usize,
        #[arg(long)]
        max_age_secs: Option<u64>,
    },
}

#[derive(Subcommand, Debug)]
enum MailCmd {
    Send {
        to: String,
        #[arg(long)]
        subject: String,
        #[arg(long)]
        body: String,
        #[arg(long)]
        ttl_secs: Option<u64>,
        #[arg(long)]
        max_deliveries: Option<u32>,
    },
    Recv {
        agent: String,
        #[arg(long, default_value_t = 200)]
        wait_ms: u64,
        #[arg(long)]
        lease_ms: Option<u64>,
    },
    Ack {
        id: String,
        #[arg(long)]
        token: Option<String>,
    },
    Nack {
        id: String,
        #[arg(long)]
        token: Option<String>,
        #[arg(long)]
        no_requeue: bool,
    },
    /// List dead letters, one page at a time
    DeadLetters {
        #[arg(long)]
        agent: Option<String>,
        /// Page size (default 100, at most 500)
        #[arg(long)]
        limit: Option<u32>,
        /// `next_cursor` printed by the previous page
        #[arg(long)]
        after: Option<String>,
    },
    /// Delete dead letters
    Purge {
        /// Only those of this recipient
        #[arg(long)]
        agent: Option<String>,
    },
    Replay {
        id: String,
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand, Debug)]
enum AgentCmd {
    List {
        #[arg(long)]
        group: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
enum SwarmCmd {
    Launch {
        file: PathBuf,
    },
    List {
        #[arg(long)]
        group: Option<String>,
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
    // Whether the daemon may be on another machine.
    let remote = opts.tcp.is_some();

    match cli.cmd {
        Commands::Help => {
            println!("{}", help_text());
            Ok(())
        }
        Commands::Init { force, yes: _yes } => cmd_init(force),
        Commands::Doctor => cmd_doctor(opts).await,
        Commands::Guide => {
            print_guide();
            Ok(())
        }
        Commands::Daemon { action } => cmd_daemon(action, opts).await,
        Commands::Health { json } => cmd_health(opts, json).await,
        Commands::Tui => exec_sibling("aibterm-tui", &opts),
        Commands::Gui => exec_sibling("aibterm-gui", &opts),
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
                    let status =
                        ssh_tunnel_command(&user_host, local_port, remote_port).status()?;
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
                        cwd: match cwd {
                            Some(dir) => from_caller_dir(&dir)?,
                            // This machine's directory means nothing to a
                            // daemon elsewhere: name none, it uses home.
                            None if remote => String::new(),
                            None => std::env::current_dir()?.display().to_string(),
                        },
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
                        since_generation: None,
                    },
                    SessionCmd::Write { id, text } => Command::SessionWrite {
                        id: id.parse().map_err(|e| anyhow::anyhow!("{e}"))?,
                        data: text.replace("\\r", "\r").replace("\\n", "\n"),
                    },
                },
                Commands::Layout { action } => match action {
                    LayoutCmd::Get => Command::LayoutGet,
                    LayoutCmd::Auto { mode } => Command::LayoutAuto {
                        mode: AutoLayoutMode::parse(&mode)?,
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
                    CheckpointCmd::Gc { keep, max_age_secs } => Command::CheckpointGc {
                        max_per_session: keep,
                        max_age_secs,
                    },
                },
                Commands::Mail { action } => match action {
                    MailCmd::Send {
                        to,
                        subject,
                        body,
                        ttl_secs,
                        max_deliveries,
                    } => Command::MailboxSend {
                        to: AgentAddr::named(to),
                        msg: MailMessage {
                            subject,
                            body,
                            from: None,
                            ttl_secs,
                            max_deliveries,
                        },
                    },
                    MailCmd::Recv {
                        agent,
                        wait_ms,
                        lease_ms,
                    } => Command::MailboxRecv {
                        agent: AgentAddr::named(agent),
                        wait_ms: Some(wait_ms),
                        lease_ms,
                    },
                    MailCmd::Ack { id, token } => Command::MailboxAck {
                        id,
                        lease_token: token,
                    },
                    MailCmd::Nack {
                        id,
                        token,
                        no_requeue,
                    } => Command::MailboxNack {
                        id,
                        lease_token: token,
                        requeue: !no_requeue,
                    },
                    MailCmd::DeadLetters {
                        agent,
                        limit,
                        after,
                    } => Command::MailboxDeadLetters {
                        agent: agent.map(AgentAddr::named),
                        limit,
                        after,
                    },
                    MailCmd::Purge { agent } => Command::MailboxDeadLetterPurge {
                        agent: agent.map(AgentAddr::named),
                    },
                    MailCmd::Replay { id, dry_run } => {
                        Command::MailboxDeadLetterReplay { id, dry_run }
                    }
                },
                Commands::Agent { action } => match action {
                    AgentCmd::List { group } => Command::AgentList { group },
                },
                Commands::Swarm { action } => match action {
                    SwarmCmd::Launch { file } => {
                        let text = std::fs::read_to_string(&file)?;
                        let mut spec =
                            SwarmSpec::from_toml_str(&text).map_err(|e| anyhow::anyhow!("{e}"))?;
                        // Relative to where the command is run, not to the spec file.
                        for agent in &mut spec.agents {
                            // An empty directory means that none was named, as for the daemon.
                            let named = agent.cwd.as_deref().filter(|dir| !dir.is_empty());
                            agent.cwd = match named {
                                Some(dir) => Some(
                                    from_caller_dir(Path::new(dir))
                                        .with_context(|| format!("swarm agent `{}`", agent.id))?,
                                ),
                                None if remote => None,
                                None => Some(from_caller_dir(Path::new("."))?),
                            };
                        }
                        Command::SwarmLaunch { spec }
                    }
                    SwarmCmd::List { group } => Command::AgentList { group },
                },
                Commands::Harness { action } => match action {
                    HarnessCmd::List => Command::HarnessList,
                    HarnessCmd::Spawn { kind, cwd } => Command::HarnessSpawn {
                        kind: HarnessKind::parse_name(&kind)?,
                        opts: HarnessOpts {
                            cwd: match cwd.as_deref() {
                                Some(dir) => Some(from_caller_dir(dir)?),
                                None if remote => None,
                                None => Some(from_caller_dir(Path::new("."))?),
                            },
                            ..Default::default()
                        },
                    },
                    HarnessCmd::Signal { id, signal } => Command::HarnessSignal {
                        id: id.parse().map_err(|e| anyhow::anyhow!("{e}"))?,
                        signal: HarnessSignal::parse(&signal)?,
                    },
                },
                _ => unreachable!(),
            };
            print_result(client.call(cmd).await?)
        }
    }
}

/// The daemon has its own current directory, so it is only sent absolute paths.
fn from_caller_dir(dir: &Path) -> Result<String> {
    let abs = std::path::absolute(dir)
        .map_err(|e| anyhow::anyhow!("working directory `{}`: {e}", dir.display()))?;
    Ok(abs.display().to_string())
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

/// Prefer a binary next to this `aibterm` executable (cargo target/debug or install prefix),
/// then fall back to PATH.
fn resolve_sibling_bin(name: &str) -> Result<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Ok(candidate);
            }
            // cargo run places deps under target/debug/ but sometimes tools look one up
            if let Some(parent) = dir.parent() {
                for profile in ["debug", "release"] {
                    let cand = parent.join(profile).join(name);
                    if cand.is_file() {
                        return Ok(cand);
                    }
                }
            }
        }
    }
    which::which(name).map_err(|_| {
        anyhow::anyhow!(
            "could not find `{name}` next to aibterm or on PATH\n  tip: cargo build -p aibterm-cli -p aibterm-gui -p aibterm-daemon\n  or:  ./scripts/install.sh --local"
        )
    })
}

/// Run a sibling front end against the same daemon as this command. The
/// connection flags go through the environment, where other users cannot read
/// the token.
fn exec_sibling(name: &str, opts: &ConnectOpts) -> Result<()> {
    let bin = resolve_sibling_bin(name)?;
    let mut cmd = std::process::Command::new(&bin);
    if let Some(socket) = &opts.unix {
        cmd.env("AIBTERM_SOCK", socket);
    }
    if let Some(addr) = &opts.tcp {
        cmd.env("AIBTERM_TCP", addr);
    }
    if let Some(token) = &opts.auth_token {
        cmd.env("AIBTERM_TOKEN", token);
    }
    let status = cmd.status()?;
    match failure_exit_code(status) {
        Ok(None) => Ok(()),
        Ok(Some(code)) => std::process::exit(code),
        Err(e) => bail!("{name} ({}) {e}", bin.display()),
    }
}

/// `Ok(None)` — child succeeded. `Ok(Some(code))` — caller should exit with
/// that status so `aibterm gui` / `aibterm tui` do not collapse every failure to 1.
fn failure_exit_code(status: std::process::ExitStatus) -> Result<Option<i32>> {
    if status.success() {
        Ok(None)
    } else if let Some(code) = status.code() {
        Ok(Some(code))
    } else {
        bail!("exited with {status}")
    }
}

fn next_steps(lines: &[&str]) {
    eprintln!("Next steps:");
    for (i, line) in lines.iter().enumerate() {
        eprintln!("  {}. {line}", i + 1);
    }
}

fn init_in_dir(dir: &std::path::Path, force: bool) -> Result<bool> {
    let marker = dir.join(".aibterm-initialized");
    if marker.exists() && !force {
        return Ok(false);
    }
    ensure_private_dir(dir)?;
    ensure_private_dir(&dir.join("layouts"))?;
    ensure_private_dir(&dir.join("checkpoints"))?;
    ensure_private_dir(&dir.join("mail"))?;
    std::fs::write(
        &marker,
        format!("initialized_at={}\n", chrono::Utc::now().to_rfc3339()),
    )?;
    Ok(true)
}

fn cmd_init(force: bool) -> Result<()> {
    let dir = data_dir();
    if !init_in_dir(&dir, force)? {
        println!("Already initialized: {}", dir.display());
        next_steps(&[
            "aibterm daemon start         # start aibtermd",
            "aibterm doctor               # verify environment",
            "aibterm session create       # create first session",
        ]);
        return Ok(());
    }
    println!("Initialized aibterm data dir: {}", dir.display());
    println!("  layouts:     {}", dir.join("layouts").display());
    println!("  checkpoints: {}", dir.join("checkpoints").display());
    println!("  mail:        {}", dir.join("mail").display());
    println!("  socket:      {}", socket_path().display());
    next_steps(&[
        "aibterm daemon start         # start aibtermd",
        "aibterm doctor               # verify environment",
        "aibterm session create       # create first session",
    ]);
    Ok(())
}

#[cfg(unix)]
fn inspect_shim_sockets(shims_dir: &std::path::Path) -> (usize, usize) {
    use std::os::unix::io::AsRawFd;
    let Ok(entries) = std::fs::read_dir(shims_dir) else {
        return (0, 0);
    };
    let mut live = 0usize;
    let mut stale = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("sock") {
            continue;
        }
        let lock_path = path.with_extension("lock");
        let is_live = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lock_path)
            .ok()
            .map(|f| {
                let rc = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
                rc != 0
            })
            .unwrap_or(false);
        if is_live {
            live += 1;
        } else {
            stale += 1;
        }
    }
    (live, stale)
}

async fn cmd_doctor(opts: ConnectOpts) -> Result<()> {
    let mut ok = true;
    let check = |label: &str, good: bool, remedy: &str| {
        if good {
            println!("OK   {label}");
        } else {
            println!("FAIL {label}");
            eprintln!("  → {remedy}");
        }
    };

    for bin in [
        "aibterm",
        "aibtermd",
        "aibterm-tui",
        "aibterm-gui",
        "aibterm-mcp",
        #[cfg(unix)]
        "aibterm-shim",
    ] {
        let found = which::which(bin).is_ok();
        if !found {
            ok = false;
        }
        check(
            &format!("binary on PATH: {bin}"),
            found,
            "run ./scripts/install.sh --local && export PATH=\"$HOME/.local/bin:$PATH\"",
        );
    }

    let dirs_ok = data_dir().is_dir() && layouts_dir().is_dir();
    if !dirs_ok {
        ok = false;
    }
    check(
        &format!("data dirs under {}", data_dir().display()),
        dirs_ok,
        "aibterm init",
    );

    #[cfg(unix)]
    {
        let shims = aibterm_core::shims_dir();
        if shims.is_dir() {
            let (live, stale) = inspect_shim_sockets(&shims);
            println!(
                "INFO shims: live={live} stale={stale} ({})",
                shims.display()
            );
            if stale > 0 {
                println!(
                    "WARN {stale} stale shim socket(s) found under {}",
                    shims.display()
                );
            }
        }
    }

    match Client::connect(opts).await {
        Ok(mut client) => match client.call(Command::DaemonHealth).await {
            Ok(CommandResult::DaemonHealth(h)) => {
                check(
                    &format!(
                        "daemon reachable (pid {}, {} sessions)",
                        h.pid, h.sessions_total
                    ),
                    true,
                    "",
                );
                let oldest = h
                    .mailbox
                    .oldest_pending_age_secs
                    .map(|s| format!("{s}s"))
                    .unwrap_or_else(|| "-".into());
                println!(
                    "INFO mailbox: pending={} leased={} dead_letters={} oldest_pending={oldest} persist_failures={}",
                    h.mailbox.pending,
                    h.mailbox.leased,
                    h.mailbox.dead_letters,
                    h.mailbox.persistence_failures
                );
                let markers = if h.scrubbed_env_markers.is_empty() {
                    "(none)".to_string()
                } else {
                    h.scrubbed_env_markers.join(", ")
                };
                println!("INFO scrubbed env markers: {markers}");
            }
            Ok(other) => {
                ok = false;
                check(
                    "daemon reachable",
                    false,
                    &format!("unexpected response: {other:?}"),
                );
            }
            Err(e) => {
                ok = false;
                check(
                    "daemon reachable",
                    false,
                    &format!("{e:#}; start with: aibterm daemon start"),
                );
            }
        },
        Err(e) => {
            ok = false;
            check(
                "daemon reachable",
                false,
                &format!("{e:#}; start with: aibterm daemon start"),
            );
        }
    }

    if ok {
        println!("doctor: all checks passed");
        next_steps(&[
            "aibterm session create",
            "aibterm tui   # or: aibterm gui",
            "aibterm guide",
        ]);
        Ok(())
    } else {
        bail!("doctor: one or more checks failed");
    }
}

fn print_guide() {
    println!(
        r#"aibterm workflow guide
======================

1. Install
   ./scripts/install.sh --local
   export PATH="$HOME/.local/bin:$PATH"

2. Initialize and check the daemon
   aibterm init
   aibterm daemon start
   aibterm doctor

3. Run
   aibterm session create
   aibterm session write <id> "echo hi\n"
   aibterm session screen <id>
   aibterm tui          # or: aibterm gui
   aibterm-mcp          # MCP stdio for agents

4. Verify
   ./scripts/verify.sh --quick
   ./scripts/ci-local.sh

5. Docs
   README.md · docs/README.md · docs/index.html · AGENTS.md
"#
    );
}

async fn cmd_daemon(action: DaemonCmd, opts: ConnectOpts) -> Result<()> {
    use aibterm_client::daemon;
    use std::time::Duration;
    const T: Duration = Duration::from_secs(8);
    match action {
        DaemonCmd::Start { listen } => {
            let pid = daemon::start(&opts, listen.as_deref(), T).await?;
            println!("started aibtermd pid {pid}");
        }
        DaemonCmd::Status => match daemon::status(&opts).await? {
            Some(s) => println!(
                "running: pid {} v{} sessions {} uptime {}s socket {}{}",
                s.pid,
                s.version,
                s.session_count,
                s.uptime_secs,
                s.socket,
                s.tcp_listen
                    .map(|t| format!(" tcp {t}"))
                    .unwrap_or_default()
            ),
            None => {
                println!("not running");
                std::process::exit(1);
            }
        },
        DaemonCmd::Stop { yes } => {
            confirm_if_sessions(&opts, yes, "stop").await?;
            match daemon::stop(&opts, T).await? {
                Some(s) => println!(
                    "stopped aibtermd pid {} ({} session(s) ended)",
                    s.pid, s.session_count
                ),
                None => println!("daemon was not running"),
            }
        }
        DaemonCmd::Restart { listen, yes } => {
            if opts.tcp.is_some() {
                bail!("restart is local only (it must spawn aibtermd on this machine); use `daemon stop` over --tcp");
            }
            confirm_if_sessions(&opts, yes, "restart").await?;
            let (before, pid) = daemon::restart(&opts, listen, T).await?;
            match before {
                Some(s) => println!(
                    "restarted aibtermd: pid {} -> {pid} ({} session(s) ended)",
                    s.pid, s.session_count
                ),
                None => println!("daemon was not running; started aibtermd pid {pid}"),
            }
        }
        DaemonCmd::Service { action } => cmd_service(action)?,
    }
    Ok(())
}

fn cmd_service(action: ServiceCmd) -> Result<()> {
    match action {
        ServiceCmd::Print {
            platform,
            listen,
            bin,
        } => {
            let p = platform.unwrap_or_else(service::ServicePlatform::default_for_host);
            let cfg = service::ServiceConfig::resolve(bin, listen)?;
            print!("{}", service::render_unit(p, &cfg));
        }
        ServiceCmd::Install {
            platform,
            listen,
            bin,
            output,
            load,
        } => {
            let p = platform.unwrap_or_else(service::ServicePlatform::default_for_host);
            let cfg = service::ServiceConfig::resolve(bin, listen)?;
            let path = service::install_unit(p, &cfg, output)?;
            println!("installed {} unit: {}", p.as_str(), path.display());
            if load {
                service::load_unit(p, &path)?;
                println!("loaded {} unit", p.as_str());
            } else {
                match p {
                    service::ServicePlatform::Launchd => {
                        eprintln!("To load now: launchctl load -w {}", path.display());
                    }
                    service::ServicePlatform::Systemd => {
                        eprintln!(
                            "To enable now: systemctl --user daemon-reload && systemctl --user enable --now {}",
                            service::SYSTEMD_UNIT_NAME
                        );
                    }
                }
            }
        }
        ServiceCmd::Uninstall {
            platform,
            output,
            unload,
        } => {
            let p = platform.unwrap_or_else(service::ServicePlatform::default_for_host);
            let path = match output.clone() {
                Some(p) => p,
                None => service::default_unit_path(p)?,
            };
            if unload {
                service::unload_unit(p, &path)?;
            }
            if service::uninstall_unit(p, Some(path.clone()))? {
                println!("removed {} unit: {}", p.as_str(), path.display());
            } else {
                println!("unit was not installed: {}", path.display());
            }
        }
        ServiceCmd::Status { platform, output } => {
            let p = platform.unwrap_or_else(service::ServicePlatform::default_for_host);
            service::service_status(p, output)?;
        }
    }
    Ok(())
}

async fn cmd_health(opts: ConnectOpts, json: bool) -> Result<()> {
    let t0 = std::time::Instant::now();
    let mut client = match Client::connect(opts).await {
        Ok(c) => c,
        Err(e) => {
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "healthy": false,
                        "error": format!("{e:#}"),
                    }))?
                );
            } else {
                eprintln!("FAIL daemon unreachable: {e:#}");
            }
            std::process::exit(1);
        }
    };
    let resp = client.call(Command::DaemonHealth).await?;
    let latency_ms = t0.elapsed().as_secs_f64() * 1000.0;
    match resp {
        CommandResult::DaemonHealth(h) => {
            if json {
                let mut val = serde_json::to_value(&h)?;
                val["latency_ms"] = serde_json::json!((latency_ms * 100.0).round() / 100.0);
                println!("{}", serde_json::to_string_pretty(&val)?);
            } else {
                let status = if h.healthy { "OK" } else { "DEGRADED" };
                println!(
                    "{status}  aibtermd v{} (protocol v{}) pid {} uptime {}s ({latency_ms:.1}ms)",
                    h.version, h.protocol, h.pid, h.uptime_secs
                );
                println!(
                    "  socket:      {}{}",
                    h.socket,
                    h.tcp_listen
                        .as_deref()
                        .map(|t| format!("  tcp: {t}"))
                        .unwrap_or_default()
                );
                println!(
                    "  sessions:    {} total ({} alive, {} exited, {} restored)",
                    h.sessions_total, h.sessions_alive, h.sessions_exited, h.restored_sessions
                );
                println!(
                    "  connections: {}/{}",
                    h.connections_active, h.connections_limit
                );
                println!(
                    "  journal:     {} ({})",
                    if h.journal_ok { "ok" } else { "error" },
                    h.journal_path
                );
                if let Some(ref err) = h.journal_error {
                    println!("  journal_err: {err}");
                }
                if let Some(ref log) = h.log_file {
                    println!("  log_file:    {log}");
                }
                let oldest = h
                    .mailbox
                    .oldest_pending_age_secs
                    .map(|s| format!("{s}s"))
                    .unwrap_or_else(|| "-".into());
                println!(
                    "  mailbox:     pending={} leased={} dead_letters={} oldest_pending={oldest} persist_failures={}",
                    h.mailbox.pending,
                    h.mailbox.leased,
                    h.mailbox.dead_letters,
                    h.mailbox.persistence_failures
                );
                let markers = if h.scrubbed_env_markers.is_empty() {
                    "(none)".to_string()
                } else {
                    h.scrubbed_env_markers.join(", ")
                };
                println!("  env_scrub:   {markers}");
            }
            if !h.healthy {
                std::process::exit(1);
            }
            Ok(())
        }
        CommandResult::Error { message } => bail!("{message}"),
        other => bail!("unexpected response: {other:?}"),
    }
}

/// Sessions die with the daemon, so require consent when any are running.
async fn confirm_if_sessions(opts: &ConnectOpts, yes: bool, verb: &str) -> Result<()> {
    use std::io::{BufRead, IsTerminal, Write};
    let Some(s) = aibterm_client::daemon::status(opts).await? else {
        return Ok(());
    };
    if s.session_count == 0 || yes {
        return Ok(());
    }
    if !std::io::stdin().is_terminal() {
        bail!(
            "{} session(s) are running and would end; re-run with --yes to {verb} anyway",
            s.session_count
        );
    }
    eprint!(
        "{} session(s) are running and will end. {verb} anyway? [y/N] ",
        s.session_count
    );
    std::io::stderr().flush().ok();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    if !matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        bail!("cancelled");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sibling_failure_keeps_the_child_exit_code() {
        let failed = std::process::Command::new("sh")
            .args(["-c", "exit 7"])
            .status()
            .unwrap();
        assert_eq!(failure_exit_code(failed).unwrap(), Some(7));
        let ok = std::process::Command::new("sh")
            .args(["-c", "exit 0"])
            .status()
            .unwrap();
        assert_eq!(failure_exit_code(ok).unwrap(), None);
    }

    #[test]
    fn cli_parses_all_major_subcommands() {
        let sid = SessionId::new().to_string();
        let cases: Vec<Vec<&str>> = vec![
            vec!["aibterm", "status"],
            vec!["aibterm", "health"],
            vec!["aibterm", "health", "--json"],
            vec!["aibterm", "help"],
            vec!["aibterm", "guide"],
            vec!["aibterm", "init", "--force", "-y"],
            vec!["aibterm", "doctor"],
            vec!["aibterm", "daemon", "start", "--listen", "127.0.0.1:7422"],
            vec!["aibterm", "daemon", "stop", "-y"],
            vec!["aibterm", "daemon", "restart", "-y"],
            vec![
                "aibterm",
                "daemon",
                "service",
                "print",
                "--platform",
                "launchd",
            ],
            vec![
                "aibterm",
                "daemon",
                "service",
                "install",
                "--platform",
                "systemd",
                "--output",
                "/tmp/aibtermd.service",
            ],
            vec![
                "aibterm",
                "daemon",
                "service",
                "uninstall",
                "--platform",
                "systemd",
                "--unload",
            ],
            vec!["aibterm", "daemon", "service", "status"],
            vec![
                "aibterm", "session", "create", "--cols", "100", "--rows", "30",
            ],
            vec!["aibterm", "session", "write", &sid, "hi\n"],
            vec!["aibterm", "layout", "get"],
            vec!["aibterm", "layout", "auto", "grid"],
            vec!["aibterm", "checkpoint", "create", &sid, "--label", "test"],
            vec![
                "aibterm",
                "checkpoint",
                "gc",
                "--keep",
                "10",
                "--max-age-secs",
                "3600",
            ],
            vec![
                "aibterm",
                "mail",
                "send",
                "worker",
                "--subject",
                "s",
                "--body",
                "b",
                "--ttl-secs",
                "60",
                "--max-deliveries",
                "5",
            ],
            vec![
                "aibterm",
                "mail",
                "recv",
                "worker",
                "--lease-ms",
                "5000",
                "--wait-ms",
                "1000",
            ],
            vec!["aibterm", "mail", "ack", "m1", "--token", "t1"],
            vec!["aibterm", "mail", "nack", "m1", "--no-requeue"],
            vec!["aibterm", "mail", "dead-letters", "--agent", "worker"],
            vec![
                "aibterm",
                "mail",
                "dead-letters",
                "--limit",
                "5",
                "--after",
                "1:2:x",
            ],
            vec!["aibterm", "mail", "purge"],
            vec!["aibterm", "mail", "purge", "--agent", "worker"],
            vec!["aibterm", "mail", "replay", "m1"],
            vec!["aibterm", "mail", "replay", "m1", "--dry-run"],
            vec!["aibterm", "agent", "list", "--group", "alpha"],
            vec!["aibterm", "swarm", "launch", "swarm.toml"],
            vec!["aibterm", "swarm", "list", "--group", "alpha"],
            vec!["aibterm", "harness", "signal", &sid, "pause"],
            vec![
                "aibterm",
                "remote",
                "ssh",
                "user@host",
                "--local-port",
                "7423",
            ],
        ];
        for argv in cases {
            assert!(
                Cli::try_parse_from(&argv).is_ok(),
                "failed to parse {argv:?}"
            );
        }
    }

    #[test]
    fn cli_rejects_unknown_subcommand_and_missing_args() {
        assert!(Cli::try_parse_from(["aibterm", "nonexistent"]).is_err());
        assert!(Cli::try_parse_from(["aibterm", "session", "write", "only-id"]).is_err());
        assert!(Cli::try_parse_from(["aibterm", "checkpoint", "create", "only-id"]).is_err());
        assert!(
            Cli::try_parse_from(["aibterm", "mail", "send", "worker", "--subject", "s"]).is_err()
        );
    }

    #[test]
    fn print_result_maps_daemon_error_to_err() {
        let err = print_result(CommandResult::Error {
            message: "boom".into(),
        })
        .unwrap_err();
        assert!(err.to_string().contains("boom"), "{err}");
        assert!(print_result(CommandResult::Help { text: "ok".into() }).is_ok());
    }

    #[test]
    fn init_in_dir_creates_private_subdirs_and_is_idempotent() {
        let dir = std::env::temp_dir().join(format!("aibterm-cli-init-{}", SessionId::new()));
        let _ = std::fs::remove_dir_all(&dir);

        assert!(init_in_dir(&dir, false).unwrap());
        assert!(dir.join("layouts").is_dir());
        assert!(dir.join("checkpoints").is_dir());
        assert!(dir.join("mail").is_dir());
        assert!(dir.join(".aibterm-initialized").is_file());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for sub in ["", "layouts", "checkpoints", "mail"] {
                let target = if sub.is_empty() {
                    dir.clone()
                } else {
                    dir.join(sub)
                };
                let mode = std::fs::metadata(&target).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o700, "{target:?} mode={mode:o}");
            }
        }

        assert!(!init_in_dir(&dir, false).unwrap());
        assert!(init_in_dir(&dir, true).unwrap());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
