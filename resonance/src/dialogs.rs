//! Preferences, plugin manager and about dialogs.

use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use resonance_core::shuffle::ShuffleMode;

use resonance_core::audioinfo::{self, AudioInfo};
use resonance_core::lyrics::format_time;

use crate::app::App;
use crate::plugins::Status;
use crate::ui::CoverWidget;

pub fn show_about(app: &App) {
    let about = adw::AboutDialog::builder()
        .application_name("Resonance")
        .application_icon(crate::app::APP_ID)
        .version(env!("CARGO_PKG_VERSION"))
        .comments(
            "An offline music player with synced lyrics (TTML, LRC, Enhanced LRC, SRT), smart shuffle and plugins.",
        )
        .developer_name("Resonance contributors")
        .build();
    about.present(Some(app.window()));
}

// ---------------------------------------------------------------------------
// Audio info
// ---------------------------------------------------------------------------

const UNKNOWN: &str = "Unknown";

fn or_unknown(s: &str) -> String {
    if s.trim().is_empty() {
        UNKNOWN.to_string()
    } else {
        s.trim().to_string()
    }
}

/// Text for every row of the audio info panel, in display order, grouped.
/// Missing values read "Unknown" instead of being hidden.
pub fn audio_info_rows(info: &AudioInfo) -> Vec<(&'static str, Vec<(&'static str, String)>)> {
    let opt = |v: Option<String>| v.unwrap_or_else(|| UNKNOWN.to_string());
    let quality = match (info.lossless, info.is_hires()) {
        (Some(true), true) => "Lossless · Hi-Res".to_string(),
        (Some(true), false) => "Lossless".to_string(),
        (Some(false), _) => "Lossy".to_string(),
        (None, _) => UNKNOWN.to_string(),
    };
    let channels = match info.channels {
        Some(1) => "Mono".to_string(),
        Some(2) => "Stereo".to_string(),
        Some(n) => format!("{n} channels"),
        None => UNKNOWN.to_string(),
    };
    vec![
        (
            "Tags",
            vec![
                ("Title", or_unknown(&info.title)),
                ("Artist", or_unknown(&info.artist)),
                ("Album", or_unknown(&info.album)),
                ("Year", opt(info.year.map(|y| y.to_string()))),
                ("Embedded cover", if info.has_cover { "Yes" } else { "No" }.to_string()),
            ],
        ),
        (
            "Audio",
            vec![
                ("Format", or_unknown(&info.format)),
                ("Codec", or_unknown(&info.codec)),
                ("Container", or_unknown(&info.container)),
                ("Quality", quality),
                ("Bitrate", opt(info.bitrate_kbps.map(|b| format!("{b} kbps")))),
                ("Sample rate", opt(info.sample_rate.map(audioinfo::format_khz))),
                ("Bit depth", opt(info.bit_depth.map(|b| format!("{b}-bit")))),
                ("Channels", channels),
                (
                    "Duration",
                    if info.duration_ms > 0 {
                        format_time(info.duration_ms)
                    } else {
                        UNKNOWN.to_string()
                    },
                ),
            ],
        ),
        (
            "File",
            vec![
                ("File name", or_unknown(&info.file_name)),
                (
                    "Size",
                    if info.size_bytes > 0 {
                        audioinfo::format_size(info.size_bytes)
                    } else {
                        UNKNOWN.to_string()
                    },
                ),
                ("Location", or_unknown(&info.path.display().to_string())),
            ],
        ),
    ]
}

/// A clean panel with everything we know about the song that is playing.
pub fn show_audio_info(app: &App) {
    let Some(info) = app.current_audio_info() else { return };
    let dialog = adw::Dialog::builder()
        .title("Audio Info")
        .content_width(480)
        .content_height(680)
        .build();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());

    let page = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .margin_top(6)
        .margin_bottom(24)
        .margin_start(18)
        .margin_end(18)
        .build();
    let cover = CoverWidget::new(168);
    cover.frame.add_css_class("info-cover");
    cover.frame.set_halign(gtk::Align::Center);
    page.append(&cover.frame);
    if let Some(t) = app.current_track() {
        app.covers.load(&t.album_key(), &t.path, 360, move |c| {
            cover.set(c.as_ref().map(|c| &c.texture))
        });
    }
    if !info.badge().is_empty() {
        let badge = gtk::Label::new(Some(&info.badge()));
        badge.add_css_class("format-badge-large");
        badge.set_halign(gtk::Align::Center);
        page.append(&badge);
    }
    for (group_title, rows) in audio_info_rows(&info) {
        let group = adw::PreferencesGroup::builder().title(group_title).build();
        for (name, value) in rows {
            let row = adw::ActionRow::builder()
                .title(name)
                .subtitle(glib::markup_escape_text(&value))
                .subtitle_selectable(true)
                .build();
            row.add_css_class("property");
            if value == UNKNOWN {
                row.add_css_class("unknown");
            }
            group.add(&row);
        }
        page.append(&group);
    }
    let clamp = adw::Clamp::builder().maximum_size(560).child(&page).build();
    let scroller = gtk::ScrolledWindow::builder()
        .child(&clamp)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    toolbar.set_content(Some(&scroller));
    dialog.set_child(Some(&toolbar));
    dialog.present(Some(app.window()));
}

// ---------------------------------------------------------------------------
// Preferences
// ---------------------------------------------------------------------------

pub fn show_preferences(app: &App) {
    let s = app.settings();
    let dialog = adw::PreferencesDialog::builder()
        .title("Preferences")
        .search_enabled(false)
        .build();
    let page = adw::PreferencesPage::builder()
        .title("General")
        .icon_name("preferences-system-symbolic")
        .build();

    // Library folders
    let folders = adw::PreferencesGroup::builder()
        .title("Music Folders")
        .description("Folders are scanned recursively. Lyrics files next to songs are picked up automatically.")
        .build();
    let add = gtk::Button::builder()
        .icon_name("list-add-symbolic")
        .tooltip_text("Add Folder")
        .valign(gtk::Align::Center)
        .build();
    add.add_css_class("flat");
    folders.set_header_suffix(Some(&add));
    let rows: Rc<std::cell::RefCell<Vec<adw::ActionRow>>> = Rc::default();
    let refill = {
        let folders = folders.clone();
        let rows = rows.clone();
        let w = app.weak();
        Rc::new(move |dirs: Vec<PathBuf>| {
            for r in rows.borrow_mut().drain(..) {
                folders.remove(&r);
            }
            if dirs.is_empty() {
                let r = adw::ActionRow::builder().title("No folders yet").build();
                r.add_css_class("dim-label");
                folders.add(&r);
                rows.borrow_mut().push(r);
            }
            for d in dirs {
                let r = adw::ActionRow::builder()
                    .title(glib::markup_escape_text(
                        &d.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| d.display().to_string()),
                    ))
                    .subtitle(glib::markup_escape_text(&d.display().to_string()))
                    .build();
                r.add_prefix(&gtk::Image::from_icon_name("folder-music-symbolic"));
                let rm = gtk::Button::builder()
                    .icon_name("user-trash-symbolic")
                    .tooltip_text("Remove Folder")
                    .valign(gtk::Align::Center)
                    .build();
                rm.add_css_class("flat");
                let w = w.clone();
                let path = d.clone();
                rm.connect_clicked(move |b| {
                    if let Some(app) = w.upgrade().map(App::from_rc) {
                        app.remove_music_folder(&path);
                        if let Some(row) = b.ancestor(adw::ActionRow::static_type()) {
                            row.set_visible(false);
                        }
                    }
                });
                r.add_suffix(&rm);
                folders.add(&r);
                rows.borrow_mut().push(r);
            }
        })
    };
    refill(s.music_dirs.clone());
    {
        let w = app.weak();
        let refill = refill.clone();
        let dialog_w = dialog.downgrade();
        add.connect_clicked(move |_| {
            let Some(app) = w.upgrade().map(App::from_rc) else {
                return;
            };
            let fd = gtk::FileDialog::builder().title("Add Music Folder").modal(true).build();
            let refill = refill.clone();
            let w2 = w.clone();
            let parent = dialog_w.upgrade().and_then(|d| d.root()).and_downcast::<gtk::Window>();
            fd.select_folder(
                parent.as_ref().or(Some(app.window().upcast_ref())),
                gio::Cancellable::NONE,
                move |res| {
                    let (Some(app), Ok(f)) = (w2.upgrade().map(App::from_rc), res) else {
                        return;
                    };
                    if let Some(p) = f.path() {
                        app.add_music_folder(p);
                        refill(app.settings().music_dirs);
                    }
                },
            );
        });
    }
    page.add(&folders);

    // Playback
    let playback = adw::PreferencesGroup::builder().title("Playback").build();
    let shuffle = adw::ComboRow::builder()
        .title("Shuffle Algorithm")
        .subtitle("Balanced spreads out artists and albums so the same artist rarely plays twice in a row. Random is a plain uniform shuffle.")
        .model(&gtk::StringList::new(&["Balanced", "Random"]))
        .selected(if s.shuffle_mode == ShuffleMode::Random { 1 } else { 0 })
        .build();
    let w = app.weak();
    shuffle.connect_selected_notify(move |r| {
        if let Some(app) = w.upgrade().map(App::from_rc) {
            app.set_shuffle_mode(if r.selected() == 1 {
                ShuffleMode::Random
            } else {
                ShuffleMode::Balanced
            });
        }
    });
    playback.add(&shuffle);
    let gapless = adw::SwitchRow::builder()
        .title("Gapless Playback")
        .subtitle("Start the next song with no silence in between")
        .active(s.gapless)
        .build();
    let w = app.weak();
    gapless.connect_active_notify(move |r| {
        if let Some(app) = w.upgrade().map(App::from_rc) {
            app.set_gapless(r.is_active());
        }
    });
    playback.add(&gapless);
    page.add(&playback);

    // Lyrics
    let lyr = adw::PreferencesGroup::builder()
        .title("Lyrics")
        .description("Lookup order: song.ttml, song.elrc, song.lrc, song.srt, song.txt (also in a lyrics/ sub-folder), then lyrics embedded in tags, then enabled lyrics plugins.")
        .build();
    let tr = adw::SwitchRow::builder()
        .title("Show Translations")
        .active(s.show_translation)
        .build();
    let ro = adw::SwitchRow::builder()
        .title("Show Romanization")
        .active(s.show_romanization)
        .build();
    for row in [&tr, &ro] {
        let w = app.weak();
        let (tr2, ro2) = (tr.clone(), ro.clone());
        row.connect_active_notify(move |_| {
            if let Some(app) = w.upgrade().map(App::from_rc) {
                app.set_lyrics_display(tr2.is_active(), ro2.is_active());
            }
        });
        lyr.add(row);
    }
    page.add(&lyr);

    dialog.add(&page);
    dialog.present(Some(app.window()));
}

// ---------------------------------------------------------------------------
// Plugin manager
// ---------------------------------------------------------------------------

pub fn show_plugins(app: &App) {
    let dialog = adw::PreferencesDialog::builder()
        .title("Plugins")
        .search_enabled(false)
        .content_width(640)
        .build();
    let page = adw::PreferencesPage::new();
    let installed = adw::PreferencesGroup::builder()
        .title("Installed Plugins")
        .description("Plugins are programs that run on this computer with your user permissions. Only install plugins you trust. New plugins start disabled.")
        .build();
    let manage = adw::PreferencesGroup::builder().title("Install").build();

    let add_row = |title: &str, subtitle: &str, icon: &str| {
        let r = adw::ActionRow::builder()
            .title(title)
            .subtitle(subtitle)
            .activatable(true)
            .build();
        r.add_prefix(&gtk::Image::from_icon_name(icon));
        r.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        manage.add(&r);
        r
    };
    let from_folder = add_row(
        "Install from Folder…",
        "A folder containing plugin.toml",
        "folder-open-symbolic",
    );
    let from_zip = add_row(
        "Install from Archive…",
        "A .zip file containing plugin.toml",
        "package-x-generic-symbolic",
    );
    let open_dir = add_row(
        "Open Plugins Folder",
        &app.host.root().display().to_string(),
        "folder-symbolic",
    );

    page.add(&installed);
    page.add(&manage);
    dialog.add(&page);

    let rows: Rc<std::cell::RefCell<Vec<gtk::Widget>>> = Rc::default();
    let rebuild: Rc<dyn Fn()> = {
        let installed = installed.clone();
        let rows = rows.clone();
        let w = app.weak();
        let dialog_w = dialog.downgrade();
        Rc::new(move || {
            let (Some(app), Some(dialog)) = (w.upgrade().map(App::from_rc), dialog_w.upgrade()) else {
                return;
            };
            for r in rows.borrow_mut().drain(..) {
                installed.remove(&r);
            }
            let enabled = app.settings().enabled_plugins;
            let new_rows = app.host.with_entries(|entries, broken| {
                let mut out: Vec<gtk::Widget> = Vec::new();
                if entries.is_empty() && broken.is_empty() {
                    let r = adw::ActionRow::builder()
                        .title("No plugins installed")
                        .subtitle("See PLUGINS.md for how to write one, or install the bundled examples.")
                        .build();
                    out.push(r.upcast());
                }
                for e in entries {
                    out.push(plugin_row(&app, &dialog, e, enabled.contains(&e.plugin.manifest.id)).upcast());
                }
                for (dir, err) in broken {
                    let r = adw::ActionRow::builder()
                        .title(glib::markup_escape_text(
                            &dir.file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                        ))
                        .subtitle(glib::markup_escape_text(&format!("Can't load: {err}")))
                        .build();
                    r.add_prefix(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
                    out.push(r.upcast());
                }
                out
            });
            for r in &new_rows {
                installed.add(r);
            }
            *rows.borrow_mut() = new_rows;
        })
    };
    rebuild();
    {
        let rb = Rc::downgrade(&rebuild);
        let dialog_w = dialog.downgrade();
        app.host.connect_changed(move || {
            // Only while the dialog is open.
            if dialog_w.upgrade().is_some()
                && let Some(rb) = rb.upgrade()
            {
                rb();
            }
        });
    }
    // Keep `rebuild` alive as long as the dialog.
    {
        let keep = rebuild.clone();
        dialog.connect_closed(move |_| {
            let _ = &keep;
        });
    }

    let install = {
        let w = app.weak();
        let dialog_w = dialog.downgrade();
        move |path: PathBuf| {
            let (Some(app), Some(dialog)) = (w.upgrade().map(App::from_rc), dialog_w.upgrade()) else {
                return;
            };
            match app.host.install(&path) {
                Ok(id) => {
                    app.start_plugins();
                    dialog.add_toast(adw::Toast::new(&format!("Installed {id}. Enable it to start it.")));
                }
                Err(e) => dialog.add_toast(adw::Toast::new(&format!("Install failed: {e}"))),
            }
        }
    };
    {
        let install = install.clone();
        let dialog_w = dialog.downgrade();
        from_folder.connect_activated(move |_| {
            let parent = dialog_w.upgrade().and_then(|d| d.root()).and_downcast::<gtk::Window>();
            let fd = gtk::FileDialog::builder()
                .title("Choose Plugin Folder")
                .modal(true)
                .build();
            let install = install.clone();
            fd.select_folder(parent.as_ref(), gio::Cancellable::NONE, move |res| {
                if let Some(p) = res.ok().and_then(|f| f.path()) {
                    install(p);
                }
            });
        });
    }
    {
        let dialog_w = dialog.downgrade();
        from_zip.connect_activated(move |_| {
            let parent = dialog_w.upgrade().and_then(|d| d.root()).and_downcast::<gtk::Window>();
            let filter = gtk::FileFilter::new();
            filter.set_name(Some("Zip archives"));
            filter.add_suffix("zip");
            let filters = gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);
            let fd = gtk::FileDialog::builder()
                .title("Choose Plugin Archive")
                .modal(true)
                .filters(&filters)
                .build();
            let install = install.clone();
            fd.open(parent.as_ref(), gio::Cancellable::NONE, move |res| {
                if let Some(p) = res.ok().and_then(|f| f.path()) {
                    install(p);
                }
            });
        });
    }
    {
        let root = app.host.root().to_path_buf();
        let dialog_w = dialog.downgrade();
        open_dir.connect_activated(move |_| {
            let _ = std::fs::create_dir_all(&root);
            let parent = dialog_w.upgrade().and_then(|d| d.root()).and_downcast::<gtk::Window>();
            gtk::FileLauncher::new(Some(&gio::File::for_path(&root))).launch(
                parent.as_ref(),
                gio::Cancellable::NONE,
                |_| {},
            );
        });
    }

    app.start_plugins(); // pick up plugins copied in manually
    dialog.present(Some(app.window()));
}

fn plugin_row(
    app: &App,
    dialog: &adw::PreferencesDialog,
    e: &crate::plugins::Entry,
    enabled: bool,
) -> adw::ExpanderRow {
    let m = &e.plugin.manifest;
    let row = adw::ExpanderRow::builder()
        .title(glib::markup_escape_text(&m.name))
        .subtitle(glib::markup_escape_text(&format!(
            "v{} · {}",
            m.version,
            e.status.label()
        )))
        .build();
    let icon = match e.status {
        Status::Running => "media-playback-start-symbolic",
        Status::Failed(_) | Status::Exited(_) => "dialog-warning-symbolic",
        Status::Disabled => "application-x-addon-symbolic",
    };
    row.add_prefix(&gtk::Image::from_icon_name(icon));
    let switch = gtk::Switch::builder()
        .active(enabled)
        .valign(gtk::Align::Center)
        .tooltip_text("Enable")
        .build();
    let id = m.id.clone();
    let w = app.weak();
    switch.connect_active_notify(move |s| {
        if let Some(app) = w.upgrade().map(App::from_rc) {
            app.set_plugin_enabled(&id, s.is_active());
        }
    });
    row.add_suffix(&switch);

    let info = |title: &str, value: &str| {
        let r = adw::ActionRow::builder()
            .title(title)
            .subtitle(glib::markup_escape_text(value))
            .subtitle_selectable(true)
            .build();
        r.add_css_class("property");
        row.add_row(&r);
    };
    if !m.description.is_empty() {
        info("Description", &m.description);
    }
    if !m.author.is_empty() {
        info("Author", &m.author);
    }
    info("ID", &m.id);
    let perms = if m.permissions.is_empty() {
        "None".to_string()
    } else {
        m.permissions
            .iter()
            .map(|p| p.describe())
            .collect::<Vec<_>>()
            .join(", ")
    };
    info("Permissions", &perms);
    if !e.log.is_empty() {
        let tail: Vec<&str> = e
            .log
            .iter()
            .rev()
            .take(6)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        info("Recent Log", &tail.join("\n"));
    }

    let buttons = gtk::Box::builder()
        .spacing(6)
        .margin_top(8)
        .margin_bottom(8)
        .margin_start(12)
        .margin_end(12)
        .halign(gtk::Align::End)
        .build();
    let running = matches!(e.status, Status::Running);
    for a in &m.actions {
        let b = gtk::Button::builder().label(&a.label).sensitive(running).build();
        let (id, action) = (m.id.clone(), a.id.clone());
        let w = app.weak();
        b.connect_clicked(move |_| {
            if let Some(app) = w.upgrade().map(App::from_rc) {
                app.host.invoke_action(&id, &action);
            }
        });
        buttons.append(&b);
    }
    let restart = gtk::Button::builder().label("Restart").sensitive(enabled).build();
    let id = m.id.clone();
    let w = app.weak();
    restart.connect_clicked(move |_| {
        if let Some(app) = w.upgrade().map(App::from_rc) {
            app.host.start(&id);
        }
    });
    buttons.append(&restart);
    let folder = gtk::Button::builder()
        .icon_name("folder-open-symbolic")
        .tooltip_text("Open Plugin Folder")
        .build();
    let dir = e.plugin.dir.clone();
    folder.connect_clicked(move |b| {
        let parent = b.root().and_downcast::<gtk::Window>();
        gtk::FileLauncher::new(Some(&gio::File::for_path(&dir))).launch(
            parent.as_ref(),
            gio::Cancellable::NONE,
            |_| {},
        );
    });
    buttons.append(&folder);
    let remove = gtk::Button::builder().label("Remove").build();
    remove.add_css_class("destructive-action");
    let (id, name) = (m.id.clone(), m.name.clone());
    let w = app.weak();
    let dialog_w = dialog.downgrade();
    remove.connect_clicked(move |_| {
        let Some(dialog) = dialog_w.upgrade() else { return };
        let confirm = adw::AlertDialog::new(
            Some(&format!("Remove “{name}”?")),
            Some("The plugin folder will be deleted from disk."),
        );
        confirm.add_responses(&[("cancel", "Cancel"), ("remove", "Remove")]);
        confirm.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
        confirm.set_default_response(Some("cancel"));
        confirm.set_close_response("cancel");
        let (w, id) = (w.clone(), id.clone());
        let dialog_w = dialog.downgrade();
        confirm.connect_response(None, move |_, resp| {
            if resp != "remove" {
                return;
            }
            let Some(app) = w.upgrade().map(App::from_rc) else {
                return;
            };
            app.set_plugin_enabled(&id, false);
            let msg = match app.host.remove(&id) {
                Ok(()) => format!("Removed {id}"),
                Err(e) => format!("Couldn't remove: {e}"),
            };
            app.start_plugins();
            if let Some(d) = dialog_w.upgrade() {
                d.add_toast(adw::Toast::new(&msg));
            }
        });
        confirm.present(Some(&dialog));
    });
    buttons.append(&remove);
    let holder = gtk::ListBoxRow::builder()
        .activatable(false)
        .selectable(false)
        .child(&buttons)
        .build();
    row.add_row(&holder);
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_say_unknown_instead_of_disappearing() {
        let rows = audio_info_rows(&AudioInfo::default());
        let flat: Vec<(&str, &str)> = rows
            .iter()
            .flat_map(|(_, r)| r.iter().map(|(k, v)| (*k, v.as_str())))
            .collect();
        for key in [
            "Title",
            "Artist",
            "Album",
            "Year",
            "Format",
            "Codec",
            "Bitrate",
            "Sample rate",
            "Bit depth",
            "Channels",
            "Duration",
            "File name",
            "Size",
            "Quality",
        ] {
            let v = flat
                .iter()
                .find(|(k, _)| *k == key)
                .unwrap_or_else(|| panic!("row {key} is missing"))
                .1;
            assert_eq!(v, "Unknown", "{key}");
        }
        assert_eq!(flat.iter().find(|(k, _)| *k == "Embedded cover").unwrap().1, "No");
    }

    #[test]
    fn full_info_is_formatted() {
        let info = AudioInfo {
            path: "/music/a.flac".into(),
            file_name: "a.flac".into(),
            format: "FLAC".into(),
            codec: "Free Lossless Audio Codec (FLAC)".into(),
            container: "FLAC".into(),
            bitrate_kbps: Some(1411),
            sample_rate: Some(96_000),
            bit_depth: Some(24),
            channels: Some(2),
            duration_ms: 183_000,
            size_bytes: 40_248_474,
            lossless: Some(true),
            title: "Song".into(),
            year: Some(2024),
            has_cover: true,
            ..Default::default()
        };
        let rows = audio_info_rows(&info);
        let get = |k: &str| {
            rows.iter()
                .flat_map(|(_, r)| r)
                .find(|(n, _)| *n == k)
                .unwrap()
                .1
                .clone()
        };
        assert_eq!(get("Quality"), "Lossless · Hi-Res");
        assert_eq!(get("Bitrate"), "1411 kbps");
        assert_eq!(get("Sample rate"), "96 kHz");
        assert_eq!(get("Bit depth"), "24-bit");
        assert_eq!(get("Channels"), "Stereo");
        assert_eq!(get("Duration"), "3:03");
        assert_eq!(get("Size"), "40.2 MB");
        assert_eq!(get("Year"), "2024");
        assert_eq!(get("Embedded cover"), "Yes");
        assert_eq!(get("Artist"), "Unknown", "empty tag reads Unknown");
    }
}
