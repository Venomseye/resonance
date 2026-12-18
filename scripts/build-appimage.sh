#!/usr/bin/env bash
# Build a self-contained Resonance AppImage (x86_64).
#
#   ./scripts/build-appimage.sh        -> dist/Resonance-<version>-x86_64.AppImage
#
# Needs the normal build dependencies (see README) plus internet access the
# first time, to download pinned packaging tools into build/tools/. Every
# download is checked against the SHA-256 below.
#
# The AppImage bundles GTK 4, libadwaita, GStreamer and a curated set of
# audio-only GStreamer plugins. It runs on distributions whose glibc is at
# least as new as the build machine's (Ubuntu 24.04 → glibc 2.39).
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT="$PWD"
TOOLS="$ROOT/build/tools"
WORK="$ROOT/build/appimage"
APPDIR="$WORK/AppDir"
DIST="$ROOT/dist"
APP_ID="dev.resonance.Player"
VERSION="$(grep -m1 '^version' resonance/Cargo.toml | cut -d'"' -f2)"

LINUXDEPLOY_TAG="1-alpha-20251107-1"
PATCHELF_VER="0.19.3"
RUNTIME_TAG="20251108"
GTK_PLUGIN_REV="7a3fbc31a9e5075073ff8790f26effbac5f84453"
GST_PLUGIN_REV="432af639725bc8b99df12351e86bb2e8a6b3585f"

# name|url|sha256 (an empty sha is recorded in build/tools/SHA256SUMS on first download)
TOOL_LIST=(
  "linuxdeploy-x86_64.AppImage|https://github.com/linuxdeploy/linuxdeploy/releases/download/$LINUXDEPLOY_TAG/linuxdeploy-x86_64.AppImage|c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d"
  "linuxdeploy-plugin-gtk.sh|https://raw.githubusercontent.com/linuxdeploy/linuxdeploy-plugin-gtk/$GTK_PLUGIN_REV/linuxdeploy-plugin-gtk.sh|b0f4cbc684a0103a9651f0955b635eaea0096b3a66c0f5a2c2aa337960375171"
  "linuxdeploy-plugin-gstreamer.sh|https://raw.githubusercontent.com/linuxdeploy/linuxdeploy-plugin-gstreamer/$GST_PLUGIN_REV/linuxdeploy-plugin-gstreamer.sh|d1cf90701047aa9583c274bb66dd82db352255374fbfb8f3c4c89a05fe23bce0"
  "runtime-x86_64-$RUNTIME_TAG|https://github.com/AppImage/type2-runtime/releases/download/$RUNTIME_TAG/runtime-x86_64|2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d"
  "patchelf-$PATCHELF_VER-x86_64.tar.gz|https://github.com/NixOS/patchelf/releases/download/$PATCHELF_VER/patchelf-$PATCHELF_VER-x86_64.tar.gz|38861b171079e440b25ac86483284f690d0ee7921dba98b0c8fe04a9b0a11667"
)

# Audio-only GStreamer plugins (keeps the AppImage small). pipewire is left
# out on purpose: a bundled libpipewire can clash with the host's modules;
# playback goes through pulsesink (PipeWire provides it) or alsasink.
GST_PLUGINS=(
  coreelements playback typefindfunctions autodetect
  audioconvert audioresample audiorate volume spectrum
  pulseaudio alsa
  flac mpg123 ogg vorbis opus isomp4 faad wavparse wavpack matroska
  audioparsers id3demux apetag icydemux gio app
)

log() { printf '\n==> %s\n' "$*"; }

fetch_tools() {
  mkdir -p "$TOOLS"
  local sums="$TOOLS/SHA256SUMS" entry name url pinned file actual
  touch "$sums"
  for entry in "${TOOL_LIST[@]}"; do
    IFS='|' read -r name url pinned <<<"$entry"
    file="$TOOLS/$name"
    if [ ! -f "$file" ]; then
      log "Downloading $name"
      curl -fL --retry 3 -o "$file.part" "$url"
      mv "$file.part" "$file"
    fi
    actual="$(sha256sum "$file" | cut -d' ' -f1)"
    pinned="${pinned:-$(awk -v n="$name" '$2 == n {print $1}' "$sums")}"
    if [ -z "$pinned" ]; then
      echo "$actual  $name" >>"$sums"
      echo "Recorded checksum for $name: $actual"
    elif [ "$pinned" != "$actual" ]; then
      echo "Checksum mismatch for $name (expected $pinned, got $actual)." >&2
      echo "Delete $file to re-download, or investigate the change." >&2
      exit 1
    fi
  done
  chmod +x "$TOOLS"/*.AppImage "$TOOLS"/*.sh
  if [ ! -x "$TOOLS/bin/patchelf" ]; then
    tar -xzf "$TOOLS/patchelf-$PATCHELF_VER-x86_64.tar.gz" -C "$TOOLS" ./bin/patchelf
  fi
}

check_deps() {
  local missing=()
  for c in cargo pkg-config glib-compile-schemas file curl sha256sum; do
    command -v "$c" >/dev/null || missing+=("$c")
  done
  if [ ${#missing[@]} -gt 0 ]; then
    echo "Missing tools: ${missing[*]}" >&2
    exit 1
  fi
}

check_deps
fetch_tools

log "Building release binary"
cargo build --release -p resonance

log "Preparing AppDir"
rm -rf "$WORK"
mkdir -p "$APPDIR/usr/bin" "$WORK/gst-plugins"
install -Dm755 target/release/resonance "$APPDIR/usr/bin/resonance"
install -Dm644 "data/$APP_ID.desktop" "$APPDIR/usr/share/applications/$APP_ID.desktop"
install -Dm644 "data/icons/hicolor/scalable/apps/$APP_ID.svg" "$APPDIR/usr/share/icons/hicolor/scalable/apps/$APP_ID.svg"
install -Dm644 "data/icons/hicolor/symbolic/apps/$APP_ID-symbolic.svg" \
  "$APPDIR/usr/share/icons/hicolor/symbolic/apps/$APP_ID-symbolic.svg"

GST_SYS_DIR="/usr/lib/$(uname -m)-linux-gnu/gstreamer-1.0"
for p in "${GST_PLUGINS[@]}"; do
  src="$GST_SYS_DIR/libgst$p.so"
  if [ -f "$src" ]; then
    cp "$src" "$WORK/gst-plugins/"
  else
    echo "warning: GStreamer plugin '$p' not installed; skipping" >&2
  fi
done

export PATH="$TOOLS/bin:$TOOLS:$PATH"
export APPIMAGE_EXTRACT_AND_RUN=1   # works without FUSE (containers, CI)
export DEPLOY_GTK_VERSION=4
export GSTREAMER_PLUGINS_DIR="$WORK/gst-plugins"
export GSTREAMER_HELPERS_DIR="/usr/lib/$(uname -m)-linux-gnu/gstreamer1.0/gstreamer-1.0"
export NO_STRIP=1                   # bundled strip is too old for new ELF sections

log "Bundling libraries (GTK, libadwaita, GStreamer)"
linuxdeploy-x86_64.AppImage --appdir "$APPDIR" \
  --executable "$APPDIR/usr/bin/resonance" \
  --desktop-file "$APPDIR/usr/share/applications/$APP_ID.desktop" \
  --icon-file "$APPDIR/usr/share/icons/hicolor/scalable/apps/$APP_ID.svg" \
  --plugin gtk --plugin gstreamer

# The GTK plugin's hook forces X11 and a fixed GTK_THEME. GTK 4 runs fine on
# Wayland, and libadwaita does not support GTK_THEME (it breaks dark mode).
hook="$APPDIR/apprun-hooks/linuxdeploy-plugin-gtk.sh"
sed -i \
  -e '/^export GDK_BACKEND=/d' \
  -e '/^export GTK_THEME=/d' \
  -e 's|^export XDG_DATA_DIRS=.*|export XDG_DATA_DIRS="$APPDIR/usr/share:/usr/local/share:/usr/share:${XDG_DATA_DIRS:-}"|' \
  "$hook"
if grep -qE '^export (GDK_BACKEND|GTK_THEME)=' "$hook"; then
  echo "Failed to patch $hook" >&2
  exit 1
fi
# Prefer bundled app assets so the application icon cannot be shadowed by a
# stale or low-resolution host copy; keep host data available as a fallback.
if ! grep -Fq 'export XDG_DATA_DIRS="$APPDIR/usr/share:/usr/local/share:/usr/share:${XDG_DATA_DIRS:-}"' "$hook"; then
  echo "Failed to set the AppImage data search order" >&2
  exit 1
fi
# Only used by shell completion; not needed at runtime.
find "$APPDIR/usr/lib" -name gst-completion-helper -delete

log "Creating AppImage"
mkdir -p "$DIST"
(
  cd "$WORK"
  LDAI_RUNTIME_FILE="$TOOLS/runtime-x86_64-$RUNTIME_TAG" LDAI_NO_APPSTREAM=1 \
    LINUXDEPLOY_OUTPUT_VERSION="$VERSION" "$TOOLS/linuxdeploy-x86_64.AppImage" --appdir "$APPDIR" --output appimage
)
out="$(ls -t "$WORK"/Resonance-*.AppImage | head -n1)"
mv -f "$out" "$DIST/"
log "Done: $DIST/$(basename "$out") ($(du -h "$DIST/$(basename "$out")" | cut -f1))"
