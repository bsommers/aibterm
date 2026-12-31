#!/usr/bin/env bash
# Build a self-contained, locally signed Finder application for this Mac.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ "$(uname -s)" != Darwin ]]; then
  echo "Building aibterm.app requires macOS." >&2
  exit 1
fi
if [[ $# -ne 0 ]]; then
  echo "Usage: ./scripts/build-macos-app.sh" >&2
  exit 2
fi

cargo build --locked --release -p aibterm-gui -p aibterm-daemon -p aibterm-shim
metadata=$(cargo metadata --locked --format-version 1 --no-deps)
release=$(python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])' <<<"$metadata")/release
version=$(python3 -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "aibterm-gui"))' <<<"$metadata")
mkdir -p target
stage=$(mktemp -d "$PWD/target/mac-build.XXXXXX")
trap 'rm -rf "$stage"' EXIT
app="$stage/aibterm.app"
contents="$app/Contents"
icons="$stage/aibterm.iconset"
mkdir -p "$contents/MacOS" "$contents/Resources" "$icons"

for bin in aibterm-gui aibtermd aibterm-shim; do
  install -m 0755 "$release/$bin" "$contents/MacOS/$bin"
  codesign --force --sign - "$contents/MacOS/$bin"
done
for size in 16 32 128 256 512; do
  sips -z "$size" "$size" assets/logo.png --out "$icons/icon_${size}x${size}.png" >/dev/null
  double=$((size * 2))
  sips -z "$double" "$double" assets/logo.png --out "$icons/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$icons" -o "$contents/Resources/aibterm.icns"
touch "$contents/Resources/.aibterm-build"
cp LICENSE "$contents/Resources/"
cat >"$contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key><string>com.aibterm.gui</string>
    <key>CFBundleName</key><string>aibterm</string>
    <key>CFBundleExecutable</key><string>aibterm-gui</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>CFBundleIconFile</key><string>aibterm.icns</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
plutil -lint "$contents/Info.plist"
codesign --force --sign - "$app"
codesign --verify --deep --strict "$app"
output="$PWD/target/aibterm.app"
if [[ -e "$output" || -L "$output" ]]; then
  if [[ -L "$output" || ! -f "$output/Contents/Resources/.aibterm-build" ]]; then
    echo "Refusing to replace unmanaged $output" >&2
    exit 1
  fi
  mv "$output" "$stage/previous.app"
fi
if ! mv "$app" "$output"; then
  if [[ -d "$stage/previous.app" ]]; then
    mv "$stage/previous.app" "$output"
  fi
  exit 1
fi
echo "Built $output"
