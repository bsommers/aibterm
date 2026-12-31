# How-to recipes

[← Docs hub](README.md) · [← Project README](../README.md)

## Session roundtrip

![Session workflow](assets/examples/workflow-session-roundtrip.svg)

With the daemon running, use Python 3 to read the new session ID. The shell command prints a value that does not appear literally in the input. Wait for that output before saving the checkpoint.

```bash
sid=$(aibterm session create --shell /bin/sh | python3 -c 'import json,sys; print(json.load(sys.stdin)["id"])')
aibterm session write "$sid" 'echo aibterm-$((6*7))\n'
aibterm session screen "$sid"
```

Run the screen command again if the shell is still starting. Once you see `aibterm-42`, save the screen and end only this example session.

```bash
aibterm checkpoint create "$sid" --label before
aibterm checkpoint list --session "$sid"
aibterm session kill "$sid"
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
# Set sid to the destination ID from aibterm session list.
aibterm mail send "session:$sid" --subject ping --body hello
aibterm mail recv "session:$sid"
```

## SSH remote

![SSH workflow](assets/examples/workflow-ssh-remote.svg)

On the remote host:

```bash
aibtermd --listen 127.0.0.1:7422
# token written to ~/.aibterm/auth.token
```

On the local machine, keep the tunnel open in one terminal. In a second terminal set `AIBTERM_TOKEN` to the remote credential through your secret manager and run the status check.

```bash
aibterm remote ssh user@host
# or:
ssh -L 7422:127.0.0.1:7422 user@host
# second terminal, with AIBTERM_TOKEN set
AIBTERM_TCP=127.0.0.1:7422 aibterm status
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

`devin` is detect-only and cannot be started. For the other agents and their accounts see [Harnesses and agents](usermanual/05-harnesses-and-agents.md).

## TUI / GUI

```bash
aibterm tui    # Ctrl-b then ? for help; right-click when mouse enabled
aibterm gui    # Help menu; right-click chips; drag panes; drop files
```

## Regenerate docs graphics

```bash
python3 scripts/render-graphics.py
```
