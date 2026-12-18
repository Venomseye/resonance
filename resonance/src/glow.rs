//! Animated "album glow" background for the lyrics page: a soft, vivid wash
//! of the cover's colors that drifts slowly. Cross-fades when the song
//! changes and only animates while visible.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, graphene, gsk};
use resonance_core::palette::{self, Rgb};

/// Seconds for the cross-fade between two covers.
const FADE_SECS: f64 = 1.0;
/// Minimum time between redraws (µs): about 30 frames a second at most.
const DRAW_EVERY_US: i64 = 28_000;

#[derive(Clone, Default)]
pub(crate) struct Layer {
    texture: Option<gdk::Texture>,
    colors: Vec<Rgb>,
}

glib::wrapper! {
    pub struct GlowBackground(ObjectSubclass<imp::Glow>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for GlowBackground {
    fn default() -> Self {
        Self::new()
    }
}

impl GlowBackground {
    pub fn new() -> Self {
        let w: Self = glib::Object::new();
        w.set_can_target(false);
        w.set_hexpand(true);
        w.set_vexpand(true);
        w.set_overflow(gtk::Overflow::Hidden);
        w
    }

    /// `texture`: the small smooth cover from `Covers`; `colors`: its palette.
    pub fn set_cover(&self, texture: Option<gdk::Texture>, colors: &[Rgb]) {
        let imp = self.imp();
        let mut st = imp.state.borrow_mut();
        let colors: Vec<Rgb> = if colors.is_empty() {
            vec![palette::DEFAULT_ACCENT]
        } else {
            colors.iter().copied().map(palette::glow_color).collect()
        };
        let old = std::mem::replace(&mut st.cur, Layer { texture, colors });
        st.prev = Some(old);
        st.fade = 0.0;
        drop(st);
        self.queue_draw();
    }
}

mod imp {
    use std::cell::{Cell, RefCell};

    use super::*;

    pub(crate) struct State {
        pub cur: Layer,
        pub prev: Option<Layer>,
        pub fade: f64,
        pub t: f64,
        pub last_us: i64,
        /// Frame time of the last redraw (see `DRAW_EVERY_US`).
        pub last_draw_us: i64,
    }

    impl Default for State {
        fn default() -> Self {
            Self {
                cur: Layer {
                    texture: None,
                    colors: vec![palette::glow_color(palette::DEFAULT_ACCENT)],
                },
                prev: None,
                fade: 1.0,
                t: 0.0,
                last_us: 0,
                last_draw_us: 0,
            }
        }
    }

    #[derive(Default)]
    pub struct Glow {
        pub(crate) state: RefCell<State>,
        pub tick: RefCell<Option<gtk::TickCallbackId>>,
        pub mapped: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Glow {
        const NAME: &'static str = "ResonanceGlowBackground";
        type Type = super::GlowBackground;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for Glow {}

    impl WidgetImpl for Glow {
        fn map(&self) {
            self.parent_map();
            self.mapped.set(true);
            let weak = self.obj().downgrade();
            let id = self.obj().add_tick_callback(move |_, clock| {
                let Some(obj) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                let now = clock.frame_time();
                {
                    let mut st = obj.imp().state.borrow_mut();
                    let dt = if st.last_us == 0 {
                        0.0
                    } else {
                        ((now - st.last_us) as f64 / 1e6).clamp(0.0, 0.1)
                    };
                    st.last_us = now;
                    st.t += dt;
                    st.fade = (st.fade + dt / FADE_SECS).min(1.0);
                    if st.fade >= 1.0 {
                        st.prev = None;
                    }
                    // The lights drift a few pixels per second behind blurred
                    // lyrics: redrawing the whole window on every frame of a
                    // fast display buys nothing, so draw about 30 times a second.
                    if now - st.last_draw_us < DRAW_EVERY_US {
                        return glib::ControlFlow::Continue;
                    }
                    st.last_draw_us = now;
                }
                obj.queue_draw();
                glib::ControlFlow::Continue
            });
            *self.tick.borrow_mut() = Some(id);
        }

        fn unmap(&self) {
            self.mapped.set(false);
            if let Some(id) = self.tick.borrow_mut().take() {
                id.remove();
            }
            {
                let mut st = self.state.borrow_mut();
                st.last_us = 0;
                st.last_draw_us = 0;
            }
            self.parent_unmap();
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let (w, h) = (self.obj().width() as f32, self.obj().height() as f32);
            if w <= 0.0 || h <= 0.0 {
                return;
            }
            let st = self.state.borrow();
            let t = st.t as f32;
            let rect = graphene::Rect::new(0.0, 0.0, w, h);
            snapshot.append_color(&gdk::RGBA::new(0.05, 0.05, 0.07, 1.0), &rect);
            if let Some(prev) = &st.prev {
                draw_layer(snapshot, prev, w, h, t, 1.0);
            }
            let fade = ease(st.fade as f32);
            draw_layer(snapshot, &st.cur, w, h, t, if st.prev.is_some() { fade } else { 1.0 });
            // Darken for text legibility, more toward the bottom (player bar).
            snapshot.append_linear_gradient(
                &rect,
                &graphene::Point::new(0.0, 0.0),
                &graphene::Point::new(0.0, h),
                &[
                    gsk::ColorStop::new(0.0, gdk::RGBA::new(0.0, 0.0, 0.0, 0.30)),
                    gsk::ColorStop::new(1.0, gdk::RGBA::new(0.0, 0.0, 0.0, 0.52)),
                ],
            );
        }
    }
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn rgba([r, g, b]: Rgb, a: f32) -> gdk::RGBA {
    gdk::RGBA::new(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, a)
}

fn draw_layer(snap: &gtk::Snapshot, layer: &Layer, w: f32, h: f32, t: f32, alpha: f32) {
    snap.push_opacity(alpha as f64);
    let m = w.max(h);
    if let Some(tex) = &layer.texture {
        // Two oversized copies of the (tiny, smooth) cover that slowly
        // rotate and drift in opposite directions.
        for (i, (speed, spin, size, opacity)) in [(0.050f32, 22.0f32, 1.9f32, 1.0f64), (-0.036, -30.0, 1.7, 0.55)]
            .into_iter()
            .enumerate()
        {
            let phase = i as f32 * 2.1;
            snap.save();
            snap.translate(&graphene::Point::new(
                w / 2.0 + w * 0.10 * (t * speed * 2.0 + phase).sin(),
                h / 2.0 + h * 0.08 * (t * speed * 1.6 + phase).cos(),
            ));
            snap.rotate(spin * (t * speed + phase).sin() + i as f32 * 35.0);
            snap.push_opacity(opacity);
            let side = m * size;
            snap.append_scaled_texture(
                tex,
                gsk::ScalingFilter::Linear,
                &graphene::Rect::new(-side / 2.0, -side / 2.0, side, side),
            );
            snap.pop();
            snap.restore();
        }
    }
    // Soft colored lights orbiting on slow, uneven paths.
    for (i, c) in layer.colors.iter().enumerate() {
        let k = i as f32;
        let cx = w * (0.5 + 0.36 * (t * (0.071 + 0.013 * k) + k * 1.7).sin());
        let cy = h * (0.5 + 0.32 * (t * (0.059 + 0.011 * k) + k * 2.3).cos());
        let r = m * (0.55 + 0.06 * (t * 0.11 + k).sin());
        snap.append_radial_gradient(
            &graphene::Rect::new(0.0, 0.0, w, h),
            &graphene::Point::new(cx, cy),
            r,
            r * 0.85,
            0.0,
            1.0,
            &[
                gsk::ColorStop::new(0.0, rgba(*c, 0.62)),
                gsk::ColorStop::new(1.0, rgba(*c, 0.0)),
            ],
        );
    }
    snap.pop();
}
