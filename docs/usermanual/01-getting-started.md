# 1. Getting started

[User manual](README.md) · [Project README](../../README.md) · [Troubleshooting](07-troubleshooting-and-faq.md)

## Build and launch

For a Finder window and Dock icon on macOS, follow the [app build instructions](../running.md#macos-app). The command-line installation below is independent.

Use macOS or Linux with Git, a native compiler and Rust installed through rustup. The checkout selects the toolchain in [rust-toolchain.toml](../../rust-toolchain.toml). Linux also needs Zig 0.17 and the [GUI development packages](../running.md#prerequisites). Agent CLIs are optional. A shell is enough to try the terminal.

```bash
git clone https://github.com/bsommers/aibterm.git
cd aibterm
./scripts/install.sh --local
export PATH="$HOME/.local/bin:$PATH"
aibterm init
aibterm daemon start
aibterm doctor
aibterm session create
aibterm gui
```

If you already have the checkout, begin at the installer. For a custom XDG installation put `XDG_BIN_HOME` on PATH. Skip daemon start if `aibterm daemon status` reports a running process. Expect `doctor: all checks passed` and a JSON session object with an `id`. The GUI opens a native window. Run subsequent CLI commands in a separate terminal.

## Try the GUI

1. Click the terminal and run `pwd` to see the session's working directory.
2. On macOS press **⌘D** for a split. Drag the divider to resize it. Use **⌘K** to find commands or **⌘/** for help.
3. Run `aibterm session list` in another terminal. Compare the IDs with the panes. Right-click a pane and choose **Checkpoint**, then run `aibterm checkpoint list`.
4. Quit the GUI and run `aibterm gui` again to reconnect. **⌘W kills the focused session**. To leave a shell running, quit the client instead.

Prefer a terminal interface? Run `aibterm tui`. Press **Ctrl-b**, release, then **?** for help or **q** to leave the client.

## Return later

```bash
aibterm daemon status
aibterm health
aibterm gui
```

If the daemon is stopped, start it first. For automatic startup read [Daemon and sessions](02-daemon-and-sessions.md). For executable paths, upgrades and removal see [Running](../running.md).
