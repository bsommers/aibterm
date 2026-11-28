# 5. Harnesses & agents

[← User manual](README.md)

## List & spawn

```bash
aibterm harness list
aibterm harness spawn shell
aibterm harness spawn claude
aibterm harness spawn opencode
aibterm harness spawn cursor-agent
aibterm harness signal <id> restart
```

Phase 1 **spawn**: `shell`, `cursor-agent`, `claude`, `opencode` (when binary on PATH).  
Phase 1 **detect-only**: `grok`, `agy`, `pi`, `devin`.

## MCP

```bash
aibterm-mcp   # stdio JSON-RPC; requires daemon
```

Tools map 1:1 to commands. Agents should prefer MCP/`session_screen` over scraping TTYs. Full driver rules: [AGENTS.md](../../AGENTS.md).
