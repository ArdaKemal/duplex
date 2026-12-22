#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

VERSION="${VERSION:-$(sed -nE 's/^[[:space:]]*version[[:space:]]*=[[:space:]]*"([^"]+)"/\1/p' Cargo.toml | head -n 1)}"
ARCH="${ARCH:-$(uname -m)}"
case "$ARCH" in
    arm64|aarch64) TARGET="${TARGET:-aarch64-apple-darwin}" ;;
    x86_64)        TARGET="${TARGET:-x86_64-apple-darwin}" ;;
    *)             TARGET="${TARGET:-${ARCH}-apple-darwin}" ;;
esac
OUT_DIR="${OUT_DIR:-$REPO_ROOT/dist}"
SKIP_BUILD="${SKIP_BUILD:-0}"

if [[ "$SKIP_BUILD" != "1" ]]; then
    echo "Building Duplex and duplex-relay (release)..."
    cargo build --release -p duplex-app -p duplex-relay
fi

APP_BIN="$REPO_ROOT/target/release/Duplex"
RELAY_BIN="$REPO_ROOT/target/release/duplex-relay"
ICON_PNG="$REPO_ROOT/crates/app/assets/duplex.png"

[[ -f "$APP_BIN" ]] || { echo "Missing binary: $APP_BIN" >&2; exit 1; }
[[ -f "$RELAY_BIN" ]] || { echo "Missing binary: $RELAY_BIN" >&2; exit 1; }
[[ -f "$ICON_PNG" ]] || { echo "Missing icon: $ICON_PNG" >&2; exit 1; }

mkdir -p "$OUT_DIR"

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

APP_BUNDLE="$STAGE/Duplex.app"
mkdir -p "$APP_BUNDLE/Contents/MacOS" "$APP_BUNDLE/Contents/Resources"

cp "$APP_BIN" "$APP_BUNDLE/Contents/MacOS/Duplex"
chmod 0755 "$APP_BUNDLE/Contents/MacOS/Duplex"

# Build .icns from the 256x256 PNG icon using macOS built-in sips + iconutil.
ICONSET="$STAGE/Duplex.iconset"
mkdir -p "$ICONSET"
for size in 16 32 128 256; do
    sips -z "$size" "$size" "$ICON_PNG" --out "$ICONSET/icon_${size}x${size}.png" >/dev/null
    double=$((size * 2))
    if [[ "$double" -le 256 ]]; then
        sips -z "$double" "$double" "$ICON_PNG" --out "$ICONSET/icon_${size}x${size}@2x.png" >/dev/null
    fi
done
iconutil -c icns "$ICONSET" -o "$APP_BUNDLE/Contents/Resources/Duplex.icns"

cat > "$APP_BUNDLE/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>Duplex</string>
    <key>CFBundleExecutable</key>
    <string>Duplex</string>
    <key>CFBundleIconFile</key>
    <string>Duplex</string>
    <key>CFBundleIdentifier</key>
    <string>io.duplex.app</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>Duplex</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>LSMinimumSystemVersion</key>
    <string>12.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
EOF

# Ad-hoc sign so Gatekeeper/local launches work without a paid Developer ID.
codesign --force --deep --sign - "$APP_BUNDLE" >/dev/null 2>&1 || true

APP_ZIP="$OUT_DIR/Duplex-${VERSION}-${TARGET}.zip"
rm -f "$APP_ZIP"
ditto -c -k --sequesterRsrc --keepParent "$APP_BUNDLE" "$APP_ZIP"

RELAY_STAGE="$STAGE/duplex-relay-${VERSION}-${TARGET}"
mkdir -p "$RELAY_STAGE"
cp "$RELAY_BIN" "$RELAY_STAGE/duplex-relay"
chmod 0755 "$RELAY_STAGE/duplex-relay"
cp "$REPO_ROOT/LICENSE" "$RELAY_STAGE/LICENSE"

RELAY_TAR="$OUT_DIR/duplex-relay-${VERSION}-${TARGET}.tar.gz"
tar -C "$STAGE" -czf "$RELAY_TAR" "duplex-relay-${VERSION}-${TARGET}"

echo "Packaged:"
echo "  $APP_ZIP"
echo "  $RELAY_TAR"
