//! Detect and spawn AI coding agent harnesses.

mod conversation;
pub use conversation::{discover, Launch, Pane, Recovery, RecoveryMode, STATE_DIR_VARS};

use aibterm_core::{HarnessKind, HarnessListEntry, HarnessOpts, HarnessSignal};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

pub trait Harness: Send + Sync {
    fn kind(&self) -> HarnessKind;
    fn detect(&self) -> bool;
    fn binary_path(&self) -> Option<PathBuf>;
    fn spawn_cmd(&self, opts: &HarnessOpts) -> Command;
    fn restart_hint(&self) -> RestartPolicy {
        RestartPolicy::Relaunch
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartPolicy {
    Relaunch,
    SignalResume,
}

/// Maximum byte length accepted for a harness `--resume` session identifier.
pub const MAX_RESUME_ID_LEN: usize = 128;

/// Returns `true` if `id` is safe to pass as the value of a harness `--resume`
/// flag: non-empty, bounded length, does not start with `-`, and contains no
/// whitespace or control characters.
pub fn is_valid_resume_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_RESUME_ID_LEN
        && !id.starts_with('-')
        && !id.chars().any(|c| c.is_whitespace() || c.is_control())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumePlan {
    pub program: String,
    pub args: Vec<String>,
    pub strategy: String,
    pub warning: Option<String>,
}

/// How many of the following arguments a CLI flag takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Takes {
    Nothing,
    /// A switch that may be followed by a boolean word.
    Bool,
    One,
    Optional,
    /// Every following argument up to the next flag.
    Many,
}

/// What a resume does with a flag. A flag in no table is dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnResume {
    Keep,
    /// Listed only so that it can be named in the warning, and its value is not
    /// read as a flag or a prompt.
    Drop,
    /// The session did not run on this machine: a local resume keeps nothing.
    Cloud,
}

type Flag = (&'static [&'static str], Takes, OnResume);

/// How a CLI reads the words that follow its options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reads {
    /// `claude` and `cursor-agent`: a required value is the next argument,
    /// whatever it looks like, and positional arguments are the prompt.
    AnyValue,
    /// `opencode`: a value never looks like an option, and the one positional
    /// argument of the plain program is the directory it starts in.
    PlainValue,
    /// `codex` and `grok`: a value never looks like an option, and positional
    /// arguments are the prompt.
    Clap,
    /// `pi`: a word is one option (`-nt` is not `-n t`), values are separate words.
    Pi,
    /// `agy`: as for `pi`, but `-flag` is `--flag`, a value may follow `=`, and
    /// nothing after the first positional argument is an option.
    Go,
}

struct Cli {
    flags: &'static [Flag],
    reads: Reads,
    subcommands: &'static [&'static str],
}

/// The words `opencode` reads as the value of a switch.
const BOOLEAN_WORDS: [&str; 10] = [
    "true", "yes", "on", "1", "y", "false", "no", "off", "0", "n",
];

/// The subcommands and their aliases, from each CLI's `--help`.
const CLAUDE_SUBCOMMANDS: &[&str] = &[
    "accept-program",
    "agents",
    "attach",
    "auth",
    "auto-mode",
    "doctor",
    "gateway",
    "import",
    "install",
    "logs",
    "mcp",
    "plugin",
    "plugins",
    "purge",
    "rc",
    "remote-control",
    "respawn",
    "rm",
    "setup-token",
    "stop",
    "kill",
    "ultrareview",
    "update",
    "upgrade",
];
const CURSOR_SUBCOMMANDS: &[&str] = &[
    "persist",
    "install-shell-integration",
    "uninstall-shell-integration",
    "login",
    "logout",
    "mcp",
    "plugin",
    "worker",
    "status",
    "whoami",
    "models",
    "team",
    "bedrock",
    "about",
    "update",
    "create-chat",
    "generate-rule",
    "rule",
    "agent",
    "ls",
    "resume",
    "help",
];
const OPENCODE_SUBCOMMANDS: &[&str] = &[
    "upgrade",
    "update",
    "uninstall",
    "acp",
    "api",
    "debug",
    "auth",
    "mcp",
    "plugin",
    "models",
    "stats",
    "mini",
    "run",
    "session",
    "service",
    "reload",
    "machine",
    "pair",
    "serve",
];

/// Flags of `claude`, checked against `claude --help` of version 2.1.358: all
/// that are kept, and every one that takes a value, so that no value is read as
/// a flag. The two `-file` prompt flags are named only in the text of `--bare`.
const CLAUDE_FLAGS: &[Flag] = {
    use {OnResume::*, Takes::*};
    &[
        (&["--model"], One, Keep),
        (&["--fallback-model"], One, Keep),
        (&["--permission-mode"], One, Keep),
        (&["--dangerously-skip-permissions"], Nothing, Keep),
        (&["--allow-dangerously-skip-permissions"], Nothing, Keep),
        (&["--allowedTools", "--allowed-tools"], Many, Keep),
        (&["--disallowedTools", "--disallowed-tools"], Many, Keep),
        (&["--tools"], Many, Keep),
        (&["--no-chrome"], Nothing, Keep),
        (&["--disable-slash-commands"], Nothing, Keep),
        (&["--restricted"], Nothing, Keep),
        (&["--safe-mode"], Nothing, Keep),
        (&["--settings"], One, Keep),
        (&["--setting-sources"], One, Keep),
        (&["--mcp-config"], Many, Keep),
        (&["--strict-mcp-config"], Nothing, Keep),
        (&["--add-dir"], Many, Keep),
        (&["--bare"], Nothing, Keep),
        (&["--agent"], One, Keep),
        (&["--agents"], One, Keep),
        (&["--system-prompt"], One, Keep),
        (&["--system-prompt-file"], One, Keep),
        (&["--append-system-prompt"], One, Keep),
        (&["--append-system-prompt-file"], One, Keep),
        (&["-n", "--name"], One, Drop),
        (&["--autocompact"], One, Drop),
        (&["--betas"], Many, Drop),
        (&["--cloud"], Optional, Cloud),
        (&["-d", "--debug"], Optional, Drop),
        (&["--debug-file"], One, Drop),
        (&["--effort"], One, Drop),
        (&["--environment"], One, Drop),
        (&["--file"], Many, Drop),
        (&["--input-format"], One, Drop),
        (&["--json-schema"], One, Drop),
        (&["--max-budget-usd"], One, Drop),
        (&["--output-format"], One, Drop),
        (&["--permission-prompts"], One, Keep),
        (&["--plugin-dir"], One, Keep),
        (&["--plugin-url"], One, Keep),
        (&["--prompt-suggestions"], Optional, Drop),
        (&["--remote-control"], Optional, Drop),
        (&["--remote-control-session-name-prefix"], One, Drop),
        (&["--system-prompt-snapshot"], One, Drop),
        (&["-w", "--worktree"], Optional, Keep),
        (&["-c", "--continue"], Nothing, Drop),
        (&["-r", "--resume"], Optional, Drop),
        (&["--session-id"], One, Drop),
        (&["--fork-session"], Nothing, Drop),
        (&["--from-pr"], Optional, Drop),
        (&["--teleport"], Optional, Drop),
    ]
};

/// Flags of `opencode`, checked against `opencode --help` and
/// `opencode --completions bash` of version 2.6.5. `--model` belongs to its
/// subcommands only: the plain program that a resume starts does not list it.
const OPENCODE_FLAGS: &[Flag] = {
    use {OnResume::*, Takes::*};
    &[
        (&["--auto"], Bool, Keep),
        (&["--no-auto"], Bool, Keep),
        (&["--server"], One, Keep),
        (&["--standalone"], Bool, Keep),
        (&["--no-standalone"], Bool, Keep),
        (&["-p", "--prompt"], One, Drop),
        (&["-m", "--model"], One, Drop),
        (&["--agent"], One, Drop),
        (&["--completions"], One, Drop),
        (&["--log-level"], One, Drop),
        (&["--print-logs"], Bool, Drop),
        (&["--wizard"], Bool, Drop),
        (&["-h", "--help"], Bool, Drop),
        (&["-v", "--version"], Bool, Drop),
        // Of `mini` and `run`.
        (&["--replay"], Bool, Drop),
        (&["--no-replay"], Bool, Drop),
        (&["--replay-limit"], One, Drop),
        (&["--format"], One, Drop),
        (&["-f", "--file"], One, Drop),
        (&["--title"], One, Drop),
        (&["-w", "--worktree"], Nothing, Drop),
        (&["--archived"], Bool, Drop),
        (&["--no-archived"], Bool, Drop),
        (&["--thinking"], Bool, Drop),
        (&["--no-thinking"], Bool, Drop),
        (&["-c", "--continue"], Bool, Drop),
        (&["--no-continue"], Bool, Drop),
        (&["-s", "--session"], One, Drop),
        (&["--fork"], Bool, Drop),
        (&["--no-fork"], Bool, Drop),
    ]
};

/// Flags of `cursor-agent`, checked against `cursor-agent --help` of version
/// 2026.11.30. It has no flags for tool lists, a settings file or an MCP file.
const CURSOR_FLAGS: &[Flag] = {
    use {OnResume::*, Takes::*};
    &[
        (&["--model"], One, Keep),
        (&["--mode"], One, Keep),
        (&["--plan"], Nothing, Keep),
        (&["-f", "--force"], Nothing, Keep),
        (&["--yolo"], Nothing, Keep),
        (&["--auto-review"], Nothing, Keep),
        (&["--sandbox"], One, Keep),
        (&["--approve-mcps"], Nothing, Keep),
        (&["--trust"], Nothing, Keep),
        (&["--add-dir"], One, Keep),
        (&["--api-key"], One, Keep),
        (&["-H", "--header"], One, Keep),
        (&["-e", "--endpoint"], One, Keep),
        (&["--output-format"], One, Drop),
        (&["--workspace"], One, Keep),
        (&["--plugin-dir"], One, Keep),
        (&["-w", "--worktree"], Optional, Keep),
        (&["--worktree-base"], One, Keep),
        (&["--skip-worktree-setup"], Nothing, Keep),
        (&["--continue"], Nothing, Drop),
        (&["--resume"], Optional, Drop),
    ]
};

/// Flags of `codex`, checked against `codex --help` and `codex resume --help` of
/// version 0.180.0. `--worktree` is dropped: the conversation keeps its directory.
const CODEX_FLAGS: &[Flag] = {
    use {OnResume::*, Takes::*};
    &[
        (&["-c", "--config"], One, Keep),
        (&["--enable"], One, Keep),
        (&["--disable"], One, Keep),
        (&["--remote"], One, Keep),
        (&["--remote-auth-token-env"], One, Keep),
        (&["--strict-config"], Nothing, Keep),
        (&["-m", "--model"], One, Keep),
        (&["--oss"], Nothing, Keep),
        (&["--local-provider"], One, Keep),
        (&["-p", "--profile"], One, Keep),
        (&["-s", "--sandbox"], One, Keep),
        (&["--approve-for-me"], Nothing, Keep),
        (
            &["--dangerously-bypass-approvals-and-sandbox"],
            Nothing,
            Keep,
        ),
        (&["--dangerously-bypass-hook-trust"], Nothing, Keep),
        (&["-C", "--cd"], One, Keep),
        (&["--add-dir"], One, Keep),
        (&["-a", "--ask-for-approval"], One, Keep),
        (&["--search"], Nothing, Keep),
        (&["--no-alt-screen"], Nothing, Keep),
        (&["--no-daemon"], Nothing, Keep),
        (&["--cloud"], Nothing, Cloud),
        (&["--env"], One, Drop),
        (&["-i", "--image"], Many, Drop),
        (&["--worktree"], Nothing, Drop),
        (&["--last"], Nothing, Drop),
        (&["--all"], Nothing, Drop),
        (&["--include-non-interactive"], Nothing, Drop),
    ]
};
const CODEX_SUBCOMMANDS: &[&str] = &[
    "agents",
    "exec",
    "e",
    "review",
    "login",
    "logout",
    "mcp",
    "plugin",
    "app-server",
    "remote-control",
    "completion",
    "update",
    "doctor",
    "sandbox",
    "debug",
    "resume",
    "queue",
    "archive",
    "delete",
    "migrate-rollouts",
    "migrate-nfs-db",
    "unarchive",
    "fork",
    "exec-server",
    "features",
    "help",
];

/// Flags of `grok`, checked against `grok --help` of version 2.0.31.
const GROK_FLAGS: &[Flag] = {
    use {OnResume::*, Takes::*};
    &[
        (&["--add-dir"], One, Keep),
        (&["--agent"], One, Keep),
        (&["--agents"], One, Keep),
        (&["--allow", "--allowedTools", "--allowed-tools"], One, Keep),
        (&["--always-approve"], Nothing, Keep),
        (&["--cwd"], One, Keep),
        (&["--deny", "--disallowedTools"], One, Keep),
        (&["--disable-web-search"], Nothing, Keep),
        (&["--disallowed-tools"], One, Keep),
        (&["--fullscreen"], Nothing, Keep),
        (&["--leader-socket"], One, Keep),
        (&["-m", "--model"], One, Keep),
        (&["--minimal"], Nothing, Keep),
        (&["--no-alt-screen"], Nothing, Keep),
        (&["--no-memory"], Nothing, Keep),
        (&["--no-plan"], Nothing, Keep),
        (&["--no-subagents"], Nothing, Keep),
        (&["--permission-mode"], One, Keep),
        (&["--reasoning-effort", "--effort"], One, Keep),
        (&["--rules"], One, Keep),
        (&["--sandbox"], One, Keep),
        (&["--system-prompt", "--system-prompt-override"], One, Keep),
        (&["--system-prompt-file"], One, Keep),
        (&["--tools"], One, Keep),
        (&["-w", "--worktree"], Optional, Drop),
        (&["--worktree-ref"], One, Drop),
        (&["--debug"], Nothing, Drop),
        (&["--debug-file"], One, Drop),
        (&["--include-partial-messages"], Nothing, Drop),
        (&["--json-schema"], One, Drop),
        (&["--max-turns"], One, Drop),
        (&["--memory-flush"], Nothing, Drop),
        (&["--oauth"], Nothing, Drop),
        (&["--output-format"], One, Drop),
        (&["-p", "--single"], Optional, Drop),
        (&["--prompt-file"], One, Drop),
        (&["--prompt-json"], One, Drop),
        (&["--restore-code"], Nothing, Drop),
        (&["--verbatim"], Nothing, Drop),
        (&["-c", "--continue"], Nothing, Drop),
        (&["-r", "--resume"], Optional, Drop),
        (&["--fork"], Optional, Drop),
        (&["--fork-session"], Nothing, Drop),
        (&["-s", "--session-id"], One, Drop),
    ]
};
const GROK_SUBCOMMANDS: &[&str] = &[
    "about",
    "agent",
    "agent-host",
    "automations",
    "bedrock",
    "clone",
    "cloud",
    "completions",
    "dashboard",
    "doctor",
    "du",
    "env",
    "export",
    "generate-rule",
    "help",
    "inspect",
    "leader",
    "login",
    "logout",
    "mcp",
    "memory",
    "models",
    "persist",
    "plugin",
    "sessions",
    "setup",
    "team",
    "trace",
    "update",
    "usage",
    "version",
    "whoami",
    "worker",
    "worktree",
    "wrap",
];

/// Flags of `pi`, checked against `pi --help` of version 1.5.0.
const PI_FLAGS: &[Flag] = {
    use {OnResume::*, Takes::*};
    &[
        (&["--provider"], One, Keep),
        (&["--model"], One, Keep),
        (&["--models"], One, Keep),
        (&["--api-key"], One, Keep),
        (&["--system-prompt"], One, Keep),
        (&["--append-system-prompt"], One, Keep),
        (&["--session-dir"], One, Keep),
        (&["--no-tools", "-nt"], Nothing, Keep),
        (&["--no-builtin-tools", "-nbt"], Nothing, Keep),
        (&["--tools", "-t"], One, Keep),
        (&["--exclude-tools", "-xt"], One, Keep),
        (&["--thinking"], One, Keep),
        (&["--extension", "-e"], One, Keep),
        (&["--no-extensions", "-ne"], Nothing, Keep),
        (&["--no-mcp"], Nothing, Keep),
        (&["--skill"], One, Keep),
        (&["--no-skills", "-ns"], Nothing, Keep),
        (&["--prompt-template"], One, Keep),
        (&["--no-prompt-templates", "-np"], Nothing, Keep),
        (&["--theme"], One, Keep),
        (&["--use-theme"], One, Keep),
        (&["--no-themes"], Nothing, Keep),
        (&["--no-context-files", "-nc"], Nothing, Keep),
        (&["--tui-mode"], One, Keep),
        (&["--approve", "-a"], Nothing, Keep),
        (&["--no-approve", "-na"], Nothing, Keep),
        (&["--offline"], Nothing, Keep),
        (&["--mode"], One, Drop),
        (&["--print", "-p"], Nothing, Drop),
        (&["--continue", "-c"], Nothing, Drop),
        (&["--resume", "-r"], Nothing, Drop),
        (&["--session"], One, Drop),
        (&["--session-id"], One, Drop),
        (&["--fork"], One, Drop),
        (&["--no-session"], Nothing, Drop),
        (&["--name", "-n"], One, Drop),
        (&["--export"], One, Drop),
        (&["--list-models"], Optional, Drop),
        (&["--verbose"], Nothing, Drop),
    ]
};
const PI_SUBCOMMANDS: &[&str] = &[
    "install",
    "remove",
    "uninstall",
    "update",
    "list",
    "config",
    "auth",
    "mcp",
];

/// Flags of `agy`, checked against `agy --help` of version 1.6.6.
const AGY_FLAGS: &[Flag] = {
    use {OnResume::*, Takes::*};
    &[
        (&["--add-dir"], One, Keep),
        (&["--agent"], One, Keep),
        (&["--dangerously-skip-permissions"], Nothing, Keep),
        (&["--effort"], One, Keep),
        (&["--mode"], One, Keep),
        (&["--model"], One, Keep),
        (&["--no-server"], Nothing, Keep),
        (&["--project"], One, Keep),
        (&["--sandbox"], Nothing, Keep),
        (&["--server"], Nothing, Keep),
        (&["--settings"], One, Keep),
        (&["--remote-agent"], Nothing, Cloud),
        (&["--remote-control"], Nothing, Drop),
        (&["--new-project"], Nothing, Drop),
        (&["--disable-slash-commands"], Nothing, Keep),
        (&["--hub"], Nothing, Drop),
        (&["--hub-port"], One, Drop),
        (&["--input-format"], One, Drop),
        (&["--output-format"], One, Drop),
        (&["--json-schema"], One, Drop),
        (&["--log-file"], One, Drop),
        (&["-p", "--print", "--prompt"], One, Drop),
        (&["-i", "--prompt-interactive"], One, Drop),
        (&["-c", "--continue"], Nothing, Drop),
        (&["-r", "--resume", "--conversation"], One, Drop),
    ]
};
const AGY_SUBCOMMANDS: &[&str] = &[
    "acp",
    "agent",
    "agents",
    "agentview",
    "changelog",
    "conversations",
    "help",
    "install",
    "login",
    "logout",
    "mcp",
    "mic-serve",
    "models",
    "plugin",
    "plugins",
    "remote-control",
    "server",
    "update",
    "usage",
];

const CODEX: Cli = Cli {
    flags: CODEX_FLAGS,
    subcommands: CODEX_SUBCOMMANDS,
    reads: Reads::Clap,
};
const GROK: Cli = Cli {
    flags: GROK_FLAGS,
    subcommands: GROK_SUBCOMMANDS,
    reads: Reads::Clap,
};
const PI: Cli = Cli {
    flags: PI_FLAGS,
    subcommands: PI_SUBCOMMANDS,
    reads: Reads::Pi,
};
const AGY: Cli = Cli {
    flags: AGY_FLAGS,
    subcommands: AGY_SUBCOMMANDS,
    reads: Reads::Go,
};
const CLAUDE: Cli = Cli {
    flags: CLAUDE_FLAGS,
    subcommands: CLAUDE_SUBCOMMANDS,
    reads: Reads::AnyValue,
};
const OPENCODE: Cli = Cli {
    flags: OPENCODE_FLAGS,
    subcommands: OPENCODE_SUBCOMMANDS,
    reads: Reads::PlainValue,
};
const CURSOR: Cli = Cli {
    flags: CURSOR_FLAGS,
    subcommands: CURSOR_SUBCOMMANDS,
    reads: Reads::AnyValue,
};

/// Saved arguments, sorted for a resume.
#[derive(Default)]
struct SortedArgs {
    /// Listed flags and their values: what a resume passes on.
    kept: Vec<String>,
    /// The directory `opencode` was started in.
    directory: Option<String>,
    /// Listed flags a resume leaves out, by name. Never holds a value.
    dropped: Vec<String>,
    /// Options in no table. They are only counted: the word may be a secret.
    unknown: usize,
    positionals: usize,
}

/// Why none of the saved arguments can be passed on.
const UNREADABLE: &str =
    "the saved arguments could not be read reliably; none were passed to the resumed session";
const SUBCOMMAND: &str =
    "the saved arguments use a subcommand; none were passed to the resumed session";
const CLOUD: &str =
    "the saved arguments start a cloud session; none were passed to the resumed session";
const DIRECTORY_GONE: &str =
    "the saved directory is gone; no saved arguments were passed to the resumed session";

fn is_flag(arg: &str) -> bool {
    arg.len() > 1 && arg.starts_with('-')
}

fn sort_args(cli: &Cli, args: &[String]) -> Result<SortedArgs, &'static str> {
    let directory_first = cli.reads == Reads::PlainValue;
    let whole_words = matches!(cli.reads, Reads::Pi | Reads::Go);
    // Whether a required value is the next word even if that looks like an option.
    let any_value = matches!(cli.reads, Reads::AnyValue | Reads::Pi | Reads::Go);
    let mut out = SortedArgs::default();
    let mut first_positional = true;
    let mut after_unknown = false;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            let rest = args.len() - i - 1;
            // `opencode` may find its directory there.
            if directory_first && rest > 0 {
                return Err(UNREADABLE);
            }
            out.positionals += rest;
            break;
        }
        if !is_flag(arg) {
            if first_positional && cli.subcommands.contains(&arg) {
                return Err(SUBCOMMAND);
            }
            if cli.reads == Reads::Go {
                // Perhaps the value of that option, with more options behind it.
                if after_unknown {
                    return Err(UNREADABLE);
                }
                out.positionals += args.len() - i;
                break;
            }
            if directory_first && first_positional {
                if after_unknown {
                    return Err(UNREADABLE);
                }
                out.directory = Some(args[i].clone());
            } else {
                out.positionals += 1;
            }
            first_positional = false;
            after_unknown = false;
            i += 1;
            continue;
        }
        let long = arg.starts_with("--");
        let go_name;
        let name = if cli.reads == Reads::Go {
            let word = arg.split('=').next().unwrap_or(arg).trim_start_matches('-');
            go_name = format!("{}{word}", if word.len() == 1 { "-" } else { "--" });
            &go_name
        } else if long || whole_words {
            arg.split('=').next().unwrap_or(arg)
        } else {
            let end = arg.char_indices().nth(2).map_or(arg.len(), |(at, _)| at);
            &arg[..end]
        };
        let flag = cli.flags.iter().find(|f| f.0.contains(&name));
        // `--flag=value`, or a short flag with its value attached.
        let attached = if long || whole_words {
            arg.contains('=')
        } else {
            arg.len() > name.len()
        };
        let takes_value =
            flag.is_some_and(|f| matches!(f.1, Takes::One | Takes::Optional | Takes::Many));
        // Several short flags in one word, or one flag and its value?
        if !long && !whole_words && attached && !takes_value {
            return Err(UNREADABLE);
        }
        // Not known to be read as a value.
        if cli.reads == Reads::Pi && attached && flag.is_some() {
            return Err(UNREADABLE);
        }
        after_unknown = flag.is_none() && !attached;
        let Some(&(_, takes, on_resume)) = flag else {
            out.unknown += 1;
            i += 1;
            continue;
        };
        if on_resume == OnResume::Cloud {
            return Err(CLOUD);
        }
        // What the others make of a switch with a value is not known.
        if !matches!(cli.reads, Reads::PlainValue | Reads::Go)
            && attached
            && takes == Takes::Nothing
        {
            return Err(UNREADABLE);
        }
        let required = matches!(takes, Takes::One | Takes::Many);
        let next = args.get(i + 1).map(String::as_str);
        if !directory_first && required && !attached && next == Some("--") {
            return Err(UNREADABLE);
        }
        let next = next.filter(|a| *a != "--");
        let word = next.is_some_and(|a| !is_flag(a));
        let values = match takes {
            _ if attached => 0,
            Takes::Nothing => 0,
            Takes::Bool => usize::from(next.is_some_and(|a| BOOLEAN_WORDS.contains(&a))),
            // Read otherwise, `claude --model --x` would grant a permission
            // that the original run never had.
            Takes::One if any_value => usize::from(next.is_some()),
            Takes::One | Takes::Optional => usize::from(word),
            Takes::Many => next.map_or(0, |_| {
                1 + args[i + 2..].iter().take_while(|a| !is_flag(a)).count()
            }),
        };
        let missing = !attached && values == 0 && required;
        if on_resume == OnResume::Keep && !missing {
            out.kept.extend_from_slice(&args[i..=i + values]);
        } else if !out.dropped.iter().any(|n| n == name) {
            out.dropped.push(name.to_string());
        }
        i += 1 + values;
    }
    Ok(out)
}

/// Arguments for a resumed session: the listed flags, then `resume`. The warning
/// says what was left out, without any value.
fn resume_args(
    cli: &Cli,
    saved: &[String],
    directory_gone: bool,
    resume: &[&str],
    warning: Option<String>,
) -> (Vec<String>, Option<String>) {
    // Relative paths would point elsewhere from the directory used instead.
    let sorted = if directory_gone && !saved.is_empty() {
        Err(DIRECTORY_GONE)
    } else {
        sort_args(cli, saved)
    };
    let mut args = Vec::new();
    let dropped = match sorted {
        Err(reason) => Some(reason.to_string()),
        Ok(sorted) => {
            args.extend(sorted.directory);
            args.extend(sorted.kept);
            let mut left_out = Vec::new();
            if !sorted.dropped.is_empty() {
                left_out.push(format!("flags {}", sorted.dropped.join(", ")));
            }
            if sorted.unknown > 0 {
                left_out.push(format!("{} unrecognised option(s)", sorted.unknown));
            }
            if sorted.positionals > 0 {
                left_out.push(format!("{} positional argument(s)", sorted.positionals));
            }
            (!left_out.is_empty()).then(|| {
                format!(
                    "not passed to the resumed session: {}",
                    left_out.join(" and ")
                )
            })
        }
    };
    let warnings: Vec<String> = warning.into_iter().chain(dropped).collect();
    args.extend(resume.iter().map(|s| s.to_string()));
    (args, (!warnings.is_empty()).then(|| warnings.join("; ")))
}

/// How long a `--help` probe may run. Installed agent CLIs answer within 0.1 s
/// when warm; 5 s leaves room for a cold start of a script-based CLI, and the two
/// probes a resume can make stay well inside a client's 30 s reply timeout.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// How much a probe may print, stdout and stderr together. The longest `--help`
/// measured among installed agent CLIs was 23 KiB; a few megabytes of help text
/// are still accepted.
const PROBE_MAX_OUTPUT: usize = 8 * 1024 * 1024;

fn cli_supports_flag(program: &str, flag: &str) -> bool {
    let mut probe = Command::new(program);
    for name in aibterm_pty::CREDENTIAL_ENV_VARS {
        probe.env_remove(name);
    }
    probe.arg("--help");
    bounded_output(probe, PROBE_TIMEOUT, PROBE_MAX_OUTPUT).is_some_and(|(stdout, stderr)| {
        String::from_utf8_lossy(&stdout).contains(flag)
            || String::from_utf8_lossy(&stderr).contains(flag)
    })
}

/// Run `cmd` and collect its stdout and stderr. `None` if it cannot be started,
/// or runs longer than `timeout`, or prints more than `max_output` bytes; it is
/// then killed, with anything it started, and reaped.
fn bounded_output(
    mut cmd: Command,
    timeout: Duration,
    max_output: usize,
) -> Option<(Vec<u8>, Vec<u8>)> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Its own process group, so that a helper holding the pipes dies with it.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let deadline = Instant::now() + timeout;
    let mut child = cmd.spawn().ok()?;

    let (tx, rx) = mpsc::sync_channel::<(usize, Vec<u8>)>(4);
    let pipes: [Option<Box<dyn Read + Send>>; 2] = [
        child.stdout.take().map(|p| Box::new(p) as _),
        child.stderr.take().map(|p| Box::new(p) as _),
    ];
    for (stream, pipe) in pipes.into_iter().enumerate() {
        let Some(mut pipe) = pipe else { continue };
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            while let Ok(n @ 1..) = pipe.read(&mut buf) {
                if tx.send((stream, buf[..n].to_vec())).is_err() {
                    break;
                }
            }
        });
    }
    drop(tx);

    let mut output = [Vec::new(), Vec::new()];
    let finished = loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok((stream, chunk)) => {
                output[stream].extend_from_slice(&chunk);
                if output[0].len() + output[1].len() > max_output {
                    break false;
                }
            }
            // Both pipes are closed; the program may still be running.
            Err(RecvTimeoutError::Disconnected) => break wait_until(&mut child, deadline),
            Err(RecvTimeoutError::Timeout) => break false,
        }
    };
    if !finished {
        // Before the wait, while the process group id cannot have been reused.
        #[cfg(unix)]
        // SAFETY: a negative pid signals the group created for this child above.
        unsafe {
            libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
        }
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }
    let [stdout, stderr] = output;
    Some((stdout, stderr))
}

/// Reap `child` if it exits before `deadline`.
fn wait_until(child: &mut Child, deadline: Instant) -> bool {
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            _ => return false,
        }
    }
}

fn which_bin(names: &[&str]) -> Option<PathBuf> {
    for n in names {
        if let Ok(p) = which::which(n) {
            return Some(p);
        }
    }
    None
}

macro_rules! simple_harness {
    ($ty:ident, $kind:expr, $bins:expr) => {
        pub struct $ty;
        impl Harness for $ty {
            fn kind(&self) -> HarnessKind {
                $kind
            }
            fn detect(&self) -> bool {
                self.binary_path().is_some()
            }
            fn binary_path(&self) -> Option<PathBuf> {
                which_bin($bins)
            }
            fn spawn_cmd(&self, opts: &HarnessOpts) -> Command {
                let bin = self
                    .binary_path()
                    .unwrap_or_else(|| PathBuf::from($bins[0]));
                let mut cmd = Command::new(bin);
                if let Some(cwd) = &opts.cwd {
                    cmd.current_dir(cwd);
                }
                for a in &opts.args {
                    cmd.arg(a);
                }
                for (k, v) in &opts.env {
                    cmd.env(k, v);
                }
                cmd
            }
        }
    };
}

simple_harness!(
    CursorAgent,
    HarnessKind::CursorAgent,
    &["agent", "cursor-agent", "cursor"]
);
simple_harness!(Claude, HarnessKind::Claude, &["claude"]);
simple_harness!(OpenCode, HarnessKind::OpenCode, &["opencode"]);
simple_harness!(Grok, HarnessKind::Grok, &["grok"]);
simple_harness!(Agy, HarnessKind::Agy, &["agy"]);
simple_harness!(Pi, HarnessKind::Pi, &["pi"]);
simple_harness!(Codex, HarnessKind::Codex, &["codex"]);
simple_harness!(Devin, HarnessKind::Devin, &["devin"]);

pub struct ShellHarness;
impl Harness for ShellHarness {
    fn kind(&self) -> HarnessKind {
        HarnessKind::Shell
    }
    fn detect(&self) -> bool {
        true
    }
    fn binary_path(&self) -> Option<PathBuf> {
        std::env::var_os("SHELL")
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from("/bin/sh")))
    }
    fn spawn_cmd(&self, opts: &HarnessOpts) -> Command {
        let bin = self.binary_path().unwrap();
        let mut cmd = Command::new(bin);
        if opts.args.is_empty() {
            cmd.arg("-l");
        } else {
            for a in &opts.args {
                cmd.arg(a);
            }
        }
        if let Some(cwd) = &opts.cwd {
            cmd.current_dir(cwd);
        }
        for (k, v) in &opts.env {
            cmd.env(k, v);
        }
        cmd
    }
}

pub struct Registry {
    harnesses: Vec<Box<dyn Harness>>,
    directory_gone: bool,
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

impl Registry {
    pub fn new() -> Self {
        Self {
            directory_gone: false,
            harnesses: vec![
                Box::new(ShellHarness),
                Box::new(CursorAgent),
                Box::new(Claude),
                Box::new(Codex),
                Box::new(OpenCode),
                Box::new(Grok),
                Box::new(Agy),
                Box::new(Pi),
                Box::new(Devin),
            ],
        }
    }

    pub fn get(&self, kind: &HarnessKind) -> Option<&dyn Harness> {
        // A profile is `claude` with another configuration directory.
        let kind = match kind {
            HarnessKind::ClaudeProfile(_) => &HarnessKind::Claude,
            other => other,
        };
        self.harnesses
            .iter()
            .find(|h| h.kind() == *kind)
            .map(|h| h.as_ref())
    }

    pub fn list(&self) -> Vec<HarnessListEntry> {
        let entry = |kind: HarnessKind, h: &dyn Harness| HarnessListEntry {
            available: h.detect(),
            spawnable: Self::can_spawn(&kind),
            binary: h.binary_path().map(|p| p.display().to_string()),
            kind,
        };
        let mut list = Vec::new();
        for h in &self.harnesses {
            list.push(entry(h.kind(), h.as_ref()));
            if h.kind() == HarnessKind::Claude {
                let profiles = conversation::claude_profiles();
                list.extend(profiles.into_iter().map(|kind| entry(kind, h.as_ref())));
            }
        }
        list
    }

    /// Harnesses the daemon can start; `devin` is only detected.
    pub fn can_spawn(kind: &HarnessKind) -> bool {
        matches!(
            kind,
            HarnessKind::Shell
                | HarnessKind::CursorAgent
                | HarnessKind::Claude
                | HarnessKind::ClaudeProfile(_)
                | HarnessKind::Codex
                | HarnessKind::OpenCode
                | HarnessKind::Grok
                | HarnessKind::Agy
                | HarnessKind::Pi
                | HarnessKind::Custom(_)
        )
    }

    /// Resolve program + args for PTY spawn. The directory is the caller's
    /// `opts.cwd`, unchanged; `None` means the caller named none.
    pub fn resolve_spawn(
        &self,
        kind: &HarnessKind,
        opts: &HarnessOpts,
    ) -> Result<(PathBuf, Vec<String>, Option<PathBuf>), String> {
        if let HarnessKind::Custom(bin) = kind {
            if bin.trim().is_empty() {
                return Err("custom harness binary path must not be empty".into());
            }
            let cwd = opts.cwd.as_ref().map(PathBuf::from);
            return Ok((PathBuf::from(bin), opts.args.clone(), cwd));
        }
        let h = self
            .get(kind)
            .ok_or_else(|| format!("unknown harness: {}", kind.as_str()))?;
        if !Self::can_spawn(kind) {
            return Err(format!("harness is detect-only: {}", kind.as_str()));
        }
        if !h.detect() && !matches!(kind, HarnessKind::Shell) {
            return Err(format!(
                "harness not available: {} (binary not on PATH)",
                kind.as_str()
            ));
        }
        let cmd = h.spawn_cmd(opts);
        let program = PathBuf::from(cmd.get_program());
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let cwd = opts.cwd.as_ref().map(PathBuf::from);
        Ok((program, args, cwd))
    }

    /// Say that the saved session directory no longer exists and the program
    /// starts elsewhere: a resume then passes on no saved argument.
    pub fn directory_gone(mut self, gone: bool) -> Self {
        self.directory_gone = gone;
        self
    }

    /// Resolve a per-harness resume command, probing the CLI's `--help` output
    /// before injecting version-sensitive flags. A resume passes on the listed
    /// flags of the saved arguments, those whose loss could change what the
    /// agent may do, where it works or which server it talks to, and warns about
    /// the rest. Arguments that cannot be read with certainty are all left out. When a flag is
    /// unsupported it falls back to `saved_argv`, unchanged, with a warning.
    pub fn resolve_resume(
        &self,
        kind: Option<&HarnessKind>,
        saved_argv: &[String],
        resume_id: Option<&str>,
    ) -> ResumePlan {
        self.resolve_resume_with_probe(kind, saved_argv, resume_id, cli_supports_flag)
    }

    pub fn resolve_resume_with_probe<F>(
        &self,
        kind: Option<&HarnessKind>,
        saved_argv: &[String],
        resume_id: Option<&str>,
        probe: F,
    ) -> ResumePlan
    where
        F: Fn(&str, &str) -> bool,
    {
        let default_prog = || {
            std::env::var("SHELL")
                .or_else(|_| Ok::<_, std::env::VarError>("/bin/sh".into()))
                .unwrap_or_else(|_| "/bin/sh".into())
        };
        let program = saved_argv
            .first()
            .cloned()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                kind.and_then(|k| self.get(k))
                    .and_then(|h| h.binary_path())
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(default_prog)
            });
        let base_args: Vec<String> = if saved_argv.len() > 1 {
            saved_argv[1..].to_vec()
        } else {
            Vec::new()
        };

        let non_empty_resume_id = resume_id.filter(|s| !s.is_empty());
        let invalid_resume_id = non_empty_resume_id.is_some_and(|id| !is_valid_resume_id(id));
        let valid_resume_id = non_empty_resume_id.filter(|id| is_valid_resume_id(id));
        let invalid_warning = || {
            invalid_resume_id.then(|| {
                "ignoring invalid resume_id (must not start with '-', contain whitespace/control chars, or exceed 128 bytes)"
                    .to_string()
            })
        };

        let resumed = |cli, resume: &[&str], warning, strategy: &str| {
            let (args, warning) =
                resume_args(cli, &base_args, self.directory_gone, resume, warning);
            ResumePlan {
                program: program.clone(),
                args,
                strategy: strategy.into(),
                warning,
            }
        };
        let relaunched = |warning: &str| ResumePlan {
            program: program.clone(),
            args: base_args.clone(),
            strategy: "relaunch-fallback".into(),
            warning: Some(warning.into()),
        };

        match kind {
            Some(HarnessKind::Claude | HarnessKind::ClaudeProfile(_)) => {
                if let Some(id) = valid_resume_id {
                    if probe(&program, "--resume") {
                        return resumed(&CLAUDE, &["--resume", id], None, "claude-resume-id");
                    }
                }
                if probe(&program, "--continue") {
                    resumed(
                        &CLAUDE,
                        &["--continue"],
                        invalid_warning(),
                        "claude-continue",
                    )
                } else {
                    let msg = if invalid_resume_id {
                        "ignored invalid resume_id and claude binary does not advertise --resume/--continue; relaunching without resume flag"
                    } else {
                        "claude binary does not advertise --resume/--continue; relaunching without resume flag"
                    };
                    relaunched(msg)
                }
            }
            Some(HarnessKind::OpenCode) => {
                if let Some(id) = valid_resume_id.filter(|id| id.starts_with("ses")) {
                    if probe(&program, "--session") {
                        return resumed(&OPENCODE, &["--session", id], None, "opencode-session-id");
                    }
                }
                if probe(&program, "--continue") {
                    resumed(&OPENCODE, &["--continue"], None, "opencode-continue")
                } else {
                    relaunched(
                        "opencode binary does not advertise --continue; relaunching without resume flag",
                    )
                }
            }
            Some(HarnessKind::CursorAgent) => {
                if probe(&program, "--resume") {
                    let mut resume = vec!["--resume"];
                    resume.extend(valid_resume_id);
                    resumed(&CURSOR, &resume, invalid_warning(), "cursor-agent-resume")
                } else {
                    let msg = if invalid_resume_id {
                        "ignored invalid resume_id and cursor-agent binary does not advertise --resume; relaunching without resume flag"
                    } else {
                        "cursor-agent binary does not advertise --resume; relaunching without resume flag"
                    };
                    relaunched(msg)
                }
            }
            // Without an id these start afresh: "the latest conversation" may be
            // another session's.
            Some(HarnessKind::Codex | HarnessKind::Grok | HarnessKind::Agy | HarnessKind::Pi) => {
                let (cli, option, strategy) = match kind {
                    Some(HarnessKind::Codex) => (&CODEX, "resume", "codex-resume-id"),
                    Some(HarnessKind::Grok) => (&GROK, "--resume", "grok-resume-id"),
                    Some(HarnessKind::Agy) => (&AGY, "--conversation", "agy-conversation-id"),
                    _ => (&PI, "--session-id", "pi-session-id"),
                };
                let Some(id) = valid_resume_id else {
                    return relaunched(
                        "the conversation of the saved session is not known; starting a new one",
                    );
                };
                if !probe(&program, option.trim_start_matches('-')) {
                    return relaunched(
                        "the program does not advertise its resume option; starting a new conversation",
                    );
                }
                let mut plan = resumed(cli, &[], None, strategy);
                // First, where no prompt or `--` can hide it.
                plan.args.splice(0..0, [option.to_string(), id.to_string()]);
                plan
            }
            _ => ResumePlan {
                program,
                args: base_args,
                strategy: "cwd-only".into(),
                warning: None,
            },
        }
    }

    pub fn signal_policy(&self, kind: &HarnessKind, signal: &HarnessSignal) -> RestartPolicy {
        let _ = signal;
        self.get(kind)
            .map(|h| h.restart_hint())
            .unwrap_or(RestartPolicy::Relaunch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script]);
        cmd
    }

    #[cfg(unix)]
    #[test]
    fn a_probe_that_prints_too_much_is_cut_off() {
        let long = Duration::from_secs(60);
        let (out, err) = bounded_output(sh("echo out; echo err >&2"), long, 64).unwrap();
        assert_eq!((out, err), (b"out\n".to_vec(), b"err\n".to_vec()));
        let start = Instant::now();
        assert_eq!(
            bounded_output(sh("while :; do echo --resume; done"), long, 4096),
            None
        );
        assert!(start.elapsed() < long);
    }

    #[cfg(unix)]
    #[test]
    fn a_probe_that_runs_too_long_is_stopped() {
        let start = Instant::now();
        assert_eq!(
            bounded_output(sh("sleep 60"), Duration::from_millis(300), 4096),
            None
        );
        assert!(start.elapsed() < Duration::from_secs(30));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_stopped_probe_takes_its_helpers_with_it() {
        let file = std::env::temp_dir().join(format!("aib-probe-{}", std::process::id()));
        // The helper holds the pipes, and outlives a kill of the shell alone. The shell
        // goes over the output limit only after it has written the helper's pid, so the
        // file is complete when the probe is stopped, however slow the machine is.
        let script = format!(
            "sleep 60 & echo $! > '{}'; while :; do echo filler; done",
            file.display()
        );
        assert_eq!(
            bounded_output(sh(&script), Duration::from_secs(60), 4096),
            None
        );
        let pid = std::fs::read_to_string(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert!(pid.trim().parse::<u32>().is_ok(), "{pid:?}");
        let stat = format!("/proc/{}/stat", pid.trim());
        let deadline = Instant::now() + Duration::from_secs(10);
        // Gone, or a zombie waiting for whoever adopted it.
        while std::fs::read_to_string(&stat).is_ok_and(|s| !s.contains(") Z ")) {
            assert!(Instant::now() < deadline, "helper survived the probe");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn shell_always_available() {
        let reg = Registry::new();
        let shell = reg.get(&HarnessKind::Shell).unwrap();
        assert!(shell.detect());
    }

    #[test]
    fn list_includes_phase1() {
        let list = Registry::new().list();
        let kinds: Vec<_> = list.iter().map(|e| e.kind.as_str().to_string()).collect();
        assert!(kinds.iter().any(|k| k == "cursor-agent"));
        assert!(kinds.iter().any(|k| k == "claude"));
        assert!(kinds.iter().any(|k| k == "opencode"));
    }

    #[test]
    fn stubs_are_detect_only() {
        assert!(Registry::can_spawn(&HarnessKind::Grok));
        assert!(!Registry::can_spawn(&HarnessKind::Devin));
        assert!(Registry::can_spawn(&HarnessKind::Claude));
        let err = Registry::new()
            .resolve_spawn(&HarnessKind::Devin, &HarnessOpts::default())
            .unwrap_err();
        assert!(err.contains("detect-only"));
    }

    #[test]
    fn custom_and_shell_args_resolve_for_spawn() {
        let reg = Registry::new();
        let (prog, args, _) = reg
            .resolve_spawn(
                &HarnessKind::Custom("/bin/sh".into()),
                &HarnessOpts {
                    args: vec!["-c".into(), "exit 1".into()],
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(prog, PathBuf::from("/bin/sh"));
        assert_eq!(args, vec!["-c", "exit 1"]);

        let (_, shell_args, _) = reg
            .resolve_spawn(
                &HarnessKind::Shell,
                &HarnessOpts {
                    args: vec!["-c".into(), "true".into()],
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(shell_args, vec!["-c", "true"]);
    }

    #[test]
    fn resume_recipes_probe_flags_and_warn_on_fallback() {
        let reg = Registry::new();

        // Claude with resume_id + --resume
        let p = reg.resolve_resume_with_probe(
            Some(&HarnessKind::Claude),
            &["claude".into()],
            Some("sess-42"),
            |_, flag| flag == "--resume",
        );
        assert_eq!(p.args, vec!["--resume", "sess-42"]);
        assert_eq!(p.strategy, "claude-resume-id");
        assert!(p.warning.is_none());

        // Claude without resume_id falls back to --continue
        let p = reg.resolve_resume_with_probe(
            Some(&HarnessKind::Claude),
            &["claude".into()],
            None,
            |_, flag| flag == "--continue",
        );
        assert_eq!(p.args, vec!["--continue"]);
        assert_eq!(p.strategy, "claude-continue");
        assert!(p.warning.is_none());

        // Claude with no supported flags emits warning and preserves saved args
        let p = reg.resolve_resume_with_probe(
            Some(&HarnessKind::Claude),
            &["claude".into(), "--model".into(), "opus".into()],
            Some("sess-42"),
            |_, _| false,
        );
        assert_eq!(p.args, vec!["--model", "opus"]);
        assert_eq!(p.strategy, "relaunch-fallback");
        assert!(p.warning.is_some());

        // OpenCode --continue and fallback
        let p = reg.resolve_resume_with_probe(
            Some(&HarnessKind::OpenCode),
            &["opencode".into()],
            None,
            |_, flag| flag == "--continue",
        );
        assert_eq!(p.args, vec!["--continue"]);
        assert_eq!(p.strategy, "opencode-continue");
        let p_fb = reg.resolve_resume_with_probe(
            Some(&HarnessKind::OpenCode),
            &["opencode".into()],
            None,
            |_, _| false,
        );
        assert_eq!(p_fb.strategy, "relaunch-fallback");
        assert!(p_fb.warning.is_some());

        // CursorAgent with and without resume_id, plus fallback
        let p = reg.resolve_resume_with_probe(
            Some(&HarnessKind::CursorAgent),
            &["agent".into()],
            Some("cur-7"),
            |_, flag| flag == "--resume",
        );
        assert_eq!(p.args, vec!["--resume", "cur-7"]);
        let p_no_id = reg.resolve_resume_with_probe(
            Some(&HarnessKind::CursorAgent),
            &["agent".into()],
            None,
            |_, flag| flag == "--resume",
        );
        assert_eq!(p_no_id.args, vec!["--resume"]);
        let p_fb = reg.resolve_resume_with_probe(
            Some(&HarnessKind::CursorAgent),
            &["agent".into()],
            None,
            |_, _| false,
        );
        assert_eq!(p_fb.strategy, "relaunch-fallback");
        assert!(p_fb.warning.is_some());

        // Shell is cwd-only
        let p = reg.resolve_resume_with_probe(
            Some(&HarnessKind::Shell),
            &["/bin/sh".into(), "-l".into()],
            None,
            |_, _| true,
        );
        assert_eq!(p.args, vec!["-l"]);
        assert_eq!(p.strategy, "cwd-only");
        assert!(p.warning.is_none());
    }

    fn plan(kind: HarnessKind, saved: &[&str], supported: bool) -> ResumePlan {
        let argv: Vec<String> = std::iter::once("cli")
            .chain(saved.iter().copied())
            .map(String::from)
            .collect();
        Registry::new()
            .resolve_resume_with_probe(Some(&kind), &argv, Some("id-1"), |_, _| supported)
    }

    #[test]
    fn a_resume_keeps_the_listed_claude_flags() {
        let kept = [
            "--model",
            "opus",
            "--fallback-model=sonnet",
            "--permission-mode",
            "plan",
            "--dangerously-skip-permissions",
            "--allow-dangerously-skip-permissions",
            "--allowedTools",
            "Bash(git *)",
            "Edit",
            "--disallowed-tools=WebFetch",
            "--tools",
            "",
            "--no-chrome",
            "--disable-slash-commands",
            "--restricted",
            "--safe-mode",
            "--settings",
            "s.json",
            "--setting-sources=user",
            "--mcp-config",
            "a.json",
            "b.json",
            "--strict-mcp-config",
            "--add-dir",
            "/a",
            "/b",
            "--bare",
            "--agent",
            "reviewer",
            "--agents={}",
        ];
        let p = plan(HarnessKind::Claude, &kept, true);
        let mut want = kept.to_vec();
        want.extend(["--resume", "id-1"]);
        assert_eq!(p.args, want);
        assert_eq!(p.warning, None);
    }

    #[test]
    fn a_resume_names_what_it_drops_and_no_value() {
        let p = plan(
            HarnessKind::Claude,
            &[
                "secret-prompt",
                "--effort",
                "--dangerously-skip-permissions",
                "--verbose",
                "--unknown=secret-value",
                "--add-dir=/a",
                "secret-after-equals",
                "-r",
                "secret-old-id",
                "--continue",
                "--session-id=secret-uuid",
                "-rsecret",
            ],
            true,
        );
        assert_eq!(p.args, ["--add-dir=/a", "--resume", "id-1"]);
        assert_eq!(
            p.warning.as_deref(),
            Some(
                "not passed to the resumed session: flags --effort, -r, --continue, \
                 --session-id and 2 unrecognised option(s) and 2 positional argument(s)"
            )
        );
    }

    #[test]
    fn a_word_that_is_no_known_option_is_counted_not_printed() {
        for kind in [
            HarnessKind::Claude,
            HarnessKind::CursorAgent,
            HarnessKind::OpenCode,
        ] {
            let p = plan(kind, &["--TOKEN-abc123", "-z"], true);
            assert_eq!(
                p.warning.as_deref(),
                Some("not passed to the resumed session: 2 unrecognised option(s)")
            );
        }
    }

    #[test]
    fn a_combined_short_word_keeps_nothing() {
        for (kind, word) in [
            (HarnessKind::Claude, "-cn"),
            (HarnessKind::Claude, "- secret list item"),
            (HarnessKind::CursorAgent, "-pf"),
            (HarnessKind::OpenCode, "-cx"),
        ] {
            let saved = [word, "--dangerously-skip-permissions", "--auto"];
            let p = plan(kind.clone(), &saved, true);
            assert!(!p.args.iter().any(|a| saved.contains(&a.as_str())), "{p:?}");
            assert_eq!(p.warning.as_deref(), Some(UNREADABLE));
            let p = plan(kind, &saved, false);
            assert_eq!(p.args, saved);
        }
    }

    #[test]
    fn a_required_value_followed_by_a_separator_keeps_nothing() {
        for (kind, flag) in [
            (HarnessKind::Claude, "--model"),
            (HarnessKind::Claude, "--add-dir"),
            (HarnessKind::CursorAgent, "--sandbox"),
        ] {
            let saved = [flag, "--", "--restricted"];
            let p = plan(kind.clone(), &saved, true);
            assert_eq!(p.args[0], "--resume");
            assert_eq!(p.warning.as_deref(), Some(UNREADABLE));
            assert_eq!(plan(kind, &saved, false).args, saved);
        }
    }

    #[test]
    fn a_relaunch_passes_the_saved_arguments_on_unchanged() {
        for (kind, saved) in [
            (
                HarnessKind::Claude,
                &[
                    "--verbose",
                    "first",
                    "--add-dir",
                    "/a",
                    "--continue",
                    "second",
                ][..],
            ),
            (
                HarnessKind::Claude,
                &["--resume", "old", "-c", "--session-id=u"],
            ),
            (
                HarnessKind::OpenCode,
                &["--standalone", "run", "--auto", "--continue", "hello"],
            ),
            (HarnessKind::CursorAgent, &["--resume=old", "--continue"]),
        ] {
            let p = plan(kind, saved, false);
            assert_eq!(p.args, saved);
            assert_eq!(p.strategy, "relaunch-fallback");
            let warning = p.warning.unwrap();
            assert!(
                warning.ends_with("relaunching without resume flag"),
                "{warning}"
            );
        }
    }

    #[test]
    fn a_subcommand_keeps_nothing() {
        for (kind, saved) in [
            (HarnessKind::OpenCode, &["run", "--auto", "task"][..]),
            (HarnessKind::OpenCode, &["run", "-w", "--auto", "task"]),
            (HarnessKind::OpenCode, &["run", "--worktree=x", "--auto"]),
            (HarnessKind::OpenCode, &["run", "--agent", "plan", "--auto"]),
            (HarnessKind::OpenCode, &["mini", "--auto"]),
            (
                HarnessKind::OpenCode,
                &["--standalone", "mini", "--agent", "a"],
            ),
            (
                HarnessKind::Claude,
                &["--dangerously-skip-permissions", "mcp", "serve"],
            ),
            (
                HarnessKind::Claude,
                &["rc", "--permission-mode", "bypassPermissions"],
            ),
            (HarnessKind::Claude, &["remote-control", "--restricted"]),
            (HarnessKind::CursorAgent, &["agent", "--force", "task"]),
        ] {
            let p = plan(kind, saved, true);
            assert_eq!(p.args[0], saved_resume_option(&p), "{p:?}");
            assert_eq!(p.warning.as_deref(), Some(SUBCOMMAND));
        }
        // A later word of the same spelling is part of the prompt.
        let p = plan(HarnessKind::Claude, &["--bare", "fix", "mcp"], true);
        assert_eq!(p.args, ["--bare", "--resume", "id-1"]);
    }

    fn saved_resume_option(p: &ResumePlan) -> &'static str {
        if p.strategy == "opencode-continue" {
            "--continue"
        } else {
            "--resume"
        }
    }

    #[test]
    fn a_cloud_session_keeps_nothing() {
        for cloud in [&["--cloud", "task"][..], &["--cloud=task"], &["--cloud"]] {
            let mut saved = cloud.to_vec();
            saved.push("--dangerously-skip-permissions");
            let p = plan(HarnessKind::Claude, &saved, true);
            assert_eq!(p.args, ["--resume", "id-1"]);
            assert_eq!(p.warning.as_deref(), Some(CLOUD));
        }
    }

    #[test]
    fn a_switch_with_a_value_keeps_nothing() {
        for (kind, switch) in [
            (HarnessKind::Claude, "--restricted=1"),
            (HarnessKind::Claude, "--continue=x"),
            (HarnessKind::CursorAgent, "--force=false"),
        ] {
            let p = plan(kind, &["--model", "m", switch], true);
            assert_eq!(p.args, ["--resume", "id-1"]);
            assert_eq!(p.warning.as_deref(), Some(UNREADABLE));
        }
    }

    #[test]
    fn a_resume_elsewhere_passes_no_saved_argument_on() {
        for (kind, saved) in [
            (HarnessKind::Claude, &["--add-dir", ".."][..]),
            (HarnessKind::OpenCode, &["../proj", "--auto"]),
            (HarnessKind::CursorAgent, &["--workspace", "w", "--force"]),
        ] {
            let argv: Vec<String> = std::iter::once("cli")
                .chain(saved.iter().copied())
                .map(String::from)
                .collect();
            let registry = Registry::new().directory_gone(true);
            let p = registry.resolve_resume_with_probe(Some(&kind), &argv, None, |_, _| true);
            assert_eq!(p.args.len(), 1, "{p:?}");
            assert_eq!(p.warning.as_deref(), Some(DIRECTORY_GONE));
            // A relaunch is left as it was.
            let p = registry.resolve_resume_with_probe(Some(&kind), &argv, None, |_, _| false);
            assert_eq!(p.args, saved);
        }
    }

    #[test]
    fn claude_continue_passes_the_listed_flags_on() {
        let saved = ["cli", "--worktree", "exp", "--model", "m", "prompt"].map(String::from);
        let p = Registry::new().resolve_resume_with_probe(
            Some(&HarnessKind::Claude),
            &saved,
            None,
            |_, _| true,
        );
        assert_eq!(p.strategy, "claude-continue");
        assert_eq!(p.args, ["--worktree", "exp", "--model", "m", "--continue"]);
    }

    #[test]
    fn cursor_agent_resume_without_an_id_passes_the_listed_flags_on() {
        let saved = ["cli", "-w", "exp", "--force", "prompt"].map(String::from);
        let p = Registry::new().resolve_resume_with_probe(
            Some(&HarnessKind::CursorAgent),
            &saved,
            None,
            |_, _| true,
        );
        assert_eq!(p.args, ["-w", "exp", "--force", "--resume"]);
    }

    #[test]
    fn a_resume_keeps_where_the_agent_works_and_whom_it_talks_to() {
        let claude: &[&str] = &[
            "-w",
            "exp",
            "--worktree=exp",
            "--plugin-dir",
            "/p",
            "--plugin-url",
            "u",
            "--system-prompt",
            "s",
            "--system-prompt-file",
            "f",
            "--append-system-prompt",
            "- a",
            "--append-system-prompt-file",
            "g",
            "--permission-prompts",
            "none",
            "--dangerously-skip-permissions",
        ];
        let cursor: &[&str] = &[
            "--worktree",
            "exp",
            "--worktree-base",
            "main",
            "--skip-worktree-setup",
            "--plugin-dir",
            "/p",
            "-e",
            "url",
            "--endpoint=url",
            "-H",
            "A: b",
            "--header",
            "C: d",
            "--api-key",
            "k",
        ];
        for (kind, kept) in [
            (HarnessKind::Claude, claude),
            (HarnessKind::CursorAgent, cursor),
        ] {
            let p = plan(kind, kept, true);
            let mut want = kept.to_vec();
            want.extend(["--resume", "id-1"]);
            assert_eq!(p.args, want);
            assert_eq!(p.warning, None);
        }
    }

    #[test]
    fn opencode_switches_take_every_boolean_word() {
        for word in BOOLEAN_WORDS {
            let p = plan(HarnessKind::OpenCode, &["--auto", word], true);
            assert_eq!(p.args, ["--auto", word, "--continue"]);
            assert_eq!(p.warning, None);
            let p = plan(
                HarnessKind::OpenCode,
                &["--continue", word, "--fork", word],
                true,
            );
            assert_eq!(p.args, ["--continue"]);
        }
    }

    #[test]
    fn opencode_no_auto_and_server_flags_are_kept() {
        let kept = [
            "--auto",
            "--no-auto",
            "--server",
            "url",
            "--standalone",
            "--no-standalone",
        ];
        let p = plan(HarnessKind::OpenCode, &kept, true);
        let mut want = kept.to_vec();
        want.push("--continue");
        assert_eq!(p.args, want);
    }

    #[test]
    fn an_opencode_value_does_not_look_like_an_option() {
        let p = plan(HarnessKind::OpenCode, &["--server", "--auto"], true);
        assert_eq!(p.args, ["--auto", "--continue"]);
        let p = plan(HarnessKind::OpenCode, &["--prompt", "--no-auto"], true);
        assert_eq!(p.args, ["--no-auto", "--continue"]);
    }

    #[test]
    fn a_resume_keeps_the_opencode_directory() {
        for saved in [
            &["/safe/scratch", "--auto"][..],
            &["--auto", "/safe/scratch"],
        ] {
            let p = plan(HarnessKind::OpenCode, saved, true);
            assert_eq!(p.args, ["/safe/scratch", "--auto", "--continue"]);
            assert_eq!(p.warning, None);
        }
        // Ahead of the switches, so that it is never read as their value.
        let p = plan(HarnessKind::OpenCode, &["--auto", "-p", "x", "no"], true);
        assert_eq!(p.args, ["no", "--auto", "--continue"]);
        // Nothing is kept when the directory is not certain.
        for saved in [&["--auto", "--new", "word"][..], &["--auto", "--", "/safe"]] {
            let p = plan(HarnessKind::OpenCode, saved, true);
            assert_eq!(p.args, ["--continue"]);
            assert_eq!(p.warning.as_deref(), Some(UNREADABLE));
        }
    }

    #[test]
    fn a_resume_keeps_nothing_after_a_separator_or_without_a_value() {
        let p = plan(
            HarnessKind::Claude,
            &["--restricted", "--", "--dangerously-skip-permissions"],
            true,
        );
        assert_eq!(p.args, ["--restricted", "--resume", "id-1"]);
        assert_eq!(
            p.warning.as_deref(),
            Some("not passed to the resumed session: 1 positional argument(s)")
        );
        for flag in ["--model", "--add-dir"] {
            let p = plan(HarnessKind::Claude, &["--restricted", flag], true);
            assert_eq!(p.args, ["--restricted", "--resume", "id-1"]);
            assert!(p.warning.unwrap().ends_with(&format!("flags {flag}")));
        }
    }

    #[test]
    fn a_resume_keeps_the_listed_cursor_agent_flags() {
        let kept = [
            "--model=m",
            "--mode",
            "ask",
            "--plan",
            "-f",
            "--force",
            "--yolo",
            "--auto-review",
            "--sandbox",
            "enabled",
            "--approve-mcps",
            "--trust",
            "--add-dir",
            "/a",
            "--workspace",
            "/w",
        ];
        let mut saved = kept.to_vec();
        saved.extend([
            "secret-prompt",
            "--output-format",
            "-secret",
            "--resume",
            "secret-old-id",
        ]);
        let p = plan(HarnessKind::CursorAgent, &saved, true);
        let mut want = kept.to_vec();
        want.extend(["--resume", "id-1"]);
        assert_eq!(p.args, want);
        let warning = p.warning.unwrap();
        assert!(!warning.contains("secret"), "{warning}");
        assert!(
            warning.contains("--output-format, --resume and 1 "),
            "{warning}"
        );
    }

    #[test]
    fn a_resume_keeps_the_opencode_permission_switch_as_given() {
        for kept in [&["--auto"][..], &["--auto=false"], &["--auto", "false"]] {
            let mut saved = kept.to_vec();
            saved.extend([
                "--prompt", "secret", "-s", "old", "-m", "a/b", "dir", "more",
            ]);
            let p = plan(HarnessKind::OpenCode, &saved, true);
            let mut want = vec!["dir"];
            want.extend(kept);
            want.push("--continue");
            assert_eq!(p.args, want);
            assert_eq!(
                p.warning.as_deref(),
                Some(
                    "not passed to the resumed session: flags --prompt, -s, -m \
                     and 1 positional argument(s)"
                )
            );
        }
    }

    /// Saved arguments in which a permission flag is the value of another
    /// option stay that way, so the CLI does not read it as a flag.
    fn assert_passed_as_written(kind: HarnessKind, pairs: &[[&str; 2]]) {
        for pair in pairs {
            let p = plan(kind.clone(), pair, true);
            assert_eq!(p.args, [pair[0], pair[1], "--resume", "id-1"]);
            assert_eq!(p.warning, None);
        }
    }

    #[test]
    fn a_claude_required_value_may_look_like_a_permission_flag() {
        assert_passed_as_written(
            HarnessKind::Claude,
            &[
                ["--model", "--dangerously-skip-permissions"],
                ["--settings", "--allow-dangerously-skip-permissions"],
            ],
        );
    }

    #[test]
    fn a_claude_list_takes_its_first_value_whatever_it_looks_like() {
        assert_passed_as_written(
            HarnessKind::Claude,
            &[
                ["--allowedTools", "--dangerously-skip-permissions"],
                ["--add-dir", "--dangerously-skip-permissions"],
            ],
        );
        let p = plan(
            HarnessKind::Claude,
            &["--tools", "--restricted", "Edit", "--bare"],
            true,
        );
        assert_eq!(p.args[..4], ["--tools", "--restricted", "Edit", "--bare"]);
        assert_eq!(p.warning, None);
    }

    #[test]
    fn a_value_of_a_dropped_claude_option_is_never_kept() {
        for flag in ["--effort", "--debug-file", "--betas", "--file", "--name"] {
            let p = plan(
                HarnessKind::Claude,
                &[flag, "--dangerously-skip-permissions"],
                true,
            );
            assert_eq!(p.args, ["--resume", "id-1"], "{flag}");
            assert!(p.warning.unwrap().ends_with(&format!("flags {flag}")));
        }
    }

    #[test]
    fn a_claude_optional_value_is_not_a_flag() {
        let p = plan(
            HarnessKind::Claude,
            &["--debug", "--dangerously-skip-permissions", "-d", "api"],
            true,
        );
        assert_eq!(
            p.args,
            ["--dangerously-skip-permissions", "--resume", "id-1"]
        );
        assert!(p.warning.unwrap().ends_with("flags --debug, -d"));
    }

    #[test]
    fn a_cursor_agent_required_value_may_look_like_a_permission_flag() {
        assert_passed_as_written(
            HarnessKind::CursorAgent,
            &[
                ["--model", "--force"],
                ["--sandbox", "--yolo"],
                ["--add-dir", "-f"],
                ["--workspace", "--trust"],
            ],
        );
    }

    #[test]
    fn a_harness_without_listed_flags_keeps_none() {
        let saved = ["--model".to_string(), "m".to_string()];
        let (args, warning) = resume_args(
            &Cli {
                flags: &[],
                reads: Reads::AnyValue,
                subcommands: &[],
            },
            &saved,
            false,
            &["--continue"],
            None,
        );
        assert_eq!(args, ["--continue"]);
        assert!(warning.unwrap().contains("1 unrecognised option(s)"));
    }

    #[test]
    fn resume_id_validation_rejects_unsafe_values() {
        assert!(is_valid_resume_id("sess-42"));
        assert!(is_valid_resume_id("abc_123.def:9"));
        let max_ok = "a".repeat(MAX_RESUME_ID_LEN);
        assert!(is_valid_resume_id(&max_ok));

        let too_long = "a".repeat(MAX_RESUME_ID_LEN + 1);
        let invalid = [
            "",
            "-c",
            "--resume",
            "--exec=sh",
            "id with space",
            "id\twith\ttab",
            "id\nnewline",
            "id\rreturn",
            "id\x1b[31m",
            "id\x00nul",
            "id\x7fdel",
            too_long.as_str(),
        ];
        let reg = Registry::new();
        for bad in invalid {
            assert!(!is_valid_resume_id(bad), "expected invalid: {bad:?}");
            let p = reg.resolve_resume_with_probe(
                Some(&HarnessKind::Claude),
                &["claude".into()],
                Some(bad),
                |_, flag| flag == "--resume" || flag == "--continue",
            );
            assert_eq!(p.args, vec!["--continue"], "claude for {bad:?}");
            assert_eq!(p.strategy, "claude-continue");
            assert_eq!(p.warning.is_some(), !bad.is_empty());

            let p = reg.resolve_resume_with_probe(
                Some(&HarnessKind::CursorAgent),
                &["agent".into()],
                Some(bad),
                |_, flag| flag == "--resume",
            );
            assert_eq!(p.args, vec!["--resume"], "cursor-agent for {bad:?}");
            assert_eq!(p.strategy, "cursor-agent-resume");
            assert_eq!(p.warning.is_some(), !bad.is_empty());
        }
    }
}
