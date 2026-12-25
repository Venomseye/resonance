#!/usr/bin/env bash
# Build dist/Resonance-windows-x86_64.zip from target/release/resonance.exe.
# Run inside an MSYS2 UCRT64 shell after `cargo build --release -p resonance`.
set -euo pipefail

out=dist/Resonance
rm -rf "$out" dist/Resonance-windows-x86_64.zip
mkdir -p "$out/bin" "$out/lib"
cp target/release/resonance.exe "$out/bin/"

# Qt DLLs, platform/style/SVG/image plugins.
windeployqt6 --release --no-translations --no-system-d3d-compiler --no-opengl-sw \
  --dir "$out/bin" "$out/bin/resonance.exe"

copy_deps() {
  ldd "$1" 2>/dev/null | awk '/\/ucrt64\//{print $3}' | sort -u | xargs -r -I{} cp -n {} "$out/bin/" || true
}

# Everything else resolved from the MSYS2 prefix (GStreamer, glib, ...).
copy_deps target/release/resonance.exe

# GStreamer plugins and the plugin scanner.
cp -r /ucrt64/lib/gstreamer-1.0 "$out/lib/"
cp /ucrt64/libexec/gstreamer-1.0/gst-plugin-scanner.exe "$out/bin/" || true
# Android codec2 plugin: its dependency is not shipped for Windows and loading it
# only prints a warning at every start.
rm -f "$out/lib/gstreamer-1.0/libgstcodec2json.dll"
# Plugins pull in more libraries; copy those too. A second pass catches
# libraries that the first pass brought in.
for _ in 1 2; do
  for f in "$out"/lib/gstreamer-1.0/*.dll "$out"/bin/*/*.dll "$out"/bin/*.dll; do
    copy_deps "$f"
  done
done

# Multi-size .ico for shortcuts and the installer (the repo only ships SVG).
tmp="$(mktemp -d)"
for s in 16 24 32 48 64 128 256; do
  rsvg-convert -w "$s" -h "$s" data/icons/hicolor/scalable/apps/dev.resonance.Player.svg -o "$tmp/$s.png"
done
magick "$tmp"/{16,24,32,48,64,128,256}.png "$out/resonance.ico"
rm -rf "$tmp"

(cd dist && zip -qr Resonance-windows-x86_64.zip Resonance)
ls -la dist/Resonance-windows-x86_64.zip
