//! Application controller: owns state and wires UI, playback, lyrics,
//! Application controller: owns state and wires UI, playback, lyrics,
//! MPRIS and plugins together.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use resonance_core::audioinfo::{self, AudioInfo};
use resonance_core::library::{self, Album, Track};
use resonance_core::lyrics::{self, Lyrics, LyricsFormat, format_time};
use resonance_core::plugin::{HostCall, Permission, TrackInfo};
use resonance_core::queue::{Queue, RepeatMode};
use resonance_core::settings::Settings;
use resonance_core::shuffle::ShuffleMode;
use serde_json::{Value, json};

use crate::accent::AccentManager;
use crate::covers::{self, Covers};
use crate::player::{PlayState, Player, PlayerEvent};
use crate::plugins::PluginHost;
use crate::ui::{self, CoverWidget, Ui};

pub const APP_ID: &str = "dev.resonance.Player";
const SEEK_STEP_MS: u64 = 5_000;
const VOLUME_STEP: f64 = 0.05;
const LYRICS_OFFSET_STEP: i64 = 250;
/// "Previous" restarts the current track when past this point.
const RESTART_THRESHOLD_MS: u64 = 3_000;
/// A song change this soon after the previous one counts as skipping.
const SKIP_WINDOW_US: i64 = 600_000;
/// While skipping, a song's heavy work (cover decoding, file info, lyrics search, artwork export)
/// starts only after it has stayed current this long, so skipped songs never pay for it.
const SKIP_SETTLE_MS: u64 = 250;

pub struct Paths {
    pub settings: PathBuf,
    pub library_cache: PathBuf,
    pub art_cache: PathBuf,
    pub plugins: PathBuf,
    pub plugin_data: PathBuf,
}

impl Paths {
    fn new() -> Self {
        let config = glib::user_config_dir().join("resonance");
        let cache = glib::user_cache_dir().join("resonance");
        let data = glib::user_data_dir().join("resonance");
        Self {
            settings: config.join("settings.json"),
            library_cache: cache.join("library.json"),
            art_cache: cache.join("art"),
            plugins: data.join("plugins"),
            plugin_data: data.join("plugin-data"),
        }
    }
}

pub struct State {
    pub settings: Settings,
    pub library: Vec<Arc<Track>>,
    pub albums: Vec<Album>,
    pub queue: Queue,
    pub play_state: PlayState,
    pub duration_ms: u64,
    pub position_ms: u64,
    pub seek_pending: Option<u64>,
    pub lyrics_token: u64,
    pub lyrics_base: Option<Lyrics>,
    pub lyrics_source: String,
    pub scanning: bool,
    pub error_streak: usize,
    pub last_label_sec: Option<u64>,
}

/// Row data for the Songs list. Lower-cased sort keys and the search text
/// are computed once so filtering and sorting a huge library stay fast.
pub struct SongItem {
    pub track: Arc<Track>,
    hay: String,
    k_title: String,
    k_artist: String,
    k_album: String,
}

impl SongItem {
    fn new(track: Arc<Track>) -> Self {
        Self {
            hay: track.search_text(),
            k_title: track.title.to_lowercase(),
            k_artist: track.artist.to_lowercase(),
            k_album: track.album.to_lowercase(),
            track,
        }
    }
}

/// Row data for the queue list: a song and its position in play order.
pub struct QueueRow {
    pub pos: usize,
    pub track: Arc<Track>,
}

/// Row data for the album grid.
pub struct AlbumItem {
    pub idx: usize,
    pub key: String,
    pub title: String,
    pub artist: String,
    pub cover_path: PathBuf,
    pub search: String,
}

pub struct Inner {
    pub gapp: adw::Application,
    pub ui: Ui,
    pub player: Player,
    pub state: RefCell<State>,
    pub host: Rc<PluginHost>,
    pub covers: Rc<Covers>,
    pub paths: Paths,
    mpris: RefCell<Option<Rc<mpris_server::Player>>>,
    search: Rc<RefCell<String>>,
    search_gen: Cell<u64>,
    accent: Rc<AccentManager>,
    /// Path of the current song and whether it is actively playing; the
    /// Songs list uses them to mark the playing row.
    now_path: Rc<RefCell<Option<PathBuf>>>,
    playing_flag: Rc<Cell<bool>>,
    /// Songs-list rows currently bound to a song, updated when the playing
    /// song or play state changes.
    song_rows: RefCell<HashMap<gtk::Box, PathBuf>>,
    songs_sort: Cell<Option<(usize, bool)>>,
    queue_now_row: RefCell<Option<gtk::Box>>,
    audio_info: RefCell<Option<AudioInfo>>,
    ctx_tracks: RefCell<Vec<Arc<Track>>>,
    save_pending: Cell<bool>,
    seek_timer: RefCell<Option<glib::SourceId>>,
    track_serial: Cell<u64>,
    last_track_change_us: Cell<i64>,
    skipping: Cell<bool>,
}

#[derive(Clone)]
pub struct App(Rc<Inner>);

impl std::ops::Deref for App {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

type WeakApp = Weak<Inner>;

/// Is a song change at `now_us` part of skipping, i.e. soon after the previous one at `last_us`?
fn is_skipping(last_us: i64, now_us: i64) -> bool {
    now_us - last_us < SKIP_WINDOW_US
}

fn up(w: &WeakApp) -> Option<App> {
    w.upgrade().map(App)
}

fn boxed<T: 'static>(obj: &glib::Object) -> Option<std::cell::Ref<'_, T>> {
    obj.downcast_ref::<glib::BoxedAnyObject>()
        .and_then(|b| b.try_borrow::<T>().ok())
}

impl App {
    pub fn new(gapp: &adw::Application) -> Result<Self, String> {
        let paths = Paths::new();
        let settings = Settings::load(&paths.settings);
        let ui = ui::build(gapp);
        let accent = AccentManager::new();
        let host = PluginHost::new(paths.plugins.clone(), paths.plugin_data.clone());

        let mut queue = Queue::new();
        queue.set_shuffle_mode(settings.shuffle_mode);
        queue.set_shuffle(settings.shuffle);
        queue.set_repeat(settings.repeat);

        crate::player::preflight()?;
        let inner = Rc::new_cyclic(|weak: &WeakApp| {
            let w = weak.clone();
            let player = Player::new(move |ev| {
                if let Some(app) = up(&w) {
                    app.on_player_event(ev);
                }
            })
            .expect("playbin available after preflight");
            Inner {
                gapp: gapp.clone(),
                ui,
                player,
                state: RefCell::new(State {
                    settings,
                    library: Vec::new(),
                    albums: Vec::new(),
                    queue,
                    play_state: PlayState::Stopped,
                    duration_ms: 0,
                    position_ms: 0,
                    seek_pending: None,
                    lyrics_token: 0,
                    lyrics_base: None,
                    lyrics_source: String::new(),
                    scanning: false,
                    error_streak: 0,
                    last_label_sec: None,
                }),
                host,
                covers: Rc::new(Covers::default()),
                paths,
                mpris: RefCell::default(),
                search: Rc::default(),
                search_gen: Cell::new(0),
                accent,
                now_path: Rc::default(),
                playing_flag: Rc::default(),
                song_rows: RefCell::default(),
                songs_sort: Cell::new(None),
                queue_now_row: RefCell::default(),
                audio_info: RefCell::default(),
                ctx_tracks: RefCell::default(),
                save_pending: Cell::new(false),
                seek_timer: RefCell::default(),
                track_serial: Cell::new(0),
                last_track_change_us: Cell::new(0),
                skipping: Cell::new(false),
            }
        });
        let app = App(inner);
        app.setup_songs_view();
        app.setup_sorting();
        app.setup_albums_view();
        app.setup_queue_view();
        app.setup_player_bar();
        app.setup_now_playing();
        app.setup_search();
        app.setup_actions();
        app.setup_keys();
        app.setup_drop();
        app.setup_plugins();
        app.setup_mpris();
        app.restore_settings();
        app.refresh_queue();
        app.update_transport();
        app.update_now_playing_info();

        let w = app.weak();
        glib::timeout_add_local(Duration::from_millis(40), move || match up(&w) {
            Some(app) => {
                app.tick();
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
        if std::env::var_os("RES_COVER_DEBUG").is_some() {
            // Debug aid: how tall GTK made the list views. A virtualized list
            // is about as tall as the window; a list that is allocated its
            // whole content height creates (and binds) a row for every item.
            let w = app.weak();
            let t0 = std::time::Instant::now();
            glib::timeout_add_seconds_local(3, move || match up(&w) {
                Some(app) => {
                    // Anonymous memory is what keeps growing in a leak; file-backed
                    // memory (libraries, mapped files) is not.
                    eprintln!(
                        "mem: t={}s RssAnon={:.0} MB RssFile={:.0} MB",
                        t0.elapsed().as_secs(),
                        proc_status_mb("RssAnon"),
                        proc_status_mb("RssFile"),
                    );
                    eprintln!(
                        "covers: heights window={} stack={} albums_grid={} (parent {}) songs_view={} (parent {}) mapped albums={} songs={}",
                        app.ui.window.height(),
                        app.ui.stack.height(),
                        app.ui.albums_grid.height(),
                        app.ui.albums_grid.parent().map_or(-1, |p| p.height()),
                        app.ui.songs_view.height(),
                        app.ui.songs_view.parent().map_or(-1, |p| p.height()),
                        app.ui.albums_grid.is_mapped(),
                        app.ui.songs_view.is_mapped(),
                    );
                    glib::ControlFlow::Continue
                }
                None => glib::ControlFlow::Break,
            });
        }
        let w = app.weak();
        app.ui.window.connect_close_request(move |win| {
            if let Some(app) = up(&w) {
                {
                    let mut s = app.state.borrow_mut();
                    s.settings.window_width = win.default_width();
                    s.settings.window_height = win.default_height();
                }
                app.save_settings_now();
                app.host.shutdown();
                app.player.stop();
            }
            glib::Propagation::Proceed
        });
        Ok(app)
    }

    pub fn from_rc(rc: Rc<Inner>) -> Self {
        Self(rc)
    }

    pub fn weak(&self) -> WeakApp {
        Rc::downgrade(&self.0)
    }

    pub fn window(&self) -> &adw::ApplicationWindow {
        &self.ui.window
    }

    pub fn present(&self) {
        self.ui.window.present();
    }

    pub fn toast(&self, msg: &str) {
        let t = adw::Toast::new(msg);
        t.set_timeout(3);
        self.ui.toasts.add_toast(t);
    }

    // ------------------------------------------------------------------
    // Settings
    // ------------------------------------------------------------------

    fn restore_settings(&self) {
        let (w, h, vol, tr, ro) = {
            let s = &self.state.borrow().settings;
            (
                s.window_width,
                s.window_height,
                s.volume,
                s.show_translation,
                s.show_romanization,
            )
        };
        self.ui.window.set_default_size(w.max(360), h.max(420));
        self.ui.volume.set_value(vol);
        self.apply_volume();
        // The design is dark-only.
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
        self.ui.lyrics.set_display_options(tr, ro);
        if let Some(a) = self
            .ui
            .window
            .lookup_action("shuffle-mode")
            .and_downcast::<gio::SimpleAction>()
        {
            let mode = self.state.borrow().settings.shuffle_mode;
            a.set_state(&shuffle_mode_name(mode).to_variant());
        }
    }

    /// Mutate settings and save soon (debounced).
    pub fn update_settings(&self, f: impl FnOnce(&mut Settings)) {
        f(&mut self.state.borrow_mut().settings);
        if self.save_pending.replace(true) {
            return;
        }
        let w = self.weak();
        glib::timeout_add_local_once(Duration::from_millis(600), move || {
            if let Some(app) = up(&w) {
                app.save_settings_now();
            }
        });
    }

    fn save_settings_now(&self) {
        self.save_pending.set(false);
        let s = self.state.borrow().settings.clone();
        if let Err(e) = s.save(&self.paths.settings) {
            eprintln!("resonance: cannot save settings: {e}");
        }
    }

    pub fn settings(&self) -> Settings {
        self.state.borrow().settings.clone()
    }

    // ------------------------------------------------------------------
    // Library
    // ------------------------------------------------------------------

    pub fn load_library(&self) {
        let cache = library::load_cache(&self.paths.library_cache);
        self.set_library(cache);
        let needs_default = self.state.borrow().settings.music_dirs.is_empty();
        if needs_default
            && let Some(music) = glib::user_special_dir(glib::UserDirectory::Music)
            && music.is_dir()
        {
            self.update_settings(|s| s.music_dirs.push(music));
        }
        self.rescan();
    }

    pub fn rescan(&self) {
        let (dirs, cache) = {
            let mut s = self.state.borrow_mut();
            if s.scanning {
                return;
            }
            s.scanning = true;
            let cache: Vec<Track> = s.library.iter().map(|t| (**t).clone()).collect();
            (s.settings.music_dirs.clone(), cache)
        };
        self.ui.scan_spinner.set_visible(true);
        self.ui.scan_spinner.set_spinning(true);
        let w = self.weak();
        let cache_path = self.paths.library_cache.clone();
        glib::spawn_future_local(async move {
            let tracks = gio::spawn_blocking(move || {
                let tracks = library::scan(&dirs, &cache, |_| {});
                if let Err(e) = library::save_cache(&cache_path, &tracks) {
                    eprintln!("resonance: cannot save library cache: {e}");
                }
                tracks
            })
            .await
            .unwrap_or_default();
            let Some(app) = up(&w) else { return };
            app.state.borrow_mut().scanning = false;
            app.ui.scan_spinner.set_spinning(false);
            app.ui.scan_spinner.set_visible(false);
            let changed = {
                let s = app.state.borrow();
                s.library.len() != tracks.len() || s.library.iter().zip(&tracks).any(|(a, b)| **a != *b)
            };
            if changed {
                app.covers.clear();
                app.set_library(tracks);
            }
        });
    }

    fn set_library(&self, tracks: Vec<Track>) {
        let lib: Vec<Arc<Track>> = tracks.into_iter().map(Arc::new).collect();
        let albums = library::albums(&lib);
        let song_items: Vec<glib::BoxedAnyObject> = lib
            .iter()
            .map(|t| glib::BoxedAnyObject::new(SongItem::new(t.clone())))
            .collect();
        let album_items: Vec<glib::BoxedAnyObject> = albums
            .iter()
            .enumerate()
            .map(|(idx, a)| {
                let first = &lib[a.tracks[0]];
                glib::BoxedAnyObject::new(AlbumItem {
                    idx,
                    key: a.key.clone(),
                    title: a.title.clone(),
                    artist: a.artist.clone(),
                    cover_path: first.path.clone(),
                    search: format!("{} {}", a.title, a.artist).to_lowercase(),
                })
            })
            .collect();
        {
            let mut s = self.state.borrow_mut();
            s.library = lib;
            s.albums = albums;
        }
        let n = self.ui.songs_store.n_items();
        self.ui.songs_store.splice(0, n, &song_items);
        let n = self.ui.albums_store.n_items();
        self.ui.albums_store.splice(0, n, &album_items);
        // Library changed: any open album page is stale.
        self.ui.albums_nav.pop_to_tag("albums");
        self.update_songs_placeholder();
    }

    fn update_songs_placeholder(&self) {
        let total = self.ui.songs_store.n_items();
        let visible = self.ui.songs_sorted.n_items();
        let page = if total == 0 {
            "empty"
        } else if visible == 0 {
            "no-results"
        } else {
            "list"
        };
        self.ui.songs_stack.set_visible_child_name(page);
    }

    pub fn add_music_folder_dialog(&self) {
        let dialog = gtk::FileDialog::builder().title("Add Music Folder").modal(true).build();
        let w = self.weak();
        dialog.select_folder(Some(self.window()), gio::Cancellable::NONE, move |res| {
            let (Some(app), Ok(folder)) = (up(&w), res) else { return };
            if let Some(path) = folder.path() {
                app.add_music_folder(path);
            }
        });
    }

    pub fn add_music_folder(&self, path: PathBuf) {
        let added = {
            let s = &self.state.borrow().settings;
            !s.music_dirs.contains(&path)
        };
        if added {
            self.update_settings(|s| s.music_dirs.push(path));
            self.rescan();
        }
    }

    pub fn remove_music_folder(&self, path: &Path) {
        self.update_settings(|s| s.music_dirs.retain(|d| d != path));
        self.rescan();
    }

    /// Play files/folders from the command line or drag-and-drop.
    pub fn open_paths(&self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let w = self.weak();
        glib::spawn_future_local(async move {
            let tracks = gio::spawn_blocking(move || {
                let mut out = Vec::new();
                for p in paths {
                    if p.is_dir() {
                        out.extend(library::scan(&[p], &[], |_| {}));
                    } else if library::is_audio_file(&p) {
                        out.push(library::read_track(&p));
                    }
                }
                out
            })
            .await
            .unwrap_or_default();
            let Some(app) = up(&w) else { return };
            if tracks.is_empty() {
                app.toast("No playable audio files found");
                return;
            }
            app.play_list(tracks.into_iter().map(Arc::new).collect(), 0);
        });
    }

    // ------------------------------------------------------------------
    // Songs view
    // ------------------------------------------------------------------

    fn setup_songs_view(&self) {
        let factory = gtk::SignalListItemFactory::new();
        let w = self.weak();
        factory.connect_setup(move |_, obj| {
            let Some(item) = obj.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            crate::covers::SONG_ROWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let row = build_song_row();
            if let Some(app) = up(&w) {
                app.attach_track_menu(&row, item);
                if let Some(sw) = song_widgets(&row) {
                    app.ui.compact.register(&sw.album);
                }
            }
            item.set_child(Some(&row));
        });
        let w = self.weak();
        factory.connect_bind(move |_, obj| {
            let (Some(app), Some(item)) = (up(&w), obj.downcast_ref::<gtk::ListItem>()) else {
                return;
            };
            let (Some(row), Some(data)) = (item.child().and_downcast::<gtk::Box>(), item.item()) else {
                return;
            };
            let Some(sw) = song_widgets(&row) else { return };
            crate::covers::SONG_BOUND.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let track = {
                let Some(s) = boxed::<SongItem>(&data) else { return };
                s.track.clone()
            };
            sw.title.set_text(&track.title);
            sw.artist.set_text(&track.artist);
            sw.album.set_text(&track.album);
            sw.time.set_text(&format_time(track.duration_ms));
            app.apply_playing(&row, &track.path);
            app.song_rows.borrow_mut().insert(row.clone(), track.path.clone());
            sw.cover.set(None);
            let bound = data.clone();
            let item_weak = item.downgrade();
            app.covers.load(&track.album_key(), &track.path, 96, move |c| {
                // The row may have been recycled for another song meanwhile.
                if item_weak.upgrade().and_then(|i| i.item()).as_ref() == Some(&bound) {
                    sw.cover.set(c.as_ref().map(|c| &c.texture));
                }
            });
        });
        let w = self.weak();
        factory.connect_unbind(move |_, obj| {
            let (Some(app), Some(item)) = (up(&w), obj.downcast_ref::<gtk::ListItem>()) else {
                return;
            };
            crate::covers::SONG_BOUND.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
            if let Some(row) = item.child().and_downcast::<gtk::Box>() {
                app.song_rows.borrow_mut().remove(&row);
                // Let go of the picture: GTK keeps unbound rows around, and a
                // row that still shows its last cover keeps that texture
                // alive long after the cache evicted it.
                if let Some(sw) = song_widgets(&row) {
                    sw.cover.set(None);
                }
            }
        });
        factory.connect_teardown(|_, _| {
            crate::covers::SONG_ROWS.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        });
        self.ui.songs_view.set_factory(Some(&factory));

        let w = self.weak();
        self.ui.songs_view.connect_activate(move |view, pos| {
            let Some(app) = up(&w) else { return };
            let Some(model) = view.model() else { return };
            let tracks: Vec<Arc<Track>> = (0..model.n_items())
                .filter_map(|i| model.item(i))
                .filter_map(|o| boxed::<SongItem>(&o).map(|s| s.track.clone()))
                .collect();
            app.play_list(tracks, pos as usize);
        });

        let search = self.search.clone();
        self.ui.songs_filter.set_filter_func(move |obj| {
            let q = search.borrow();
            if q.is_empty() {
                return true;
            }
            let Some(s) = boxed::<SongItem>(obj) else {
                return false;
            };
            q.split_whitespace().all(|term| s.hay.contains(term))
        });
    }

    /// Clicking a column header sorts by it; clicking again reverses.
    fn setup_sorting(&self) {
        for i in 0..self.ui.sort_buttons.len() {
            let w = self.weak();
            self.ui.sort_buttons[i].button.connect_clicked(move |_| {
                if let Some(app) = up(&w) {
                    app.sort_songs_by(i);
                }
            });
        }
    }

    fn sort_songs_by(&self, col: usize) {
        let asc = match self.songs_sort.get() {
            Some((c, a)) if c == col => !a,
            _ => true,
        };
        self.songs_sort.set(Some((col, asc)));
        for (i, b) in self.ui.sort_buttons.iter().enumerate() {
            b.show_direction((i == col).then_some(asc));
        }
        self.ui.songs_sorter.set_sort_func(move |a, b| {
            let (Some(x), Some(y)) = (boxed::<SongItem>(a), boxed::<SongItem>(b)) else {
                return gtk::Ordering::Equal;
            };
            let by_album = |x: &SongItem, y: &SongItem| {
                x.k_album
                    .cmp(&y.k_album)
                    .then(x.track.disc_no.cmp(&y.track.disc_no))
                    .then(
                        x.track
                            .track_no
                            .unwrap_or(u32::MAX)
                            .cmp(&y.track.track_no.unwrap_or(u32::MAX)),
                    )
            };
            let ord = match col {
                0 => x.k_title.cmp(&y.k_title),
                1 => x.k_artist.cmp(&y.k_artist).then_with(|| by_album(&x, &y)),
                2 => by_album(&x, &y),
                _ => x.track.duration_ms.cmp(&y.track.duration_ms),
            };
            (if asc { ord } else { ord.reverse() }).into()
        });
    }

    /// Mark `row` (a Songs-list row for the song at `path`) as playing or not.
    fn apply_playing(&self, row: &gtk::Box, path: &Path) {
        let current = self.now_path.borrow().as_deref() == Some(path);
        set_class(row, "playing", current);
        if let Some(sw) = song_widgets(row) {
            sw.eq.set_visible(current && self.playing_flag.get());
        }
    }

    /// The playing song or play state changed: update the bound rows. Their
    /// number is capped by the list view, however far it has been scrolled.
    fn notify_playing(&self) {
        let rows: Vec<(gtk::Box, PathBuf)> = self
            .song_rows
            .borrow()
            .iter()
            .map(|(row, path)| (row.clone(), path.clone()))
            .collect();
        for (row, path) in rows {
            self.apply_playing(&row, &path);
        }
    }

    /// The song or its play state changed: update the marker on the song's row.
    fn sync_playing_flag(&self, playing: bool) {
        if self.playing_flag.replace(playing) != playing {
            self.notify_playing();
            self.update_now_row();
        }
    }

    /// Right-click / long-press menu for a track row.
    fn attach_track_menu(&self, widget: &impl IsA<gtk::Widget>, item: &gtk::ListItem) {
        let item_weak = item.downgrade();
        let w = self.weak();
        let widget_weak = widget.upcast_ref::<gtk::Widget>().downgrade();
        let open = move |x: f64, y: f64| {
            let (Some(app), Some(item), Some(widget)) = (up(&w), item_weak.upgrade(), widget_weak.upgrade()) else {
                return;
            };
            let Some(t) = item.item().and_then(|o| boxed::<SongItem>(&o).map(|s| s.track.clone())) else {
                return;
            };
            *app.ctx_tracks.borrow_mut() = vec![t];
            let menu = gio::Menu::new();
            menu.append(Some("Play"), Some("win.ctx-play"));
            menu.append(Some("Play Next"), Some("win.ctx-play-next"));
            menu.append(Some("Play After"), Some("win.ctx-play-after"));
            menu.append(Some("Add to Queue"), Some("win.ctx-queue"));
            menu.append(Some("Go to Album"), Some("win.ctx-album"));
            let pop = gtk::PopoverMenu::from_model(Some(&menu));
            pop.set_parent(&widget);
            pop.set_has_arrow(false);
            pop.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            pop.connect_closed(|p| {
                let p = p.clone();
                glib::idle_add_local_once(move || p.unparent());
            });
            pop.popup();
        };
        let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        let o = open.clone();
        click.connect_pressed(move |g, _, x, y| {
            g.set_state(gtk::EventSequenceState::Claimed);
            o(x, y);
        });
        widget.add_controller(click);
        let long = gtk::GestureLongPress::new();
        long.set_touch_only(true);
        long.connect_pressed(move |_, x, y| open(x, y));
        widget.add_controller(long);
    }

    // ------------------------------------------------------------------
    // Albums view
    // ------------------------------------------------------------------

    fn setup_albums_view(&self) {
        let factory = gtk::SignalListItemFactory::new();
        let w = self.weak();
        factory.connect_setup(move |_, obj| {
            let Some(item) = obj.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            crate::covers::ALBUM_ROWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let cover = CoverWidget::new(ALBUM_COVER);
            cover.frame.add_css_class("album-cover");
            let play = gtk::Button::builder()
                .icon_name("media-playback-start-symbolic")
                .tooltip_text("Play Album")
                .halign(gtk::Align::End)
                .valign(gtk::Align::End)
                .margin_end(10)
                .margin_bottom(10)
                .build();
            play.add_css_class("circular");
            play.add_css_class("album-play");
            let overlay = gtk::Overlay::new();
            overlay.set_child(Some(&cover.frame));
            overlay.add_overlay(&play);
            overlay.set_halign(gtk::Align::Center);
            overlay.add_css_class("album-art");
            let title = gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(18)
                .build();
            title.add_css_class("album-title");
            let artist = gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(18)
                .build();
            artist.add_css_class("album-artist");
            let card = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(3)
                .halign(gtk::Align::Center)
                .build();
            card.add_css_class("album-card");
            card.append(&overlay);
            card.append(&title);
            card.append(&artist);

            let (item_weak, w2) = (item.downgrade(), w.clone());
            play.connect_clicked(move |_| {
                let idx = item_weak
                    .upgrade()
                    .and_then(|i| i.item())
                    .and_then(|o| boxed::<AlbumItem>(&o).map(|a| a.idx));
                if let (Some(app), Some(idx)) = (up(&w2), idx) {
                    app.play_album(idx);
                }
            });
            item.set_child(Some(&card));
        });
        let w = self.weak();
        factory.connect_bind(move |_, obj| {
            let (Some(app), Some(item)) = (up(&w), obj.downcast_ref::<gtk::ListItem>()) else {
                return;
            };
            let (Some(card), Some(data)) = (item.child().and_downcast::<gtk::Box>(), item.item()) else {
                return;
            };
            let Some(a) = boxed::<AlbumItem>(&data) else { return };
            crate::covers::ALBUM_BOUND.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let overlay = card.first_child().and_downcast::<gtk::Overlay>();
            let title = overlay
                .as_ref()
                .and_then(|o| o.next_sibling())
                .and_downcast::<gtk::Label>();
            let artist = title
                .as_ref()
                .and_then(|t| t.next_sibling())
                .and_downcast::<gtk::Label>();
            if let Some(t) = title {
                t.set_text(&a.title);
                t.set_tooltip_text(Some(&a.title));
            }
            if let Some(t) = artist {
                t.set_text(&a.artist);
            }
            let frame = overlay.and_then(|o| o.child()).and_downcast::<gtk::Box>();
            let Some(frame) = frame else { return };
            let Some(image) = frame.first_child().and_downcast::<gtk::Image>() else {
                return;
            };
            let cover = CoverWidget { frame, image };
            cover.set(None);
            let item_weak = item.downgrade();
            let bound = data.clone();
            app.covers.load(&a.key, &a.cover_path, 256, move |c| {
                // The row may have been recycled for another album meanwhile.
                if item_weak.upgrade().and_then(|i| i.item()).as_ref() == Some(&bound) {
                    cover.set(c.as_ref().map(|c| &c.texture));
                }
            });
        });
        factory.connect_unbind(|_, obj| {
            crate::covers::ALBUM_BOUND.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
            // Let go of the picture (see the songs list): an unbound cell must
            // not keep the last album's cover alive.
            let Some(item) = obj.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let parts = item
                .child()
                .and_downcast::<gtk::Box>()
                .and_then(|card| card.first_child())
                .and_downcast::<gtk::Overlay>()
                .and_then(|o| o.child())
                .and_downcast::<gtk::Box>()
                .and_then(|frame| {
                    let image = frame.first_child().and_downcast::<gtk::Image>()?;
                    Some((frame, image))
                });
            if let Some((frame, image)) = parts {
                CoverWidget { frame, image }.set(None);
            }
        });
        factory.connect_teardown(|_, _| {
            crate::covers::ALBUM_ROWS.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        });
        self.ui.albums_grid.set_factory(Some(&factory));

        let w = self.weak();
        self.ui.albums_grid.connect_activate(move |grid, pos| {
            let (Some(app), Some(model)) = (up(&w), grid.model()) else {
                return;
            };
            if let Some(idx) = model.item(pos).and_then(|o| boxed::<AlbumItem>(&o).map(|a| a.idx)) {
                app.open_album(idx);
            }
        });

        let search = self.search.clone();
        self.ui.albums_filter.set_filter_func(move |obj| {
            let q = search.borrow();
            if q.is_empty() {
                return true;
            }
            boxed::<AlbumItem>(obj).is_some_and(|a| q.split_whitespace().all(|t| a.search.contains(t)))
        });
    }

    /// Play an album from its first song (like the album page's Play button).
    pub fn play_album(&self, idx: usize) {
        let tracks = self.album_tracks(idx);
        if tracks.is_empty() {
            return;
        }
        self.set_shuffle(false);
        self.play_list(tracks, 0);
    }

    fn album_tracks(&self, idx: usize) -> Vec<Arc<Track>> {
        let s = self.state.borrow();
        s.albums
            .get(idx)
            .map(|a| a.tracks.iter().map(|&i| s.library[i].clone()).collect())
            .unwrap_or_default()
    }

    pub fn open_album(&self, idx: usize) {
        let Some(album) = self.state.borrow().albums.get(idx).cloned() else {
            return;
        };
        let tracks = self.album_tracks(idx);
        if tracks.is_empty() {
            return;
        }
        let cover = CoverWidget::new(200);
        {
            let cover_img = cover.image.clone();
            let frame = cover.frame.clone();
            let cw = CoverWidget {
                frame,
                image: cover_img,
            };
            self.covers.load(&album.key, &tracks[0].path, 200, move |c| {
                cw.set(c.as_ref().map(|c| &c.texture))
            });
        }
        let title = gtk::Label::builder().label(&album.title).xalign(0.0).wrap(true).build();
        title.add_css_class("title-1");
        let artist = gtk::Label::builder()
            .label(&album.artist)
            .xalign(0.0)
            .wrap(true)
            .build();
        artist.add_css_class("title-4");
        let total: u64 = tracks.iter().map(|t| t.duration_ms).sum();
        let mut meta = format!("{} songs · {}", tracks.len(), format_time(total));
        if let Some(y) = album.year {
            meta = format!("{y} · {meta}");
        }
        let meta = gtk::Label::builder().label(&meta).xalign(0.0).build();
        meta.add_css_class("dim-label");

        let play = gtk::Button::builder().label("Play").build();
        play.add_css_class("pill");
        play.add_css_class("suggested-action");
        let shuffle = gtk::Button::builder()
            .icon_name("media-playlist-shuffle-symbolic")
            .tooltip_text("Shuffle Album")
            .build();
        let next = gtk::Button::builder().label("Play Next").build();
        let after = gtk::Button::builder().label("Play After").build();
        let queue = gtk::Button::builder()
            .icon_name("list-add-symbolic")
            .tooltip_text("Add to Queue")
            .build();
        for b in [&shuffle, &queue] {
            b.add_css_class("circular");
        }
        next.add_css_class("pill");
        after.add_css_class("pill");
        let buttons = gtk::Box::builder().spacing(8).margin_top(8).build();
        buttons.append(&play);
        buttons.append(&shuffle);
        buttons.append(&next);
        buttons.append(&after);
        buttons.append(&queue);

        let info = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .valign(gtk::Align::End)
            .build();
        info.append(&title);
        info.append(&artist);
        info.append(&meta);
        info.append(&buttons);
        let head = gtk::Box::builder().spacing(24).build();
        head.append(&cover.frame);
        head.append(&info);

        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).build();
        list.add_css_class("boxed-list");
        let multi_disc = tracks.iter().filter_map(|t| t.disc_no).max().unwrap_or(1) > 1;
        for t in &tracks {
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&t.title))
                .activatable(true)
                .build();
            if t.artist != album.artist {
                row.set_subtitle(&glib::markup_escape_text(&t.artist));
            }
            let num = match (multi_disc, t.disc_no, t.track_no) {
                (true, Some(d), Some(n)) => format!("{d}.{n:02}"),
                (_, _, Some(n)) => n.to_string(),
                _ => String::new(),
            };
            let num = gtk::Label::builder().label(&num).width_chars(4).xalign(1.0).build();
            num.add_css_class("dim-label");
            num.add_css_class("numeric");
            row.add_prefix(&num);
            let dur = gtk::Label::new(Some(&format_time(t.duration_ms)));
            dur.add_css_class("dim-label");
            dur.add_css_class("numeric");
            row.add_suffix(&dur);
            list.append(&row);
        }

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(24)
            .margin_top(24)
            .margin_bottom(24)
            .margin_start(12)
            .margin_end(12)
            .build();
        content.append(&head);
        content.append(&list);
        let clamp = adw::Clamp::builder().maximum_size(860).child(&content).build();
        let scroller = gtk::ScrolledWindow::builder()
            .child(&clamp)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let back = gtk::Button::builder()
            .icon_name("go-previous-symbolic")
            .tooltip_text("Back (Alt+←)")
            .halign(gtk::Align::Start)
            .margin_start(6)
            .margin_top(6)
            .build();
        back.add_css_class("flat");
        let page_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        page_box.append(&back);
        page_box.append(&scroller);
        scroller.set_vexpand(true);
        // Stack cover above the album info when the page is narrow.
        let bin = adw::BreakpointBin::builder()
            .width_request(300)
            .height_request(200)
            .child(&page_box)
            .build();
        let stacked =
            adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 560sp").expect("valid breakpoint"));
        stacked.add_setter(&head, "orientation", Some(&gtk::Orientation::Vertical.to_value()));
        stacked.add_setter(&head, "spacing", Some(&16.to_value()));
        stacked.add_setter(&info, "valign", Some(&gtk::Align::Start.to_value()));
        for prop in ["width-request", "height-request"] {
            stacked.add_setter(&cover.frame, prop, Some(&160.to_value()));
        }
        bin.add_breakpoint(stacked);
        let page = adw::NavigationPage::builder().title(&album.title).child(&bin).build();

        let nav = self.ui.albums_nav.clone();
        back.connect_clicked(move |_| {
            nav.pop();
        });
        let w = self.weak();
        let tr = tracks.clone();
        list.connect_row_activated(move |_, row| {
            if let Some(app) = up(&w) {
                app.play_list(tr.clone(), row.index().max(0) as usize);
            }
        });
        let w = self.weak();
        let tr = tracks.clone();
        play.connect_clicked(move |_| {
            if let Some(app) = up(&w) {
                app.set_shuffle(false);
                app.play_list(tr.clone(), 0);
            }
        });
        let w = self.weak();
        let tr = tracks.clone();
        shuffle.connect_clicked(move |_| {
            if let Some(app) = up(&w) {
                app.set_shuffle(true);
                app.play_list_shuffled(tr.clone());
            }
        });
        let w = self.weak();
        let tr = tracks.clone();
        next.connect_clicked(move |_| {
            if let Some(app) = up(&w) {
                app.queue_play_next(tr.clone());
            }
        });
        let w = self.weak();
        let tr = tracks.clone();
        after.connect_clicked(move |_| {
            if let Some(app) = up(&w) {
                app.queue_play_after(tr.clone());
            }
        });
        let w = self.weak();
        queue.connect_clicked(move |_| {
            if let Some(app) = up(&w) {
                app.queue_append(tracks.clone());
            }
        });
        self.ui.stack.set_visible_child_name("albums");
        self.ui.albums_nav.pop_to_tag("albums");
        self.ui.albums_nav.push(&page);
    }

    // ------------------------------------------------------------------
    // Queue view
    // ------------------------------------------------------------------

    fn setup_queue_view(&self) {
        // The song that is playing sits in its own "Now Playing" row above the list.
        let now_row = build_queue_row(false);
        now_row.add_css_class("now");
        now_row.add_css_class("playing");
        self.ui.queue_now.append(&now_row);
        *self.queue_now_row.borrow_mut() = Some(now_row);

        let factory = gtk::SignalListItemFactory::new();
        let w = self.weak();
        factory.connect_setup(move |_, obj| {
            let Some(item) = obj.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            let Some(app) = up(&w) else { return };
            let row = build_queue_row(true);
            let item_weak = item.downgrade();
            let pos_of: Rc<dyn Fn() -> Option<usize>> = Rc::new(move || {
                item_weak
                    .upgrade()
                    .and_then(|i| i.item())
                    .and_then(|o| boxed::<QueueRow>(&o).map(|r| r.pos))
            });
            app.wire_queue_row(&row, pos_of);
            item.set_child(Some(&row));
        });
        let w = self.weak();
        factory.connect_bind(move |_, obj| {
            let (Some(app), Some(item)) = (up(&w), obj.downcast_ref::<gtk::ListItem>()) else {
                return;
            };
            let (Some(row), Some(data)) = (item.child().and_downcast::<gtk::Box>(), item.item()) else {
                return;
            };
            let track = {
                let Some(r) = boxed::<QueueRow>(&data) else { return };
                r.track.clone()
            };
            let item_weak = item.downgrade();
            let bound = data.clone();
            let still_bound: Rc<dyn Fn() -> bool> =
                Rc::new(move || item_weak.upgrade().and_then(|i| i.item()).as_ref() == Some(&bound));
            app.fill_queue_row(&row, &track, false, still_bound);
        });
        // Same as the songs and albums lists: an unbound row must not keep
        // showing (and so holding) the last cover after the cache evicted it.
        factory.connect_unbind(|_, obj| {
            let Some(item) = obj.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            if let Some(row) = item.child().and_downcast::<gtk::Box>()
                && let Some(qw) = queue_widgets(&row)
            {
                qw.cover.set(None);
            }
        });
        self.ui.queue_list.set_factory(Some(&factory));

        let w = self.weak();
        self.ui.queue_list.connect_activate(move |list, pos| {
            let Some(app) = up(&w) else { return };
            let target = list
                .model()
                .and_then(|m| m.item(pos))
                .and_then(|o| boxed::<QueueRow>(&o).map(|r| r.pos));
            if let Some(p) = target {
                app.queue_jump(p);
            }
        });
        let w = self.weak();
        self.ui.queue_clear.connect_clicked(move |_| {
            if let Some(app) = up(&w) {
                app.queue_clear();
            }
        });
        let w = self.weak();
        self.ui.queue_locate.connect_clicked(move |_| {
            if let Some(app) = up(&w) {
                app.ui.queue_list.scroll_to(0, gtk::ListScrollFlags::NONE, None);
            }
        });
        let w = self.weak();
        self.ui.queue_history.connect_toggled(move |_| {
            if let Some(app) = up(&w) {
                app.queue_follow();
            }
        });
    }

    /// Fill a queue row widget from a song.
    fn fill_queue_row(&self, row: &gtk::Box, track: &Arc<Track>, current: bool, still_bound: Rc<dyn Fn() -> bool>) {
        let Some(qw) = queue_widgets(row) else { return };
        qw.title.set_text(&track.title);
        qw.artist.set_text(&format!("{} — {}", track.artist, track.album));
        qw.time.set_text(&format_time(track.duration_ms));
        set_class(row, "playing", current);
        qw.eq.set_visible(current && self.playing_flag.get());
        qw.cover.set(None);
        self.covers.load(&track.album_key(), &track.path, 96, move |c| {
            if still_bound() {
                qw.cover.set(c.as_ref().map(|c| &c.texture));
            }
        });
    }

    /// Row actions (move up/down, remove) and drag-to-reorder.
    fn wire_queue_row(&self, row: &gtk::Box, pos_of: Rc<dyn Fn() -> Option<usize>>) {
        if let Some(actions) = row.last_child().and_downcast::<gtk::Box>() {
            let buttons: Vec<gtk::Button> = std::iter::successors(actions.first_child(), |c| c.next_sibling())
                .filter_map(|c| c.downcast::<gtk::Button>().ok())
                .collect();
            if let [up_b, down_b, rm_b] = buttons.as_slice() {
                let (w, p) = (self.weak(), pos_of.clone());
                up_b.connect_clicked(move |_| {
                    if let (Some(app), Some(pos)) = (up(&w), p())
                        && pos > 0
                    {
                        app.queue_move(pos, pos - 1);
                    }
                });
                let (w, p) = (self.weak(), pos_of.clone());
                down_b.connect_clicked(move |_| {
                    if let (Some(app), Some(pos)) = (up(&w), p()) {
                        app.queue_move(pos, pos + 1);
                    }
                });
                let (w, p) = (self.weak(), pos_of.clone());
                rm_b.connect_clicked(move |_| {
                    if let (Some(app), Some(pos)) = (up(&w), p()) {
                        app.queue_remove(pos);
                    }
                });
            }
        }

        // Drag a row onto another to move it there.
        let drag = gtk::DragSource::builder().actions(gdk::DragAction::MOVE).build();
        let p = pos_of.clone();
        drag.connect_prepare(move |_, _, _| p().map(|pos| gdk::ContentProvider::for_value(&(pos as u32).to_value())));
        let row_weak = row.downgrade();
        drag.connect_drag_begin(move |src, _| {
            if let Some(r) = row_weak.upgrade() {
                src.set_icon(Some(&gtk::WidgetPaintable::new(Some(&r))), 24, 24);
                r.add_css_class("dragging");
            }
        });
        let row_weak = row.downgrade();
        drag.connect_drag_end(move |_, _, _| {
            if let Some(r) = row_weak.upgrade() {
                r.remove_css_class("dragging");
            }
        });
        row.add_controller(drag);

        let target = gtk::DropTarget::new(u32::static_type(), gdk::DragAction::MOVE);
        let row_weak = row.downgrade();
        target.connect_enter(move |_, _, _| {
            if let Some(r) = row_weak.upgrade() {
                r.add_css_class("drop-hover");
            }
            gdk::DragAction::MOVE
        });
        let row_weak = row.downgrade();
        target.connect_leave(move |_| {
            if let Some(r) = row_weak.upgrade() {
                r.remove_css_class("drop-hover");
            }
        });
        let (w, row_weak) = (self.weak(), row.downgrade());
        target.connect_drop(move |_, value, _, _| {
            if let Some(r) = row_weak.upgrade() {
                r.remove_css_class("drop-hover");
            }
            match (up(&w), value.get::<u32>(), pos_of()) {
                (Some(app), Ok(from), Some(to)) if from as usize != to => {
                    app.queue_move(from as usize, to);
                    true
                }
                _ => false,
            }
        });
        row.add_controller(target);
    }

    /// Rebuild the queue list (structure changed: songs added, removed,
    /// moved, shuffled). Moving to another song only needs `queue_follow`.
    fn refresh_queue(&self) {
        let rows: Vec<glib::BoxedAnyObject> = {
            let s = self.state.borrow();
            s.queue
                .iter()
                .enumerate()
                .map(|(pos, t)| glib::BoxedAnyObject::new(QueueRow { pos, track: t.clone() }))
                .collect()
        };
        let n = self.ui.queue_store.n_items();
        self.ui.queue_store.splice(0, n, &rows);
        self.queue_follow();
    }

    /// The current song changed: move the "Up Next" window, update the
    /// "Now Playing" row and the counts. O(queue length), no widget rebuild.
    fn queue_follow(&self) {
        let (cur, len, total_ms, rest_ms, track) = {
            let s = self.state.borrow();
            let cur = s.queue.position();
            let total: u64 = s.queue.iter().map(|t| t.duration_ms).sum();
            let rest: u64 = cur.map_or(0, |p| s.queue.iter().skip(p + 1).map(|t| t.duration_ms).sum());
            (cur, s.queue.len(), total, rest, s.queue.current().cloned())
        };
        let _ = track;
        let history = self.ui.queue_history.is_active();
        let slice = &self.ui.queue_slice;
        match (cur, history) {
            (Some(p), true) => {
                slice.set_offset(0);
                slice.set_size(p as u32);
            }
            (Some(p), false) => {
                slice.set_offset(p as u32 + 1);
                slice.set_size(ui::QUEUE_SLICE_MAX);
            }
            (None, _) => {
                slice.set_offset(0);
                slice.set_size(if history { 0 } else { ui::QUEUE_SLICE_MAX });
            }
        }
        let plural = |n: usize| if n == 1 { "song" } else { "songs" };
        self.ui
            .queue_summary
            .set_text(&format!("{len} {} · {}", plural(len), human_duration(total_ms)));
        let title = match (cur, history) {
            (Some(p), true) => format!("Played Earlier · {p} {}", plural(p)),
            (Some(p), false) => {
                let rest = len - p - 1;
                format!("Up Next · {rest} {} · {}", plural(rest), human_duration(rest_ms))
            }
            (None, _) => "Up Next".to_string(),
        };
        self.ui.queue_up_title.set_text(&title);
        self.ui
            .queue_stack
            .set_visible_child_name(if len == 0 { "empty" } else { "list" });
        self.update_now_row();
    }

    fn update_now_row(&self) {
        let Some(row) = self.queue_now_row.borrow().clone() else {
            return;
        };
        match self.current_track() {
            Some(t) => {
                self.fill_queue_row(&row, &t, true, Rc::new(|| true));
                row.set_visible(true);
            }
            None => row.set_visible(false),
        }
    }

    // ------------------------------------------------------------------
    // Queue operations
    // ------------------------------------------------------------------

    pub fn play_list(&self, tracks: Vec<Arc<Track>>, start: usize) {
        if tracks.is_empty() {
            return;
        }
        let first = {
            let mut s = self.state.borrow_mut();
            s.queue.set_tracks(tracks, Some(start));
            s.queue.current().cloned()
        };
        if let Some(t) = first {
            self.start_track(t);
        }
        self.refresh_queue();
    }

    /// Replace the queue with `tracks` in shuffled order, starting anywhere.
    pub fn play_list_shuffled(&self, tracks: Vec<Arc<Track>>) {
        let first = {
            let mut s = self.state.borrow_mut();
            s.queue.set_shuffle(true);
            s.queue.set_tracks(tracks, None);
            s.queue.current().cloned()
        };
        if let Some(t) = first {
            self.start_track(t);
        }
        self.refresh_queue();
        self.update_transport();
    }

    pub fn queue_play_next(&self, tracks: Vec<Arc<Track>>) {
        let n = tracks.len();
        let was_empty = {
            let mut s = self.state.borrow_mut();
            let empty = s.queue.is_empty();
            s.queue.play_next(tracks);
            empty
        };
        self.after_queue_edit(was_empty);
        self.toast(&format!("{n} {} will play next", if n == 1 { "song" } else { "songs" }));
    }

    pub fn queue_play_after(&self, tracks: Vec<Arc<Track>>) {
        let n = tracks.len();
        let was_empty = {
            let mut s = self.state.borrow_mut();
            let empty = s.queue.is_empty();
            s.queue.play_after(tracks);
            empty
        };
        self.after_queue_edit(was_empty);
        self.toast(&format!(
            "{n} {} added after the current Play After sequence",
            if n == 1 { "song" } else { "songs" }
        ));
    }

    pub fn queue_append(&self, tracks: Vec<Arc<Track>>) {
        let n = tracks.len();
        let was_empty = {
            let mut s = self.state.borrow_mut();
            let empty = s.queue.is_empty();
            s.queue.append(tracks);
            empty
        };
        self.after_queue_edit(was_empty);
        self.toast(&format!(
            "Added {n} {} to the queue",
            if n == 1 { "song" } else { "songs" }
        ));
    }

    fn after_queue_edit(&self, was_empty: bool) {
        if was_empty {
            let t = self.state.borrow().queue.current().cloned();
            if let Some(t) = t {
                self.start_track(t);
            }
        }
        self.update_next_uri();
        self.refresh_queue();
        self.update_transport();
    }

    pub fn queue_remove(&self, pos: usize) {
        let (was_current, next) = {
            let mut s = self.state.borrow_mut();
            let was = s.queue.remove(pos);
            (was, s.queue.current().cloned())
        };
        if was_current {
            let playing = self.state.borrow().play_state == PlayState::Playing;
            match next {
                Some(t) if playing => self.start_track(t),
                Some(_) => self.stop(),
                None => self.stop(),
            }
            self.update_now_playing_info();
        }
        self.update_next_uri();
        self.refresh_queue();
        self.update_transport();
    }

    pub fn queue_move(&self, from: usize, to: usize) {
        self.state.borrow_mut().queue.move_item(from, to);
        self.update_next_uri();
        self.refresh_queue();
    }

    pub fn queue_jump(&self, pos: usize) {
        let t = self.state.borrow_mut().queue.jump(pos);
        if let Some(t) = t {
            self.start_track(t);
        }
    }

    pub fn queue_clear(&self) {
        self.state.borrow_mut().queue.clear();
        self.stop();
        self.refresh_queue();
        self.update_now_playing_info();
        self.update_transport();
    }

    // ------------------------------------------------------------------
    // Transport
    // ------------------------------------------------------------------

    /// Load and play `track` (must be the queue's current track).
    fn start_track(&self, track: Arc<Track>) {
        self.player.load(&track.uri());
        self.player.play();
        self.on_track_changed(track);
    }

    /// Update everything that depends on the current track.
    fn on_track_changed(&self, track: Arc<Track>) {
        debug_event(&format!(
            "track changed: {}",
            track
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        ));
        {
            let mut s = self.state.borrow_mut();
            s.duration_ms = track.duration_ms;
            s.position_ms = 0;
            s.seek_pending = None;
            s.last_label_sec = None;
        }
        let now_us = glib::monotonic_time();
        self.skipping
            .set(is_skipping(self.last_track_change_us.replace(now_us), now_us));
        self.track_serial.set(self.track_serial.get() + 1);
        self.now_path.replace(Some(track.path.clone()));
        self.notify_playing();
        self.update_next_uri();
        self.update_now_playing_info();
        self.load_lyrics(track.clone());
        self.host.broadcast(
            Permission::PlaybackEvents,
            "track_changed",
            json!({ "track": TrackInfo::from(&*track) }),
        );
        let t = track.clone();
        self.when_settled(move |app| app.mpris_metadata(&t));
        self.queue_follow();
        self.update_transport();
    }

    fn update_next_uri(&self) {
        let next = {
            let s = self.state.borrow();
            if s.settings.gapless {
                s.queue.peek_next().map(|t| t.uri())
            } else {
                None
            }
        };
        self.player.set_next_uri(next);
    }

    pub fn current_track(&self) -> Option<Arc<Track>> {
        self.state.borrow().queue.current().cloned()
    }

    pub fn toggle_play(&self) {
        match self.state.borrow().play_state {
            PlayState::Playing => {
                self.player.pause();
                return;
            }
            PlayState::Paused if self.player.has_media() => {
                self.player.play();
                return;
            }
            _ => {}
        }
        self.play();
    }

    pub fn play(&self) {
        let st = self.state.borrow().play_state;
        if st == PlayState::Playing {
            return;
        }
        if st == PlayState::Paused && self.player.has_media() {
            self.player.play();
            return;
        }
        if let Some(t) = self.current_track() {
            self.start_track(t);
            return;
        }
        // Nothing queued: play the whole library.
        let lib = self.state.borrow().library.clone();
        if lib.is_empty() {
            self.toast("Add a music folder to start listening");
            return;
        }
        if self.state.borrow().queue.shuffle() {
            self.play_list_shuffled(lib);
        } else {
            self.play_list(lib, 0);
        }
    }

    pub fn pause(&self) {
        if self.state.borrow().play_state == PlayState::Playing {
            self.player.pause();
        }
    }

    pub fn stop(&self) {
        self.player.stop();
        {
            let mut s = self.state.borrow_mut();
            s.play_state = PlayState::Stopped;
            s.position_ms = 0;
            s.last_label_sec = None;
        }
        self.ui.seek.set_value(0.0);
        self.update_transport();
        self.broadcast_state();
    }

    pub fn next(&self) {
        let next = self.state.borrow_mut().queue.advance(false);
        match next {
            Some(t) => self.start_track(t),
            None => self.toast("End of queue"),
        }
    }

    pub fn previous(&self) {
        let pos = self.player.position_ms().unwrap_or(0);
        let at_start =
            self.state.borrow().queue.position() == Some(0) && self.state.borrow().queue.repeat() != RepeatMode::All;
        if pos > RESTART_THRESHOLD_MS || at_start {
            self.seek_to(0);
            return;
        }
        let prev = self.state.borrow_mut().queue.previous();
        if let Some(t) = prev {
            self.start_track(t);
        }
    }

    pub fn seek_to(&self, ms: u64) {
        let dur = self.state.borrow().duration_ms;
        let ms = if dur > 0 { ms.min(dur.saturating_sub(250)) } else { ms };
        if self.state.borrow().play_state == PlayState::Stopped {
            return;
        }
        if self.player.seek(ms) {
            {
                let mut s = self.state.borrow_mut();
                s.position_ms = ms;
                s.last_label_sec = None;
            }
            self.ui.seek.set_value(ms as f64);
            self.ui.elapsed.set_text(&format_time(ms));
            self.ui.lyrics.update(ms);
            self.mpris(move |p| async move {
                p.set_position(mpris_server::Time::from_millis(ms as i64));
                let _ = p.seeked(mpris_server::Time::from_millis(ms as i64)).await;
            });
            self.broadcast_state();
        }
    }

    pub fn seek_relative(&self, delta: i64) {
        let pos = self.player.position_ms().unwrap_or(0) as i64;
        self.seek_to((pos + delta).max(0) as u64);
    }

    /// Debounced seek from dragging the progress bar.
    fn request_seek(&self, ms: u64) {
        self.state.borrow_mut().seek_pending = Some(ms);
        if let Some(id) = self.seek_timer.borrow_mut().take() {
            id.remove();
        }
        let w = self.weak();
        let id = glib::timeout_add_local_once(Duration::from_millis(70), move || {
            if let Some(app) = up(&w) {
                app.seek_timer.borrow_mut().take();
                let target = app.state.borrow_mut().seek_pending.take();
                if let Some(ms) = target {
                    app.seek_to(ms);
                }
            }
        });
        *self.seek_timer.borrow_mut() = Some(id);
    }

    pub fn set_volume(&self, v: f64) {
        self.ui.volume.set_value(v.clamp(0.0, 1.0)); // triggers apply_volume
    }

    pub fn change_volume(&self, delta: f64) {
        let v = self.ui.volume.value() + delta;
        if self.state.borrow().settings.muted {
            self.toggle_mute();
        }
        self.set_volume(v);
    }

    pub fn toggle_mute(&self) {
        self.update_settings(|s| s.muted = !s.muted);
        self.apply_volume();
    }

    fn apply_volume(&self) {
        let v = self.ui.volume.value();
        let muted = self.state.borrow().settings.muted;
        self.player.set_volume(v, muted);
        let icon = if muted || v <= 0.0 {
            "audio-volume-muted-symbolic"
        } else if v < 0.34 {
            "audio-volume-low-symbolic"
        } else if v < 0.67 {
            "audio-volume-medium-symbolic"
        } else {
            "audio-volume-high-symbolic"
        };
        self.ui.mute_button.set_icon_name(icon);
        self.ui
            .mute_button
            .set_tooltip_text(Some(if muted { "Unmute (M)" } else { "Mute (M)" }));
        self.mpris(move |p| async move {
            let _ = p.set_volume(if muted { 0.0 } else { v }).await;
        });
    }

    pub fn set_shuffle(&self, on: bool) {
        if self.state.borrow().queue.shuffle() == on {
            return;
        }
        self.state.borrow_mut().queue.set_shuffle(on);
        self.update_settings(|s| s.shuffle = on);
        self.update_next_uri();
        self.refresh_queue();
        self.update_transport();
        self.mpris(move |p| async move {
            let _ = p.set_shuffle(on).await;
        });
    }

    pub fn set_shuffle_mode(&self, mode: ShuffleMode) {
        self.state.borrow_mut().queue.set_shuffle_mode(mode);
        self.update_settings(|s| s.shuffle_mode = mode);
        if let Some(a) = self
            .ui
            .window
            .lookup_action("shuffle-mode")
            .and_downcast::<gio::SimpleAction>()
        {
            a.set_state(&shuffle_mode_name(mode).to_variant());
        }
        self.update_next_uri();
        self.refresh_queue();
    }

    pub fn set_repeat(&self, r: RepeatMode) {
        self.state.borrow_mut().queue.set_repeat(r);
        self.update_settings(|s| s.repeat = r);
        self.update_next_uri();
        self.update_transport();
        let ls = match r {
            RepeatMode::Off => mpris_server::LoopStatus::None,
            RepeatMode::All => mpris_server::LoopStatus::Playlist,
            RepeatMode::One => mpris_server::LoopStatus::Track,
        };
        self.mpris(move |p| async move {
            let _ = p.set_loop_status(ls).await;
        });
    }

    pub fn cycle_repeat(&self) {
        let r = self.state.borrow().queue.repeat().cycle();
        self.set_repeat(r);
        self.toast(match r {
            RepeatMode::Off => "Repeat off",
            RepeatMode::All => "Repeat all",
            RepeatMode::One => "Repeat one",
        });
    }

    fn on_player_event(&self, ev: PlayerEvent) {
        match ev {
            PlayerEvent::State(st) => {
                let changed = {
                    let mut s = self.state.borrow_mut();
                    let changed = s.play_state != st;
                    s.play_state = st;
                    if st == PlayState::Playing {
                        s.error_streak = 0;
                    }
                    changed
                };
                if changed {
                    if st == PlayState::Paused {
                        let (pending, dur) = {
                            let s = self.state.borrow();
                            (s.seek_pending, s.duration_ms)
                        };
                        self.refresh_position(pending, dur);
                    }
                    self.update_transport();
                    self.broadcast_state();
                }
            }
            PlayerEvent::Spectrum(bands) => {
                let pos = self.state.borrow().position_ms;
                let bands: Vec<f64> = bands.iter().map(|&b| (b as f64 * 1000.0).round() / 1000.0).collect();
                self.host.broadcast(
                    Permission::AudioSpectrum,
                    "audio.spectrum",
                    json!({ "bands": bands, "position_ms": pos }),
                );
            }
            PlayerEvent::DurationChanged => {
                if let Some(d) = self.player.duration_ms() {
                    self.state.borrow_mut().duration_ms = d;
                }
            }
            PlayerEvent::GaplessAdvanced => {
                debug_event("gapless advance");
                let t = self.state.borrow_mut().queue.advance(true);
                if let Some(t) = t {
                    self.on_track_changed(t);
                }
            }
            PlayerEvent::Eos => {
                debug_event("end of stream");
                let t = self.state.borrow_mut().queue.advance(true);
                match t {
                    Some(t) => self.start_track(t),
                    None => {
                        // End of queue: rewind to the start, stopped.
                        self.state.borrow_mut().queue.jump(0);
                        self.stop();
                        self.queue_follow();
                        self.update_now_playing_info();
                    }
                }
            }
            PlayerEvent::Error(msg) => {
                let (name, streak, len) = {
                    let mut s = self.state.borrow_mut();
                    s.error_streak += 1;
                    s.play_state = PlayState::Stopped;
                    (
                        s.queue.current().map(|t| t.title.clone()).unwrap_or_default(),
                        s.error_streak,
                        s.queue.len(),
                    )
                };
                self.toast(&format!("Can't play “{name}”: {msg}"));
                if streak < len {
                    let next = self.state.borrow_mut().queue.advance(false);
                    if let Some(t) = next {
                        self.start_track(t);
                        return;
                    }
                }
                self.stop();
            }
        }
    }

    fn broadcast_state(&self) {
        let (st, pos) = {
            let s = self.state.borrow();
            (s.play_state, s.position_ms)
        };
        let name = match st {
            PlayState::Playing => "playing",
            PlayState::Paused => "paused",
            PlayState::Stopped => "stopped",
        };
        self.host.broadcast(
            Permission::PlaybackEvents,
            "playback_state",
            json!({ "state": name, "position_ms": pos }),
        );
        let status = match st {
            PlayState::Playing => mpris_server::PlaybackStatus::Playing,
            PlayState::Paused => mpris_server::PlaybackStatus::Paused,
            PlayState::Stopped => mpris_server::PlaybackStatus::Stopped,
        };
        self.mpris(move |p| async move {
            let _ = p.set_playback_status(status).await;
        });
    }

    fn tick(&self) {
        let (st, pending, dur) = {
            let s = self.state.borrow();
            (s.play_state, s.seek_pending, s.duration_ms)
        };
        if st != PlayState::Playing && pending.is_none() {
            return;
        }
        self.refresh_position(pending, dur);
    }

    fn refresh_position(&self, pending: Option<u64>, dur: u64) {
        let pos = pending.or_else(|| self.player.position_ms()).unwrap_or(0);
        let dur = if dur == 0 {
            self.player.duration_ms().unwrap_or(0)
        } else {
            dur
        };
        let sec = pos / 1000;
        let update_labels = {
            let mut s = self.state.borrow_mut();
            if pending.is_none() {
                s.position_ms = pos;
            }
            s.duration_ms = dur;
            let changed = s.last_label_sec != Some(sec);
            s.last_label_sec = Some(sec);
            changed
        };
        if pending.is_none() {
            let adj = self.ui.seek.adjustment();
            if (adj.upper() - dur as f64).abs() > 0.5 {
                adj.set_upper(dur.max(1) as f64);
            }
            self.ui.seek.set_value(pos as f64);
        }
        if update_labels {
            self.ui.elapsed.set_text(&format_time(pos));
            self.ui.duration.set_text(&format_time(dur));
        }
        self.ui.lyrics.update(pos);
        if let Some(p) = self.mpris.borrow().as_ref() {
            p.set_position(mpris_server::Time::from_millis(pos as i64));
        }
    }

    fn update_transport(&self) {
        let (st, shuffle, repeat, has_queue) = {
            let s = self.state.borrow();
            (s.play_state, s.queue.shuffle(), s.queue.repeat(), !s.queue.is_empty())
        };
        let playing = st == PlayState::Playing;
        self.ui.play_button.set_icon_name(if playing {
            "media-playback-pause-symbolic"
        } else {
            "media-playback-start-symbolic"
        });
        self.ui
            .play_button
            .set_tooltip_text(Some(if playing { "Pause (Space)" } else { "Play (Space)" }));
        if self.ui.shuffle_button.is_active() != shuffle {
            self.ui.shuffle_button.set_active(shuffle);
        }
        let (icon, tip, on) = match repeat {
            RepeatMode::Off => ("media-playlist-repeat-symbolic", "Repeat: Off (Ctrl+R)", false),
            RepeatMode::All => ("media-playlist-repeat-symbolic", "Repeat: All (Ctrl+R)", true),
            RepeatMode::One => ("media-playlist-repeat-song-symbolic", "Repeat: One (Ctrl+R)", true),
        };
        self.ui.repeat_button.set_icon_name(icon);
        self.ui.repeat_button.set_tooltip_text(Some(tip));
        if on {
            self.ui.repeat_button.add_css_class("on")
        } else {
            self.ui.repeat_button.remove_css_class("on")
        }
        self.ui.prev_button.set_sensitive(has_queue);
        self.ui.next_button.set_sensitive(has_queue);
        self.ui.lyrics.set_playing(playing);
        self.sync_playing_flag(playing);
        self.ui.seek.set_sensitive(st != PlayState::Stopped);
        if st == PlayState::Stopped {
            self.ui.elapsed.set_text("0:00");
        }
    }

    /// Run `work` now, or - while songs are being skipped quickly - once the current song has
    /// stayed current for a moment. Skipped songs are never worked on.
    fn when_settled(&self, work: impl FnOnce(&App) + 'static) {
        if !self.skipping.get() {
            work(self);
            return;
        }
        let (serial, w) = (self.track_serial.get(), self.weak());
        glib::timeout_add_local_once(Duration::from_millis(SKIP_SETTLE_MS), move || {
            if let Some(app) = up(&w)
                && app.track_serial.get() == serial
            {
                work(&app);
            }
        });
    }

    fn update_now_playing_info(&self) {
        let track = self.current_track();
        let Some(t) = track else {
            self.ui.bar_title.set_text("Not playing");
            self.ui.bar_artist.set_text("");
            self.ui.bar_cover.set(None);
            self.ui.np_stack.set_visible_child_name("nothing");
            self.ui.window.set_title(Some("Resonance"));
            self.ui.duration.set_text("0:00");
            self.ui.format_badge.set_visible(false);
            self.ui.info_button.set_sensitive(false);
            *self.audio_info.borrow_mut() = None;
            self.accent.set_palette(None);
            self.ui.glow.set_cover(None, &[]);
            self.now_path.borrow_mut().take();
            self.notify_playing();
            return;
        };
        self.ui.bar_title.set_text(&t.title);
        self.ui.bar_artist.set_text(&t.artist);
        self.ui.np_title.set_text(&t.title);
        self.ui.np_artist.set_text(&format!("{} — {}", t.artist, t.album));
        self.ui.np_stack.set_visible_child_name("playing");
        self.ui.window.set_title(Some(&format!("{} — {}", t.title, t.artist)));
        self.ui.duration.set_text(&format_time(t.duration_ms));
        self.ui.seek.adjustment().set_upper(t.duration_ms.max(1) as f64);
        self.ui.info_button.set_sensitive(true);
        *self.audio_info.borrow_mut() = None;
        self.ui.format_badge.set_visible(false);
        self.when_settled(move |app| app.load_cover_and_info(&t));
    }

    /// Decode the cover (for the bar, the page and the glow) and read the file's details.
    fn load_cover_and_info(&self, t: &Arc<Track>) {
        let key = t.album_key();
        let serial = self.track_serial.get();
        let w = self.weak();
        self.covers.load(&key, &t.path, 128, move |c| {
            if let Some(app) = up(&w)
                && app.track_serial.get() == serial
            {
                app.ui.bar_cover.set(c.as_ref().map(|c| &c.texture));
            }
        });
        let w = self.weak();
        self.covers.load(&key, &t.path, 440, move |c| {
            if let Some(app) = up(&w)
                && app.track_serial.get() == serial
            {
                app.ui.np_cover.set(c.as_ref().map(|c| &c.texture));
                // One accent for the whole interface, and the lyrics glow,
                // both taken from this cover.
                app.accent.set_palette(c.as_ref().map(|c| &c.palette));
                match &c {
                    Some(c) => app.ui.glow.set_cover(c.glow.clone(), &c.palette.colors),
                    None => app.ui.glow.set_cover(None, &[]),
                }
            }
        });
        self.load_audio_info(t);
    }

    /// Read the file's technical info off the main thread and show the badge.
    fn load_audio_info(&self, t: &Arc<Track>) {
        *self.audio_info.borrow_mut() = None;
        self.ui.format_badge.set_visible(false);
        let (serial, path) = (self.track_serial.get(), t.path.clone());
        let w = self.weak();
        glib::spawn_future_local(async move {
            let info = gio::spawn_blocking(move || audioinfo::read(&path)).await.ok();
            let (Some(app), Some(info)) = (up(&w), info) else {
                return;
            };
            if app.track_serial.get() != serial {
                return;
            }
            let badge = info.badge();
            if let Some(label) = app.ui.format_badge.child().and_downcast::<gtk::Label>() {
                label.set_text(&badge);
            } else {
                app.ui.format_badge.set_label(&badge);
            }
            set_class(&app.ui.format_badge, "hires", info.is_hires());
            app.ui.format_badge.set_visible(!badge.is_empty());
            *app.audio_info.borrow_mut() = Some(info);
        });
    }

    /// Audio details for the current song (read now if still loading).
    pub fn current_audio_info(&self) -> Option<AudioInfo> {
        if let Some(i) = self.audio_info.borrow().clone() {
            return Some(i);
        }
        self.current_track().map(|t| audioinfo::read(&t.path))
    }

    // ------------------------------------------------------------------
    // Lyrics
    // ------------------------------------------------------------------

    fn load_lyrics(&self, track: Arc<Track>) {
        let token = {
            let mut s = self.state.borrow_mut();
            s.lyrics_token += 1;
            s.lyrics_base = None;
            s.lyrics_source.clear();
            s.lyrics_token
        };
        self.ui.lyrics.show_loading();
        self.ui.np_source.set_text("");
        self.update_offset_label();
        self.when_settled(move |app| app.search_lyrics(track, token));
    }

    /// Look for the song's lyrics (next to the file, in its tags, or through a plugin).
    fn search_lyrics(&self, track: Arc<Track>, token: u64) {
        let w = self.weak();
        let host = self.host.clone();
        glib::spawn_future_local(async move {
            let path = track.path.clone();
            let mut found = gio::spawn_blocking(move || find_local_lyrics(&path))
                .await
                .ok()
                .flatten();
            if found.is_none()
                && let Some((content, fmt, name)) = host.fetch_lyrics(TrackInfo::from(&*track)).await
            {
                let hint = fmt.as_deref().and_then(LyricsFormat::from_name);
                found = lyrics::parse(&content, hint).ok().map(|l| (l, format!("from {name}")));
            }
            let Some(app) = up(&w) else { return };
            if app.state.borrow().lyrics_token != token {
                return;
            }
            match found {
                Some((l, source)) => {
                    {
                        let mut s = app.state.borrow_mut();
                        s.lyrics_base = Some(l);
                        s.lyrics_source = source;
                    }
                    app.apply_lyrics();
                }
                None => {
                    app.ui.lyrics.show_status(
                        "No Lyrics",
                        "Put a .ttml, .lrc, .elrc, .srt or .txt file with the same name next to the song, embed lyrics in its tags, or enable a lyrics plugin.",
                    );
                }
            }
        });
    }

    /// Show the current lyrics with the per-track offset applied.
    fn apply_lyrics(&self) {
        debug_event("lyrics applied");
        let (lyrics, source) = {
            let s = self.state.borrow();
            let Some(base) = s.lyrics_base.clone() else { return };
            let offset = s
                .queue
                .current()
                .and_then(|t| s.settings.lyrics_offsets.get(&*t.path.to_string_lossy()).copied())
                .unwrap_or(0);
            let mut l = base;
            if offset != 0 {
                l.shift(offset);
            }
            // Music-note lines for the intro, long breaks and the outro.
            l.insert_instrumentals(s.queue.current().map(|t| t.duration_ms).filter(|&d| d > 0));
            (l, s.lyrics_source.clone())
        };
        let mut desc = format!("{} · {}", lyrics.format, source);
        if lyrics.synced && lyrics.has_word_timing() {
            desc.push_str(" · word-synced");
        } else if !lyrics.synced {
            desc.push_str(" · not synced");
        }
        self.ui.np_source.set_text(&desc);
        self.ui.lyrics.set_lyrics(lyrics);
        let pos = self.state.borrow().position_ms;
        self.ui.lyrics.update(pos);
        self.update_offset_label();
    }

    pub fn shift_lyrics(&self, delta: Option<i64>) {
        let Some(t) = self.current_track() else { return };
        let synced = self.state.borrow().lyrics_base.as_ref().is_some_and(|l| l.synced);
        if !synced {
            return;
        }
        let key = t.path.to_string_lossy().into_owned();
        self.update_settings(|s| {
            let cur = s.lyrics_offsets.get(&key).copied().unwrap_or(0);
            let new = delta.map(|d| cur + d).unwrap_or(0);
            if new == 0 {
                s.lyrics_offsets.remove(&key);
            } else {
                s.lyrics_offsets.insert(key.clone(), new);
            }
        });
        self.apply_lyrics();
    }

    fn update_offset_label(&self) {
        let s = self.state.borrow();
        let synced = s.lyrics_base.as_ref().is_some_and(|l| l.synced);
        let off = s
            .queue
            .current()
            .and_then(|t| s.settings.lyrics_offsets.get(&*t.path.to_string_lossy()).copied())
            .unwrap_or(0);
        self.ui.np_offset.set_text(&format!(
            "Sync {}{:.2} s",
            if off >= 0 { "+" } else { "−" },
            off.abs() as f64 / 1000.0
        ));
        for b in [
            &self.ui.np_offset_minus,
            &self.ui.np_offset_plus,
            &self.ui.np_offset_reset,
        ] {
            b.set_sensitive(synced);
        }
        self.ui.np_offset_reset.set_sensitive(synced && off != 0);
    }

    pub fn set_lyrics_display(&self, translation: bool, romanization: bool) {
        self.update_settings(|s| {
            s.show_translation = translation;
            s.show_romanization = romanization;
        });
        self.ui.lyrics.set_display_options(translation, romanization);
        let pos = self.state.borrow().position_ms;
        self.ui.lyrics.update(pos);
    }

    pub fn set_gapless(&self, on: bool) {
        self.update_settings(|s| s.gapless = on);
        self.update_next_uri();
    }

    // ------------------------------------------------------------------
    // Wiring
    // ------------------------------------------------------------------

    fn setup_player_bar(&self) {
        let ui = &self.ui;
        let w = self.weak();
        ui.play_button.connect_clicked(move |_| {
            if let Some(a) = up(&w) {
                a.toggle_play();
            }
        });
        let w = self.weak();
        ui.next_button.connect_clicked(move |_| {
            if let Some(a) = up(&w) {
                a.next();
            }
        });
        let w = self.weak();
        ui.prev_button.connect_clicked(move |_| {
            if let Some(a) = up(&w) {
                a.previous();
            }
        });
        let w = self.weak();
        ui.shuffle_button.connect_toggled(move |b| {
            if let Some(a) = up(&w) {
                a.set_shuffle(b.is_active());
            }
        });
        let w = self.weak();
        ui.repeat_button.connect_clicked(move |_| {
            if let Some(a) = up(&w) {
                a.cycle_repeat();
            }
        });
        let w = self.weak();
        ui.mute_button.connect_clicked(move |_| {
            if let Some(a) = up(&w) {
                a.toggle_mute();
            }
        });
        let w = self.weak();
        ui.volume.connect_value_changed(move |s| {
            if let Some(a) = up(&w) {
                let v = s.value();
                a.update_settings(|st| st.volume = v);
                a.apply_volume();
            }
        });
        let w = self.weak();
        ui.seek.connect_change_value(move |_, _, v| {
            if let Some(a) = up(&w) {
                a.request_seek(v.max(0.0) as u64);
                let ms = v.max(0.0) as u64;
                a.ui.elapsed.set_text(&format_time(ms));
            }
            glib::Propagation::Proceed
        });
        // Clicking the track info opens the lyrics page.
        let click = gtk::GestureClick::new();
        let w = self.weak();
        click.connect_released(move |_, _, _, _| {
            if let Some(a) = up(&w) {
                a.ui.stack.set_visible_child_name("lyrics");
            }
        });
        ui.bar_info.add_controller(click);
        let w = self.weak();
        ui.stack.connect_visible_child_name_notify(move |_| {
            if let Some(a) = up(&w) {
                a.update_search_visibility();
            }
        });
        for button in [&ui.format_badge, &ui.info_button] {
            let w = self.weak();
            button.connect_clicked(move |_| {
                if let Some(a) = up(&w) {
                    crate::dialogs::show_audio_info(&a);
                }
            });
        }
        let w = self.weak();
        ui.empty_add_button.connect_clicked(move |_| {
            if let Some(a) = up(&w) {
                a.add_music_folder_dialog();
            }
        });
    }

    fn setup_now_playing(&self) {
        let w = self.weak();
        self.ui.lyrics.connect_seek(move |ms| {
            if let Some(a) = up(&w) {
                a.seek_to(ms);
                if a.state.borrow().play_state == PlayState::Paused {
                    a.player.play();
                }
            }
        });
        for (b, d) in [
            (&self.ui.np_offset_minus, Some(-LYRICS_OFFSET_STEP)),
            (&self.ui.np_offset_plus, Some(LYRICS_OFFSET_STEP)),
            (&self.ui.np_offset_reset, None),
        ] {
            let w = self.weak();
            b.connect_clicked(move |_| {
                if let Some(a) = up(&w) {
                    a.shift_lyrics(d);
                }
            });
        }
    }

    fn setup_search(&self) {
        let w = self.weak();
        self.ui.search_entry.connect_search_changed(move |e| {
            let Some(a) = up(&w) else { return };
            // Debounce: filtering a huge library on every keystroke is wasteful.
            let gen_id = a.search_gen.get() + 1;
            a.search_gen.set(gen_id);
            let text = e.text().to_lowercase().trim().to_string();
            let w2 = w.clone();
            glib::timeout_add_local_once(
                Duration::from_millis(if text.is_empty() { 0 } else { 120 }),
                move || {
                    let Some(a) = up(&w2) else { return };
                    if a.search_gen.get() != gen_id {
                        return;
                    }
                    *a.search.borrow_mut() = text;
                    a.ui.songs_filter.changed(gtk::FilterChange::Different);
                    a.ui.albums_filter.changed(gtk::FilterChange::Different);
                    a.update_songs_placeholder();
                },
            );
        });
        let w = self.weak();
        self.ui.search_entry.connect_activate(move |_| {
            // Enter in search plays the visible results.
            let Some(a) = up(&w) else { return };
            let model = a.ui.songs_sorted.clone();
            let tracks: Vec<Arc<Track>> = (0..model.n_items())
                .filter_map(|i| model.item(i))
                .filter_map(|o| boxed::<SongItem>(&o).map(|s| s.track.clone()))
                .collect();
            a.play_list(tracks, 0);
        });
        self.update_search_visibility();
    }

    /// The one search field only appears where it works: Songs and Albums.
    fn update_search_visibility(&self) {
        let page = self.ui.stack.visible_child_name();
        let on = matches!(page.as_deref(), Some("songs" | "albums"));
        self.ui.search_revealer.set_reveal_child(on);
        // The lyrics glow runs behind the (transparent) header.
        self.ui
            .toolbar
            .set_extend_content_to_top_edge(page.as_deref() == Some("lyrics"));
        // Typing anywhere starts a search only where the field is shown.
        if on {
            self.ui.search_entry.set_key_capture_widget(Some(&self.ui.window));
        } else {
            self.ui.search_entry.set_key_capture_widget(None::<&gtk::Widget>);
        }
    }

    fn add_action(&self, name: &str, accels: &[&str], f: impl Fn(&App) + 'static) {
        let action = gio::SimpleAction::new(name, None);
        let w = self.weak();
        action.connect_activate(move |_, _| {
            if let Some(a) = up(&w) {
                f(&a);
            }
        });
        self.ui.window.add_action(&action);
        if !accels.is_empty() {
            self.gapp.set_accels_for_action(&format!("win.{name}"), accels);
        }
    }

    fn setup_actions(&self) {
        self.add_action("play-pause", &["XF86AudioPlay"], |a| a.toggle_play());
        self.add_action("pause", &["XF86AudioPause"], |a| a.pause());
        self.add_action("stop", &["<Ctrl>period", "XF86AudioStop"], |a| a.stop());
        self.add_action("next", &["<Ctrl>Right", "XF86AudioNext"], |a| a.next());
        self.add_action("previous", &["<Ctrl>Left", "XF86AudioPrev"], |a| a.previous());
        self.add_action("seek-forward", &["<Shift>Right", "XF86AudioForward"], |a| {
            a.seek_relative(SEEK_STEP_MS as i64)
        });
        self.add_action("seek-backward", &["<Shift>Left", "XF86AudioRewind"], |a| {
            a.seek_relative(-(SEEK_STEP_MS as i64))
        });
        self.add_action("volume-up", &["<Ctrl>Up", "XF86AudioRaiseVolume"], |a| {
            a.change_volume(VOLUME_STEP)
        });
        self.add_action("volume-down", &["<Ctrl>Down", "XF86AudioLowerVolume"], |a| {
            a.change_volume(-VOLUME_STEP)
        });
        self.add_action("mute", &["<Ctrl>m", "XF86AudioMute"], |a| a.toggle_mute());
        self.add_action("toggle-shuffle", &["<Ctrl>s", "XF86AudioRandomPlay"], |a| {
            let on = !a.state.borrow().queue.shuffle();
            a.set_shuffle(on);
            a.toast(if on { "Shuffle on" } else { "Shuffle off" });
        });
        self.add_action("cycle-repeat", &["<Ctrl>r", "XF86AudioRepeat"], |a| a.cycle_repeat());
        self.add_action("lyrics-earlier", &["<Ctrl>bracketleft"], |a| {
            a.shift_lyrics(Some(-LYRICS_OFFSET_STEP))
        });
        self.add_action("lyrics-later", &["<Ctrl>bracketright"], |a| {
            a.shift_lyrics(Some(LYRICS_OFFSET_STEP))
        });
        self.add_action("search", &["<Ctrl>f"], |a| {
            if !matches!(a.ui.stack.visible_child_name().as_deref(), Some("songs" | "albums")) {
                a.ui.stack.set_visible_child_name("songs");
            }
            a.ui.search_revealer.set_reveal_child(true);
            a.ui.search_entry.grab_focus();
        });
        for (i, page) in ["songs", "albums", "queue", "lyrics"].iter().enumerate() {
            let accel = format!("<Ctrl>{}", i + 1);
            let page = page.to_string();
            self.add_action(&format!("show-{page}"), &[&accel], move |a| {
                a.ui.stack.set_visible_child_name(&page)
            });
        }
        self.gapp
            .set_accels_for_action("win.show-lyrics", &["<Ctrl>4", "<Ctrl>l"]);
        self.add_action("add-folder", &["<Ctrl>o"], |a| a.add_music_folder_dialog());
        self.add_action("rescan", &["F5"], |a| a.rescan());
        self.add_action("plugins", &["<Ctrl><Shift>p"], crate::dialogs::show_plugins);
        self.add_action("preferences", &["<Ctrl>comma"], crate::dialogs::show_preferences);
        self.add_action("about", &[], crate::dialogs::show_about);
        self.gapp
            .set_accels_for_action("win.show-help-overlay", &["<Ctrl>question"]);
        self.gapp.set_accels_for_action("window.close", &["<Ctrl>w"]);

        // Context-menu actions operate on `ctx_tracks`.
        self.add_action("ctx-play", &[], |a| {
            let t = a.ctx_tracks.borrow().clone();
            a.play_list(t, 0);
        });
        self.add_action("ctx-play-next", &[], |a| {
            let t = a.ctx_tracks.borrow().clone();
            a.queue_play_next(t);
        });
        self.add_action("ctx-play-after", &[], |a| {
            let t = a.ctx_tracks.borrow().clone();
            a.queue_play_after(t);
        });
        self.add_action("ctx-queue", &[], |a| {
            let t = a.ctx_tracks.borrow().clone();
            a.queue_append(t);
        });
        self.add_action("ctx-album", &[], |a| {
            let Some(t) = a.ctx_tracks.borrow().first().cloned() else {
                return;
            };
            let key = t.album_key();
            let idx = a.state.borrow().albums.iter().position(|al| al.key == key);
            if let Some(idx) = idx {
                a.open_album(idx);
            }
        });

        let mode =
            gio::SimpleAction::new_stateful("shuffle-mode", Some(glib::VariantTy::STRING), &"balanced".to_variant());
        let w = self.weak();
        mode.connect_activate(move |_, param| {
            let (Some(a), Some(p)) = (up(&w), param.and_then(|p| p.get::<String>())) else {
                return;
            };
            a.set_shuffle_mode(if p == "random" {
                ShuffleMode::Random
            } else {
                ShuffleMode::Balanced
            });
        });
        self.ui.window.add_action(&mode);
    }

    /// Single-key shortcuts that must not fire while typing in a text field.
    fn setup_keys(&self) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let w = self.weak();
        keys.connect_key_pressed(move |_, key, _, mods| {
            let Some(a) = up(&w) else {
                return glib::Propagation::Proceed;
            };
            if mods.intersects(
                gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK,
            ) {
                return glib::Propagation::Proceed;
            }
            let typing = gtk::prelude::GtkWindowExt::focus(&a.ui.window)
                .is_some_and(|f| f.is::<gtk::Editable>() || f.is::<gtk::Text>());
            if typing {
                return glib::Propagation::Proceed;
            }
            match key {
                gdk::Key::space => {
                    a.toggle_play();
                    glib::Propagation::Stop
                }
                gdk::Key::m | gdk::Key::M => {
                    a.toggle_mute();
                    glib::Propagation::Stop
                }
                _ => glib::Propagation::Proceed,
            }
        });
        self.ui.window.add_controller(keys);
    }

    fn setup_drop(&self) {
        let target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        let w = self.weak();
        target.connect_drop(move |_, value, _, _| {
            let (Some(a), Ok(list)) = (up(&w), value.get::<gdk::FileList>()) else {
                return false;
            };
            let paths: Vec<PathBuf> = list.files().iter().filter_map(|f| f.path()).collect();
            a.open_paths(paths);
            true
        });
        self.ui.window.add_controller(target);
    }

    fn setup_plugins(&self) {
        let w = self.weak();
        self.host.connect_changed(move || {
            if let Some(a) = up(&w) {
                a.player
                    .set_spectrum_enabled(a.host.any_running_with(Permission::AudioSpectrum));
            }
        });
        let w = self.weak();
        self.host.set_handler(Rc::new(move |_id, call| {
            let Some(a) = up(&w) else { return Value::Null };
            match call {
                HostCall::PlayPause => a.toggle_play(),
                HostCall::Play => a.play(),
                HostCall::Pause => a.pause(),
                HostCall::Next => a.next(),
                HostCall::Previous => a.previous(),
                HostCall::Seek { position_ms } => a.seek_to(position_ms),
                HostCall::SetVolume { volume } => a.set_volume(volume),
                HostCall::Notify { message } => a.toast(&message),
                HostCall::GetCurrentTrack => {
                    let s = a.state.borrow();
                    return match s.queue.current() {
                        Some(t) => json!({ "track": TrackInfo::from(&**t), "position_ms": s.position_ms, "state": format!("{:?}", s.play_state).to_lowercase() }),
                        None => Value::Null,
                    };
                }
                HostCall::Log { .. } => {}
            }
            Value::Null
        }));
    }

    pub fn start_plugins(&self) {
        let enabled = self.state.borrow().settings.enabled_plugins.clone();
        self.host.reload(&enabled);
    }

    pub fn set_plugin_enabled(&self, id: &str, on: bool) {
        let id_s = id.to_string();
        self.update_settings(|s| {
            s.enabled_plugins.retain(|x| x != &id_s);
            if on {
                s.enabled_plugins.push(id_s.clone());
            }
        });
        if on {
            self.host.start(id)
        } else {
            self.host.stop(id)
        }
        // A new lyrics provider may now have an answer.
        if on
            && !self.ui.lyrics.has_lyrics()
            && let Some(t) = self.current_track()
        {
            let w = self.weak();
            glib::timeout_add_local_once(Duration::from_millis(800), move || {
                if let Some(a) = up(&w) {
                    a.load_lyrics(t);
                }
            });
        }
    }

    // ------------------------------------------------------------------
    // MPRIS (media keys, desktop media controls)
    // ------------------------------------------------------------------

    fn mpris<F, Fut>(&self, f: F)
    where
        F: FnOnce(Rc<mpris_server::Player>) -> Fut,
        Fut: Future<Output = ()> + 'static,
    {
        let p = self.mpris.borrow().clone();
        if let Some(p) = p {
            glib::spawn_future_local(f(p));
        }
    }

    fn mpris_metadata(&self, t: &Arc<Track>) {
        let serial = self.track_serial.get();
        let id = mpris_server::TrackId::try_from(format!("/dev/resonance/Player/Track/{serial}"))
            .unwrap_or(mpris_server::TrackId::NO_TRACK);
        let mut b = mpris_server::Metadata::builder()
            .trackid(id)
            .title(t.title.clone())
            .artist([t.artist.clone()])
            .album(t.album.clone())
            .length(mpris_server::Time::from_millis(t.duration_ms as i64));
        if !t.album_artist.is_empty() {
            b = b.album_artist([t.album_artist.clone()]);
        }
        let meta = b.build();
        let (art_dir, key, path) = (self.paths.art_cache.clone(), t.album_key(), t.path.clone());
        self.mpris(move |p| async move {
            let _ = p.set_metadata(meta.clone()).await;
            let art = gio::spawn_blocking(move || covers::export_art(&art_dir, &key, &path))
                .await
                .ok()
                .flatten();
            if let Some(file) = art {
                let mut m = meta;
                m.set_art_url(Some(library::path_to_uri(&file)));
                let _ = p.set_metadata(m).await;
            }
        });
    }

    fn setup_mpris(&self) {
        let w = self.weak();
        glib::spawn_future_local(async move {
            let player = mpris_server::Player::builder("resonance")
                .identity("Resonance")
                .desktop_entry(APP_ID)
                .can_play(true)
                .can_pause(true)
                .can_go_next(true)
                .can_go_previous(true)
                .can_seek(true)
                .can_control(true)
                .can_raise(true)
                .can_quit(true)
                .build()
                .await;
            let player = match player {
                Ok(p) => Rc::new(p),
                Err(e) => {
                    eprintln!("resonance: MPRIS unavailable ({e}); media keys will only work while focused");
                    return;
                }
            };
            macro_rules! on {
                ($connect:ident, |$a:ident $(, $arg:ident)*| $body:expr) => {{
                    let w = w.clone();
                    player.$connect(move |_ $(, $arg)*| {
                        if let Some($a) = up(&w) {
                            $body;
                        }
                    });
                }};
            }
            on!(connect_play_pause, |a| a.toggle_play());
            on!(connect_play, |a| a.play());
            on!(connect_pause, |a| a.pause());
            on!(connect_stop, |a| a.stop());
            on!(connect_next, |a| a.next());
            on!(connect_previous, |a| a.previous());
            on!(connect_seek, |a, offset| a.seek_relative(offset.as_millis()));
            on!(connect_set_position, |a, _id, pos| a
                .seek_to(pos.as_millis().max(0) as u64));
            on!(connect_set_shuffle, |a, on| a.set_shuffle(on));
            on!(connect_set_volume, |a, v| a.set_volume(v));
            on!(connect_set_loop_status, |a, ls| a.set_repeat(match ls {
                mpris_server::LoopStatus::None => RepeatMode::Off,
                mpris_server::LoopStatus::Track => RepeatMode::One,
                mpris_server::LoopStatus::Playlist => RepeatMode::All,
            }));
            on!(connect_raise, |a| a.present());
            on!(connect_quit, |a| a.gapp.quit());
            glib::spawn_future_local(player.run());
            let Some(app) = up(&w) else { return };
            *app.mpris.borrow_mut() = Some(player);
            // Sync initial state.
            let (shuffle, repeat) = {
                let s = app.state.borrow();
                (s.queue.shuffle(), s.queue.repeat())
            };
            app.mpris(move |p| async move {
                let _ = p.set_shuffle(shuffle).await;
            });
            app.set_repeat(repeat);
            app.apply_volume();
            if let Some(t) = app.current_track() {
                app.mpris_metadata(&t);
            }
        });
    }
}

fn shuffle_mode_name(m: ShuffleMode) -> &'static str {
    match m {
        ShuffleMode::Balanced => "balanced",
        ShuffleMode::Random => "random",
    }
}

/// Logical size of the covers in the album grid.
const ALBUM_COVER: i32 = 188;

fn set_class(w: &impl IsA<gtk::Widget>, class: &str, on: bool) {
    if on {
        w.add_css_class(class);
    } else {
        w.remove_css_class(class);
    }
}

/// "45 min", "1 h 12 min".
fn human_duration(ms: u64) -> String {
    let mins = (ms + 30_000) / 60_000;
    match (mins / 60, mins % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// Cover with the playing indicator on top.
fn cover_with_eq() -> (gtk::Overlay, CoverWidget, gtk::DrawingArea) {
    let cover = CoverWidget::new(ui::ROW_COVER);
    let eq = ui::eq_bars();
    eq.set_visible(false);
    eq.set_halign(gtk::Align::Center);
    eq.set_valign(gtk::Align::Center);
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&cover.frame));
    overlay.add_overlay(&eq);
    overlay.set_hexpand(false);
    overlay.set_vexpand(false);
    overlay.set_valign(gtk::Align::Center);
    overlay.add_css_class("row-cover");
    (overlay, cover, eq)
}

fn two_line_texts(title_class: &str, sub_class: &str) -> (gtk::Box, gtk::Label, gtk::Label) {
    let mk = |class: &str| {
        let l = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        l.add_css_class(class);
        l
    };
    let (title, sub) = (mk(title_class), mk(sub_class));
    let texts = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    texts.append(&title);
    texts.append(&sub);
    (texts, title, sub)
}

/// A Songs-list row: cover, title/artist, album, time.
fn build_song_row() -> gtk::Box {
    let (overlay, _, _) = cover_with_eq();
    let (texts, ..) = two_line_texts("song-title", "song-artist");
    let album = gtk::Label::builder()
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .width_request(ui::ALBUM_COL_W)
        // Natural width stays at the column width however long the name is.
        .max_width_chars(1)
        .build();
    album.add_css_class("song-album");
    let time = gtk::Label::builder().xalign(1.0).width_request(ui::TIME_COL_W).build();
    time.add_css_class("numeric");
    time.add_css_class("song-time");
    let row = gtk::Box::builder().spacing(14).build();
    row.add_css_class("song-row");
    row.append(&overlay);
    row.append(&texts);
    row.append(&album);
    row.append(&time);
    row
}

struct SongWidgets {
    cover: CoverWidget,
    eq: gtk::DrawingArea,
    title: gtk::Label,
    artist: gtk::Label,
    album: gtk::Label,
    time: gtk::Label,
}

fn overlay_parts(row: &gtk::Box) -> Option<(CoverWidget, gtk::DrawingArea)> {
    let overlay = row.first_child()?.downcast::<gtk::Overlay>().ok()?;
    let frame = overlay.child()?.downcast::<gtk::Box>().ok()?;
    let image = frame.first_child()?.downcast::<gtk::Image>().ok()?;
    let eq = overlay.last_child()?.downcast::<gtk::DrawingArea>().ok()?;
    Some((CoverWidget { frame, image }, eq))
}

fn text_parts(row: &gtk::Box) -> Option<(gtk::Label, gtk::Label)> {
    let texts = row.first_child()?.next_sibling()?.downcast::<gtk::Box>().ok()?;
    let title = texts.first_child()?.downcast::<gtk::Label>().ok()?;
    let artist = texts.last_child()?.downcast::<gtk::Label>().ok()?;
    Some((title, artist))
}

fn song_widgets(row: &gtk::Box) -> Option<SongWidgets> {
    let (cover, eq) = overlay_parts(row)?;
    let (title, artist) = text_parts(row)?;
    let album = row
        .first_child()?
        .next_sibling()?
        .next_sibling()?
        .downcast::<gtk::Label>()
        .ok()?;
    let time = row.last_child()?.downcast::<gtk::Label>().ok()?;
    Some(SongWidgets {
        cover,
        eq,
        title,
        artist,
        album,
        time,
    })
}

/// A queue row: cover, title/artist, time and (optionally) hover actions.
fn build_queue_row(actions: bool) -> gtk::Box {
    let (overlay, _, _) = cover_with_eq();
    let (texts, ..) = two_line_texts("song-title", "song-artist");
    let time = gtk::Label::builder().xalign(1.0).build();
    time.add_css_class("numeric");
    time.add_css_class("song-time");
    let row = gtk::Box::builder().spacing(14).build();
    row.add_css_class("queue-row");
    row.append(&overlay);
    row.append(&texts);
    row.append(&time);
    if actions {
        let box_ = gtk::Box::builder().spacing(2).valign(gtk::Align::Center).build();
        box_.add_css_class("row-actions");
        for (icon, tip) in [
            ("go-up-symbolic", "Move Up"),
            ("go-down-symbolic", "Move Down"),
            ("list-remove-symbolic", "Remove from Queue"),
        ] {
            let b = gtk::Button::builder().icon_name(icon).tooltip_text(tip).build();
            b.add_css_class("flat");
            b.add_css_class("circular");
            box_.append(&b);
        }
        row.append(&box_);
    }
    row
}

struct QueueWidgets {
    cover: CoverWidget,
    eq: gtk::DrawingArea,
    title: gtk::Label,
    artist: gtk::Label,
    time: gtk::Label,
}

/// Debug aid: with `RES_COVER_DEBUG=1`, print what just happened. It lands in
/// the same stream as the `mem:` samples, so growth can be matched to events.
fn debug_event(what: &str) {
    if std::env::var_os("RES_COVER_DEBUG").is_some() {
        eprintln!("event: {what} RssAnon={:.0} MB", proc_status_mb("RssAnon"));
    }
}

/// Debug aid: one `kB` field of /proc/self/status (for example "RssAnon") in MB,
/// or -1 when it cannot be read.
fn proc_status_mb(key: &str) -> f64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix(key)?.strip_prefix(':').map(str::to_owned))
        })
        .and_then(|v| v.split_whitespace().next().and_then(|n| n.parse::<f64>().ok()))
        .map_or(-1.0, |kb| kb / 1024.0)
}

fn queue_widgets(row: &gtk::Box) -> Option<QueueWidgets> {
    let (cover, eq) = overlay_parts(row)?;
    let (title, artist) = text_parts(row)?;
    let time = row
        .first_child()?
        .next_sibling()?
        .next_sibling()?
        .downcast::<gtk::Label>()
        .ok()?;
    Some(QueueWidgets {
        cover,
        eq,
        title,
        artist,
        time,
    })
}

/// Sidecar files first (richest format wins), then tags.
fn find_local_lyrics(path: &Path) -> Option<(Lyrics, String)> {
    if let Some((l, file)) = lyrics::load_sidecar(path) {
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        return Some((l, name));
    }
    let text = library::embedded_lyrics(path)?;
    lyrics::parse(&text, None)
        .ok()
        .map(|l| (l, "embedded in file".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_quick_successive_changes_count_as_skipping() {
        let t = 10_000_000_i64;
        assert!(!is_skipping(0, t), "the first song is never a skip");
        assert!(
            !is_skipping(t - SKIP_WINDOW_US, t),
            "a song that played for the whole window is not skipped"
        );
        assert!(is_skipping(t - SKIP_WINDOW_US + 1, t));
        assert!(
            is_skipping(t - 120_000, t),
            "a change 120 ms after the last one is a skip"
        );
    }
}
