#!/usr/bin/env bash
# Local CI gate — run this before push. Conserves GitHub Actions minutes.
# Mirrors .github/workflows/ci.yml steps.
set -euo pipefail
cd "$(dirname "$0")/.."

echo "==> ci-local: verify --quick"
./scripts/verify.sh --quick

echo "==> ci-local: integration suites"
if [ "$(uname -s)" = Linux ]; then
  # Every crate-level test file (see scripts/verify.sh --list).
  ./scripts/verify.sh --tier integration
else
  ./scripts/verify.sh --only integration:daemon_roundtrip integration:journal_recovery integration:ops_diagnostics integration:shim_tests integration:shim_survival
fi

echo "==> ci-local: release build (bins)"
cargo build -q --release -p aibterm-daemon -p aibterm-cli -p aibterm-tui -p aibterm-mcp -p aibterm-gui -p aibterm-shim

if [ "$(uname -s)" = Linux ]; then
  echo "==> ci-local: system and security tiers against the release binaries"
  bin_dir="$(cd "${CARGO_TARGET_DIR:-target}/release" && pwd)"
  AIBTERM_BIN_DIR="$bin_dir" ./scripts/verify.sh --tier system,security
fi

echo "PASS ci-local"
