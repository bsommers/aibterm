# How-to recipes

[← Docs hub](README.md) · [← Project README](../README.md)

## Session roundtrip

![Session workflow](assets/examples/workflow-session-roundtrip.svg)

```bash
cargo run -p aibterm-daemon &
cargo run -p aibterm-cli -- session create --shell /bin/sh
# note the session id from JSON
cargo run -p aibterm-cli -- session write <id> "printf 'aibterm-ok\n'\n"
sleep 0.4
cargo run -p aibterm-cli -- session screen <id>
cargo run -p aibterm-cli -- checkpoint create <id> --label before
cargo run -p aibterm-cli -- session kill <id>
```

## Layout Tile → save → load

```bash
aibterm session create
aibterm session create
aibterm layout auto tile
aibterm layout save default
aibterm layout load default
```

## Mailbox between sessions

```bash
# after creating session A with id <id>
aibterm mail send session:<id> --subject ping --body hello
aibterm mail recv session:<id>
```

## SSH remote

![SSH workflow](assets/examples/workflow-ssh-remote.svg)

On the remote host:

```bash
aibtermd --listen 127.0.0.1:7422
# token written to ~/.aibterm/auth.token
```

Locally:

```bash
aibterm remote ssh user@host
# or:
ssh -L 7422:127.0.0.1:7422 user@host
AIBTERM_TCP=127.0.0.1:7422 AIBTERM_TOKEN=<token> aibterm status
```

## Spawn a harness

```bash
aibterm harness list
aibterm harness spawn shell
# when installed:
aibterm harness spawn claude
aibterm harness spawn opencode
aibterm harness spawn cursor-agent
```

Detect-only stubs (`grok`, `agy`, `pi`, `devin`) refuse spawn in Phase 1.

## TUI / GUI

```bash
aibterm tui    # ? / F1 help; right-click when mouse enabled
aibterm gui    # Help menu; right-click chips; drag panes; drop files
```

## Regenerate docs graphics

```bash
python3 scripts/render-graphics.py
```
