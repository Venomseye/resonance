mod accent;
mod app;
mod covers;
mod dialogs;
mod glow;
mod lyrics_view;
mod plugins;
mod ui;

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use app::{APP_ID, App};
use resonance_audio::player;

fn main() -> glib::ExitCode {
    // GTK 4.16+ draws with Vulkan by default on Wayland. The OpenGL (ngl) renderer is what this
    // app is built and tuned for, and it kept memory and frame times steadier over long sessions.
    // A GSK_RENDERER set by the user is respected.
    if std::env::var_os("GSK_RENDERER").is_none() {
        // SAFETY: first statement of main, before any thread is started.
        unsafe { std::env::set_var("GSK_RENDERER", "ngl") };
    }
    let gapp = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_OPEN)
        .build();
    let app: Rc<RefCell<Option<App>>> = Rc::default();

    gio::resources_register_include!("resonance.gresource").expect("bundled resources");

    gapp.connect_startup(|_| {
        let display = gdk::Display::default().expect("no display");
        // Bundled icon (used when not installed system-wide).
        gtk::IconTheme::for_display(&display).add_resource_path("/dev/resonance/Player/icons");
        gtk::Window::set_default_icon_name(APP_ID);
        let css = gtk::CssProvider::new();
        css.load_from_string(include_str!("style.css"));
        gtk::style_context_add_provider_for_display(
            &gdk::Display::default().expect("no display"),
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    });

    let quit = gio::SimpleAction::new("quit", None);
    {
        let gapp2 = gapp.downgrade();
        quit.connect_activate(move |_, _| {
            if let Some(g) = gapp2.upgrade() {
                for w in g.windows() {
                    w.close();
                }
                g.quit();
            }
        });
    }
    gapp.add_action(&quit);
    gapp.set_accels_for_action("app.quit", &["<Ctrl>q"]);

    let ensure = {
        let app = app.clone();
        move |g: &adw::Application| -> Option<App> {
            if let Some(a) = app.borrow().as_ref() {
                return Some(a.clone());
            }
            match App::new(g) {
                Ok(a) => {
                    a.load_library();
                    a.start_plugins();
                    *app.borrow_mut() = Some(a.clone());
                    Some(a)
                }
                Err(e) => {
                    eprintln!("resonance: {e}");
                    let win = adw::ApplicationWindow::builder()
                        .application(g)
                        .title("Resonance")
                        .default_width(480)
                        .default_height(300)
                        .build();
                    let status = adw::StatusPage::builder()
                        .icon_name("dialog-error-symbolic")
                        .title("Audio Engine Unavailable")
                        .description(glib::markup_escape_text(&e))
                        .build();
                    win.set_content(Some(&status));
                    win.present();
                    None
                }
            }
        }
    };

    {
        let ensure = ensure.clone();
        gapp.connect_activate(move |g| {
            if let Some(a) = ensure(g) {
                a.present();
            }
        });
    }
    gapp.connect_open(move |g, files, _| {
        if let Some(a) = ensure(g) {
            a.present();
            a.open_paths(files.iter().filter_map(|f| f.path()).collect());
        }
    });

    gapp.run()
}
