# Testing

[← Docs hub](README.md)

## Setup

Install the [build prerequisites](running.md#prerequisites). Use `python3 -m venv .venv` outside the checkout or another preferred Python environment. Install `pytest` there and set `PYTHON` to that interpreter if it differs from `python3`. The runner writes `target/verify/summary.tsv` and one log per stage. A partial run keeps earlier results for other stages. Run `./scripts/verify.sh` for a fresh full summary.

## Quick gate

```bash
./scripts/verify.sh --quick
```

Runs: `fmt` (`cargo fmt --check`), `lint` (`clippy -D warnings`), `smoke:smoke_core`, `unit` (`cargo test --workspace --lib --bins`), `unit:test_docs_assets`, `unit:test_verify_script` and `unit:test_ci_needs_gate`.

## Integration

```bash
./scripts/verify.sh --tier integration                    # every crate-level test file
./scripts/verify.sh --only integration:daemon_roundtrip   # one file
# or
cargo test -p aibterm-daemon --test daemon_roundtrip
```

`daemon_roundtrip` spawns `aibtermd` on a tempfile socket and exercises create/write/screen/mailbox/checkpoint/layout/harness. `journal_recovery`, `ops_diagnostics`, `shim_tests` and `shim_survival` cover state recovery, health diagnostics and the PTY shim. The `qa_*` files cover protocol, session, mailbox, checkpoint, layout, swarm, harness, PTY and VT edge cases per crate.

## Full gate

```bash
./scripts/verify.sh              # every stage
./scripts/verify.sh --list       # stage<TAB>tier inventory
./scripts/verify.sh --tier perf  # one tier
./scripts/verify.sh --failed     # only the stages recorded as failed
./scripts/verify.sh --only unit --match some_case   # one stage, tests matching a pattern
```

Stages come from three places:

- `fmt`, `lint` and `unit` are listed by hand in `scripts/verify.sh`.
- Every `crates/<crate>/tests/<name>.rs` becomes a stage: `smoke:<name>` for `smoke_*` files, `integration:<name>` for the rest. `perf_*` files hold ignored measurement tests and are run by hand: `cargo test -p aibterm-vt --test perf_vt -- --ignored --nocapture`.
- Every `tests/<tier>/test_*.py` becomes `<tier>:<name>` (`unit`, `system`, `perf`, `stress`, `torture`, `security`). The tiers after `unit` drive real binaries, found in this order: `AIBTERM_BIN_DIR`, `target/release`, `target/debug`. Rebuild the release binaries before a full run, or the gate tests a stale build. Set `AIBTERM_PERF_BUDGET_SCALE=3` on a slow or shared machine.

The one-line result and the exit code cover the stages of the current run (`target/verify/last.tsv`). `target/verify/summary.tsv` is the history across runs: a partial run replaces only the rows of the stages it ran, and `--failed` re-runs the rows marked `FAIL`. A full run rewrites the history. The runner exits with 2, without running anything, for an unknown tier or stage, for `--match` without a pattern and for `--failed` when there is no previous run; it then also removes `target/verify/STATUS`, so a refused invocation cannot be read as the earlier result. `--failed` drops history rows of stages whose test file no longer exists and says so on stderr. With `--match`, a cargo test stage in which the pattern selects no test fails.

`./scripts/ci-local.sh` (also what CI runs) covers the quick gate, the integration tier, a release build and, on Linux, the `system` and `security` tiers against that build. The `perf`, `stress` and `torture` tiers run only in the full gate.

## Asset integrity

```bash
python3 - <<'PY'
from pathlib import Path
import re, xml.etree.ElementTree as ET
root = Path('docs')
index = root / 'index.html'
html = index.read_text()
for attr in re.findall(r'(?:src|href)="([^"#]+)"', html):
    if attr.startswith(('http://','https://','mailto:','javascript:')): continue
    target = (root / attr).resolve()
    assert target.exists(), attr
PNG=b'\x89PNG\r\n\x1a\n'
for svg in (root/'assets').rglob('*.svg'):
    ET.fromstring(svg.read_text())
    png = svg.with_suffix('.png')
    if png.exists():
        assert png.read_bytes()[:8]==PNG, png
print('docs links + svg/png OK')
PY
```

## Manual surfaces

| Surface | Smoke |
|---------|-------|
| CLI | `aibterm status` after daemon start |
| TUI | `aibterm tui` → Ctrl-b then `?` for help |
| GUI | `aibterm gui` → Help menu |
| MCP | `echo '{"jsonrpc":"2.0","id":1,"method":"tools/list"}' \| aibterm-mcp` |

## macOS app smoke test

With a local CLI on PATH, run `./scripts/build-macos-app.sh` followed by `python3 scripts/test-macos-app.py` in a graphical login session. The test opens the GUI twice using a temporary data root and checks the signature, shell directory, session ID and daemon PID. It stops only the temporary daemon. Check the Finder icon and shortcuts manually.
