#!/usr/bin/env bash
# Multi-target installer: --local (default), --global, or --prefix DIR.
set -euo pipefail

TOOL_NAME="aibterm"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
MARKER_FILE=".installed-by-$TOOL_NAME"
BINS=(aibterm aibtermd aibterm-tui aibterm-gui aibterm-mcp aibterm-shim)

SCOPE="local"
PREFIX="${PREFIX:-}"
MODE=""
DRY_RUN=0
FORCE=0
UNINSTALL=0
SKIP_BUILD=0

usage() {
  cat <<EOF
Usage: install.sh [scope] [options]

Install scopes (pick one; default is --local):
  --local           Install in user home (\${XDG_BIN_HOME:-\$HOME/.local/bin})
  --global          Install system-wide (/usr/local/bin, defaults to --copy)
  --prefix DIR      Install into custom prefix (DIR/bin, DIR/share/$TOOL_NAME)

Options:
  --copy            Select copy mode (both modes link to installed copies)
  --skip-build      Use existing release binaries (honors CARGO_TARGET_DIR)
  --dry-run         Print actions without modifying the filesystem
  --force           Overwrite existing unmanaged installation
  --uninstall       Remove installed files for the selected scope
  -h, --help        Show this help message

Examples:
  ./scripts/install.sh --local
  ./scripts/install.sh --prefix "\$HOME/opt/$TOOL_NAME"
  sudo ./scripts/install.sh --global
EOF
}

while [ $# -gt 0 ]; do
  case "$1" in
    --local) SCOPE="local" ;;
    --global) SCOPE="global" ;;
    --prefix)
      SCOPE="custom"
      PREFIX="${2:?error: --prefix requires a directory argument}"
      shift
      ;;
    --copy) MODE="copy" ;;
    --skip-build) SKIP_BUILD=1 ;;
    --dry-run) DRY_RUN=1 ;;
    --force) FORCE=1 ;;
    --uninstall) UNINSTALL=1 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "error: unknown option '$1' (run with --help)" >&2; exit 2 ;;
  esac
  shift
done

[ -n "$PREFIX" ] && [ "$SCOPE" = "local" ] && SCOPE="custom"
if [ -z "$MODE" ]; then
  if [ "$SCOPE" = "global" ]; then MODE="copy"; else MODE="link"; fi
fi

resolve_abs_dir() {
  local p="$1"
  case "$p" in
    /*) printf '%s\n' "${p%/}" ;;
    *)  printf '%s/%s\n' "$(pwd)" "${p#./}" | sed 's:/$::' ;;
  esac
}

case "$SCOPE" in
  local)
    BIN_DIR="$(resolve_abs_dir "${XDG_BIN_HOME:-$HOME/.local/bin}")"
    SHARE_DIR="$(resolve_abs_dir "${XDG_DATA_HOME:-$HOME/.local/share}/$TOOL_NAME")"
    ;;
  global)
    BIN_DIR="/usr/local/bin"
    SHARE_DIR="/usr/local/share/$TOOL_NAME"
    ;;
  custom)
    ABS_PREFIX="$(resolve_abs_dir "$PREFIX")"
    BIN_DIR="$ABS_PREFIX/bin"
    SHARE_DIR="$ABS_PREFIX/share/$TOOL_NAME"
    ;;
esac

run() {
  if [ "$DRY_RUN" -eq 1 ]; then
    echo "[dry-run] $*"
  else
    "$@"
  fi
}

check_writable() {
  local target_parent="$1"
  while [ ! -e "$target_parent" ] && [ "$target_parent" != "/" ]; do
    target_parent="$(dirname "$target_parent")"
  done
  if [ "$DRY_RUN" -eq 0 ] && [ ! -w "$target_parent" ]; then
    echo "error: cannot write to $target_parent (use --local, --prefix DIR, or run with sudo for --global)" >&2
    exit 1
  fi
}

is_managed() {
  [ -f "$SHARE_DIR/$MARKER_FILE" ]
}

if [ "$UNINSTALL" -eq 1 ]; then
  check_writable "$BIN_DIR"
  if ! is_managed && [ "$FORCE" -eq 0 ]; then
    echo "error: $SHARE_DIR was not installed by this script (use --force)" >&2
    exit 1
  fi
  for b in "${BINS[@]}"; do
    run rm -f "$BIN_DIR/$b"
  done
  if [ -d "$SHARE_DIR" ]; then
    run rm -rf "$SHARE_DIR"
  fi
  echo "Uninstalled $TOOL_NAME from $BIN_DIR" >&2
  exit 0
fi

check_writable "$BIN_DIR"

if [ "$SKIP_BUILD" -eq 0 ] && [ "$DRY_RUN" -eq 0 ]; then
  echo "Building release binaries…" >&2
  (cd "$REPO_ROOT" && cargo build --release -p aibterm-daemon -p aibterm-cli -p aibterm-tui -p aibterm-gui -p aibterm-mcp -p aibterm-shim)
fi

# Build runs from the workspace root, including for relative target paths.
TARGET_DIR="${CARGO_TARGET_DIR:-target}"
case "$TARGET_DIR" in
  /*) ;;
  *) TARGET_DIR="$REPO_ROOT/$TARGET_DIR" ;;
esac
RELEASE="$TARGET_DIR/release"
for b in "${BINS[@]}"; do
  if [ ! -x "$RELEASE/$b" ] && [ "$DRY_RUN" -eq 0 ]; then
    echo "error: missing binary $RELEASE/$b (build failed or use without --skip-build)" >&2
    exit 1
  fi
done

# Refuse unmanaged collisions unless --force
for b in "${BINS[@]}"; do
  target="$BIN_DIR/$b"
  if { [ -e "$target" ] || [ -L "$target" ]; } && ! is_managed && [ "$FORCE" -eq 0 ]; then
    echo "error: $target already exists and is unmanaged (re-run with --force)" >&2
    exit 1
  fi
done

run mkdir -p "$BIN_DIR" "$SHARE_DIR/bin"
for b in "${BINS[@]}"; do
  src="$RELEASE/$b"
  if [ "$MODE" = "copy" ]; then
    run install -m 0755 "$src" "$SHARE_DIR/bin/$b"
    run ln -sfn "$SHARE_DIR/bin/$b" "$BIN_DIR/$b"
  else
    # Prefer stable share copies so rebuilds don't require reinstall for copy mode;
    # for link mode, point at release artifacts (dev) OR share after copy — use share always for durability.
    run install -m 0755 "$src" "$SHARE_DIR/bin/$b"
    run ln -sfn "$SHARE_DIR/bin/$b" "$BIN_DIR/$b"
  fi
done

if [ "$DRY_RUN" -eq 0 ]; then
  {
    echo "scope=$SCOPE"
    echo "mode=$MODE"
    echo "repo=$REPO_ROOT"
    echo "bins=${BINS[*]}"
    date -u +'installed_at=%Y-%m-%dT%H:%M:%SZ'
  } >"$SHARE_DIR/$MARKER_FILE"
fi

echo "Installed $TOOL_NAME ($SCOPE scope):" >&2
for b in "${BINS[@]}"; do
  echo "  $BIN_DIR/$b" >&2
done
echo "  data: $SHARE_DIR" >&2

case ":${PATH:-}:" in
  *":$BIN_DIR:"*) ;;
  *)
    cat <<EOF >&2

Note: $BIN_DIR is not on your PATH. Add it to your shell profile:
  export PATH="$BIN_DIR:\$PATH"
EOF
    ;;
esac

cat <<EOF >&2

Next steps:
  1. aibterm init                 # create ~/.aibterm data dirs
  2. aibterm daemon start         # start aibtermd
  3. aibterm doctor               # verify install + environment
  4. aibterm guide                # full workflow guide
EOF
