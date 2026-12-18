#!/usr/bin/env bash
set -euo pipefail

REPO="Igniz608/DownloadManager"
INSTALL_DIR="${VORTEXDL_INSTALL_DIR:-$HOME/.local/opt/VortexDL}"
BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
DESKTOP_FILE="$DATA_HOME/applications/vortexdl.desktop"
ICON_FILE="$DATA_HOME/icons/hicolor/128x128/apps/vortexdl.png"

ACTION="install"
TARGET_TAG=""

for arg in "$@"; do
  case "$arg" in
    --uninstall|-u)
      ACTION="uninstall"
      ;;
    --version=*)
      TARGET_TAG="${arg#*=}"
      ;;
    --help|-h)
      cat <<EOF
VortexDL Linux Universal Installer (Arch, Debian, Ubuntu, Fedora, etc.)

Uso:
  curl -fsSL https://raw.githubusercontent.com/$REPO/main/scripts/install-linux.sh | bash
  curl -fsSL https://raw.githubusercontent.com/$REPO/main/scripts/install-linux.sh | bash -s -- --uninstall
EOF
      exit 0
      ;;
  esac
done

if [ "$ACTION" = "uninstall" ]; then
  echo "Desinstalando VortexDL de $INSTALL_DIR..."
  if [ -x "$INSTALL_DIR/vortex-gui" ]; then
    "$INSTALL_DIR/vortex-gui" --no-gui --uninstall-integration || true
  fi
  rm -rf "$INSTALL_DIR"
  rm -f "$BIN_DIR/vortexdl" "$BIN_DIR/vortex-gui" "$DESKTOP_FILE" "$ICON_FILE"
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$DATA_HOME/applications" || true
  echo "VortexDL removido com sucesso."
  exit 0
fi

ARCH="$(uname -m)"
if [ "$ARCH" != "x86_64" ] && [ "$ARCH" != "amd64" ]; then
  echo "Erro: arquitetura não suportada ($ARCH). Apenas x86_64 possui pacote pré-compilado." >&2
  exit 1
fi

need_cmd() {
  if ! command -v "$1" >/dev/null 2>&1; then
    echo "Erro: comando obrigatório '$1' não encontrado." >&2
    exit 1
  fi
}

need_cmd tar
if command -v curl >/dev/null 2>&1; then
  FETCH_CMD="curl -fsSL"
elif command -v wget >/dev/null 2>&1; then
  FETCH_CMD="wget -qO-"
else
  echo "Erro: instale 'curl' ou 'wget' para continuar." >&2
  exit 1
fi

echo "==> Consultando release mais recente do VortexDL ($REPO)..."
if [ -n "$TARGET_TAG" ]; then
  API_URL="https://api.github.com/repos/$REPO/releases/tags/$TARGET_TAG"
else
  API_URL="https://api.github.com/repos/$REPO/releases/latest"
fi

RELEASE_JSON="$($FETCH_CMD "$API_URL")"
ASSET_URL="$(printf '%s\n' "$RELEASE_JSON" | grep -oE 'https://[^"]+linux-x64\.tar\.gz' | head -n1)"

if [ -z "$ASSET_URL" ]; then
  echo "Erro: não foi possível localizar o pacote *-linux-x64.tar.gz na release." >&2
  exit 1
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT
ARCHIVE_PATH="$TMP_DIR/vortexdl-linux.tar.gz"

echo "==> Baixando $ASSET_URL..."
if command -v curl >/dev/null 2>&1; then
  curl -fL --progress-bar "$ASSET_URL" -o "$ARCHIVE_PATH"
else
  wget -q --show-progress "$ASSET_URL" -O "$ARCHIVE_PATH"
fi

echo "==> Instalando em $INSTALL_DIR..."
mkdir -p "$TMP_DIR/extracted"
tar -xzf "$ARCHIVE_PATH" -C "$TMP_DIR/extracted"
SRC_ROOT="$(find "$TMP_DIR/extracted" -maxdepth 2 -name "vortex-gui" -printf '%h\n' | head -n1)"
if [ -z "$SRC_ROOT" ] || [ ! -f "$SRC_ROOT/vortex-gui" ]; then
  echo "Erro: binário vortex-gui não encontrado dentro do pacote." >&2
  exit 1
fi

rm -rf "$INSTALL_DIR"
mkdir -p "$INSTALL_DIR" "$BIN_DIR" "$DATA_HOME/applications" "$DATA_HOME/icons/hicolor/128x128/apps"
cp -a "$SRC_ROOT/." "$INSTALL_DIR/"
rm -f "$INSTALL_DIR/portable.flag"
chmod +x "$INSTALL_DIR/vortex-gui" "$INSTALL_DIR/vortex-native-host"

ln -sf "$INSTALL_DIR/vortex-gui" "$BIN_DIR/vortexdl"
ln -sf "$INSTALL_DIR/vortex-gui" "$BIN_DIR/vortex-gui"

if [ -f "$INSTALL_DIR/vortexdl.png" ]; then
  cp "$INSTALL_DIR/vortexdl.png" "$ICON_FILE"
fi

cat > "$DESKTOP_FILE" <<EOF
[Desktop Entry]
Type=Application
Name=VortexDL
Comment=Download Manager & Media Capture
Exec="$INSTALL_DIR/vortex-gui" %u
Icon=vortexdl
Terminal=false
Categories=Network;FileTransfer;
MimeType=x-scheme-handler/magnet;application/x-bittorrent;
EOF

command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$DATA_HOME/applications" || true

echo "==> Integrando magnet:// e Native Messaging dos navegadores..."
"$INSTALL_DIR/vortex-gui" --no-gui --setup-magnet --setup-browsers=all || true

echo ""
echo "VortexDL instalado com sucesso!"
echo "  - Executável: $BIN_DIR/vortexdl"
echo "  - Atalho desktop: $DESKTOP_FILE"
case ":$PATH:" in
  *":$BIN_DIR:"*) ;;
  *) echo "  - Dica: adicione '$BIN_DIR' ao seu PATH ou abra pelo menu de aplicativos." ;;
esac
