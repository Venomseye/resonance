#!/bin/sh
# Build and install Resonance for the current user (no root needed).
#   ./scripts/install.sh            install to ~/.local
#   PREFIX=/usr/local sudo -E ./scripts/install.sh   system-wide
#   ./scripts/install.sh --qt       install the Qt 6 frontend (resonance-qt) instead
#   ./scripts/install.sh --uninstall
set -eu
cd "$(dirname "$0")/.."
PREFIX="${PREFIX:-$HOME/.local}"
BIN="$PREFIX/bin/resonance"
DESKTOP="$PREFIX/share/applications/dev.resonance.Player.desktop"
ICONS="$PREFIX/share/icons/hicolor"
ICON="$ICONS/scalable/apps/dev.resonance.Player.svg"
SYMBOLIC="$ICONS/symbolic/apps/dev.resonance.Player-symbolic.svg"

QT_BIN="$PREFIX/bin/resonance-qt"
QT_DESKTOP="$PREFIX/share/applications/dev.resonance.Player.Qt.desktop"
if [ "${1:-}" = "--uninstall" ]; then
    rm -f "$BIN" "$DESKTOP" "$ICON" "$SYMBOLIC" "$QT_BIN" "$QT_DESKTOP"
    echo "Removed $BIN and $DESKTOP (your settings and library cache were kept)."
    exit 0
fi

if [ "${1:-}" = "--qt" ]; then
    cargo build --release -p resonance-qt
    install -Dm755 target/release/resonance-qt "$QT_BIN"
    install -Dm644 data/dev.resonance.Player.Qt.desktop "$QT_DESKTOP"
    install -Dm644 data/icons/hicolor/scalable/apps/dev.resonance.Player.svg "$ICON"
    command -v update-desktop-database >/dev/null && update-desktop-database "$PREFIX/share/applications" 2>/dev/null || true
    echo "Installed $QT_BIN (needs the Qt 6 SVG plugin: libqt6svg6 / qt6-svg)"
    exit 0
fi
cargo build --release -p resonance
install -Dm755 target/release/resonance "$BIN"
install -Dm644 data/dev.resonance.Player.desktop "$DESKTOP"
install -Dm644 data/icons/hicolor/scalable/apps/dev.resonance.Player.svg "$ICON"
install -Dm644 data/icons/hicolor/symbolic/apps/dev.resonance.Player-symbolic.svg "$SYMBOLIC"
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -qtf "$ICONS" 2>/dev/null || true
command -v update-desktop-database >/dev/null && update-desktop-database "$PREFIX/share/applications" 2>/dev/null || true
echo "Installed $BIN"
echo "Example plugins: copy examples/plugins/* to ~/.local/share/resonance/plugins/ and enable them in Plugins."
