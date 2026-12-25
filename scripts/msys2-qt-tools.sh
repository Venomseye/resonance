#!/usr/bin/env bash
# MSYS2 (UCRT64) only. Run once after installing Qt 6, before `cargo build`.
#
# MSYS2 puts Qt's build tools (moc, rcc, ...) in /ucrt64/share/qt6/bin, away from
# the Qt DLLs in /ucrt64/bin. cxx-qt's qt-build-utils prefers that directory and runs
# the tools with an empty environment, so Windows cannot find the DLLs and moc dies
# with 0xC0000135. Moving the tools next to the DLLs fixes it. The originals are kept
# as *.exe.orig, so the change can be undone by renaming them back.
set -euo pipefail

src=/ucrt64/share/qt6/bin
dst=/ucrt64/bin
for t in moc rcc uic qlalr; do
  if [ -f "$src/$t.exe" ]; then
    cp -f "$src/$t.exe" "$dst/$t.exe"
    mv -f "$src/$t.exe" "$src/$t.exe.orig"
    echo "moved $t.exe to $dst"
  fi
done
