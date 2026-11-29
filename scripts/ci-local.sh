#!/usr/bin/env bash
# Local CI gate — run this before push. Conserves GitHub Actions minutes.
# Mirrors .github/workflows/ci.yml steps.
set -euo pipefail
cd "$(dirname "$0")/.."

echo "==> ci-local: verify --quick"
./scripts/verify.sh --quick

echo "==> ci-local: integration daemon_roundtrip"
./scripts/verify.sh --only integration:daemon_roundtrip

echo "==> ci-local: docs asset integrity"
./scripts/verify.sh --only unit:test_docs_assets

echo "==> ci-local: release build (bins)"
cargo build -q --release -p aibterm-daemon -p aibterm-cli -p aibterm-tui -p aibterm-mcp -p aibterm-gui

echo "PASS ci-local"
