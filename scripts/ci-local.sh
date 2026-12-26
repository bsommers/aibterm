#!/usr/bin/env bash
# Local CI gate — run this before push. Conserves GitHub Actions minutes.
# Mirrors .github/workflows/ci.yml steps.
set -euo pipefail
cd "$(dirname "$0")/.."

echo "==> ci-local: verify --quick"
./scripts/verify.sh --quick

echo "==> ci-local: integration suites"
./scripts/verify.sh --only integration:daemon_roundtrip integration:journal_recovery integration:ops_diagnostics integration:shim_tests integration:shim_survival

echo "==> ci-local: release build (bins)"
cargo build -q --release -p aibterm-daemon -p aibterm-cli -p aibterm-tui -p aibterm-mcp -p aibterm-gui -p aibterm-shim

echo "PASS ci-local"
