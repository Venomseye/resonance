# Changes in this build
## Qt standalone merged in
- The app now has the standalone Qt interface: its lyrics view and queue search, playlists, queue restore, MPRIS media controls (Linux), ReplayGain, UTF-16 lyrics files. It replaces the earlier lyrics view and queue search.
- Kept from before: background library loading, parallel scanning, cached sort orders, search debounce, skipping of scrolled-away covers, Windows support, and the ♪ animation for instrumental parts.
- Fixed: the restored queue no longer replaces songs opened at launch, and quitting during startup no longer erases the saved queue.
- AppImage: bundles the Qt Wayland plugins, finds GStreamer on any distribution, and fails when essential plugins are missing.
- Removed unused files: the GTK sources, the old `resonance-qt` copy and the duplicate root `build.yml`.
- The app ID is `dev.resonance.Player`.

## Lyrics visuals, queue search, large libraries
- Lyrics: the active line gets an accent-tinted rounded band that fades in and out with the line. In word-timed lyrics the word being sung pops: it lifts 4 px and grows 7 % with a slight overshoot (170 ms), then settles over about 200 ms after it ends. Glyphs are cached per word at layout time, so the per-frame cost is drawing cached glyph runs. The animation runs at the display refresh rate (up to 144 Hz). The interpolated playback clock is steered toward each 40 ms player sample instead of jumping to it, so the fill no longer jitters. The glow image is reused between frames.
- Fixed: background-vocal word offsets were not shifted after the text was trimmed, so their fill could be misaligned.
- Queue tab: its own search field (Ctrl+F on that tab, Esc clears). It filters the queue in the backend; play, remove and the context menu work on the filtered rows. Reordering is disabled while searching. The header shows "N of M songs", and an empty result shows a message.
- Large libraries (measured with 20,000 tagged files in 2,000 albums):
  - The library cache is loaded and indexed on a background thread at startup. Swapping the index in on the UI thread takes 0.25 ms; loading and indexing take about 85 ms off-thread.
  - Rescans pass `Arc`s to the scan thread instead of deep-copying every track on the UI thread. The scan thread also compares the result and rewrites the cache or rebuilds the index only when something changed.
  - New and changed files are read on up to 8 threads. A cold scan of 20,000 files takes 1.9 s, a rescan with a warm cache 0.4 s.
  - `sort_tracks` lower-cases each key once instead of on every comparison.
  - Column sort orders are cached per library: the first sort by a column takes 9 ms, toggling ascending/descending takes 0.03 ms.
  - Search is debounced (140 ms) and uses precomputed album keys; one keystroke takes about 1 ms. Extending the query filters the current results instead of the whole library.
  - Cover decoding skips requests for rows that have scrolled away, so fast scrolling cannot build a backlog of decodes. The accent-color decode has its own thread.
  - The "now playing" bars repaint only the playing row's cover instead of the whole list, and the playing row is found once per track change instead of by a path comparison on every row paint.
  - A rescan requested during another scan (for example adding a folder while the library loads) now runs afterwards instead of being dropped.

## 0.1.303: Qt 6 replaces GTK
- The GTK 4 / libadwaita app (old `resonance` crate) is removed. The Qt 6 Widgets app is now the `resonance` crate and binary, for Linux and Windows. The GTK code stays in git history.
- New crate `resonance-audio`: `player.rs` and `alac.rs` moved out of the app (they now use `gst::glib`, no GTK dependency). `Player` has `pump_main_context()` for event loops that are not GLib based.
- Windows: Qt does not use GLib there, so a 10 ms timer pumps the GLib main context (GStreamer bus). Settings and cache use `%APPDATA%` / `%LOCALAPPDATA%`. Verified on Linux with `QT_NO_GLIB=1`, and on Windows 11 (MSYS2 UCRT64): build, `cargo test --workspace`, and the packaged zip playing a WAV with MSYS2 off `PATH`.
- Windows fixes: `main.rs` no longer uses `std::os::unix`; `build.rs` re-links Qt6Widgets/Gui/Core after the generated C++ archive (GNU ld order); `scripts/msys2-qt-tools.sh` moves moc/rcc/uic next to the Qt DLLs, because cxx-qt runs them with an empty environment and they die with 0xC0000135 otherwise; `scripts/package-windows.sh` builds the zip (and drops the unloadable `libgstcodec2json.dll`).
- Windows: release builds use `#![windows_subsystem = "windows"]`, so no console window opens when the app starts. Debug builds still open one for log output.
- Windows installer: `scripts/windows-installer.iss` (Inno Setup 6) and `scripts/build-installer.ps1` make `dist/Resonance-Setup-x86_64.exe`. Per-user install to `%LOCALAPPDATA%\Programs\Resonance` with no admin rights, a Start Menu shortcut, an optional desktop shortcut, optional "Open with" entries (HKCU) and an uninstaller. Settings and the cache are kept on uninstall. The packaging script now also makes `resonance.ico` from the SVG. CI builds the installer, installs it, runs the app, uninstalls it, and attaches the installer to the release next to the zip. Verified locally: silent install, launch with MSYS2 off `PATH`, then a silent uninstall that removes the folder, shortcuts and registry entries.
- Packaging: the AppImage script bundles Qt (linuxdeploy-plugin-qt) instead of GTK; the Windows job builds the Qt app with MSYS2 and `windeployqt`; the CI check job installs Qt instead of GTK.
- `scripts/install.sh` installs the Qt app, `scripts/sample-rss.sh` samples `RssAnon`/`RssFile` of one PID.
- Not ported yet: plugins, MPRIS, the Preferences / Plugins / Shortcuts windows, the album detail page.
- All crates are 0.1.303.

## Earlier changes in this build

Three source files changed. Nothing else in the project was touched.

## resonance-core/src/lyrics/mod.rs
**Problem:** In line-synced (plain LRC) songs every line ends exactly where the next starts, and a line stays
"active" for 250 ms after it ends. Each line change therefore showed two current lines for 250 ms and the list
did not scroll during that time: the new line grew and drifted the wrong way, then the scroll started
(a stop-start motion on every line).
**Change:** `active_lines` no longer lets a line linger once a line that begins at or after its end has started.
Real overlaps (duets, backing vocals) and the linger into a real gap behave as before.
**Tests added:** `abutting_lines_hand_over_without_a_shared_moment`, `a_line_still_lingers_into_a_real_gap`,
`a_short_gap_does_not_overlap_the_next_line`.

## resonance/src/lyrics_view.rs
**Problem:** The lyrics canvas was redrawn on every frame for the whole song, even in line-synced songs where
nothing changes between line changes.
**Change:** A frame is redrawn for the playback position only when a word-timed line or the break dots are being
sung. `set_position` no longer forces a redraw by itself. Animations (moves, fades) are unchanged.
**Test added:** `position_only_matters_for_words_and_break_dots`.

## resonance/src/glow.rs
**Problem:** The cover glow redrew the whole window on every frame of the display (about 105 per second on a
fast screen) although its lights drift only a few pixels per second.
**Change:** It redraws at most about 30 times per second. Its internal clock and the cover cross-fade still
advance in real time.

## Measured (software rendering, 1 core, so only relative numbers matter)
- Line change in LRC: the next line now starts moving immediately and reaches the middle in one continuous
  motion (before: 250 ms pause with a 3 px drift the wrong way).
- Canvas redraws in LRC playback: about 20 per second (before: 60).
- Glow at 640x360: CPU 74% -> 42%.

## Not changed
- Plain LRC still shows no instrumental-break dots in the middle of a song: each line's end is set to the next
  line's start, so no gap exists to detect.
- Why the app slows down after minutes on your machine could not be reproduced without a GPU.

---

# Second round: memory growth

Found by running the real app headless with real playback and cycling through songs on the Lyrics page:
memory climbed by about 15 MB at every song change (245 -> 408 MB in 10 songs), while the Songs page stayed flat.
Switching parts off one at a time showed the cover glow to be the main cause (the lyrics' glyph cache adds a bounded amount). The accent colour and the plugin code were not involved in
this growth. (The pending-request fix in `plugins.rs` that you made is a separate, real leak and is kept as is.)

## resonance/src/glow.rs
**Problem:** The glow's cover image was drawn as a *scaled* texture node while rotated. In that case GTK builds
an off-screen copy of the oversized image (window size x 1.9) on every redraw, and that memory kept growing.
**Change:** It is drawn as a plain texture node, which is filtered linearly the same way and needs no off-screen
copy. The picture looks the same.

## resonance/src/lyrics_view.rs
No change in this round. A first attempt drew the text in 1% size steps to save more memory, but the size
changes then update in steps while everything else moves smoothly, which can make the line animation feel
slower, so it was removed again. The lyric animation (timing, easing, sizes, box) is exactly as in your upload.

## Measured (real app, 150 s on the Lyrics page, 12-second songs, software rendering)
- Your upload: 251 MB -> 446 MB (+196 MB, still rising for the first two minutes)
- This build: 232 MB -> about 300 MB (+72 MB), flat over the last minute
- Tests: 15 in `resonance` (incl. your `pending_request_removes_entry_when_dropped`) and 80 in `resonance-core` pass.

---

# Third round: memory growth while skipping songs

Reproduced in the real app with a 160-song library with unique covers, skipping with the Next shortcut
(Ctrl+Right). Every song change started five heavy jobs for the new song even when it was skipped a moment
later: two cover decodes (bar size and page size, which also fill the cover cache), a read of the file's
details, the lyrics search (which can reach a lyrics plugin and the network) and an export of the artwork for
media-key widgets. Skipped songs were all processed and their covers cached.

## resonance/src/app.rs
**Change:** A song change within 0.6 s of the previous one counts as skipping. While skipping, the heavy work
(`load_cover_and_info`, `search_lyrics`, `mpris_metadata`) starts only after the song has stayed current for
250 ms (`when_settled`), and not at all for songs that were skipped. Everything cheap (title, artist, text,
audio playback, plugin events, queue) is unchanged and immediate. A single skip behaves exactly as before.
The lyrics code was split into `load_lyrics` (immediate part) and `search_lyrics` (deferred part).
**Test added:** `only_quick_successive_changes_count_as_skipping`.

## resonance/src/main.rs
**Change:** If `GSK_RENDERER` is not set, the app uses the `ngl` renderer. GTK 4.16 and newer default to Vulkan
on Wayland. `ngl` is what the app is built and tested with, and forcing it already gave you steadier results.
A `GSK_RENDERER` you set yourself is respected.

## Measured (real app on the Lyrics page, 160 songs, software rendering)
| Skips per second | Before this round | After |
|---|---|---|
| 6 (218 skips)  | +179 MB | +39 MB |
| 12 (322 skips) | +198 MB | +12 MB |

After one skip, and after a burst of five skips, the screen shows the final song's cover, glow, lyrics and
format badge correctly. Tests: 15 in `resonance` and 80 in `resonance-core` pass.

## Left as is
The cover cache is capped at 160 MB by design (`covers.rs`), so memory can still rise to that ceiling when
you browse a very large library, then stays flat.

---

# Fourth round: leftovers found by reading the code (NOT compiled or run)

- Environment: no Rust toolchain, GTK4, GStreamer or network was available, so none of this was built, tested or profiled.
- Run `cargo build --release && cargo test` before trusting it.

## resonance/src/covers.rs
- Problem: `Covers::live` (a debug list of weak texture references) got a new entry on every cover decode in normal use.
- It was only pruned when `RES_COVER_DEBUG` was set, so in normal use it grew without bound.
- Change: the list is only filled when `RES_COVER_DEBUG` is set.
- Change: `RES_COVER_DEBUG` is read once (`debug_on`) instead of on every cache insert.
- Size of effect: small (one weak ref per decode). It is a real leak but not the main cause of the 100+ MB growth.

## resonance/src/app.rs
- Problem: the queue list cleared a row's cover only when the row was bound again, never when it was unbound.
- An unbound queue row kept showing its last cover, which kept that texture alive after the cache evicted it.
- Songs and Albums lists already had this fix; the Queue list did not.
- Change: added `connect_unbind` to the queue factory that clears the cover.

## resonance/src/lyrics_view.rs and resonance/src/glow.rs
- Problem: `flag("RES_NO_BLUR")`, `flag("RES_NO_MASK")` and `flag("RES_NO_GLOW")` scanned the process environment from the draw path.
- That ran for every line, every word and every frame.
- Change: these three switches are read once and cached. Behaviour is the same, except that changing them after start-up has no effect.

## Verified by reading, not changed (needs your decision or a profiler)
- `App::tick` runs every 40 ms for the whole session.
- While paused it still queries the player position and feeds the seek bar, lyrics and MPRIS.
- A fix has to keep seeking while paused working, so I did not change it without being able to test it.
- Cover decodes started for rows that were scrolled past are not cancelled (`gio::spawn_blocking`, no cancellable).
- Fast scrolling in a big library queues decodes nobody will see. Results are cached, so memory is bounded, but CPU is wasted.
- `relayout()` rebuilds every line's Pango layouts on any size change. This is a resize cost, not a growth cost.
- Your earlier heaptrack run showed `textures alive` far above the cache size and a row for every song/album.
- If that still happens with these builds, `RES_COVER_DEBUG=1` prints the list heights every 3 s, which shows whether the lists are really virtualized.

## Not found
- No repeated lyrics parsing per frame: lyrics are parsed once per song and `set_lyrics` rebuilds layouts once.
- No timer or tick callback created more than once: the lyrics and glow tick callbacks are added in `map` and removed in `unmap`.
- The lyrics path itself uses no channel.
- Plugins do: `plugins.rs` has two unbounded queues (`async_channel::unbounded` for plugin output, `mpsc::channel` for plugin input).
- Only matters if a plugin is installed and stops reading or floods output; I did not measure it and did not change it.

---

# Merge into the GitHub tree (0.1.301)

- Base: the GitHub snapshot (`resonance-main_2_.zip`). Only source files below were touched; `Cargo.toml`, `Cargo.lock`, versions, bundled icons, `.github` and `resonance-core` are exactly as on GitHub.
- GitHub already had round 1 (`lyrics/mod.rs`, line-synced redraws, 30 fps glow cap). It did not have rounds 2-4.

## Taken from the lmao build
- `resonance/src/app.rs`: skip-deferral of heavy song-change work (round 3), unbind clearing of covers in the Songs, Albums and Queue lists, row debug counters, `RES_COVER_DEBUG` height report.
- `resonance/src/covers.rs`: cache budget kept at 160 MB (as on GitHub; lmao's test value was 16 MB), cost counted as two copies, debug counters, `debug_on()` (round 4 fix for the unbounded weak-ref list).
- `resonance/src/main.rs`: `ngl` renderer by default (round 3).
- `resonance/src/glow.rs`: plain texture instead of scaled texture (round 2), `RES_GLOW_FPS`, `RES_NO_GLOW`, cached flag, and the guard that avoids the GTK `normalize_angle` abort (`angle < 360.0` assertion).
- `resonance/src/lyrics_view.rs`: `RES_NO_BLUR` / `RES_NO_MASK` switches with cached lookup (round 4).

## Kept from GitHub
- `resonance/src/lyrics_view.rs`: height-only relayout (`same_text_layout`, `st.base`) and its test. Merged with the lmao edits above, no conflicts.
- `resonance-core/src/library.rs`: Windows file-URI handling.

## Check before release
- Built and run by the owner on Linux; not compiled in the environment that produced this merge.
- `CACHE_BUDGET_BYTES` is 160 MB. Covers are costed as two copies, so about 80 MB of cover pixels fit before eviction.

---

# Fifth round: renderer-side growth (experiment, needs your measurement)

- Evidence from your notes:
  - `GSK_RENDERER=cairo` stopped the growth; the Vulkan renderer grew too, so the growth is in GTK's GPU renderer, not the Rust heap.
  - The cover cache is bounded: `textures alive` equals `cache entries` in your latest log.
  - With a 16 MB cover budget, RssAnon still grew 285 to 412 MB in 14 minutes of normal playback.
  - The fast skip loop levelled off after the crash fix, so the growth needs sustained lyric animation.
- Hypothesis (not proven): the renderer caches glyphs and off-screen copies under the exact scale and blur radius of each node, and the line animation passes a new float every frame.
- `resonance/src/lyrics_view.rs`:
  - Added `snap_anim` / `snap_to`, which can snap line scale to 1/64 and blur to 1/4 px.
  - It is OFF by default: the first version had it on and wide lines visibly stepped (1/64 of a 600 px line is about 9 px per step).
  - Set `RES_SNAP_ANIM=1` only for the A/B memory test.
  - Tests: `snapping_bounds_the_number_of_distinct_draw_values`, `lines_are_drawn_with_exact_animated_values_by_default`.
- `resonance/src/app.rs`:
  - With `RES_COVER_DEBUG=1`, every 3 s a line `mem: t=..s RssAnon=.. MB RssFile=.. MB` is printed.
  - `RssAnon` is the number that shows a leak; compare its slope between runs.
- Judge it by the slope of `RssAnon` over 10 to 15 minutes of normal playback on the lyrics page, with and without `RES_SNAP_ANIM=1`.
- If the slope is the same, this hypothesis is wrong and the next step is a long `heaptrack` run.

---

# 0.1.302: Play After fixes (NOT compiled or run)

- `resonance-core/src/queue.rs`:
  - Play After while shuffled could lose its place when shuffle was turned off. It now follows the current track.
  - With repeat-all, an old Play After mark survived into the next cycle and pushed new additions down the queue.
  - Reshuffling scattered the sequence but kept its marks, with the same effect.
  - Three tests added. The logic was checked with a Python model, not with `cargo test`.
- Version bumped to 0.1.302 so the release is distinguishable from the old one.
- `.github/workflows/build.yml`: releases are now automatic and no longer depend on version bumps or tags.
  - The old release job needed the format/lint/test job and the Windows build. Any failure there silently skipped the release, so the previous AppImage stayed "latest".
  - Every push to `main` now updates the rolling `continuous` release; `v*` tags still create permanent releases.
  - fmt/clippy/tests report separately; set the repository variable `STRICT_RELEASE=true` to make them block releases.
  - The Windows zip is attached afterwards, only if its build passed.
  - Runs on `main` and tags queue instead of being cancelled, so a release is never cut off halfway.
- `README.md`: new "Releases" section, and the right-click menu list names Play After.
