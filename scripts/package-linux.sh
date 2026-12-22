#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

VERSION="${VERSION:-$(sed -nE 's/^[[:space:]]*version[[:space:]]*=[[:space:]]*"([^"]+)"/\1/p' Cargo.toml | head -n 1)}"
ARCH="${ARCH:-$(uname -m)}"
TARGET="${TARGET:-${ARCH}-unknown-linux-gnu}"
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

APP_DIR="$STAGE/Duplex-${VERSION}-${TARGET}"
mkdir -p \
    "$APP_DIR/bin" \
    "$APP_DIR/share/applications" \
    "$APP_DIR/share/icons/hicolor/256x256/apps"

cp "$APP_BIN" "$APP_DIR/bin/Duplex"
chmod 0755 "$APP_DIR/bin/Duplex"
cp "$ICON_PNG" "$APP_DIR/share/icons/hicolor/256x256/apps/duplex.png"
cp "$REPO_ROOT/LICENSE" "$APP_DIR/LICENSE"

cat > "$APP_DIR/share/applications/duplex.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Duplex
Comment=Peer-to-peer team workspace for chat, files, and live collaboration
Exec=Duplex
Icon=duplex
Terminal=false
Categories=Network;Development;Chat;
StartupWMClass=Duplex
EOF

cat > "$APP_DIR/install.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail

PREFIX="${PREFIX:-$HOME/.local}"
SRC="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

install -Dm755 "$SRC/bin/Duplex" "$PREFIX/bin/Duplex"
install -Dm644 "$SRC/share/icons/hicolor/256x256/apps/duplex.png" \
    "$PREFIX/share/icons/hicolor/256x256/apps/duplex.png"
install -Dm644 "$SRC/share/applications/duplex.desktop" \
    "$PREFIX/share/applications/duplex.desktop"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$PREFIX/share/applications" || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "$PREFIX/share/icons/hicolor" || true
fi

echo "Installed Duplex to $PREFIX/bin/Duplex"
EOF
chmod 0755 "$APP_DIR/install.sh"

APP_TAR="$OUT_DIR/Duplex-${VERSION}-${TARGET}.tar.gz"
tar -C "$STAGE" -czf "$APP_TAR" "Duplex-${VERSION}-${TARGET}"

RELAY_DIR="$STAGE/duplex-relay-${VERSION}-${TARGET}"
mkdir -p "$RELAY_DIR"
cp "$RELAY_BIN" "$RELAY_DIR/duplex-relay"
chmod 0755 "$RELAY_DIR/duplex-relay"
cp "$REPO_ROOT/LICENSE" "$RELAY_DIR/LICENSE"

RELAY_TAR="$OUT_DIR/duplex-relay-${VERSION}-${TARGET}.tar.gz"
tar -C "$STAGE" -czf "$RELAY_TAR" "duplex-relay-${VERSION}-${TARGET}"

echo "Packaged:"
echo "  $APP_TAR"
echo "  $RELAY_TAR"
