//! Apple-Music-style synced lyrics.
//!
//! One custom widget draws everything with GSK so each frame is cheap and we
//! fully control the motion:
//! * every word fills from dim to bright with a soft, feathered edge, and the
//!   word being sung lifts a little and glows;
//! * the current line is large and bright, other lines shrink, dim and blur
//!   with their distance from it;
//! * when the line changes the list glides so the current line settles in the
//!   middle, each line starting slightly after its neighbour (a wave);
//! * long instrumental parts show three softly pulsing dots;
//! * the fill is a pure function of the playback position: pausing freezes it
//!   and a seek jumps straight to the right place.

use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk, pango};
use resonance_core::lyrics::{Alignment, Line, Lyrics, Word};

// --- look & motion tuning -------------------------------------------------

/// Vertical padding inside a line block and gap between blocks (px, scale 1).
const PAD_V: f32 = 10.0;
const GAP: f32 = 2.0;
const TOP_PAD: f32 = 28.0;
/// Column width up to which the type keeps its normal size.
const NORMAL_TEXT_W: f32 = 760.0;
const MAX_TEXT_W: f32 = 1080.0;
/// How much larger the type may get on big views.
const MAX_GROW: f32 = 1.3;
/// A line starts fading this close to the top edge.
const TOP_FADE: f32 = 24.0;
/// Brightness of a hovered line.
const HOVER_ALPHA: f32 = 0.9;
/// "Looking for Lyrics…" only appears if loading takes longer than this.
const LOADING_DELAY: Duration = Duration::from_millis(1000);
const SIDE_PAD: f32 = 36.0;
/// Right margin keeps the text away from the window edge.
const RIGHT_PAD: f32 = 64.0;
const INACTIVE_SCALE: f32 = 0.80;
/// Brightness of words that are not yet sung, relative to sung ones.
const UNSUNG: f32 = 0.42;
const LIFT_PX: f32 = 3.0;
const GLOW_BLUR: f64 = 7.0;
const MOVE_SECS: f64 = 0.85;
/// Initial speed of a move from rest, as a multiple of the average speed.
const KICK: f32 = 1.7;
/// Lines react this long before the sung position so the scroll arrives on time.
const LEAD_MS: f64 = 200.0;
const STAGGER_SECS: f64 = 0.022;
const STAGGER_MAX_SECS: f64 = 0.16;
/// After scrolling by hand, auto-scroll resumes after this many seconds.
const HOLD_SECS: f64 = 4.0;
const DOTS_H: f32 = 40.0;
/// Position extrapolation between 25 Hz position reports (ms).
const MAX_EXTRAPOLATE_MS: f64 = 120.0;

const SCALE: f32 = pango::SCALE as f32;

// --- pure helpers (unit-tested) ---------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
struct Tween {
    from: f32,
    to: f32,
    /// Speed (units per second) at the start, carried over from the motion
    /// this one replaces so that re-targeting never makes a visible kink.
    v0: f32,
    t0: f64,
    dur: f64,
}
impl Tween {
    fn at(v: f32) -> Self {
        Self {
            from: v,
            to: v,
            v0: 0.0,
            t0: 0.0,
            dur: 0.0,
        }
    }
    /// Cubic Hermite from `from` (speed `v0`) to `to` (at rest): smooth start
    /// and a soft landing.
    fn get(&self, now: f64) -> f32 {
        if self.dur <= 0.0 || now >= self.t0 + self.dur {
            return self.to;
        }
        let s = ((now - self.t0) / self.dur).clamp(0.0, 1.0) as f32;
        let (s2, s3) = (s * s, s * s * s);
        let h00 = 2.0 * s3 - 3.0 * s2 + 1.0;
        let h10 = s3 - 2.0 * s2 + s;
        let h01 = -2.0 * s3 + 3.0 * s2;
        h00 * self.from + h10 * self.dur as f32 * self.v0 + h01 * self.to
    }
    /// Head for `to`, starting from wherever the value is right now and
    /// moving at the speed it has right now.
    fn go(&mut self, to: f32, now: f64, delay: f64, dur: f64) {
        const DT: f64 = 0.01;
        let cur = self.get(now);
        let v0 = if dur > 0.0 && self.moving(now) && now >= self.t0 {
            ((self.get(now + DT) - cur) / DT as f32).clamp(-4000.0, 4000.0)
        } else {
            0.0
        };
        // Standing still during a start delay: do not coast on old speed.
        let mut v0 = if delay > 0.0 { 0.0 } else { v0 };
        if v0.abs() < 1e-3 && dur > 0.0 {
            // Starting from rest: leave quickly (ease-out) so the move is felt
            // right away instead of crawling off the mark.
            v0 = KICK * (to - cur) / dur as f32;
        }
        *self = Self {
            from: cur,
            to,
            v0,
            t0: now + delay,
            dur,
        };
    }
    fn moving(&self, now: f64) -> bool {
        self.dur > 0.0 && now < self.t0 + self.dur
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
struct Style {
    scale: f32,
    alpha: f32,
    blur: f32,
    focus: f32,
    /// Height multiplier (instrumental dots collapse when not playing).
    hm: f32,
}

/// Look of a line given its distance to the current line (0 = current).
fn line_style(active: bool, dist: usize, dots: bool, synced: bool) -> Style {
    if !synced {
        return Style {
            scale: 0.92,
            alpha: 0.92,
            blur: 0.0,
            focus: 0.0,
            hm: 1.0,
        };
    }
    if active {
        return Style {
            scale: 1.0,
            alpha: 1.0,
            blur: 0.0,
            focus: 1.0,
            hm: 1.0,
        };
    }
    if dots {
        return Style {
            scale: INACTIVE_SCALE,
            alpha: 0.0,
            blur: 0.0,
            focus: 0.0,
            hm: 0.0,
        };
    }
    let d = dist.max(1) as f32;
    Style {
        scale: INACTIVE_SCALE,
        alpha: (0.54 - 0.075 * (d - 1.0)).clamp(0.20, 0.54),
        blur: ((d - 1.0) * 0.9).clamp(0.0, 4.0),
        focus: 0.0,
        hm: 1.0,
    }
}

/// Distance of each line from the current one. With several active lines
/// (overlapping vocals) it is the distance to the nearest active line. With
/// none (between lines), the line just sung and the next one both count as 1.
fn distances(n: usize, active: &[usize], anchor: Option<usize>) -> Vec<usize> {
    (0..n)
        .map(|i| {
            if let Some(d) = active.iter().map(|&a| i.abs_diff(a)).min() {
                d
            } else {
                match anchor {
                    Some(a) if i <= a => a - i + 1,
                    Some(a) => i - a,
                    None => i + 1,
                }
            }
        })
        .collect()
}

/// Greedy line breaking of word boxes. `items[i] = (width, break_after)`;
/// a line may only break after a word that ends in whitespace, unless the
/// line has no such opportunity (CJK, long tokens), then it breaks right
/// before the word that overflows.
fn wrap(items: &[(f32, bool)], space: f32, max_w: f32) -> Vec<Vec<usize>> {
    let adv = |i: usize| items[i].0 + if items[i].1 { space } else { 0.0 };
    let mut lines: Vec<Vec<usize>> = Vec::new();
    let mut cur: Vec<usize> = Vec::new();
    let mut cur_w = 0.0f32;
    for i in 0..items.len() {
        if !cur.is_empty() && cur_w + items[i].0 > max_w {
            let split = cur.iter().rposition(|&k| items[k].1).map_or(cur.len(), |j| j + 1);
            let tail = cur.split_off(split);
            lines.push(std::mem::take(&mut cur));
            cur_w = tail.iter().map(|&k| adv(k)).sum();
            cur = tail;
        }
        cur.push(i);
        cur_w += adv(i);
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

/// How far a word is sung at `pos` (0..=1).
fn word_progress(start: u64, end: u64, pos: f64) -> f32 {
    let (s, e) = (start as f64, end as f64);
    if pos <= s {
        0.0
    } else if e <= s || pos >= e {
        1.0
    } else {
        ((pos - s) / (e - s)) as f32
    }
}

/// Lift of the word being sung: rises quickly while it is sung, then
/// settles back over `SETTLE_MS` after it ends. Returns 0..=1.
fn lift_curve(p: f32, since_end_ms: f64) -> f32 {
    const SETTLE_MS: f64 = 450.0;
    if p <= 0.0 {
        return 0.0;
    }
    let up = {
        let x = (p * 3.0).clamp(0.0, 1.0);
        x * x * (3.0 - 2.0 * x)
    };
    if p < 1.0 {
        up
    } else {
        let k = (1.0 - since_end_ms / SETTLE_MS).clamp(0.0, 1.0) as f32;
        k * k * (3.0 - 2.0 * k)
    }
}

/// Text column width and font size for a lyrics area of `w` x `h`. At normal
/// sizes the type stops at 40 px; on big views it grows with the column.
fn metrics(w: f32, h: f32) -> (f32, f32) {
    let avail = (w - SIDE_PAD - RIGHT_PAD).max(120.0);
    let grow = (avail / NORMAL_TEXT_W).min(h / 720.0).clamp(1.0, MAX_GROW);
    let text_w = avail.min(MAX_TEXT_W);
    let base = (text_w / 15.0).clamp(26.0, 40.0) * grow;
    (text_w, base)
}

/// True when a new view size wraps the text exactly as the old one did, so
/// existing layouts can stay (only the height changed).
fn same_text_layout(old_w: f32, old_base: f32, w: f32, base: f32) -> bool {
    (old_w - w).abs() <= 0.5 && (old_base - base).abs() < 0.01
}
/// Opacity multiplier for a line spanning `top..bottom` in a view `view_h`
/// tall. It reaches zero before either edge could cut the line off.
fn edge_fade(top: f32, bottom: f32, view_h: f32) -> f32 {
    let bottom_zone = (view_h * 0.15).clamp(40.0, 130.0);
    let from_top = (top / TOP_FADE).clamp(0.0, 1.0);
    let from_bottom = ((view_h - bottom) / bottom_zone).clamp(0.0, 1.0);
    from_top.min(from_bottom)
}

// --- layout ---------------------------------------------------------------

struct WordBox {
    layout: pango::Layout,
    start: u64,
    end: u64,
    x: f32,
    y: f32,
    w: f32,
}

enum Flow {
    Words(Vec<WordBox>),
    Text(pango::Layout),
    None,
}

struct LineView {
    line: Line,
    main: Flow,
    bg: Flow,
    bg_y: f32,
    extras: Vec<(pango::Layout, f32)>,
    /// Content height at scale 1 (without vertical padding).
    h: f32,
    /// Empty leading under the last row, ignored when centring the line.
    trail: f32,
    end_aligned: bool,
    dots: bool,
    y: Tween,
    scale: Tween,
    alpha: Tween,
    blur: Tween,
    focus: Tween,
    hm: Tween,
    hover: f32,
    /// Last drawn (top, bottom) in widget coordinates, for hit testing.
    rect: std::cell::Cell<(f32, f32)>,
}

fn make_layout(widget: &gtk::Widget, text: &str, px: f32, weight: pango::Weight) -> pango::Layout {
    let layout = widget.create_pango_layout(Some(text));
    let mut fd = pango::FontDescription::new();
    fd.set_absolute_size((px * SCALE) as f64);
    fd.set_weight(weight);
    layout.set_font_description(Some(&fd));
    layout
}

fn text_size(l: &pango::Layout) -> (f32, f32) {
    let (w, h) = l.size();
    (w as f32 / SCALE, h as f32 / SCALE)
}

/// Lay out timed words into wrapped rows. Returns the boxes, the height and
/// the empty leading under the last row.
fn flow_words(
    widget: &gtk::Widget,
    words: &[Word],
    px: f32,
    weight: pango::Weight,
    max_w: f32,
    end: bool,
) -> (Vec<WordBox>, f32, f32) {
    struct M {
        layout: pango::Layout,
        w: f32,
        h: f32,
        brk: bool,
        start: u64,
        end: u64,
    }
    let space = text_size(&make_layout(widget, " ", px, weight)).0;
    let ms: Vec<M> = words
        .iter()
        .filter_map(|wd| {
            let t = wd.text.trim_end();
            if t.is_empty() {
                return None;
            }
            let layout = make_layout(widget, t, px, weight);
            let (w, h) = text_size(&layout);
            Some(M {
                layout,
                w,
                h,
                brk: t.len() != wd.text.len(),
                start: wd.start,
                end: wd.end,
            })
        })
        .collect();
    if ms.is_empty() {
        return (Vec::new(), 0.0, 0.0);
    }
    let items: Vec<(f32, bool)> = ms.iter().map(|m| (m.w, m.brk)).collect();
    let rows = wrap(&items, space, max_w);
    let glyph_h = ms.iter().map(|m| m.h).fold(0.0, f32::max);
    let row_h = glyph_h * 1.08;
    let mut placed: Vec<Option<(f32, f32)>> = vec![None; ms.len()];
    for (r, row) in rows.iter().enumerate() {
        let row_w: f32 = row
            .iter()
            .enumerate()
            .map(|(k, &i)| ms[i].w + if ms[i].brk && k + 1 < row.len() { space } else { 0.0 })
            .sum();
        let mut x = if end { (max_w - row_w).max(0.0) } else { 0.0 };
        for &i in row {
            placed[i] = Some((x, r as f32 * row_h));
            x += ms[i].w + if ms[i].brk { space } else { 0.0 };
        }
    }
    let height = rows.len() as f32 * row_h;
    let boxes = ms
        .into_iter()
        .zip(placed)
        .map(|(m, p)| {
            let (x, y) = p.unwrap_or((0.0, 0.0));
            WordBox {
                layout: m.layout,
                start: m.start,
                end: m.end,
                x,
                y,
                w: m.w,
            }
        })
        .collect();
    (boxes, height, row_h - glyph_h)
}

fn build_line(
    widget: &gtk::Widget,
    line: &Line,
    text_w: f32,
    base: f32,
    translation: bool,
    romanization: bool,
    now: f64,
) -> LineView {
    let end_aligned = line.alignment == Alignment::End;
    let dots = line.is_instrumental();
    let mut lv = LineView {
        line: line.clone(),
        main: Flow::None,
        bg: Flow::None,
        bg_y: 0.0,
        extras: Vec::new(),
        h: DOTS_H,
        trail: 0.0,
        end_aligned,
        dots,
        y: Tween::at(0.0),
        scale: Tween::at(1.0),
        alpha: Tween::at(1.0),
        blur: Tween::at(0.0),
        focus: Tween::at(0.0),
        hm: Tween::at(1.0),
        hover: 0.0,
        rect: std::cell::Cell::new((-1e5, -1e5)),
    };
    let _ = now;
    if dots {
        return lv;
    }
    let weight = pango::Weight::Ultrabold;
    let mut cursor;
    if line.words.is_empty() {
        let layout = make_layout(widget, &line.text, base, weight);
        layout.set_width((text_w * SCALE) as i32);
        layout.set_wrap(pango::WrapMode::WordChar);
        layout.set_alignment(if end_aligned {
            pango::Alignment::Right
        } else {
            pango::Alignment::Left
        });
        cursor = text_size(&layout).1;
        lv.main = Flow::Text(layout);
    } else {
        let (boxes, h, trail) = flow_words(widget, &line.words, base, weight, text_w, end_aligned);
        cursor = h;
        lv.trail = trail;
        lv.main = Flow::Words(boxes);
    }
    if !line.background.is_empty() {
        let (boxes, h, trail) = flow_words(
            widget,
            &line.background,
            base * 0.6,
            pango::Weight::Bold,
            text_w,
            end_aligned,
        );
        if h > 0.0 {
            cursor += 4.0;
            lv.bg_y = cursor;
            cursor += h;
            lv.trail = trail;
            lv.bg = Flow::Words(boxes);
        }
    }
    let extra = |text: &str, cursor: &mut f32| {
        let layout = make_layout(widget, text, base * 0.52, pango::Weight::Semibold);
        layout.set_width((text_w * SCALE) as i32);
        layout.set_wrap(pango::WrapMode::WordChar);
        layout.set_alignment(if end_aligned {
            pango::Alignment::Right
        } else {
            pango::Alignment::Left
        });
        *cursor += 6.0;
        let y = *cursor;
        *cursor += text_size(&layout).1;
        (layout, y)
    };
    if romanization && let Some(r) = &line.romanization {
        let e = extra(r, &mut cursor);
        lv.extras.push(e);
    }
    if translation && let Some(t) = &line.translation {
        let e = extra(t, &mut cursor);
        lv.extras.push(e);
    }
    if !lv.extras.is_empty() {
        lv.trail = 0.0;
    }
    lv.h = cursor;
    lv
}

// --- the widget -----------------------------------------------------------

glib::wrapper! {
    pub struct LyricsCanvas(ObjectSubclass<imp::Canvas>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl LyricsCanvas {
    fn new() -> Self {
        let w: Self = glib::Object::new();
        w.set_hexpand(true);
        w.set_vexpand(true);
        w.set_overflow(gtk::Overflow::Hidden);
        w.set_focusable(false);
        w.setup_input();
        w
    }

    fn now(&self) -> f64 {
        self.frame_clock().map_or_else(glib::monotonic_time, |c| c.frame_time()) as f64 / 1e6
    }

    fn setup_input(&self) {
        let motion = gtk::EventControllerMotion::new();
        let w = self.downgrade();
        motion.connect_motion(move |_, _, y| {
            if let Some(c) = w.upgrade() {
                c.hover_at(Some(y as f32));
            }
        });
        let w = self.downgrade();
        motion.connect_leave(move |_| {
            if let Some(c) = w.upgrade() {
                c.hover_at(None);
            }
        });
        self.add_controller(motion);

        let click = gtk::GestureClick::new();
        let w = self.downgrade();
        click.connect_released(move |g, n, _, y| {
            let Some(c) = w.upgrade() else { return };
            if n != 1 {
                return;
            }
            let (target, cb) = {
                let st = c.imp().st.borrow();
                (if st.synced { st.hit(y as f32) } else { None }, st.on_seek.clone())
            };
            if let (Some(start), Some(cb)) = (target, cb) {
                g.set_state(gtk::EventSequenceState::Claimed);
                c.imp().st.borrow_mut().hold_until = 0.0;
                cb(start);
            }
        });
        self.add_controller(click);

        let scroll = gtk::EventControllerScroll::new(
            gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::KINETIC,
        );
        let w = self.downgrade();
        scroll.connect_scroll(move |_, _, dy| {
            let Some(c) = w.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let now = c.now();
            {
                let mut st = c.imp().st.borrow_mut();
                let (lo, hi) = if st.synced {
                    (-st.content_h, st.content_h)
                } else {
                    (-(st.content_h - st.h * 0.5).max(0.0), 0.0)
                };
                st.user_off = (st.user_off - dy as f32 * 38.0).clamp(lo, hi);
                st.hold_until = now + HOLD_SECS;
                st.dirty = true;
            }
            c.queue_draw();
            glib::Propagation::Stop
        });
        self.add_controller(scroll);
    }

    fn hover_at(&self, y: Option<f32>) {
        let (changed, pointer) = {
            let mut st = self.imp().st.borrow_mut();
            let hit = y.and_then(|y| st.hit_index(y));
            let hit = if st.synced { hit } else { None };
            let changed = hit != st.hovered;
            st.hovered = hit;
            (changed, hit.is_some())
        };
        if changed {
            self.set_cursor_from_name(if pointer { Some("pointer") } else { None });
            self.imp().st.borrow_mut().dirty = true;
            self.queue_draw();
        }
    }

    pub fn set_lyrics(&self, lyrics: Option<Lyrics>) {
        {
            let mut st = self.imp().st.borrow_mut();
            st.synced = lyrics.as_ref().is_some_and(|l| l.synced);
            st.lyrics = lyrics;
            st.lines.clear();
            st.active.clear();
            st.anchor = None;
            st.user_off = 0.0;
            st.hold_until = 0.0;
            st.hovered = None;
            st.force_snap = true;
            st.positioned = false;
            st.needs_layout = true;
        }
        self.relayout();
        self.queue_draw();
    }

    pub fn set_options(&self, translation: bool, romanization: bool) {
        {
            let mut st = self.imp().st.borrow_mut();
            if st.opts == (translation, romanization) {
                return;
            }
            st.opts = (translation, romanization);
            st.needs_layout = true;
            st.force_snap = true;
        }
        self.relayout();
        self.queue_draw();
    }

    pub fn set_position(&self, pos_ms: u64) {
        let mut st = self.imp().st.borrow_mut();
        // No redraw is requested here: the next frame compares the new
        // position with the last one and redraws only if it changes the picture.
        st.pos = pos_ms as f64;
        st.pos_us = glib::monotonic_time();
    }

    pub fn set_playing(&self, playing: bool) {
        let mut st = self.imp().st.borrow_mut();
        if st.playing != playing {
            st.playing = playing;
            // Freeze at the last reported position when pausing.
            st.dirty = true;
        }
    }

    pub fn connect_seek(&self, f: impl Fn(u64) + 'static) {
        self.imp().st.borrow_mut().on_seek = Some(Rc::new(f));
    }

    /// (Re)build all line layouts for the current size, options and lyrics.
    fn relayout(&self) {
        let (w, h) = (self.width() as f32, self.height() as f32);
        let widget: gtk::Widget = self.clone().upcast();
        let now = self.now();
        let mut st = self.imp().st.borrow_mut();
        if w < 40.0 || h < 40.0 || st.lyrics.is_none() {
            return;
        }
        let (text_w, base) = metrics(w, h);
        // Only the height changed (for example while the search bar slides
        // away when switching to this page, which resizes the view on every
        // frame): the wrapped text is the same, so keep the layouts and only
        // re-centre the lines. Rebuilding every Pango layout per frame made
        // the page switch stutter.
        if st.positioned && !st.needs_layout && !st.lines.is_empty() && same_text_layout(st.w, st.base, w, base) {
            st.h = h;
            let est = if st.playing { st.est.max(st.pos) } else { st.pos };
            st.est = est;
            st.sync_active(now, est, true);
            st.force_snap = false;
            st.dirty = true;
            return;
        }
        st.needs_layout = false;
        st.w = w;
        st.h = h;
        st.base = base;
        // Center the text column in the available width, biased left a bit
        // so the right margin stays generous.
        st.text_w = text_w;
        st.x0 = SIDE_PAD + ((w - SIDE_PAD - RIGHT_PAD - text_w) / 2.0).max(0.0);
        let (tr, ro) = st.opts;
        let lines: Vec<LineView> = st
            .lyrics
            .as_ref()
            .map(|l| {
                l.lines
                    .iter()
                    .map(|line| build_line(&widget, line, text_w, base, tr, ro, now))
                    .collect()
            })
            .unwrap_or_default();
        st.lines = lines;
        st.active.clear();
        st.anchor = None;
        st.dirty = true;
        // Give every line its position right away (no animation).
        let est = if st.playing { st.est.max(st.pos) } else { st.pos };
        st.est = est;
        st.sync_active(now, est, true);
        st.force_snap = false;
        st.positioned = true;
    }

    /// Advance animations one frame. `frame_us` is the frame clock time.
    fn step(&self, frame_us: i64) -> bool {
        let now = frame_us as f64 / 1e6;
        let mut guard = self.imp().st.borrow_mut();
        let st = &mut *guard;
        if st.lines.is_empty() {
            return false;
        }
        let dt = (now - st.last_t).clamp(0.0, 0.1);
        st.last_t = now;
        let est = if st.playing {
            st.pos + ((frame_us - st.pos_us) as f64 / 1000.0).clamp(0.0, MAX_EXTRAPOLATE_MS)
        } else {
            st.pos
        };
        let jumped = (est - st.est).abs() > 1200.0 || st.force_snap;
        let moved = (est - st.est).abs() > 0.01;
        st.est = est;
        let mut busy = st.dirty;
        st.dirty = false;

        if st.sync_active(now, est, jumped) {
            st.force_snap = false;
            busy = true;
        }
        // The position only changes what is drawn for word-timed lines and
        // the break dots. Plain line-synced lyrics stay still between line
        // changes, so they are not redrawn every frame.
        let clock_matters = st.clock_matters();
        busy |= moved && clock_matters;

        let hovered = st.hovered;
        for (i, lv) in st.lines.iter_mut().enumerate() {
            let target = if hovered == Some(i) { 1.0 } else { 0.0 };
            let before = lv.hover;
            lv.hover += (target - lv.hover) * (dt as f32 * 14.0).min(1.0);
            if (lv.hover - target).abs() < 0.01 {
                lv.hover = target;
            }
            busy |= lv.hover != before || lv.hover != target;
            busy |= lv.y.moving(now)
                || lv.scale.moving(now)
                || lv.alpha.moving(now)
                || lv.blur.moving(now)
                || lv.focus.moving(now)
                || lv.hm.moving(now);
        }
        // Hand-scrolled offset eases back once the hold time passes.
        if st.synced && st.user_off != 0.0 && now > st.hold_until {
            st.user_off *= (-dt as f32 * 5.0).exp();
            if st.user_off.abs() < 0.5 {
                st.user_off = 0.0;
            }
            busy = true;
        }
        if st.playing {
            st.pulse += dt;
            // The pulse is only visible on the break dots.
            busy |= st.dots_active();
        }
        busy
    }
}

// --- state ------------------------------------------------------------------

#[derive(Default)]
pub(crate) struct State {
    lyrics: Option<Lyrics>,
    lines: Vec<LineView>,
    synced: bool,
    opts: (bool, bool),
    w: f32,
    h: f32,
    text_w: f32,
    /// Font size the current layouts were built with.
    base: f32,
    x0: f32,
    content_h: f32,
    needs_layout: bool,
    pos: f64,
    pos_us: i64,
    est: f64,
    playing: bool,
    last_t: f64,
    active: Vec<usize>,
    anchor: Option<usize>,
    force_snap: bool,
    /// False until the lines have their first positions (nothing is drawn
    /// before that, so the lines never flash on top of each other).
    positioned: bool,
    dirty: bool,
    user_off: f32,
    hold_until: f64,
    hovered: Option<usize>,
    on_seek: Option<Rc<dyn Fn(u64)>>,
    pulse: f64,
}

impl State {
    /// Work out which lines are being sung at `est` and, when that changed
    /// (or `snap`), move every line to its new target. Returns true if it
    /// retargeted.
    fn sync_active(&mut self, now: f64, est: f64, snap: bool) -> bool {
        if !self.synced {
            if snap {
                self.retarget(now, true);
            }
            return snap;
        }
        let (active, anchor) = {
            let Some(l) = self.lyrics.as_ref() else { return false };
            let pos = (est + if self.playing { LEAD_MS } else { 0.0 }) as u64;
            let active = l.active_lines(pos);
            let anchor = active.first().copied().or_else(|| l.active_line(pos)).or(Some(0));
            (active, anchor)
        };
        if active == self.active && anchor == self.anchor && !snap {
            return false;
        }
        self.active = active;
        self.anchor = anchor;
        self.retarget(now, snap);
        true
    }

    /// Set every line's animated target values from the current position.
    fn retarget(&mut self, now: f64, snap: bool) {
        let n = self.lines.len();
        if n == 0 {
            return;
        }
        let dist = distances(n, &self.active, self.anchor);
        let styles: Vec<Style> = (0..n)
            .map(|i| line_style(self.active.contains(&i), dist[i], self.lines[i].dots, self.synced))
            .collect();
        let mut tops = vec![0f32; n];
        let mut cursor = 0f32;
        for i in 0..n {
            let s = styles[i];
            tops[i] = cursor;
            cursor += ((self.lines[i].h + 2.0 * PAD_V) + GAP) * s.scale * s.hm;
        }
        self.content_h = cursor;
        let scroll = match (self.synced, self.anchor) {
            // The middle of the current line goes to the middle of the view.
            (true, Some(a)) => {
                let lv = &self.lines[a];
                let visible_h = (lv.h - lv.trail + 2.0 * PAD_V) * styles[a].scale * styles[a].hm;
                tops[a] + visible_h / 2.0 - self.h / 2.0
            }
            _ => -TOP_PAD,
        };
        let a = self.anchor.unwrap_or(0);
        for i in 0..n {
            let (delay, dur) = if snap {
                (0.0, 0.0)
            } else {
                ((STAGGER_SECS * i.abs_diff(a) as f64).min(STAGGER_MAX_SECS), MOVE_SECS)
            };
            let s = styles[i];
            let lv = &mut self.lines[i];
            lv.y.go(tops[i] - scroll, now, delay, dur);
            lv.scale.go(s.scale, now, delay, dur);
            lv.alpha.go(s.alpha, now, delay, dur);
            lv.blur.go(s.blur, now, delay, dur);
            lv.focus.go(s.focus, now, delay, dur);
            lv.hm.go(s.hm, now, delay, dur);
        }
    }

    fn hit_index(&self, y: f32) -> Option<usize> {
        self.lines.iter().position(|lv| {
            let (t, b) = lv.rect.get();
            y >= t && y <= b && lv.alpha.to > 0.0
        })
    }

    /// Is an instrumental-break line (three pulsing dots) being sung?
    fn dots_active(&self) -> bool {
        self.active.iter().any(|&i| self.lines.get(i).is_some_and(|lv| lv.dots))
    }

    /// Does the playback position change what is drawn right now? Only word
    /// timing (the fill, the lift) and the break dots depend on it; a line
    /// that is no longer sung is static, and plain lines never depend on it.
    /// Fades and moves after a line changes are covered by their animations.
    fn clock_matters(&self) -> bool {
        self.active.iter().any(|&i| {
            self.lines
                .get(i)
                .is_some_and(|lv| lv.dots || matches!(lv.main, Flow::Words(_)) || matches!(lv.bg, Flow::Words(_)))
        })
    }

    /// Start time of the line under `y`.
    fn hit(&self, y: f32) -> Option<u64> {
        self.hit_index(y).map(|i| self.lines[i].line.start)
    }
}

mod imp {
    use std::cell::RefCell;

    use super::*;

    #[derive(Default)]
    pub struct Canvas {
        pub(crate) st: RefCell<State>,
        pub tick: RefCell<Option<gtk::TickCallbackId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Canvas {
        const NAME: &'static str = "ResonanceLyricsCanvas";
        type Type = super::LyricsCanvas;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Canvas {}

    impl WidgetImpl for Canvas {
        fn measure(&self, orientation: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            let min = if orientation == gtk::Orientation::Horizontal {
                160
            } else {
                120
            };
            (min, min, -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.parent_size_allocate(width, height, baseline);
            let changed = {
                let st = self.st.borrow();
                (st.w - width as f32).abs() > 0.5 || (st.h - height as f32).abs() > 0.5 || st.needs_layout
            };
            if changed {
                self.obj().relayout();
            }
        }

        fn map(&self) {
            self.parent_map();
            let weak = self.obj().downgrade();
            let id = self.obj().add_tick_callback(move |_, clock| {
                let Some(c) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                if c.step(clock.frame_time()) {
                    c.queue_draw();
                }
                glib::ControlFlow::Continue
            });
            *self.tick.borrow_mut() = Some(id);
            self.st.borrow_mut().last_t = 0.0;
            self.st.borrow_mut().dirty = true;
        }

        fn unmap(&self) {
            if let Some(id) = self.tick.borrow_mut().take() {
                id.remove();
            }
            self.parent_unmap();
        }

        fn snapshot(&self, snap: &gtk::Snapshot) {
            let now = self.obj().now();
            let st = self.st.borrow();
            if !st.positioned {
                return;
            }
            let h = self.obj().height() as f32;
            for (i, lv) in st.lines.iter().enumerate() {
                draw_line(snap, &st, lv, i, now, h);
            }
        }
    }
}

// --- drawing ----------------------------------------------------------------

/// Debug switch: true when the environment variable `name` is set.
///
/// Called for every line (and word) of every frame, so the two switches used
/// while drawing are looked up once instead of scanning the environment each time.
fn flag(name: &str) -> bool {
    use std::sync::OnceLock;
    static NO_BLUR: OnceLock<bool> = OnceLock::new();
    static NO_MASK: OnceLock<bool> = OnceLock::new();
    static SNAP_ANIM: OnceLock<bool> = OnceLock::new();
    let cell = match name {
        "RES_NO_BLUR" => &NO_BLUR,
        "RES_NO_MASK" => &NO_MASK,
        "RES_SNAP_ANIM" => &SNAP_ANIM,
        _ => return std::env::var_os(name).is_some(),
    };
    *cell.get_or_init(|| std::env::var_os(name).is_some())
}

/// Round `v` to a multiple of `1/steps`.
fn snap_to(v: f32, steps: f32) -> f32 {
    (v * steps).round() / steps
}

/// Experiment, off by default. GTK's renderer caches glyphs and off-screen
/// copies under the exact scale and blur radius of a node, so animating them
/// hands it a new key on every frame. `RES_SNAP_ANIM=1` snaps the line scale
/// to 1/64 and the blur to 1/4 px to test whether that growth stops. It is
/// visibly steppy on wide lines (1/64 of a 600 px line is about 9 px), so it
/// must stay opt-in; normally the exact animated value is drawn.
fn snap_anim(v: f32, steps: f32) -> f32 {
    if flag("RES_SNAP_ANIM") {
        snap_to(v, steps)
    } else {
        v
    }
}

fn white(a: f32) -> gdk::RGBA {
    gdk::RGBA::new(1.0, 1.0, 1.0, a.clamp(0.0, 1.0))
}

fn draw_line(snap: &gtk::Snapshot, st: &State, lv: &LineView, _i: usize, now: f64, view_h: f32) {
    let hm = lv.hm.get(now);
    let sc = snap_anim(lv.scale.get(now), 64.0);
    let y = lv.y.get(now) + st.user_off;
    let block_h = (lv.h + 2.0 * PAD_V) * sc * hm;
    let focus = lv.focus.get(now);
    // The centred, sung line never fades, even if the view is tiny.
    let keep = if st.user_off == 0.0 { focus } else { 0.0 };
    let fade = edge_fade(y, y + block_h, view_h).max(keep);
    // Hovering brightens and sharpens the line; only sung lines get a box.
    let rest = lv.alpha.get(now);
    let alpha = (rest + (HOVER_ALPHA - rest).max(0.0) * lv.hover) * fade;
    if hm < 0.02 || alpha < 0.01 {
        lv.rect.set((-1e5, -1e5));
        return;
    }
    lv.rect.set((y, y + block_h));

    // Soft rounded box under the line(s) being sung, always the column's width.
    let box_a = 0.11 * focus * fade;
    if box_a > 0.005 && !lv.dots {
        let r = graphene::Rect::new(st.x0 - 20.0, y, st.text_w + 40.0, block_h);
        snap.push_rounded_clip(&gsk::RoundedRect::from_rect(r, 18.0));
        snap.append_color(&white(box_a), &r);
        snap.pop();
    }

    let blur = if flag("RES_NO_BLUR") {
        0.0
    } else {
        snap_anim(lv.blur.get(now) * (1.0 - lv.hover), 4.0)
    };
    snap.save();
    let ox = if lv.end_aligned { st.x0 + st.text_w } else { st.x0 };
    snap.translate(&graphene::Point::new(ox, y + PAD_V * sc));
    snap.scale(sc, sc);
    if lv.end_aligned {
        snap.translate(&graphene::Point::new(-st.text_w, 0.0));
    }
    snap.push_opacity(alpha as f64);
    if blur > 0.3 {
        snap.push_blur(blur as f64);
    }
    if lv.dots {
        draw_dots(snap, st, lv);
    } else {
        draw_flow(snap, &lv.main, 0.0, st.est, focus, 1.0);
        draw_flow(snap, &lv.bg, lv.bg_y, st.est, focus, 0.85);
        for (layout, ey) in &lv.extras {
            snap.save();
            snap.translate(&graphene::Point::new(0.0, *ey));
            snap.append_layout(layout, &white(0.72));
            snap.restore();
        }
    }
    if blur > 0.3 {
        snap.pop();
    }
    snap.pop();
    snap.restore();
}

fn draw_flow(snap: &gtk::Snapshot, flow: &Flow, y0: f32, pos: f64, focus: f32, mult: f32) {
    match flow {
        Flow::None => {}
        Flow::Text(layout) => {
            snap.save();
            snap.translate(&graphene::Point::new(0.0, y0));
            snap.append_layout(layout, &white(mult));
            snap.restore();
        }
        Flow::Words(boxes) => {
            let unsung = 1.0 - focus * (1.0 - UNSUNG);
            for b in boxes {
                let p = word_progress(b.start, b.end, pos);
                // Only the line being sung lifts and glows.
                let lift_k = if focus > 0.05 {
                    lift_curve(p, pos - b.end as f64) * focus
                } else {
                    0.0
                };
                snap.save();
                snap.translate(&graphene::Point::new(b.x, y0 + b.y - LIFT_PX * lift_k));
                if lift_k > 0.05 {
                    snap.push_blur(GLOW_BLUR);
                    snap.append_layout(&b.layout, &white(0.55 * lift_k * mult));
                    snap.pop();
                }
                if p <= 0.0 {
                    snap.append_layout(&b.layout, &white(unsung * mult));
                } else if p >= 1.0 || flag("RES_NO_MASK") {
                    snap.append_layout(&b.layout, &white(mult));
                } else {
                    snap.append_layout(&b.layout, &white(unsung * mult));
                    // Bright copy revealed through a soft-edged mask: letters
                    // fade up as the edge reaches them.
                    let feather = (b.w * 0.5).clamp(10.0, 26.0);
                    let edge = p * (b.w + feather);
                    let (_, bh) = text_size(&b.layout);
                    let rect = graphene::Rect::new(-4.0, -4.0, b.w + 8.0, bh + 8.0);
                    snap.push_mask(gsk::MaskMode::Alpha);
                    snap.append_linear_gradient(
                        &rect,
                        &graphene::Point::new(edge - feather, 0.0),
                        &graphene::Point::new(edge, 0.0),
                        &[
                            gsk::ColorStop::new(0.0, white(1.0)),
                            gsk::ColorStop::new(1.0, white(0.0)),
                        ],
                    );
                    snap.pop();
                    snap.append_layout(&b.layout, &white(mult));
                    snap.pop();
                }
                snap.restore();
            }
        }
    }
}

/// Three soft dots that pulse in turn and light up as the break progresses.
fn draw_dots(snap: &gtk::Snapshot, st: &State, lv: &LineView) {
    let span = lv.line.end.saturating_sub(lv.line.start).max(1) as f64;
    let progress = ((st.est - lv.line.start as f64) / span).clamp(0.0, 1.0) as f32;
    let t = st.pulse as f32;
    for k in 0..3 {
        let kf = k as f32;
        let lit = (progress * 3.0 - kf).clamp(0.0, 1.0);
        let pulse = 1.0 + 0.18 * ((t * std::f32::consts::TAU * 0.8) - kf * 0.9).sin();
        let r = 6.0 * pulse;
        let (cx, cy) = (14.0 + kf * 26.0, lv.h / 2.0);
        let rect = graphene::Rect::new(cx - r, cy - r, r * 2.0, r * 2.0);
        snap.push_rounded_clip(&gsk::RoundedRect::from_rect(rect, r));
        snap.append_color(&white(0.34 + 0.66 * lit), &rect);
        snap.pop();
    }
}

// --- public wrapper ----------------------------------------------------------

/// The lyrics page content: the canvas, or a status message when there are
/// no lyrics.
pub struct LyricsView {
    pub root: gtk::Stack,
    canvas: LyricsCanvas,
    status: adw::StatusPage,
    has: std::cell::Cell<bool>,
    /// Bumped on every content change, to cancel a pending loading message.
    generation: std::cell::Cell<u64>,
}

impl LyricsView {
    pub fn new() -> Rc<Self> {
        let canvas = LyricsCanvas::new();
        let status = adw::StatusPage::builder()
            .icon_name("media-view-subtitles-symbolic")
            .title("No Lyrics")
            .build();
        status.add_css_class("compact");
        status.add_css_class("lyrics-status");
        // No transition: a status message must never show over lyrics.
        let root = gtk::Stack::builder().hexpand(true).vexpand(true).build();
        root.add_named(&canvas, Some("lyrics"));
        root.add_named(&status, Some("status"));
        root.set_visible_child_name("status");
        Rc::new(Self {
            root,
            canvas,
            status,
            has: std::cell::Cell::new(false),
            generation: std::cell::Cell::new(0),
        })
    }

    pub fn connect_seek(&self, f: impl Fn(u64) + 'static) {
        self.canvas.connect_seek(f);
    }

    pub fn set_display_options(self: &Rc<Self>, translation: bool, romanization: bool) {
        self.canvas.set_options(translation, romanization);
    }

    /// Blank the page while lyrics load, and only say so if it takes a while.
    pub fn show_loading(self: &Rc<Self>) {
        self.has.set(false);
        self.canvas.set_lyrics(None);
        self.root.set_visible_child_name("lyrics");
        let generation = self.next_generation();
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(LOADING_DELAY, move || {
            if let Some(view) = weak.upgrade()
                && view.generation.get() == generation
            {
                view.status.set_title("Looking for Lyrics…");
                view.status.set_description(None);
                view.root.set_visible_child_name("status");
            }
        });
    }

    fn next_generation(&self) -> u64 {
        let next = self.generation.get() + 1;
        self.generation.set(next);
        next
    }

    pub fn show_status(&self, title: &str, description: &str) {
        self.next_generation();
        self.has.set(false);
        self.canvas.set_lyrics(None);
        self.status.set_title(title);
        self.status.set_description(Some(description));
        self.root.set_visible_child_name("status");
    }

    pub fn set_lyrics(self: &Rc<Self>, lyrics: Lyrics) {
        self.next_generation();
        self.has.set(true);
        self.canvas.set_lyrics(Some(lyrics));
        self.root.set_visible_child_name("lyrics");
    }

    pub fn has_lyrics(&self) -> bool {
        self.has.get()
    }

    /// Report the playback position (ms). Call often; the canvas smooths it.
    pub fn update(&self, pos: u64) {
        self.canvas.set_position(pos);
    }

    pub fn set_playing(&self, playing: bool) {
        self.canvas.set_playing(playing);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapping_bounds_the_number_of_distinct_draw_values() {
        let mut scales = std::collections::BTreeSet::new();
        let mut blurs = std::collections::BTreeSet::new();
        for i in 0..=10_000 {
            let f = i as f32 / 10_000.0;
            scales.insert((snap_to(0.8 + 0.2 * f, 64.0) * 64.0).round() as i32);
            blurs.insert((snap_to(4.0 * f, 4.0) * 4.0).round() as i32);
        }
        assert!(scales.len() <= 14, "scale levels: {}", scales.len());
        assert!(blurs.len() <= 17, "blur levels: {}", blurs.len());
        // Resting values are exact, so settled lines are drawn as before.
        assert_eq!(snap_to(1.0, 64.0), 1.0);
        assert_eq!(snap_to(0.0, 4.0), 0.0);
        // Never more than half a step away from the animated value.
        assert!((snap_to(0.9137, 64.0) - 0.9137).abs() <= 0.5 / 64.0 + 1e-6);
    }

    #[test]
    fn lines_are_drawn_with_exact_animated_values_by_default() {
        // Snapping made wide lines visibly step; it must stay opt-in.
        if std::env::var_os("RES_SNAP_ANIM").is_none() {
            assert_eq!(snap_anim(0.9137, 64.0), 0.9137);
            assert_eq!(snap_anim(2.3719, 4.0), 2.3719);
        }
    }

    #[test]
    fn tween_eases_and_respects_delay() {
        let mut t = Tween::at(0.0);
        t.go(10.0, 100.0, 0.5, 1.0);
        assert_eq!(t.get(100.0), 0.0, "before the delay nothing moves");
        assert_eq!(t.get(100.5), 0.0);
        let mid = t.get(101.0);
        assert!(
            mid > 5.0 && mid < 10.0,
            "leaves quickly: past halfway at the midpoint: {mid}"
        );
        assert_eq!(t.get(101.5), 10.0);
        assert!(t.moving(101.0) && !t.moving(101.6));
        // Re-targeting mid-flight starts from the current value, no jump.
        let cur = t.get(101.0);
        t.go(0.0, 101.0, 0.0, 1.0);
        assert!((t.get(101.0) - cur).abs() < 1e-4);
        // ...and keeps moving at the speed it had (no stop-start).
        let (a, b) = (t.get(101.0), t.get(101.02));
        assert!(b > a, "keeps going up before turning around");
        // Zero duration is an instant snap.
        t.go(5.0, 200.0, 0.0, 0.0);
        assert_eq!(t.get(200.0), 5.0);
    }

    #[test]
    fn line_styles_follow_distance() {
        let cur = line_style(true, 0, false, true);
        assert_eq!((cur.scale, cur.alpha, cur.blur, cur.focus), (1.0, 1.0, 0.0, 1.0));
        let (a, b, c) = (
            line_style(false, 1, false, true),
            line_style(false, 3, false, true),
            line_style(false, 9, false, true),
        );
        assert!(a.alpha > b.alpha && b.alpha > c.alpha, "further lines are dimmer");
        assert!(a.blur < b.blur && b.blur < c.blur, "and more blurred");
        assert!(c.alpha >= 0.2 && c.blur <= 4.0, "but stay readable");
        assert!(a.scale < 1.0);
        let dots = line_style(false, 1, true, true);
        assert_eq!((dots.alpha, dots.hm), (0.0, 0.0));
        assert_eq!(line_style(true, 0, true, true).hm, 1.0, "dots show during the break");
        let plain = line_style(false, 5, false, false);
        assert_eq!((plain.alpha, plain.focus), (0.92, 0.0));
    }

    #[test]
    fn distances_handle_overlap_and_gaps() {
        assert_eq!(distances(5, &[2], Some(2)), vec![2, 1, 0, 1, 2]);
        assert_eq!(
            distances(5, &[1, 2], Some(1)),
            vec![1, 0, 0, 1, 2],
            "overlapping lines share the top spot"
        );
        // Between lines: the one just sung and the next are equally near.
        assert_eq!(distances(4, &[], Some(1)), vec![2, 1, 1, 2]);
        assert_eq!(distances(3, &[], None), vec![1, 2, 3]);
    }

    #[test]
    fn wrap_breaks_at_spaces_and_falls_back() {
        // Four words of width 40 with spaces (10) in a 100-wide column.
        let items = [(40.0, true), (40.0, true), (40.0, true), (40.0, false)];
        assert_eq!(wrap(&items, 10.0, 100.0), vec![vec![0, 1], vec![2, 3]]);
        // Syllables of one word stay together: "Hel" "lo " "there".
        let items = [(40.0, false), (30.0, true), (60.0, false)];
        assert_eq!(wrap(&items, 10.0, 100.0), vec![vec![0, 1], vec![2]]);
        let items = [(60.0, false), (30.0, true), (50.0, false)];
        // Overflow at the third word: break after the word that ended in a space.
        assert_eq!(wrap(&items, 10.0, 100.0), vec![vec![0, 1], vec![2]]);
        // No spaces anywhere (CJK): break right before the overflowing word.
        let cjk = [(40.0, false), (40.0, false), (40.0, false)];
        assert_eq!(wrap(&cjk, 0.0, 100.0), vec![vec![0, 1], vec![2]]);
        // A single word wider than the column still gets its own row.
        assert_eq!(wrap(&[(300.0, false)], 10.0, 100.0), vec![vec![0]]);
        assert!(wrap(&[], 10.0, 100.0).is_empty());
    }

    fn bare_line(main: Flow, dots: bool) -> LineView {
        LineView {
            line: Line::default(),
            main,
            bg: Flow::None,
            bg_y: 0.0,
            extras: Vec::new(),
            h: 10.0,
            trail: 0.0,
            end_aligned: false,
            dots,
            y: Tween::at(0.0),
            scale: Tween::at(1.0),
            alpha: Tween::at(1.0),
            blur: Tween::at(0.0),
            focus: Tween::at(0.0),
            hm: Tween::at(1.0),
            hover: 0.0,
            rect: std::cell::Cell::new((-1e5, -1e5)),
        }
    }

    #[test]
    fn position_only_matters_for_words_and_break_dots() {
        let mut st = State {
            // Plain line (no layout needed here), a word-timed line, a break.
            lines: vec![
                bare_line(Flow::None, false),
                bare_line(Flow::Words(Vec::new()), false),
                bare_line(Flow::None, true),
            ],
            ..State::default()
        };
        st.active = vec![0];
        assert!(!st.clock_matters(), "a plain line is static between changes");
        assert!(!st.dots_active());
        st.active = vec![0, 1];
        assert!(st.clock_matters(), "word fill follows the position");
        st.active = vec![2];
        assert!(st.clock_matters() && st.dots_active(), "dots follow the position");
        st.active = Vec::new();
        assert!(
            !st.clock_matters() && !st.dots_active(),
            "nothing sung, nothing to redraw"
        );
    }

    #[test]
    fn height_only_changes_keep_the_layouts() {
        let (w, base) = (900.0, metrics(900.0, 600.0).1);
        // A window of this width gets the same type at any height up to 720.
        assert!(same_text_layout(w, base, w, metrics(w, 560.0).1));
        assert!(!same_text_layout(w, base, 700.0, metrics(700.0, 600.0).1));
    }
    #[test]
    fn type_grows_only_on_big_views() {
        assert_eq!(metrics(700.0, 900.0), (600.0, 40.0));
        assert_eq!(
            metrics(1600.0, 600.0),
            (1080.0, 40.0),
            "short views keep the normal size"
        );
        assert_eq!(metrics(1600.0, 900.0), (1080.0, 50.0));
    }

    #[test]
    fn lines_are_invisible_before_an_edge_cuts_them() {
        assert_eq!(edge_fade(300.0, 360.0, 800.0), 1.0);
        assert_eq!(edge_fade(760.0, 800.0, 800.0), 0.0);
        assert_eq!(edge_fade(-10.0, 50.0, 800.0), 0.0);
        let near = edge_fade(700.0, 750.0, 800.0);
        assert!(near > 0.0 && near < 1.0);
    }

    #[test]
    fn word_progress_and_lift() {
        assert_eq!(word_progress(1000, 2000, 500.0), 0.0);
        assert_eq!(word_progress(1000, 2000, 1500.0), 0.5);
        assert_eq!(word_progress(1000, 2000, 2500.0), 1.0);
        assert_eq!(word_progress(1000, 1000, 1000.0), 0.0);
        assert_eq!(word_progress(1000, 1000, 1001.0), 1.0);
        assert_eq!(lift_curve(0.0, 0.0), 0.0);
        assert!(lift_curve(0.5, 0.0) > 0.99, "fully lifted while the word is sung");
        assert!(lift_curve(1.0, 0.0) > 0.99);
        let settling = lift_curve(1.0, 200.0);
        assert!(settling > 0.0 && settling < 1.0, "settles back after the word ends");
        assert_eq!(lift_curve(1.0, 600.0), 0.0);
    }
}
