#!/bin/sh
# Workaround for systems where `libgstreamer1.0-dev` cannot be installed
# (e.g. a broken apt mirror missing libdw-dev). Unpacks the GStreamer dev
# .debs into ./.sysroot so cargo can find the .pc files; the binary still
# links against the system's runtime GStreamer libraries.
#
# Not needed if `pkg-config --exists gstreamer-1.0 gstreamer-audio-1.0` works.
set -eu
cd "$(dirname "$0")/.."
R="$PWD/.sysroot"
L="$R/usr/lib/x86_64-linux-gnu"
mkdir -p "$R"
found=0
for pattern in libgstreamer1.0-dev_ libgstreamer-plugins-base1.0-dev_; do
    deb=$(ls /var/cache/apt/archives/${pattern}*.deb 2>/dev/null | tail -n1 || true)
    if [ -z "$deb" ]; then
        echo "Missing ${pattern}*.deb. Download it first: sudo apt-get install --download-only ${pattern%_}" >&2
        exit 1
    fi
    dpkg -x "$deb" "$R"
    found=$((found + 1))
done
# Point the dev .so symlinks at the installed runtime libraries.
for f in "$L"/*.so; do
    ln -sf "/usr/lib/x86_64-linux-gnu/$(readlink "$f")" "$f"
done
sed -i "s|^prefix=.*|prefix=$R/usr|" "$L"/pkgconfig/*.pc
# Requires.private only matters for static linking and references packages
# we may not have (libdw, libunwind, orc).
sed -i '/^Requires.private:/d' "$L"/pkgconfig/*.pc
echo "Unpacked $found packages into $R (used automatically via .cargo/config.toml)."
