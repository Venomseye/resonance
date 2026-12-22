# Resonance

An offline music player for Linux, written in Rust with GTK 4 + libadwaita and
GStreamer.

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
  reordering, MPRIS (desktop media controls and hardware media keys), drag and
  drop, and opening files or folders from the command line.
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
Search sits in a single bar under the tabs and is hidden on the Lyrics and Queue pages. Click the
format badge (for example `FLAC · Hi-Res · 24-bit/48 kHz`) or the info button in the bottom bar to
see file name, codec, bitrate, sample rate, bit depth, channels, size, tags and the embedded cover.

## Build

Requirements (Ubuntu 24.04 / Debian names):

```sh
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev \
  libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  gstreamer1.0-plugins-good gstreamer1.0-plugins-ugly gstreamer1.0-plugins-bad
# Optional, for more formats (WMA, APE via ffmpeg):
sudo apt install gstreamer1.0-libav
```

Rust 1.88+ (`rustup` recommended). Then:

```sh
cargo run --release              # run from the source tree
./scripts/install.sh             # install to ~/.local (binary + desktop entry)
cargo test --workspace           # unit tests (parsers, shuffle, queue, plugins …)
```

### AppImage

```sh
./scripts/build-appimage.sh      # -> dist/Resonance-<version>-x86_64.AppImage
chmod +x dist/Resonance-*.AppImage && ./dist/Resonance-*.AppImage
```

The AppImage bundles GTK 4, libadwaita, GStreamer and only the audio
GStreamer plugins it needs (about 43 MB). The first build downloads pinned
packaging tools (linuxdeploy and its GTK/GStreamer plugins, patchelf) into
`build/tools/` and checks them against SHA-256 sums in the script.

- It runs on distributions with glibc at least as new as the build machine.
  If you build on Ubuntu 24.04, that's glibc 2.39 or newer (Ubuntu 24.04+,
  Fedora 40+, Debian 13+, Arch). For older systems, build on an older distro
  that still has GTK 4.14 and libadwaita 1.5.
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
- The Windows zip is attached when its build passes. A failing Windows build never blocks the Linux release.
- `fmt`, `clippy` and tests run on every push and turn the run red when they fail, but they do not stop the release.
- To make them block releases, set the repository variable `STRICT_RELEASE` to `true` (Settings → Secrets and variables → Actions → Variables).
- Before committing, run `cargo fmt --all` and `cargo clippy --workspace --all-targets -- -D warnings` to keep the run green.

## Lyrics lookup order

1. Next to the song, same file name: `.ttml`, `.elrc`, `.lrc`, `.srt`, `.txt`
   (also inside a `lyrics/` or `Lyrics/` sub-folder).
2. Lyrics embedded in the file's tags (USLT / LYRICS / ©lyr). LRC text inside
   tags is synced too.
3. Enabled plugins with the `lyrics` permission.

## Keyboard shortcuts

| Keys | Action |
|------|--------|
| Space | Play / pause (when not typing) |
| Ctrl+→ / Ctrl+← | Next / previous (previous restarts if > 3 s in) |
| Shift+→ / Shift+← | Seek ±5 s |
| Ctrl+. | Stop |
| Ctrl+↑ / Ctrl+↓ | Volume up / down |
| M or Ctrl+M | Mute |
| Ctrl+S | Shuffle on/off |
| Ctrl+R | Repeat off → all → one |
| Ctrl+L | Lyrics |
| Ctrl+[ / Ctrl+] | Shift lyrics timing −/+ 0.25 s for this song |
| Ctrl+1 … 4 | Songs / Albums / Queue / Lyrics |
| Ctrl+F | Search (Enter plays the results) |
| Ctrl+O | Add music folder |
| F5 | Rescan library |
| Ctrl+Shift+P | Plugins |
| Ctrl+, | Preferences |
| Ctrl+? | Shortcuts window |
| Ctrl+W / Ctrl+Q | Close / quit |
| Media keys | Play, pause, stop, next, previous, volume, mute (via MPRIS when unfocused) |

Right-click (or long-press) a song for Play / Play Next / Play After / Add to Queue / Go to
Album.

## Files

| Path | Contents |
|------|----------|
| `~/.config/resonance/settings.json` | settings |
| `~/.cache/resonance/library.json` | library cache |
| `~/.cache/resonance/art/` | cover images exported for MPRIS |
| `~/.local/share/resonance/plugins/` | installed plugins |
| `~/.local/share/resonance/plugin-data/<id>/` | per-plugin data |

## Code layout

- `resonance-core/`: UI-free logic with unit tests. It covers the lyrics
  parsers, shuffle, queue, library scanning and tags, settings, and the plugin
  manifest and protocol.
- `resonance/`: the GTK app (`app.rs` controller, `ui.rs` layout,
  `lyrics_view.rs`, `player.rs` GStreamer, `plugins.rs` process host,
  `covers.rs`, `dialogs.rs`).
- `examples/plugins/`: example plugins: lyrics folder, now-playing file, and a
  colourful spectrum visualizer.
