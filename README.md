# Resonance

An offline music player for Linux and Windows, written in Rust with a Qt 6 (Widgets)
interface and GStreamer for playback.
- **Synced lyrics**: TTML (including Apple-Music-style word timing, duets,
  background vocals, translations and romanization), LRC, Enhanced LRC (word
  timestamps `<mm:ss.xx>` or inline `[mm:ss.xx]`, `v1:`/`v2:` voices,
  `[bg:]` lines, `[offset:]`), SRT/WebVTT and plain text. Word-by-word karaoke
  fill, click a line to seek, smooth auto-scroll, and a per-song timing
  correction (Ctrl+[ / Ctrl+]). Instrumental parts (an intro, a break of 4 s
  or more, or an outro) show animated music notes.
- **Shuffle**: *Balanced* (default) spreads artists, and albums within an
  artist, evenly through the queue, then repairs any remaining back-to-back
  repeats. *Random* is an unbiased Fisher–Yates shuffle. Both keep the already
  played part of the queue, and a new repeat-all cycle never starts with the
  last few songs you heard.
- **Playback**: gapless, repeat off/all/one, play next / add to queue, queue
  reordering by drag and drop, drag files or folders onto the window, and
  opening files or folders from the command line.
- **Formats**: MP3, FLAC, Ogg Vorbis, Opus, AAC and ALAC (`.m4a`), WAV, AIFF,
  WavPack, Matroska audio. WMA/APE work only if the system has `gstreamer1.0-libav`.
- **Library**: recursive folder scanning with a cache (rescans only changed
  files), Songs and Albums views, search, embedded or folder cover art.
- **Plugins**: external programs speaking JSON-RPC over stdio, with
  permissions. Plugins can provide lyrics, react to playback, control the
  player, or visualize live audio. See [PLUGINS.md](PLUGINS.md).

Everything runs locally. The app makes no network requests.

## Look and feel

Resonance uses a dark theme only. The accent colour (progress bar, active row, buttons) is taken
from the album art of the playing song and switches when the song changes. The lyrics page
has a drifting, blurred glow in the cover's colours and word-by-word feathered highlighting.
The active lyrics line sits on an accent-tinted band, and in word-timed lyrics the word being
sung pops (lifts and grows slightly, then settles). Library search sits in a bar under the tabs on
Songs and Albums. The Queue tab has its own search in its header, which filters only the queue;
drag-and-drop reordering is off while it is in use. Click the
format badge (for example `FLAC · Hi-Res · 24-bit/48 kHz`) or the info button in the bottom bar to
see file name, codec, bitrate, sample rate, bit depth, channels, size, tags and the embedded cover.

## Build
Requirements (Ubuntu 24.04 / Debian names):
```sh
sudo apt install build-essential pkg-config qt6-base-dev libgl-dev libqt6svg6 qt6-wayland \
  libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  gstreamer1.0-plugins-good gstreamer1.0-plugins-ugly gstreamer1.0-plugins-bad
# Optional, for more formats (WMA, APE via ffmpeg):
sudo apt install gstreamer1.0-libav
# Arch: sudo pacman -S qt6-base qt6-svg qt6-wayland gst-plugins-good gst-plugins-bad gst-plugins-ugly
```
Rust 1.96+ (`rustup` recommended). Then:
```sh
cargo run --release              # run from the source tree
./scripts/install.sh             # install to ~/.local (binary + desktop entry)
cargo test --workspace           # unit tests (parsers, shuffle, queue, icons …)
```
Qt's SVG plugin (`libqt6svg6` / `qt6-svg`) is needed at run time: all icons are bundled SVGs
(`data/icons/bundled`, compiled into the binary) tinted in code. A test fails if the UI uses an
icon that is not bundled. The UI is C++ (`resonance/cpp/`); a Rust `Backend` QObject, built with
[cxx-qt](https://github.com/KDAB/cxx-qt), owns the player and the shared `resonance-core` /
`resonance-audio` crates.
**Windows:** built with MSYS2 UCRT64 (Qt 6 + GStreamer). Install MSYS2, then in a UCRT64 shell:
```sh
pacman -S --needed zip mingw-w64-ucrt-x86_64-{toolchain,rust,pkgconf,qt6-base,qt6-svg,qt6-tools} \
  mingw-w64-ucrt-x86_64-{gstreamer,gst-plugins-base,gst-plugins-good,gst-plugins-bad,gst-plugins-ugly,gst-libav} \
  mingw-w64-ucrt-x86_64-{librsvg,imagemagick}
bash scripts/msys2-qt-tools.sh   # once: moves moc/rcc/uic next to the Qt DLLs
QMAKE=/ucrt64/bin/qmake6 cargo build --release -p resonance
bash scripts/package-windows.sh  # -> dist/Resonance-windows-x86_64.zip (portable)
```
For the installer, install Inno Setup 6 (`winget install JRSoftware.InnoSetup`) and run
`powershell -File scripts\build-installer.ps1` → `dist\Resonance-Setup-x86_64.exe`. It installs per
user without admin rights to `%LOCALAPPDATA%\Programs\Resonance`, adds a Start Menu shortcut, an
optional desktop shortcut and optional "Open with" entries, and registers an uninstaller.
Qt on Windows does not run on the GLib main loop, so the app pumps GLib from a 10 ms timer
there to receive GStreamer messages. Settings live in `%APPDATA%\resonance`, the library cache in
`%LOCALAPPDATA%\resonance`. The uninstaller keeps both.
**Memory and CPU:** list views only keep rows that are on screen. Covers are decoded on two
worker threads into a 96 MB LRU cache. The 40 ms position timer and the lyrics animation stop
while paused or when the Lyrics page is not shown. The glow is drawn into a tiny image and
scaled up, so there is no blur pass. To measure it, run the app and sample it:
`./scripts/sample-rss.sh resonance 600 10` prints `RssAnon` and `RssFile` for one fixed PID.
See `resonance_MEMORY-INVESTIGATION.md` for the earlier GTK findings.
### AppImage

```sh
./scripts/build-appimage.sh      # -> dist/Resonance-<version>-x86_64.AppImage
chmod +x dist/Resonance-*.AppImage && ./dist/Resonance-*.AppImage
```

The AppImage bundles Qt 6 (with the SVG and Wayland plugins), GStreamer and only the audio
GStreamer plugins it needs (about 43 MB). The first build downloads pinned
packaging tools (linuxdeploy and its Qt/GStreamer plugins, patchelf) into
`build/tools/` and checks them against SHA-256 sums in the script.

- It runs on distributions with glibc at least as new as the build machine.
  If you build on Ubuntu 24.04, that's glibc 2.39 or newer (Ubuntu 24.04+,
  Fedora 40+, Debian 13+, Arch). For older systems, build on an older distro
  that still has Qt 6.4.
- Apple Lossless (ALAC) `.m4a` plays everywhere: Resonance includes its own
  ALAC decoder (Symphonia). WMA and APE need FFmpeg (`gstreamer1.0-libav`),
  which isn't bundled. Resonance names the missing decoder if you try one.
- Plugins are still loaded from `~/.local/share/resonance/plugins/`. The
  spectrum example needs the system's `python3-gi`.
- If your system has no FUSE, run it with `--appimage-extract-and-run`.

If `libgstreamer1.0-dev` cannot be installed (for example, a mirror missing
`libdw-dev`), run `sudo apt-get install --download-only libgstreamer1.0-dev
libgstreamer-plugins-base1.0-dev` and then `./scripts/local-gst-dev.sh`. This
unpacks the headers into `.sysroot/`, which `.cargo/config.toml` picks up
automatically.

### Releases

- Every push to `main` builds the AppImage and updates the `continuous` release automatically. No tag and no version bump is needed.
- Permanent download link: `https://github.com/<owner>/resonance/releases/latest/download/Resonance-x86_64.AppImage`.
- Pushing a tag such as `v0.2.0` creates a permanent release for that tag.
- The Windows zip and installer (`Resonance-Setup-x86_64.exe`) are attached when their build passes. A failing Windows build never blocks the Linux release.
- `fmt`, `clippy` and tests run on every push and turn the run red when they fail, but they do not stop the release.
- To make them block releases, set the repository variable `STRICT_RELEASE` to `true` (Settings → Secrets and variables → Actions → Variables).
- Before committing, run `cargo fmt --all` and `cargo clippy --workspace --all-targets -- -D warnings` (needs the Qt development files) to keep the run green.

Playlists can be saved from the queue and edited (Ctrl+P), and the last queue is restored at
start. On Linux, media keys and desktop media widgets work through MPRIS.

## Lyrics lookup order

1. Next to the song, same file name: `.ttml`, `.elrc`, `.lrc`, `.srt`, `.txt`
   (also inside a `lyrics/` or `Lyrics/` sub-folder).
2. Lyrics embedded in the file's tags (USLT / LYRICS / ©lyr). LRC text inside
   tags is synced too.

## Keyboard shortcuts
| Keys | Action |
|------|--------|
| Space | Play / pause (when not typing) |
| Ctrl+→ / Ctrl+← | Next / previous (previous restarts if > 3 s in) |
| M | Mute |
| Ctrl+S | Shuffle on/off |
| Ctrl+R | Repeat off → all → one |
| Ctrl+[ / Ctrl+] | Shift lyrics timing −/+ 0.25 s for this song |
| Alt+1 … 4 | Songs / Albums / Queue / Lyrics |
| Ctrl+F | Search (on the Queue tab: search the queue) |
| Esc | Clear the search of the current tab |
| Ctrl+O | Add music folder |
| F5 | Rescan library |
| Delete | Remove the selected song from the queue |
| Ctrl+Q | Quit |
Right-click a song for Play / Play Next / Add to Queue. Right-click an album for Play /
Shuffle / Add to Queue.
## Files

| Path | Contents |
|------|----------|
| `~/.config/resonance/settings.json` (Windows: `%APPDATA%\resonance`) | settings |
| `~/.cache/resonance/library.json` (Windows: `%LOCALAPPDATA%\resonance`) | library cache |

## Code layout
- `resonance-core/`: UI-free logic with unit tests. It covers the lyrics
  parsers, shuffle, queue, library scanning and tags, settings, and the plugin
  manifest and protocol.
- `resonance-audio/`: the GStreamer playback engine (gapless playbin) and the
  built-in ALAC decoder.
- `resonance/`: the Qt app. `src/bridge.rs` is the `Backend` QObject (state,
  player, threads), `src/state.rs` the Qt-free state, `cpp/` the widgets
  (`mainwindow`, `playerbar`, `lyricsview`, `delegates`, `covers`, `theme`).
- `examples/plugins/`: example plugins for the planned plugin support.
