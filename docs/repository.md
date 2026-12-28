# Working in the aibterm repository

[Documentation hub](README.md) · [First launch](usermanual/01-getting-started.md) · [Testing](TESTING.md) · [Protocol and MCP](interfaces.md)

## Find the code for a change

Each workspace member has a separate Cargo package. Six produce executables (five cross-platform plus Unix-only `aibterm-shim`). The other five supply libraries. Start with the row that owns the behavior, then check its callers.

| Package | Entry point | What to change here |
|---|---|---|
| aibterm-core | [command.rs](../crates/aibterm-core/src/command.rs), [protocol.rs](../crates/aibterm-core/src/protocol.rs) | Wire types, IDs, layouts, shared help, paths and swarm parsing |
| aibterm-client | [lib.rs](../crates/aibterm-client/src/lib.rs), [daemon.rs](../crates/aibterm-client/src/daemon.rs) | Connection setup, handshake, retries, local process lifecycle |
| aibterm-daemon | [main.rs](../crates/aibterm-daemon/src/main.rs), [server.rs](../crates/aibterm-daemon/src/server.rs), [state.rs](../crates/aibterm-daemon/src/state.rs) | `aibtermd` startup, access checks, dispatch and supervision |
| aibterm-pty | [lib.rs](../crates/aibterm-pty/src/lib.rs) | Spawn, resize, terminal input and inherited session markers |
| aibterm-shim | [main.rs](../crates/aibterm-shim/src/main.rs), [server.rs](../crates/aibterm-shim/src/server.rs), [client.rs](../crates/aibterm-shim/src/client.rs) | Unix-only per-PTY owner, ring buffer, and control socket (ADR 002) |
| aibterm-vt | [lib.rs](../crates/aibterm-vt/src/lib.rs) | Screen state, snapshots, input encoding and terminal rendering data |
| aibterm-harness | [lib.rs](../crates/aibterm-harness/src/lib.rs) | Tool detection, launch arguments and resume behavior |
| aibterm-cli | [main.rs](../crates/aibterm-cli/src/main.rs), [service.rs](../crates/aibterm-cli/src/service.rs) | `aibterm` commands, output, launchd and systemd units |
| aibterm-gui | [main.rs](../crates/aibterm-gui/src/main.rs), [rpc.rs](../crates/aibterm-gui/src/rpc.rs) | `aibterm-gui` window, input routing and background refresh |
| aibterm-tui | [main.rs](../crates/aibterm-tui/src/main.rs) | `aibterm-tui` rendering, terminal events and prefix commands |
| aibterm-mcp | [main.rs](../crates/aibterm-mcp/src/main.rs) | `aibterm-mcp` discovery, argument translation and tool replies |

## Follow a keystroke

1. A client sends a session ID and input. The GUI supplies key, mouse or paste events. The CLI can send text directly.
2. The daemon checks the request and dispatches it to the session. The PTY delivers bytes to the child program.
3. Output from the child feeds the VT emulator. A client requests plain text or a styled screen. A generation number lets the daemon report that nothing changed.
4. If input seems lost, compare `aibterm session screen ID` with the GUI. If both show the same problem, inspect the [session worker](../crates/aibterm-daemon/src/session.rs) and VT layer. If only one client is affected, check its input and refresh paths first.

## Change an operation across clients

Add the command and result in core. Use optional or defaulted fields for compatible extensions and test decoding of earlier requests. Update the permission match in the server and the dispatch match in state. Avoid holding shared state locks across disk or process operations. Expose the command in the relevant clients. For MCP, update both the advertised schema and the handler.

Test a successful call and a rejected call, including the state left afterward. Use [daemon_roundtrip.rs](../crates/aibterm-daemon/tests/daemon_roundtrip.rs) for transport and restart behavior. Update [the CLI reference](running.md), [MCP reference](interfaces.md), shared help and the relevant manual chapter.

## Build and inspect locally

```bash
cargo build --locked --workspace
cargo test --locked -p aibterm-core
cargo test --locked -p aibterm-daemon --test daemon_roundtrip
cargo doc --locked --workspace --no-deps
./scripts/ci-local.sh
```

Open `doc/aibterm_core/index.html` inside Cargo's target directory. Rustdoc lists the public types and links to source. Use `cargo metadata --no-deps --format-version 1` to locate `target_directory` if you use a shared build drive. Generated API pages and release artifacts stay outside version control.

## Repository operations

- [Installer](../scripts/install.sh) copies the six binaries and creates links. [Verification](../scripts/verify.sh) writes stage logs and JUnit output under `target/verify/` in the checkout, even with an external Cargo target.
- [CI](../.github/workflows/ci.yml) runs local verification on Linux. It starts for every pull request, because `main` requires its `verify` check. A pull request into `main` that changes only documentation (Markdown files, and `docs/` outside `docs/assets/`) runs the documentation checks instead of the whole gate; [this script](../scripts/ci-needs-gate.sh), in the version on `main`, decides. A document that is compiled into code, such as `docs/interfaces.md`, counts as code. macOS jobs run on manual dispatch and version tags. [Release](../.github/workflows/release.yml) packages versioned binaries. Review the tag before triggering release publication.
- [Pages](../.github/workflows/pages.yml) publishes the documentation directory. Edit [the showcase](index.html) alongside the Markdown. [Graphics source](../scripts/render-graphics.py) generates the diagram assets.
- [Decision records](adr/001-daemon-ipc-vt.md) and [ADR 002](adr/002-pty-shim-ownership.md), [review notes](reviews/2026-12-24/REVIEW.md) and [the resilience plan](PLAN-resilience.md) capture design history. Check current behavior against the code and test suite before relying on older phase descriptions.
