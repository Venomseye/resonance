#!/bin/sh
# Build and install Resonance for the current user (no root needed).
#   ./scripts/install.sh            install to ~/.local
#   PREFIX=/usr/local sudo -E ./scripts/install.sh   system-wide
#   ./scripts/install.sh --uninstall
set -eu
cd "$(dirname "$0")/.."
PREFIX="${PREFIX:-$HOME/.local}"
BIN="$PREFIX/bin/resonance"
DESKTOP="$PREFIX/share/applications/dev.resonance.Player.desktop"
ICON="$PREFIX/share/icons/hicolor/scalable/apps/dev.resonance.Player.svg"
if [ "${1:-}" = "--uninstall" ]; then
    rm -f "$BIN" "$DESKTOP" "$ICON"
    echo "Removed $BIN and $DESKTOP (your settings and library cache were kept)."
    exit 0
fi
cargo build --release -p resonance
install -Dm755 target/release/resonance "$BIN"
install -Dm644 data/dev.resonance.Player.desktop "$DESKTOP"
install -Dm644 data/icons/hicolor/scalable/apps/dev.resonance.Player.svg "$ICON"
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -qtf "$PREFIX/share/icons/hicolor" 2>/dev/null || true
command -v update-desktop-database >/dev/null && update-desktop-database "$PREFIX/share/applications" 2>/dev/null || true
echo "Installed $BIN"
echo "Needs the Qt 6 SVG plugin at run time (libqt6svg6 / qt6-svg)."
