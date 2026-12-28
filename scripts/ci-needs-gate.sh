#!/usr/bin/env bash
# Says whether a change needs the verification gate.
#
#   scripts/ci-needs-gate.sh BASE HEAD
#
# Prints "false" when every file that differs between the two commits is documentation:
# a Markdown file anywhere, or a file under docs/ outside docs/assets/. Such a change
# needs the documentation checks only (scripts/verify.sh --only unit:test_docs_assets).
# Prints "true" for any other change, and when no file differs.
#
# A document that is compiled into a binary or a Rust test is code, not documentation:
# list it below. tests/unit/test_ci_needs_gate.py fails when one is missing.
#
# On any error it prints nothing and exits non-zero. A caller that cannot read "false"
# must run the gate.
set -euo pipefail

if [ "$#" -ne 2 ]; then
  echo "usage: $0 BASE HEAD" >&2
  exit 2
fi

list=$(mktemp)
trap 'rm -f "$list"' EXIT

# --no-renames: a source file moved into docs/ still counts as a removed source file.
# -z: names arrive unquoted, also those with spaces or line breaks.
git diff --name-only --no-renames -z --end-of-options "$1" "$2" >"$list"

gate=false
seen=0
while IFS= read -r -d '' file; do
  seen=1
  case "$file" in
    docs/assets/* | docs/interfaces.md) gate=true ;;
    *.md | docs/*) ;;
    *) gate=true ;;
  esac
done <"$list"

[ "$seen" -eq 1 ] || gate=true
echo "$gate"
