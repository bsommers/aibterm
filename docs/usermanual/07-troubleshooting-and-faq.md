# 7. Troubleshooting & FAQ

[← User manual](README.md)

## Common errors

| Symptom | Cause | Fix |
|---------|-------|-----|
| `failed to connect to aibtermd` | Daemon not running / wrong socket | Start `aibtermd`; check `AIBTERM_SOCK` / `AIBTERM_HOME` |
| TCP auth failure | Missing/wrong token | Read `~/.aibterm/auth.token`; set `AIBTERM_TOKEN` |
| `harness is detect-only` | grok/agy/pi/devin spawn | Use shell/claude/opencode/cursor-agent in Phase 1 |
| `harness not available` | Binary not on PATH | Install agent CLI or use `shell` |
| Screen empty after write | Race / shell prompt | Sleep briefly; use `/bin/sh` + `printf` |
| GUI won't start | Compile/connect error | `cargo build -p aibterm-gui`; ensure daemon up |
| `help` clap panic (old builds) | Duplicate clap help subcommand | Upgrade; `disable_help_subcommand` is set |

## FAQ

**Does quitting the TUI kill sessions?** No — the daemon keeps them.

**Windows?** Not a Phase 1 production target.

**Do I need Zig for libghostty?** No — crates.io `ghostty-vt` ships prebuilts.

**Where is the Pages site?** [docs/index.html](../index.html) (enable GitHub Pages → Deploy from `/docs`).
