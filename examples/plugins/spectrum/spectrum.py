#!/usr/bin/env python3
"""Resonance plugin: colourful spectrum visualizer (GTK 4, GPU-rendered).

Receives `audio.spectrum` notifications (48 log-spaced bands, 0..1, ~30/s)
and animates them at the display's frame rate.

Drawing uses GTK's GPU renderer (Gtk.Snapshot / GSK), so only python3-gi
and gir1.2-gtk-4.0 are needed (gir1.2-adw-1 optional).
"""
import colorsys
import json
import math
import os
import sys
import threading
import time

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Gdk", "4.0")
gi.require_version("Gsk", "4.0")
gi.require_version("Graphene", "1.0")
from gi.repository import Gdk, Gio, GLib, Graphene, Gsk, Gtk, Pango  # noqa: E402

try:
    gi.require_version("Adw", "1")
    from gi.repository import Adw  # noqa: E402
except (ValueError, ImportError):
    Adw = None

MODES = ["bars", "radial", "wave"]
MODE_LABELS = {"bars": "Bars", "radial": "Radial", "wave": "Wave"}
CONFIG = os.path.join(os.environ.get("RESONANCE_DATA_DIR", "."), "spectrum.json")
STALE_AFTER = 0.25  # seconds without data -> fall to zero (paused/stopped)

out_lock = threading.Lock()


def send(msg):
    with out_lock:
        sys.stdout.write(json.dumps(msg) + "\n")
        sys.stdout.flush()


def reply(req, result=None):
    if "id" in req:
        send({"jsonrpc": "2.0", "id": req["id"], "result": result})


def load_mode():
    try:
        with open(CONFIG, encoding="utf-8") as f:
            m = json.load(f).get("mode")
            return m if m in MODES else "bars"
    except (OSError, ValueError):
        return "bars"


def save_mode(mode):
    try:
        with open(CONFIG, "w", encoding="utf-8") as f:
            json.dump({"mode": mode}, f)
    except OSError:
        pass


def rgb(h, s=0.85, v=1.0):
    return colorsys.hsv_to_rgb(h % 1.0, s, v)


class Visualizer:
    def __init__(self, app):
        self.app = app
        self.mode = load_mode()
        self.targets = [0.0] * 48
        self.levels = [0.0] * 48
        self.peaks = [0.0] * 48
        self.peak_hold = [0.0] * 48
        self.last_data = 0.0
        self.hue = 0.0
        self.bass = 0.0
        self.last_frame = time.monotonic()

        Win = Adw.ApplicationWindow if Adw else Gtk.ApplicationWindow
        self.win = Win(application=app, title="Spectrum", default_width=960, default_height=440)
        self.win.set_hide_on_close(True)

        header = Adw.HeaderBar() if Adw else Gtk.HeaderBar()
        self.title = Gtk.Label(label="Spectrum")
        self.title.add_css_class("title")
        self.title.set_ellipsize(Pango.EllipsizeMode.END)
        header.set_title_widget(self.title)

        group = Gtk.Box(css_classes=["linked"])
        self.mode_buttons = {}
        first = None
        for m in MODES:
            b = Gtk.ToggleButton(label=MODE_LABELS[m], tooltip_text=f"{MODE_LABELS[m]} ({MODES.index(m) + 1})")
            if first is None:
                first = b
            else:
                b.set_group(first)
            b.connect("toggled", self.on_mode_toggled, m)
            group.append(b)
            self.mode_buttons[m] = b
        header.pack_start(group)
        full = Gtk.Button(icon_name="view-fullscreen-symbolic", tooltip_text="Fullscreen (F)")
        full.connect("clicked", lambda *_: self.toggle_fullscreen())
        header.pack_end(full)

        self.area = SpectrumView(self)
        self.area.add_tick_callback(self.on_tick)

        if Adw:
            tv = Adw.ToolbarView()
            tv.add_top_bar(header)
            tv.set_content(self.area)
            self.win.set_content(tv)
        else:
            self.win.set_titlebar(header)
            self.win.set_child(self.area)

        keys = Gtk.EventControllerKey()
        keys.connect("key-pressed", self.on_key)
        self.win.add_controller(keys)
        self.mode_buttons[self.mode].set_active(True)

    # ---- input -------------------------------------------------------
    def on_mode_toggled(self, button, mode):
        if button.get_active() and mode != self.mode:
            self.mode = mode
            save_mode(mode)

    def on_key(self, _ctrl, keyval, _code, _state):
        name = (Gtk.accelerator_name(keyval, 0) or "").lower()
        if name in ("1", "2", "3"):
            self.mode_buttons[MODES[int(name) - 1]].set_active(True)
            return True
        if name in ("f", "f11"):
            self.toggle_fullscreen()
            return True
        if name == "escape" and self.win.is_fullscreen():
            self.win.unfullscreen()
            return True
        return False

    def toggle_fullscreen(self):
        if self.win.is_fullscreen():
            self.win.unfullscreen()
        else:
            self.win.fullscreen()

    def set_bands(self, bands):
        if len(bands) != len(self.targets):
            n = len(bands)
            self.targets, self.levels = [0.0] * n, [0.0] * n
            self.peaks, self.peak_hold = [0.0] * n, [0.0] * n
        self.targets = [max(0.0, min(1.0, float(b))) for b in bands]
        self.last_data = time.monotonic()

    def set_track(self, track):
        self.title.set_label(f"{track.get('title', '')} — {track.get('artist', '')}")

    # ---- animation ---------------------------------------------------
    def on_tick(self, _widget, _clock):
        now = time.monotonic()
        dt = min(0.1, now - self.last_frame)
        self.last_frame = now
        stale = now - self.last_data > STALE_AFTER
        k_up = 1 - math.exp(-dt * 28)   # fast attack
        k_down = 1 - math.exp(-dt * 7)  # slower release
        for i, t in enumerate(self.targets):
            t = 0.0 if stale else t
            v = self.levels[i]
            v += (t - v) * (k_up if t > v else k_down)
            self.levels[i] = v
            if v >= self.peaks[i]:
                self.peaks[i] = v
                self.peak_hold[i] = 0.35
            elif self.peak_hold[i] > 0:
                self.peak_hold[i] -= dt
            else:
                self.peaks[i] = max(v, self.peaks[i] - dt * 0.6)
        bass_now = sum(self.levels[:6]) / 6 if self.levels else 0.0
        self.bass += (bass_now - self.bass) * (1 - math.exp(-dt * 10))
        self.hue = (self.hue + dt * (0.02 + 0.08 * self.bass)) % 1.0
        self.area.queue_draw()
        return GLib.SOURCE_CONTINUE

    # ---- drawing (Gtk.Snapshot) ---------------------------------------
    def draw(self, snap, w, h):
        # Background: deep night gradient tinted by the bass.
        r, g, b = rgb(self.hue + 0.6, 0.7, 0.22 + 0.25 * self.bass)
        rad = max(w, h) * 0.8
        snap.append_radial_gradient(
            rect(0, 0, w, h), point(w / 2, h * 0.6), rad, rad, 0, 1,
            stops([(0, rgba(r, g, b)), (1, rgba(0.02, 0.02, 0.05))]),
        )
        getattr(self, "draw_" + self.mode)(snap, w, h)

    def band_color(self, i, n, s=0.85, v=1.0):
        return rgb(self.hue + i / n * 0.85, s, v)

    def draw_bars(self, snap, w, h):
        n = len(self.levels)
        margin = w * 0.04
        base = h * 0.72
        gap = max(2.0, w / n * 0.22)
        bw = (w - 2 * margin - gap * (n - 1)) / n
        if bw <= 0:
            return
        for i, v in enumerate(self.levels):
            x = margin + i * (bw + gap)
            bh = max(2.0, v * base * 0.95)
            r, g, b = self.band_color(i, n)
            top = rgb(self.hue + i / n * 0.85, 0.45, 1.0)
            body = rect(x, base - bh, bw, bh)
            snap.push_rounded_clip(rounded(body, min(bw / 2, 6)))
            snap.append_linear_gradient(body, point(0, base - bh), point(0, base),
                                        stops([(0, rgba(*top)), (1, rgba(r * 0.8, g * 0.8, b * 0.8))]))
            snap.pop()
            # Reflection.
            snap.append_linear_gradient(rect(x, base + 3, bw, bh * 0.5), point(0, base), point(0, base + bh * 0.5),
                                        stops([(0, rgba(r, g, b, 0.35)), (1, rgba(r, g, b, 0.0))]))
            # Peak cap.
            py = base - max(2.0, self.peaks[i] * base * 0.95) - 6
            cap = rect(x, py, bw, 3)
            snap.push_rounded_clip(rounded(cap, 1.5))
            snap.append_color(rgba(1, 1, 1, 0.85), cap)
            snap.pop()

    def draw_radial(self, snap, w, h):
        n = len(self.levels)
        cx, cy = w / 2, h / 2
        # Core + longest spoke stay inside the view: 0.19 + 0.26 < 0.5.
        r0 = min(w, h) * (0.15 + 0.04 * self.bass)
        span = min(w, h) * 0.26
        spokes = n * 2  # mirrored left/right
        stroke = Gsk.Stroke.new(max(2.0, 2 * math.pi * r0 / spokes * 0.55))
        stroke.set_line_cap(Gsk.LineCap.ROUND)
        for k in range(spokes):
            i = k if k < n else spokes - 1 - k
            a = -math.pi / 2 + k / spokes * 2 * math.pi
            r1 = r0 + 3 + self.levels[i] * span
            pb = Gsk.PathBuilder.new()
            pb.move_to(cx + math.cos(a) * r0, cy + math.sin(a) * r0)
            pb.line_to(cx + math.cos(a) * r1, cy + math.sin(a) * r1)
            r, g, b = self.band_color(i, n)
            snap.append_stroke(pb.to_path(), stroke, rgba(r, g, b, 0.9))
        # Glowing core.
        r, g, b = rgb(self.hue, 0.6, 1.0)
        snap.append_radial_gradient(
            rect(cx - r0, cy - r0, 2 * r0, 2 * r0), point(cx, cy), r0, r0, 0, 1,
            stops([(0, rgba(r, g, b, 0.55 + 0.4 * self.bass)), (1, rgba(r, g, b, 0.0))]),
        )

    def draw_wave(self, snap, w, h):
        n = len(self.levels)
        if n < 2:
            return
        mid = h / 2
        amp = h * 0.42
        rainbow = stops([(k / 6, rgba(*rgb(self.hue + k / 6 * 0.85))) for k in range(7)])
        for sign, alpha in ((-1, 0.8), (1, 0.3)):  # main wave up, reflection down
            pb = Gsk.PathBuilder.new()
            pb.move_to(0, mid)
            smooth_path(pb, [(w * i / (n - 1), mid + sign * v * amp) for i, v in enumerate(self.levels)])
            pb.line_to(w, mid)
            pb.close()
            snap.push_opacity(alpha)
            snap.push_fill(pb.to_path(), Gsk.FillRule.WINDING)
            snap.append_linear_gradient(rect(0, 0, w, h), point(0, 0), point(w, 0), rainbow)
            snap.pop()
            snap.pop()
        pb = Gsk.PathBuilder.new()
        pts = [(w * i / (n - 1), mid - v * amp) for i, v in enumerate(self.levels)]
        pb.move_to(*pts[0])
        smooth_path(pb, pts)
        snap.append_stroke(pb.to_path(), Gsk.Stroke.new(2.5), rgba(1, 1, 1, 0.8))


class SpectrumView(Gtk.Widget):
    def __init__(self, vis):
        super().__init__(hexpand=True, vexpand=True)
        self.vis = vis

    def do_snapshot(self, snap):
        w, h = self.get_width(), self.get_height()
        if w > 0 and h > 0:
            self.vis.draw(snap, float(w), float(h))


def rgba(r, g, b, a=1.0):
    c = Gdk.RGBA()
    c.red, c.green, c.blue, c.alpha = r, g, b, a
    return c


def stops(pairs):
    out = []
    for off, color in pairs:
        s = Gsk.ColorStop()
        s.offset, s.color = off, color
        out.append(s)
    return out


def rect(x, y, w, h):
    return Graphene.Rect().init(x, y, max(0.0, w), max(0.0, h))


def point(x, y):
    return Graphene.Point().init(x, y)


def rounded(r, radius):
    rr = Gsk.RoundedRect()
    rr.init_from_rect(r, radius)
    return rr


def smooth_path(pb, pts):
    """Catmull-Rom spline through pts, continuing the current contour."""
    pb.line_to(*pts[0])
    for i in range(len(pts) - 1):
        p0 = pts[i - 1] if i > 0 else pts[i]
        p1, p2 = pts[i], pts[i + 1]
        p3 = pts[i + 2] if i + 2 < len(pts) else p2
        c1 = (p1[0] + (p2[0] - p0[0]) / 6, p1[1] + (p2[1] - p0[1]) / 6)
        c2 = (p2[0] - (p3[0] - p1[0]) / 6, p2[1] - (p3[1] - p1[1]) / 6)
        pb.cubic_to(c1[0], c1[1], c2[0], c2[1], p2[0], p2[1])


def main():
    if Adw:
        Adw.init()
        Adw.StyleManager.get_default().set_color_scheme(Adw.ColorScheme.FORCE_DARK)
    app = Gtk.Application(application_id="dev.resonance.Spectrum", flags=Gio.ApplicationFlags.NON_UNIQUE)
    state = {}

    def handle(msg):
        vis = state.get("vis")
        method = msg.get("method")
        params = msg.get("params") or {}
        if method == "audio.spectrum" and vis:
            vis.set_bands(params.get("bands", []))
        elif method == "track_changed" and vis:
            vis.set_track(params.get("track", {}))
        elif method == "action.invoke":
            if vis:
                vis.win.present()
            reply(msg)
        elif method == "shutdown":
            app.quit()
        elif "id" in msg and method != "initialize":
            send({"jsonrpc": "2.0", "id": msg["id"], "error": {"code": -32601, "message": "unknown method"}})
        return GLib.SOURCE_REMOVE

    def reader():
        for line in sys.stdin:
            try:
                msg = json.loads(line)
            except ValueError:
                continue
            if msg.get("method") == "initialize":
                reply(msg, {})  # answer immediately, even before the UI is up
                continue
            GLib.idle_add(handle, msg)
        GLib.idle_add(app.quit)  # player went away

    def on_activate(app):
        app.hold()  # keep running when the window is hidden
        state["vis"] = Visualizer(app)
        state["vis"].win.present()
        threading.Thread(target=reader, daemon=True).start()

    app.connect("activate", on_activate)
    app.run([])


if __name__ == "__main__":
    main()
