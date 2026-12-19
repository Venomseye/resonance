#!/usr/bin/env python3
"""Resonance plugin: write 'Artist — Title' to $RESONANCE_DATA_DIR/now-playing.txt."""
import json
import os
import sys

OUT = os.path.join(os.environ.get("RESONANCE_DATA_DIR", "."), "now-playing.txt")
next_id = 1000


def send(msg):
    sys.stdout.write(json.dumps(msg) + "\n")
    sys.stdout.flush()


def call(method, params=None):
    send({"jsonrpc": "2.0", "method": method, "params": params or {}})


def write(text):
    with open(OUT, "w", encoding="utf-8") as f:
        f.write(text + "\n")


for line in sys.stdin:
    try:
        msg = json.loads(line)
    except ValueError:
        continue
    method, params = msg.get("method"), msg.get("params") or {}
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": msg["id"], "result": {}})
        call("log", {"level": "info", "message": f"writing to {OUT}"})
    elif method == "track_changed":
        t = params["track"]
        write(f"{t['artist']} — {t['title']}")
    elif method == "playback_state" and params.get("state") == "stopped":
        write("")
    elif method == "action.invoke":
        if params.get("id") == "skip":
            call("player.next")
        else:
            call("ui.notify", {"message": OUT})
        send({"jsonrpc": "2.0", "id": msg["id"], "result": None})
    elif method == "shutdown":
        break
