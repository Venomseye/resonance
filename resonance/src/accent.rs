//! The interface accent: one color taken from the playing song's cover that
//! tints the progress bar, buttons, active rows and highlights.
//!
//! libadwaita (1.5) styles accents through the `accent_bg_color`,
//! `accent_color` and `accent_fg_color` named colors, so we override them in
//! a high-priority provider. Reloading it restyles every widget, so that
//! happens once per change, never per animation frame.

use std::cell::Cell;
use std::rc::Rc;

use gtk::gdk;
// `load_from_string` may come from an extension trait in the prelude.
#[allow(unused_imports)]
use gtk::prelude::*;
use resonance_core::palette::{self, Accent, Palette};

pub struct AccentManager {
    provider: gtk::CssProvider,
    shown: Cell<Accent>,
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
    pub fn new() -> Rc<Self> {
        let initial = palette::accent_from(&Palette::default());
        let provider = gtk::CssProvider::new();
        provider.load_from_string(&css(initial));
        if let Some(display) = gdk::Display::default() {
            // Above the application stylesheet so our colors win.
            gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_USER);
        }
        Rc::new(Self {
            provider,
            shown: Cell::new(initial),
        })
    }

    /// Switch to the accent for `palette` (`None` = back to the default).
    pub fn set_palette(&self, palette: Option<&Palette>) {
        let accent = palette::accent_from(&palette.cloned().unwrap_or_default());
        if self.shown.replace(accent) != accent {
            self.provider.load_from_string(&css(accent));
        }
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
