# 7. Troubleshooting & FAQ

[← User manual](README.md)

## Common errors

| Symptom | Cause | Fix |
|---------|-------|-----|
| `failed to connect to aibtermd` | Daemon not running / wrong socket | Start `aibtermd`; check `AIBTERM_SOCK` / `AIBTERM_HOME` |
| `doctor` reports daemon unreachable | The daemon has not started or the shell environment differs | Check `aibterm daemon status`, start once if needed and rerun `aibterm doctor` |
| Installer cannot find release files | Cargo output was redirected | Export `CARGO_TARGET_DIR` before building and installing |
| GUI still shows old behavior | A running process or earlier PATH entry is stale | Check `command -v aibterm-gui`, reopen the client and review [upgrade instructions](../running.md#upgrade-or-remove) |
| TCP auth failure | Missing/wrong token | Read `~/.aibterm/auth.token`; set `AIBTERM_TOKEN` |
| `working directory ... cannot be used` | The directory sent to the daemon does not exist there (often: a remote daemon and your local directory) | Pass `--cwd` with a directory on the daemon's machine |
| Local login refused although `auth.token` exists | The file is a symlink, not yours, or readable by group or others, so the client ignores it | Restore a regular file with mode `0600`, or set `AIBTERM_TOKEN` |
| `harness is detect-only` | `devin` cannot be started | Use another harness |
| `harness not available: claude-NAME (no directory ...)` | The profile was never set up | Run `CLAUDE_CONFIG_DIR=~/.claude-NAME claude` once |
| `harness not available` | Binary not on PATH | Install agent CLI or use `shell` |
| `cannot execute ...` | The program is not in the `PATH` the daemon runs it with, is not executable, or its `#!` interpreter is missing. A file of that name in the working directory is not used | Give a path with a slash (`./tool`, `/opt/bin/tool`), fix the file's mode, or pass a `PATH` in the request's environment |
| Screen empty after write | Race / shell prompt | Sleep briefly; use `/bin/sh` + `printf` |
| GUI won't start | Compile/connect error | `cargo build -p aibterm-gui`; ensure daemon up |
| `help` clap panic (old builds) | Duplicate clap help subcommand | Upgrade; `disable_help_subcommand` is set |

## FAQ

**Does quitting the TUI kill sessions?** No — the daemon keeps them.

**Windows?** Not a Phase 1 production target.

**Do I need Zig for libghostty?** Linux builds require Zig 0.17.x. macOS uses a prebuilt archive.

**Where is the Pages site?** [docs/index.html](../index.html) is deployed by the Pages workflow.
