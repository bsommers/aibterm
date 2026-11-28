# Evidence

[← Docs hub](README.md)

Verification snapshots for Phase 1 (`0.1.0`).

## Commands → results

| Command | Result |
|---------|--------|
| `./scripts/verify.sh --quick` | PASS (lint, smoke:smoke_core, unit) |
| `cargo test -p aibterm-daemon --test daemon_roundtrip` | PASS |
| `cargo clippy --workspace --all-targets -- -D warnings` | PASS |
| `cargo build -p aibterm-gui -p aibterm-cli -p aibterm-daemon -p aibterm-tui -p aibterm-mcp` | OK |
| CLI smoke (temp `AIBTERM_HOME`) create → write → screen contains `cli-ok` | OK |
| `python3 scripts/render-graphics.py` | brand kit + diagrams written |

## Capability matrix

![Capability matrix](assets/examples/capability-matrix.svg)

## Checkpoint resume notes

Historical session notes live in [CHECKPOINT.md](CHECKPOINT.md) (Status: COMPLETE for Phase 1).
