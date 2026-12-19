#!/usr/bin/env python3
"""Resonance plugin: look up lyrics in a central folder.

Set RESONANCE_LYRICS_DIR to override the default ~/Lyrics.
Matches 'Artist - Title.ext' and 'Title.ext' (case-insensitive).
"""
import json
import os
import sys

FOLDER = os.path.expanduser(os.environ.get("RESONANCE_LYRICS_DIR", "~/Lyrics"))
EXTS = [("ttml", "ttml"), ("elrc", "elrc"), ("lrc", "lrc"), ("srt", "srt"), ("txt", "plain")]


def send(msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()


def reply(req, result):
    send({"jsonrpc": "2.0", "id": req["id"], "result": result})


def find(track):
    if not os.path.isdir(FOLDER):
        return None
    names = {n.lower(): n for n in os.listdir(FOLDER)}
    artist, title = track.get("artist", ""), track.get("title", "")
    for stem in (f"{artist} - {title}", title):
        for ext, fmt in EXTS:
            real = names.get(f"{stem}.{ext}".lower())
            if real:
                with open(os.path.join(FOLDER, real), encoding="utf-8", errors="replace") as f:
                    return {"content": f.read(), "format": fmt}
    return None


for line in sys.stdin:
    try:
        msg = json.loads(line)
    except ValueError:
        continue
    method = msg.get("method")
    if method == "initialize":
        reply(msg, {"name": "lyrics-folder"})
    elif method == "lyrics.fetch":
        reply(msg, find(msg["params"]["track"]))
    elif method == "action.invoke":
        send({"jsonrpc": "2.0", "method": "ui.notify", "params": {"message": f"Lyrics folder: {FOLDER}"}})
        reply(msg, None)
    elif method == "shutdown":
        break
    elif "id" in msg:
        send({"jsonrpc": "2.0", "id": msg["id"], "error": {"code": -32601, "message": "unknown method"}})
