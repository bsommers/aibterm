# Evidence

[← Docs hub](README.md)

## Local installation and documentation check, 2026-12-24

On Apple Silicon macOS, `./scripts/ci-local.sh` passed formatting, Clippy, 92 Rust unit tests, 3 smoke tests, 26 daemon integration tests, 6 Python checks and the release build. `cargo doc --locked --workspace --no-deps` generated documentation for ten crates.

The installed commands matched their release binaries. `aibterm doctor` passed after daemon startup. The GUI connected to the daemon and a new session displayed a shell prompt. A separate temporary daemon exercised the documented session write and screen check, checkpoint creation and listing, two-worker swarm launch and MCP discovery and health call. These checks did not exercise an SSH host or interactive GUI gestures.

## Historical snapshot

Verification snapshot for **Milestone 3 (Docs, Tests & CI Hygiene)** — `2026-12-23` (v0.1.0 / Phase 1.5).

## Commands → results

| Command | Result | Details |
|---------|--------|---------|
| `./scripts/verify.sh --only fmt` | PASS (1s) | `cargo fmt --check` clean |
| `./scripts/verify.sh --only lint` | PASS (4s) | `cargo clippy --workspace --all-targets -- -D warnings` |
| `./scripts/verify.sh --only smoke:smoke_core` | PASS (0s) | 3 passed, 0 failed |
| `./scripts/verify.sh --only unit` | PASS (3s) | `cargo test --workspace --lib --bins`: 68 passed, 0 failed |
| `./scripts/verify.sh --only unit:test_docs_assets` | PASS (2s) | 4 passed, 0 failed (incl. community & changelog check) |
| `./scripts/verify.sh --only integration:daemon_roundtrip` | PASS (3s) | 17 passed, 0 failed (1.24s test run; run unsandboxed for Unix sockets/PTYs) |
| `./scripts/verify.sh` combined summary | **PASS 6/6 (13s)** | All stages green in `target/verify/summary.tsv` |
| `cargo build -q --release -p aibterm-daemon -p aibterm-cli -p aibterm-tui -p aibterm-mcp -p aibterm-gui` | PASS (18s) | Release binaries built cleanly |
| Workflow YAML validation (`ci.yml`, `pages.yml`, `release.yml`) | PASS | Valid YAML (`PyYAML`); no `${{` interpolation inside `run:` blocks |

## Capability matrix

![Capability matrix](assets/examples/capability-matrix.svg)

## Checkpoint resume notes

- Current handoff: [../HANDOFF.md](../HANDOFF.md)
- Resilience plan: [PLAN-resilience.md](PLAN-resilience.md)
- Health review: [reviews/2026-12-14/REVIEW.md](reviews/2026-12-14/REVIEW.md)
- Historical Phase 1 archive: [CHECKPOINT.md](CHECKPOINT.md)
