#!/bin/sh
# Build and install Resonance for the current user (no root needed).
#   ./scripts/install.sh               install to ~/.local
#   ./scripts/install.sh --uninstall   remove it (settings and library cache are kept)
#   PREFIX=/some/dir ./scripts/install.sh
set -eu
cd "$(dirname "$0")/.."
PREFIX="${PREFIX:-$HOME/.local}"
BIN="$PREFIX/bin/resonance"
APPS="$PREFIX/share/applications"
DESKTOP="$APPS/dev.resonance.Player.desktop"
ICON="$PREFIX/share/icons/hicolor/scalable/apps/dev.resonance.Player.svg"

case "${1:-}" in
    --uninstall)
        rm -f "$BIN" "$DESKTOP" "$ICON"
        echo "Removed Resonance."
        exit 0 ;;
    "") ;;
    *) echo "Unknown option: $1" >&2; exit 2 ;;
esac

if ! command -v cargo >/dev/null || ! command -v pkg-config >/dev/null ||
    ! pkg-config --exists Qt6Widgets Qt6DBus gstreamer-1.0 gstreamer-audio-1.0; then
    cat >&2 <<'MSG'
Missing build requirements. Install them first:

  Arch:
    sudo pacman -S --needed base-devel rust qt6-base qt6-svg qt6-wayland gstreamer \
      gst-plugins-base gst-plugins-good gst-plugins-bad gst-plugins-ugly gst-libav \
      noto-fonts noto-fonts-cjk

  Debian/Ubuntu (also needs a recent Rust from https://rustup.rs):
    sudo apt install build-essential pkg-config qt6-base-dev libgl-dev libqt6svg6 qt6-wayland \
      libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
      gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-libav \
      fonts-noto-core fonts-noto-cjk
MSG
    exit 1
fi

cargo build --release --locked -p resonance
install -Dm755 "${CARGO_TARGET_DIR:-target}/release/resonance" "$BIN"
install -Dm644 data/icons/hicolor/scalable/apps/dev.resonance.Player.svg "$ICON"
install -Dm644 data/dev.resonance.Player.desktop "$DESKTOP"
# Full path, so the menu entry works even if ~/.local/bin is not in PATH.
sed -i "s|^Exec=.*|Exec=\\\"$BIN\\\" %U|" "$DESKTOP"
# Remove the entry of the old standalone Qt build, so the menu has one Resonance.
rm -f "$PREFIX/bin/resonance-qt" "$APPS/dev.resonance.Player.Qt.desktop"
command -v update-desktop-database >/dev/null && update-desktop-database "$APPS" 2>/dev/null || true
echo "Installed $BIN"
