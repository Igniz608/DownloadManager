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

echo "[3/5] Packaging Portable tar.gz..."
TAR_PATH="$DIST_DIR/${PKG_NAME}.tar.gz"
rm -f "$TAR_PATH"
tar -C "$DIST_DIR" -czf "$TAR_PATH" "$PKG_NAME"

echo "[4/5] Building universal AppImage..."
APPDIR="$DIST_DIR/VortexDL.AppDir"
APPIMAGE_PATH="$DIST_DIR/VortexDL-v${VERSION}-linux-x64.AppImage"
rm -rf "$APPDIR" "$APPIMAGE_PATH"
mkdir -p "$APPDIR/usr/bin" "$APPDIR/usr/share/icons/hicolor/128x128/apps"

cp "$STAGING/vortex-gui" "$APPDIR/usr/bin/"
cp "$STAGING/vortex-native-host" "$APPDIR/usr/bin/"
cp -r "$STAGING/extension" "$APPDIR/usr/bin/extension"
if [ -f "$STAGING/vortexdl-firefox.xpi" ]; then
  cp "$STAGING/vortexdl-firefox.xpi" "$APPDIR/usr/bin/"
fi
cp "$STAGING/vortexdl.png" "$APPDIR/vortexdl.png"
cp "$STAGING/vortexdl.png" "$APPDIR/.DirIcon"
cp "$STAGING/vortexdl.png" "$APPDIR/usr/share/icons/hicolor/128x128/apps/vortexdl.png"

cat > "$APPDIR/vortexdl.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=VortexDL
Comment=Download Manager & Media Capture
Exec=vortex-gui %u
Icon=vortexdl
Terminal=false
Categories=Network;FileTransfer;
MimeType=x-scheme-handler/magnet;application/x-bittorrent;
EOF

cat > "$APPDIR/AppRun" <<'EOF'
#!/usr/bin/env bash
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/vortex-gui" "$@"
EOF
chmod +x "$APPDIR/AppRun"

APPIMAGETOOL_BIN="$(command -v appimagetool || true)"
if [ -z "$APPIMAGETOOL_BIN" ]; then
  APPIMAGETOOL_BIN="$DIST_DIR/appimagetool-x86_64.AppImage"
  if [ ! -f "$APPIMAGETOOL_BIN" ]; then
    curl -fsSL "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage" -o "$APPIMAGETOOL_BIN"
    chmod +x "$APPIMAGETOOL_BIN"
  fi
  ARCH=x86_64 "$APPIMAGETOOL_BIN" --appimage-extract-and-run "$APPDIR" "$APPIMAGE_PATH"
else
  ARCH=x86_64 "$APPIMAGETOOL_BIN" "$APPDIR" "$APPIMAGE_PATH"
fi

rm -rf "$STAGING" "$APPDIR" "$DIST_DIR/appimagetool-x86_64.AppImage"

echo "[5/5] Linux artifacts ready:"
ls -lh "$TAR_PATH" "$APPIMAGE_PATH"
