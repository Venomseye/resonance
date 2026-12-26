#!/usr/bin/env bash
# Build a self-contained Resonance AppImage (x86_64).
#
#   ./scripts/build-appimage.sh        -> dist/Resonance-<version>-x86_64.AppImage
#
# Needs the normal build dependencies (see README) plus internet access the
# first time, to download pinned packaging tools into build/tools/. Every
# download is checked against the SHA-256 below.
#
# The AppImage bundles Qt 6 (with the SVG icon engine and Wayland plugins),
# GStreamer and a curated set of audio-only GStreamer plugins. It runs on distributions whose glibc is at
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
QT_PLUGIN_TAG="1-alpha-20250213-1"
GST_PLUGIN_REV="432af639725bc8b99df12351e86bb2e8a6b3585f"

# name|url|sha256 (an empty sha is recorded in build/tools/SHA256SUMS on first download)
TOOL_LIST=(
  "linuxdeploy-x86_64.AppImage|https://github.com/linuxdeploy/linuxdeploy/releases/download/$LINUXDEPLOY_TAG/linuxdeploy-x86_64.AppImage|c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d"
  "linuxdeploy-plugin-qt-x86_64.AppImage|https://github.com/linuxdeploy/linuxdeploy-plugin-qt/releases/download/$QT_PLUGIN_TAG/linuxdeploy-plugin-qt-x86_64.AppImage|15106be885c1c48a021198e7e1e9a48ce9d02a86dd0a1848f00bdbf3c1c92724"
  "linuxdeploy-plugin-gstreamer.sh|https://raw.githubusercontent.com/linuxdeploy/linuxdeploy-plugin-gstreamer/$GST_PLUGIN_REV/linuxdeploy-plugin-gstreamer.sh|d1cf90701047aa9583c274bb66dd82db352255374fbfb8f3c4c89a05fe23bce0"
  "runtime-x86_64-$RUNTIME_TAG|https://github.com/AppImage/type2-runtime/releases/download/$RUNTIME_TAG/runtime-x86_64|2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d"
  "patchelf-$PATCHELF_VER-x86_64.tar.gz|https://github.com/NixOS/patchelf/releases/download/$PATCHELF_VER/patchelf-$PATCHELF_VER-x86_64.tar.gz|38861b171079e440b25ac86483284f690d0ee7921dba98b0c8fe04a9b0a11667"
)

# Audio-only GStreamer plugins (keeps the AppImage small). pipewire is left
# out on purpose: a bundled libpipewire can clash with the host's modules;
# playback goes through pulsesink (PipeWire provides it) or alsasink.
GST_PLUGINS=(
  coreelements playback typefindfunctions autodetect
  audioconvert audioresample audiorate volume spectrum replaygain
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
  for c in cargo pkg-config qmake6 file curl sha256sum; do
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
cargo build --release --locked -p resonance

log "Preparing AppDir"
rm -rf "$WORK"
mkdir -p "$APPDIR/usr/bin" "$WORK/gst-plugins"
install -Dm755 target/release/resonance "$APPDIR/usr/bin/resonance"
install -Dm644 "data/$APP_ID.desktop" "$APPDIR/usr/share/applications/$APP_ID.desktop"
install -Dm644 "data/icons/hicolor/scalable/apps/$APP_ID.svg" "$APPDIR/usr/share/icons/hicolor/scalable/apps/$APP_ID.svg"

# Ask the system where GStreamer lives: Debian/Ubuntu, Arch and Fedora differ.
GST_SYS_DIR="$(pkg-config --variable=pluginsdir gstreamer-1.0)"
GST_HELPERS="$(pkg-config --variable=pluginscannerdir gstreamer-1.0)"
for p in "${GST_PLUGINS[@]}"; do
  src="$GST_SYS_DIR/libgst$p.so"
  if [ -f "$src" ]; then
    cp "$src" "$WORK/gst-plugins/"
  else
    echo "warning: GStreamer plugin '$p' not installed; skipping" >&2
  fi
done

# Without these the app starts but cannot play anything: fail now instead of
# shipping a broken AppImage.
for p in coreelements playback typefindfunctions audioconvert audioresample volume autodetect; do
  if [ ! -f "$WORK/gst-plugins/libgst$p.so" ]; then
    echo "error: required GStreamer plugin '$p' not found in $GST_SYS_DIR" >&2
    exit 1
  fi
done
if [ ! -f "$WORK/gst-plugins/libgstpulseaudio.so" ] && [ ! -f "$WORK/gst-plugins/libgstalsa.so" ]; then
  echo "error: no audio output plugin (pulseaudio or alsa) in $GST_SYS_DIR" >&2
  exit 1
fi

export PATH="$TOOLS/bin:$TOOLS:$PATH"
export APPIMAGE_EXTRACT_AND_RUN=1   # works without FUSE (containers, CI)
export QMAKE="$(command -v qmake6)"
export EXTRA_QT_MODULES="svg"
export EXTRA_QT_PLUGINS="svg;iconengines;imageformats"
# The Wayland platform plugin is named differently across Qt versions
# (libqwayland-generic/-egl before, libqwayland later): take what exists.
QT_PLUGINS="$("$QMAKE" -query QT_INSTALL_PLUGINS)"
EXTRA_PLATFORM_PLUGINS=""
for f in "$QT_PLUGINS"/platforms/libqwayland*.so; do
  [ -f "$f" ] && EXTRA_PLATFORM_PLUGINS+="$(basename "$f");"
done
export EXTRA_PLATFORM_PLUGINS="${EXTRA_PLATFORM_PLUGINS%;}"
if [ -z "$EXTRA_PLATFORM_PLUGINS" ] || [ ! -d "$QT_PLUGINS/wayland-shell-integration" ]; then
  echo "error: Qt Wayland support not installed (qt6-wayland)" >&2
  exit 1
fi
export GSTREAMER_PLUGINS_DIR="$WORK/gst-plugins"
export GSTREAMER_HELPERS_DIR="$GST_HELPERS"
export NO_STRIP=1                   # bundled strip is too old for new ELF sections

log "Bundling libraries (Qt, GStreamer)"
linuxdeploy-x86_64.AppImage --appdir "$APPDIR" \
  --executable "$APPDIR/usr/bin/resonance" \
  --desktop-file "$APPDIR/usr/share/applications/$APP_ID.desktop" \
  --icon-file "$APPDIR/usr/share/icons/hicolor/scalable/apps/$APP_ID.svg" \
  --plugin qt --plugin gstreamer

# linuxdeploy-plugin-qt does not copy these. Without the shell integration Qt
# cannot open a window on a Wayland desktop: the process starts, nothing shows.
deps=()
for d in wayland-shell-integration wayland-graphics-integration-client wayland-decoration-client; do
  [ -d "$QT_PLUGINS/$d" ] || continue
  mkdir -p "$APPDIR/usr/plugins/$d"
  cp "$QT_PLUGINS/$d"/*.so "$APPDIR/usr/plugins/$d/"
  deps+=(--deploy-deps-only "$APPDIR/usr/plugins/$d")
done
linuxdeploy-x86_64.AppImage --appdir "$APPDIR" "${deps[@]}"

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
