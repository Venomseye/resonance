> **Status:** plugins are not supported in the Qt version yet. This page describes the protocol
> the earlier GTK version implemented (`resonance-core` still contains the parser).

# Writing Resonance plugins

A plugin is a folder with a `plugin.toml` manifest and an executable, in any
language. Resonance starts it as a child process and talks to it with
newline-delimited [JSON-RPC 2.0](https://www.jsonrpc.org/specification) over
stdin/stdout (one JSON object per line). Anything printed to stderr is shown in
the plugin's log in the Plugins dialog.

Plugins live in `~/.local/share/resonance/plugins/<id>/`. Install them from the
Plugins dialog (folder or `.zip`), or copy the folder there manually. New
plugins start disabled. A plugin that crashes or hangs never blocks playback.

## Manifest (`plugin.toml`)

```toml
id = "com.example.my-plugin"     # letters, digits, . _ -
name = "My Plugin"
version = "1.0.0"
description = "What it does"
author = "You"
exec = "main.py"                 # relative path inside the plugin folder; must be executable
args = []                        # optional
api_version = 1
permissions = ["lyrics", "playback_events"]

[[actions]]                      # optional buttons in the Plugins dialog
id = "do-thing"
label = "Do the Thing"
```

| Permission         | Grants                                                         |
|--------------------|----------------------------------------------------------------|
| `lyrics`           | receives `lyrics.fetch` requests                               |
| `playback_events`  | receives `track_changed` / `playback_state`; may call `player.current_track` |
| `playback_control` | may call `player.*` control methods                            |
| `notifications`    | may call `ui.notify`                                           |
| `audio_spectrum`   | receives `audio.spectrum` (live frequency levels for visualizers) |

Calls the plugin makes without the matching permission are rejected with
error code `-32001`.

Environment variables passed to the process:

- `RESONANCE_PLUGIN_DIR`: the plugin's folder (also the working directory).
- `RESONANCE_DATA_DIR`: a writable folder for the plugin's own data.
- `RESONANCE_API_VERSION`: currently `1`.

## Messages from the player

| Method            | Kind         | Params                                             | Expected result |
|-------------------|--------------|----------------------------------------------------|-----------------|
| `initialize`      | request      | `{api_version, host, host_version, data_dir}`      | any (e.g. `{}`) |
| `track_changed`   | notification | `{track}`                                          | none |
| `playback_state`  | notification | `{state: "playing"\|"paused"\|"stopped", position_ms}` | none |
| `audio.spectrum`  | notification | `{bands: [48 × 0..1], position_ms}`, ~30/s while playing | none |
| `lyrics.fetch`    | request      | `{track}`                                          | `null` or `{content, format}` |
| `action.invoke`   | request      | `{id}` (an `[[actions]]` id)                       | any |
| `shutdown`        | notification | none                                               | exit soon (killed after 0.5 s) |

`track` is `{path, title, artist, album, duration_ms}`.

`audio.spectrum` bands are log-spaced from 50 Hz to 16 kHz and already
balanced for display: energy is averaged per band, a 7 dB/octave slope offsets
music's bass-heavy spectrum, and an automatic gain maps the 45 dB below the
loudest band onto 0..1. Each band is also normalized against its own
average over the last few seconds, so bars show movement rather than the song's
fixed tonal shape. On typical music every band averages about 0.55. Levels
are measured before the volume control. Each message is delivered when its audio reaches the speakers,
so drawing it immediately stays in sync. No messages are sent while paused,
so fade out after about 250 ms without data. The analyzer only runs while a
plugin with this permission is running.

For `lyrics.fetch`, `format` is one of `ttml`, `elrc`, `lrc`, `srt`, `plain`
(optional; it is auto-detected when omitted). Requests time out after 5 s.
Plugins are only asked for lyrics when no sidecar file or embedded lyrics exist.

## Calls a plugin can make

Send these as notifications (no `id`) or requests (with `id`, to get a reply).

| Method                 | Params            | Permission         |
|------------------------|-------------------|--------------------|
| `player.play_pause`    | none              | `playback_control` |
| `player.play` / `player.pause` | none      | `playback_control` |
| `player.next` / `player.previous` | none   | `playback_control` |
| `player.seek`          | `{position_ms}`   | `playback_control` |
| `player.set_volume`    | `{volume}` 0..1   | `playback_control` |
| `player.current_track` | none (returns `{track, position_ms, state}` or `null`) | `playback_events` |
| `ui.notify`            | `{message}`       | `notifications`    |
| `log`                  | `{level, message}`| none               |

## Minimal example (Python)

```python
#!/usr/bin/env python3
import json, sys

def send(m): print(json.dumps(m), flush=True)

for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("method") == "initialize":
        send({"jsonrpc": "2.0", "id": msg["id"], "result": {}})
    elif msg.get("method") == "lyrics.fetch":
        t = msg["params"]["track"]
        send({"jsonrpc": "2.0", "id": msg["id"],
              "result": {"content": f"[00:00.00]{t['title']} by {t['artist']}", "format": "lrc"}})
    elif msg.get("method") == "shutdown":
        break
```

Complete examples are in [`examples/plugins/`](examples/plugins):
`lyrics-folder` (lyrics provider), `now-playing` (events, control, actions) and
`spectrum` (a visualizer window driven by `audio.spectrum`).
