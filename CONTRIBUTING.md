# Contributing to aibterm

Thank you for contributing! Please review our [Code of Conduct](CODE_OF_CONDUCT.md) and report security vulnerabilities privately as described in [SECURITY.md](SECURITY.md).

## Prerequisites

- Rust toolchain pinned in `rust-toolchain.toml` (with `rustfmt` and `clippy`).
- macOS or Linux (Windows crash survival is deferred — see [docs/PLAN-resilience.md](docs/PLAN-resilience.md)).
- On Linux, install Zig 0.17 for the libghostty-vt source build. GUI dependencies include `libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libwayland-dev pkg-config`.
- Python 3 + `pytest` for `tests/unit/test_docs_assets.py`.

## Local verification gate

Run CI locally before pushing to conserve hosted GitHub Actions minutes:

```bash
./scripts/verify.sh --quick   # fmt, clippy -D warnings, smoke, lib+bin unit tests, docs assets
./scripts/ci-local.sh         # quick gate + integration tier + release build (+ system and security tiers on Linux)
```

Useful targeted checks:

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --lib --bins
cargo test -p aibterm-daemon --test daemon_roundtrip
```

## Pull request expectations

- Keep PRs focused and right-sized — separate refactors from feature changes or doc-only edits.
- Add or update unit/integration tests for behavior changes (`aibterm-daemon` integration tests live in `crates/aibterm-daemon/tests/daemon_roundtrip.rs`).
- Update affected docs (`README.md`, `docs/`, `AGENTS.md`, `CHANGELOG.md`) when commands, flags, keybindings, or MCP tools change.
- Keep protocol changes additive (`#[serde(default)]`) so older CLI/TUI/GUI/MCP clients stay compatible.
- Do not commit secrets, tokens, credentials, or machine-local paths.
- `main` accepts changes only through pull requests, and only after the `verify` check has passed. GitHub rejects a direct push. For a pull request that changes only documentation, `verify` runs the documentation checks (`./scripts/verify.sh --only unit:test_docs_assets`) instead of the whole gate.
- Do not force-push or delete the default branch (`main`).
- Include the command output summary from `./scripts/ci-local.sh` in your PR description.

## Commits & merges

- Prefer concise Conventional Commit messages (`feat:`, `fix:`, `docs:`, `test:`, `chore:`).
- `main` uses squash or clean linear commits.
