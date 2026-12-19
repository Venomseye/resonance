# Changes in this build

Several source areas changed to improve playback row updates, accent and glow
handling, lyrics layout, and list presentation.

## resonance/src/accent.rs
**Change:** Accent updates are now immediate rather than frame-animated. The
stylesheet is reloaded only when the accent actually changes, avoiding restyling
the full widget tree on every animation frame.

## resonance/src/app.rs
**Change:** Visible song rows are tracked directly in a `HashMap` instead of
using a global adjustment as an update signal. Factory binding and unbinding now
add and remove row state, and playing-state changes update only bound rows.
Fixed-width album header cells and a natural-width album label keep row columns
aligned.

## resonance/src/ui.rs
**Change:** Equalizer animation callbacks start and stop with widget mapping.
Now-playing text reserves a stable two-line block, headers use fixed-width
containers aligned to song columns, and wide windows clamp the now-playing layout
and use a larger cover. CSS and lyric layout follow the same column geometry.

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

## AppImage, CI and icons
**Change:** `resources.gresource.xml` no longer uses `preprocess="xml-stripblanks"`.
That option makes `glib-compile-resources` call `xmllint`, which GitHub runners
do not have when packages are installed with `--no-install-recommends`; the icons
are tiny, so the build no longer needs the tool at all.
The Songs and Lyrics icons (tabs, cover placeholder, empty-lyrics page) are now
bundled as `resonance-songs-symbolic` and `resonance-lyrics-symbolic` instead of
being looked up in the host icon theme, so the AppImage no longer falls back to
mismatched full-colour or low-resolution icons.
**Release note:** a tag cut before the `icons/hicolor/...` resource-layout fix
ships broken bundled icons; publish a new tag from this tree.
