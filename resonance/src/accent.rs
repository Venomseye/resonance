//! The interface accent: one color taken from the playing song's cover that
//! tints the progress bar, buttons, active rows and highlights, and eases
//! smoothly when the song changes.
//!
//! libadwaita (1.5) styles accents through the `accent_bg_color`,
//! `accent_color` and `accent_fg_color` named colors, so we override them in
//! a high-priority provider and reload it on every animation step.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::gdk;
use resonance_core::palette::{self, Accent, Palette, Rgb};

/// Seconds-ish: how long the accent takes to change.
const MORPH_MS: u32 = 800;
/// Reload the provider at most this often (ms) while animating.
const MIN_STEP_US: i64 = 30_000;

pub struct AccentManager {
    provider: gtk::CssProvider,
    widget: gtk::Widget,
    shown: Cell<Accent>,
    from: Cell<Accent>,
    target: Cell<Accent>,
    last_apply_us: Cell<i64>,
    anim: RefCell<Option<adw::TimedAnimation>>,
}

fn css(a: Accent) -> String {
    let (bg, text) = (palette::to_hex(a.bg), palette::to_hex(a.text));
    format!(
        "@define-color accent_bg_color {bg};\n\
         @define-color accent_color {text};\n\
         @define-color accent_fg_color #ffffff;\n\
         @define-color resonance_accent {bg};\n\
         @define-color resonance_accent_text {text};\n"
    )
}

impl AccentManager {
    /// `widget` provides the frame clock for the animation.
    pub fn new(widget: &impl IsA<gtk::Widget>) -> Rc<Self> {
        let initial = palette::accent_from(&Palette::default());
        let provider = gtk::CssProvider::new();
        provider.load_from_string(&css(initial));
        if let Some(display) = gdk::Display::default() {
            // Above the application stylesheet so our colors win.
            gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_USER);
        }
        Rc::new(Self {
            provider,
            widget: widget.clone().upcast(),
            shown: Cell::new(initial),
            from: Cell::new(initial),
            target: Cell::new(initial),
            last_apply_us: Cell::new(0),
            anim: RefCell::new(None),
        })
    }

    /// Ease to the accent for `palette` (`None` = back to the default).
    pub fn set_palette(self: &Rc<Self>, palette: Option<&Palette>) {
        let accent = palette::accent_from(&palette.cloned().unwrap_or_default());
        if accent == self.target.get() {
            return;
        }
        if let Some(a) = self.anim.borrow_mut().take() {
            a.skip();
        }
        self.from.set(self.shown.get());
        self.target.set(accent);
        let this = self.clone();
        let target = adw::CallbackAnimationTarget::new(move |t| this.step(t as f32));
        let anim = adw::TimedAnimation::new(&self.widget, 0.0, 1.0, MORPH_MS, target);
        anim.set_easing(adw::Easing::EaseInOutCubic);
        anim.play();
        *self.anim.borrow_mut() = Some(anim);
    }

    fn step(&self, t: f32) {
        let now = gtk::glib::monotonic_time();
        // Reloading the stylesheet restyles every widget; don't do it on
        // every frame, but always apply the final value.
        if t < 1.0 && now - self.last_apply_us.get() < MIN_STEP_US {
            return;
        }
        self.last_apply_us.set(now);
        let (a, b) = (self.from.get(), self.target.get());
        let mix = |x: Rgb, y: Rgb| palette::lerp_rgb(x, y, t);
        let cur = Accent {
            bg: mix(a.bg, b.bg),
            text: mix(a.text, b.text),
        };
        self.shown.set(cur);
        self.provider.load_from_string(&css(cur));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_defines_the_accent_colors() {
        let c = css(Accent {
            bg: [255, 0, 128],
            text: [255, 200, 220],
        });
        assert!(c.contains("@define-color accent_bg_color #ff0080;"));
        assert!(c.contains("@define-color accent_color #ffc8dc;"));
        assert!(c.contains("@define-color accent_fg_color #ffffff;"));
    }
}
