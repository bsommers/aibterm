/// Built-in help text for TUI overlay, CLI, MCP, and GUI.
pub fn help_text() -> String {
    r#"aibterm — AI-aware terminal control plane

SURFACES
  aibtermd          Session daemon (Unix socket; optional TCP for SSH)
  aibterm           CLI client
  aibterm tui       Terminal UI
  aibterm gui       GUI egui+wgpu (menus, DnD, write bar)
  aibterm mcp       MCP stdio server for coding agents

ONBOARDING
  ./scripts/install.sh --local
  aibterm init | doctor | guide

KEYS (TUI)
  ? / F1            Help overlay
  q / Ctrl-c        Quit client (daemon keeps running)
  Tab               Focus next pane
  Shift-Tab         Focus previous pane
  Ctrl-b then %     Split vertical (layout tile)
  Ctrl-b then "     Split horizontal
  Ctrl-b then s     Auto-stack sessions
  Ctrl-b then g     Auto-grid sessions
  Ctrl-b then w     Save layout as "default"
  Ctrl-b then c     Checkpoint focused session
  Right-click       Context menu (when mouse enabled)

KEYS (GUI)
  ? / F1            Help window
  ⌘N / Ctrl-N       New shell
  Enter             Send write-bar line to focused session
  Drag chips        Reorder panes
  Drop files        Paste paths into focused session
  Right-click       Context menu

REMOTE / SSH
  Local socket:     $AIBTERM_SOCK or ~/.aibterm/aibtermd.sock
  TCP (optional):   aibtermd --listen 0.0.0.0:7422 --auth-token <token>
  SSH tunnel:       ssh -L 7422:127.0.0.1:7422 user@host
                    AIBTERM_TCP=127.0.0.1:7422 AIBTERM_TOKEN=... aibterm status
  One-shot:         aibterm remote ssh user@host -- status

CLI EXAMPLES
  aibterm init && aibterm doctor
  aibterm daemon start
  aibterm session create
  aibterm session list
  aibterm session screen <id>
  aibterm session write <id> "echo hi\n"
  aibterm layout auto tile
  aibterm checkpoint create <id> --label before-refactor
  aibterm mail send session:<id> --subject ping --body hello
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
