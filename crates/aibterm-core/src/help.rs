/// Built-in help text for TUI overlay, CLI, MCP, and GUI.
pub fn help_text() -> String {
    r#"aibterm — AI-aware terminal control plane

SURFACES
  aibtermd          Session daemon (Unix socket; optional TCP for SSH)
  aibterm           CLI client
  aibterm tui       Terminal UI
  aibterm gui       GUI egui+wgpu (styled VT grid, tabs, splits, palette)
  aibterm-mcp       MCP stdio server for coding agents

ONBOARDING
  ./scripts/install.sh --local
  aibterm init && aibterm daemon start && aibterm doctor

KEYS (TUI)
  Ctrl-b then : / p Command palette (type to filter, Enter runs)
  Ctrl-b then ?     Help overlay
  Ctrl-b then q     Quit client (daemon keeps running)
  Ctrl-b then n     New shell session
  Ctrl-b then Tab   Focus next / previous pane
  Ctrl-b then %     Split vertical (layout tile)
  Ctrl-b then "     Split horizontal
  Ctrl-b then s     Auto-stack sessions
  Ctrl-b then g     Auto-grid sessions
  Ctrl-b then w     Save layout as "default"
  Ctrl-b then c     Checkpoint focused session
  Ctrl-b then R     Restart daemon (asks to confirm; sessions end)
  Ctrl-b then X     Stop daemon (asks to confirm; sessions end)
  Right-click       Context menu (when mouse enabled)

KEYS (GUI)
  Click + type      Direct PTY keyboard input (VT100+/xterm/Kitty + mouse)
  ⌘N / ⌘T           New shell tab
  ⌘W                Close / kill focused session
  ⌘D / ⌘⇧D          Split right / Split down
  ⌘1–⌘9 / ⌘[ ⌘]     Switch tab / previous-next tab
  ⌘K / ⌘⇧P          Command Palette
  ⌘C / ⌘V           Copy selection (or screen) / Paste
  ⌘+ / ⌘- / ⌘0      Zoom font in / out / reset
  ⌘⇧K               Clear terminal screen
  Scroll / ⇧PgUp    Scrollback history (Shift+drag selects when mouse tracked)
  Drop files        Paste shell-quoted paths into focused session
  Right-click       Context menu (Open, Open With…, Copy Link on links, plus pane actions)
  ⌘/                Help window (F1 reaches terminal apps like vim)
  View → Input      Switch between Terminal (direct) and Command line + output

REMOTE / SSH
  Local socket:     $AIBTERM_SOCK or ~/.aibterm/aibtermd.sock
  TCP (optional):   aibtermd --listen 127.0.0.1:7422
  SSH tunnel:       ssh -L 7422:127.0.0.1:7422 user@host
                    AIBTERM_TCP=127.0.0.1:7422 AIBTERM_TOKEN=... aibterm status
  One-shot:         aibterm remote ssh user@host --run-status

CLI EXAMPLES
  aibterm init && aibterm daemon start && aibterm doctor
  aibterm health [--json]
  aibterm daemon start | stop | restart | status   (stop/restart end running sessions; -y skips the prompt)
  aibterm daemon service print | install | uninstall | status
  GUI: Daemon menu → Restart / Stop
  aibterm session create
  aibterm session list
  aibterm session screen <id>
  aibterm session write <id> "echo hi\n"
  aibterm layout auto tile
  aibterm checkpoint create <id> --label before-refactor
  aibterm checkpoint gc [--keep 20] [--max-age-secs N]
  aibterm mail send session:<id> --subject ping --body hello [--ttl-secs N]
  aibterm mail recv session:<id> [--wait-ms 200] [--lease-ms 5000]
  aibterm mail ack <msg-id> --token <lease> | nack <msg-id> --token <lease>
  aibterm mail dead-letters [--limit N] [--after CURSOR] | purge [--agent A]
  aibterm mail replay <msg-id> [--dry-run]
  aibterm agent list [--group G]
  aibterm swarm launch swarm.toml | list [--group G]
  aibterm harness spawn claude
  aibterm help

AGENT / MCP
  See AGENTS.md. Prefer MCP tools over raw PTY scraping.
"#
    .trim()
    .to_string()
}

/// Compact context-menu labels for GUI/TUI.
pub fn context_menu_items() -> &'static [&'static str] {
    &[
        "Copy screen",
        "Paste",
        "Checkpoint",
        "Restart harness",
        "Kill session",
        "Split vertical",
        "Split horizontal",
        "Help",
    ]
}
