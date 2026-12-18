#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

VERSION="${1:-}"
if [ -z "$VERSION" ]; then
  VERSION="$(grep -m1 '^version\s*=' Cargo.toml | sed -E 's/.*"([^"]+)".*/\1/')"
fi

echo "=== VortexDL Linux Release Builder (v${VERSION}) ==="

echo "[1/4] Running workspace tests..."
cargo test --workspace

echo "[2/4] Building release binaries..."
cargo build --release --workspace

DIST_DIR="$REPO_ROOT/dist"
PKG_NAME="VortexDL-Portable-v${VERSION}-linux-x64"
STAGING="$DIST_DIR/$PKG_NAME"
rm -rf "$STAGING"
mkdir -p "$STAGING"

cp target/release/vortex-gui "$STAGING/"
cp target/release/vortex-native-host "$STAGING/"
chmod +x "$STAGING/vortex-gui" "$STAGING/vortex-native-host"

cp -r extension "$STAGING/extension"
if [ -f installer/vortexdl-firefox.xpi ]; then
  cp installer/vortexdl-firefox.xpi "$STAGING/"
fi
cp extension/icons/icon128.png "$STAGING/vortexdl.png"
touch "$STAGING/portable.flag"

cat > "$STAGING/install-desktop.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
APP_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
mkdir -p "$DATA_HOME/applications" "$DATA_HOME/icons/hicolor/128x128/apps"
cp "$APP_DIR/vortexdl.png" "$DATA_HOME/icons/hicolor/128x128/apps/vortexdl.png"
cat > "$DATA_HOME/applications/vortexdl.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=VortexDL
Comment=Download Manager & Media Capture
Exec="$APP_DIR/vortex-gui" %u
Icon=vortexdl
Terminal=false
Categories=Network;FileTransfer;
MimeType=x-scheme-handler/magnet;application/x-bittorrent;
DESKTOP
command -v xdg-mime >/dev/null && xdg-mime default vortexdl.desktop x-scheme-handler/magnet || true
command -v update-desktop-database >/dev/null && update-desktop-database "$DATA_HOME/applications" || true
echo "Atalho VortexDL instalado em $DATA_HOME/applications/vortexdl.desktop"
EOF
chmod +x "$STAGING/install-desktop.sh"

echo "[3/4] Packaging tar.gz..."
TAR_PATH="$DIST_DIR/${PKG_NAME}.tar.gz"
rm -f "$TAR_PATH"
tar -C "$DIST_DIR" -czf "$TAR_PATH" "$PKG_NAME"
rm -rf "$STAGING"

echo "[4/4] Linux artifact ready: $TAR_PATH"
ls -lh "$TAR_PATH"
