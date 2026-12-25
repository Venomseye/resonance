//! Qt-independent application state: library views, queue, settings and
//! lyrics. Everything here is plain Rust so it can be unit tested without Qt.
use std::path::{Path, PathBuf};
use std::sync::Arc;

use resonance_core::library::{self, Album, Track};
use resonance_core::lyrics::{self, Lyrics, LyricsFormat};
use resonance_core::palette::{self, Palette};
use resonance_core::queue::Queue;
use resonance_core::settings::Settings;
use serde_json::{Value, json};

/// Columns of the Songs list.
pub const COL_TITLE: i32 = 0;
pub const COL_ARTIST: i32 = 1;
pub const COL_ALBUM: i32 = 2;
pub const COL_TIME: i32 = 3;

pub struct Paths {
    pub settings: PathBuf,
    pub library_cache: PathBuf,
}

/// Config and cache directories. Linux/macOS follow XDG (`$XDG_CONFIG_HOME`,
/// `$XDG_CACHE_HOME`); Windows uses `%APPDATA%` and `%LOCALAPPDATA%`.
fn base_dir(kind: Base) -> PathBuf {
    let env_path = |var: &str| std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute());
    if cfg!(windows) {
        let (var, fallback) = match kind {
            Base::Config => ("APPDATA", "AppData/Roaming"),
            Base::Cache => ("LOCALAPPDATA", "AppData/Local"),
        };
        env_path(var).unwrap_or_else(|| home_dir().join(fallback))
    } else {
        let (var, fallback) = match kind {
            Base::Config => ("XDG_CONFIG_HOME", ".config"),
            Base::Cache => ("XDG_CACHE_HOME", ".cache"),
        };
        env_path(var).unwrap_or_else(|| home_dir().join(fallback))
    }
}

#[derive(Clone, Copy)]
enum Base {
    Config,
    Cache,
}

pub fn home_dir() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).map(PathBuf::from).unwrap_or_default()
}

impl Paths {
    /// Same files as older versions, so settings and the library carry over.
    pub fn new() -> Self {
        let config = base_dir(Base::Config).join("resonance");
        let cache = base_dir(Base::Cache).join("resonance");
        Self {
            settings: config.join("settings.json"),
            library_cache: cache.join("library.json"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LyricsState {
    #[default]
    None,
    Loading,
    Ready,
    Missing,
}

/// Everything derived from the track list. `build` is pure, so it runs on the
/// scan thread and the UI thread only swaps the result in.
#[derive(Default)]
pub struct LibraryIndex {
    pub library: Vec<Arc<Track>>,
    pub albums: Vec<Album>,
    /// Lower-cased search text per library track (same index as `library`).
    search_keys: Vec<String>,
    /// Lower-cased "title artist" per album (same index as `albums`).
    album_keys: Vec<String>,
}

impl LibraryIndex {
    pub fn build(tracks: Vec<Track>) -> Self {
        let library: Vec<Arc<Track>> = tracks.into_iter().map(Arc::new).collect();
        let albums = library::albums(&library);
        let search_keys = library.iter().map(|t| t.search_text()).collect();
        let album_keys = albums
            .iter()
            .map(|a| format!("{} {}", a.title, a.artist).to_lowercase())
            .collect();
        Self {
            library,
            albums,
            search_keys,
            album_keys,
        }
    }
}

/// True when every whitespace-separated term of `query` (already lower-case)
/// occurs in `hay`.
fn matches_all(terms: &[&str], hay: &str) -> bool {
    terms.iter().all(|t| hay.contains(t))
}

pub struct Core {
    pub paths: Paths,
    pub settings: Settings,
    pub library: Vec<Arc<Track>>,
    pub albums: Vec<Album>,
    /// Lower-cased search text per library track (same index as `library`).
    search_keys: Vec<String>,
    album_keys: Vec<String>,
    /// Songs shown in the list: indices into `library`.
    pub songs: Vec<usize>,
    /// Albums shown in the grid: indices into `albums`.
    pub album_view: Vec<usize>,
    search: String,
    pub sort_col: Option<i32>,
    pub sort_asc: bool,
    /// Library indices sorted ascending by each column, built on first use.
    sort_orders: [Option<Vec<usize>>; 4],
    pub queue: Queue,
    /// Search text of the Queue tab (lower-case, trimmed).
    queue_search: String,
    /// Queue rows (play-order positions) shown while searching the queue.
    queue_view: Option<Vec<usize>>,
    pub duration_ms: u64,
    pub error_streak: usize,
    pub scanning: bool,
    pub lyrics_base: Option<Lyrics>,
    pub lyrics_final: Option<Lyrics>,
    pub lyrics_source: String,
    pub lyrics_state: LyricsState,
    pub lyrics_token: u64,
    pub info_token: u64,
    pub badge: String,
    pub hires: bool,
}

impl Core {
    pub fn new() -> Self {
        let paths = Paths::new();
        let settings = Settings::load(&paths.settings);
        let mut queue = Queue::new();
        queue.set_shuffle_mode(settings.shuffle_mode);
        queue.set_shuffle(settings.shuffle);
        queue.set_repeat(settings.repeat);
        Self {
            paths,
            settings,
            library: Vec::new(),
            albums: Vec::new(),
            search_keys: Vec::new(),
            album_keys: Vec::new(),
            songs: Vec::new(),
            album_view: Vec::new(),
            search: String::new(),
            sort_col: None,
            sort_asc: true,
            sort_orders: Default::default(),
            queue,
            queue_search: String::new(),
            queue_view: None,
            duration_ms: 0,
            error_streak: 0,
            scanning: false,
            lyrics_base: None,
            lyrics_final: None,
            lyrics_source: String::new(),
            lyrics_state: LyricsState::None,
            lyrics_token: 0,
            info_token: 0,
            badge: String::new(),
            hires: false,
        }
    }

    // ---- library -------------------------------------------------------

    #[cfg(test)]
    pub fn set_library(&mut self, tracks: Vec<Track>) {
        self.set_index(LibraryIndex::build(tracks));
    }

    pub fn set_index(&mut self, index: LibraryIndex) {
        self.library = index.library;
        self.albums = index.albums;
        self.search_keys = index.search_keys;
        self.album_keys = index.album_keys;
        self.sort_orders = Default::default();
        self.refresh_views();
    }

    pub fn set_search(&mut self, text: &str) {
        let text = text.trim().to_lowercase();
        if text == self.search {
            return;
        }
        // Typing more only narrows the results: filter the current views
        // instead of the whole library.
        let narrowing = !self.search.is_empty() && text.starts_with(&self.search);
        self.search = text;
        if narrowing {
            let terms: Vec<&str> = self.search.split_whitespace().collect();
            let keys = &self.search_keys;
            self.songs.retain(|&i| matches_all(&terms, &keys[i]));
            let (albums, akeys) = (&self.albums, &self.album_keys);
            self.album_view.retain(|&a| {
                matches_all(&terms, &akeys[a]) || albums[a].tracks.iter().any(|&i| matches_all(&terms, &keys[i]))
            });
        } else {
            self.refresh_views();
        }
    }

    /// Library indices in ascending order of `col` (stable, so ties keep library order).
    fn ensure_sort_order(&mut self, col: i32) {
        let Some(slot) = usize::try_from(col).ok().filter(|&c| c < 4) else {
            return;
        };
        if self.sort_orders[slot].is_some() {
            return;
        }
        let lib = &self.library;
        let mut order: Vec<usize> = (0..lib.len()).collect();
        if col == COL_TIME {
            order.sort_by_key(|&i| lib[i].duration_ms);
        } else {
            order.sort_by_cached_key(|&i| {
                let t = &lib[i];
                match col {
                    COL_TITLE => t.title.to_lowercase(),
                    COL_ARTIST => t.artist.to_lowercase(),
                    COL_ALBUM => t.album.to_lowercase(),
                    _ => String::new(),
                }
            });
        }
        self.sort_orders[slot] = Some(order);
    }

    /// Rebuild the filtered/sorted song and album views.
    pub fn refresh_views(&mut self) {
        if let Some(col) = self.sort_col {
            self.ensure_sort_order(col);
        }
        let terms: Vec<&str> = self.search.split_whitespace().collect();
        let keys = &self.search_keys;
        let keep = |i: &usize| terms.is_empty() || matches_all(&terms, &keys[*i]);
        let order = self
            .sort_col
            .and_then(|c| usize::try_from(c).ok())
            .and_then(|c| self.sort_orders.get(c))
            .and_then(|o| o.as_ref());
        self.songs = match order {
            Some(o) if self.sort_asc => o.iter().copied().filter(keep).collect(),
            Some(o) => o.iter().rev().copied().filter(keep).collect(),
            None => (0..self.library.len()).filter(keep).collect(),
        };
        let (albums, akeys) = (&self.albums, &self.album_keys);
        self.album_view = (0..albums.len())
            .filter(|&a| {
                terms.is_empty()
                    || matches_all(&terms, &akeys[a])
                    || albums[a].tracks.iter().any(|&i| matches_all(&terms, &keys[i]))
            })
            .collect();
    }

    /// Row of the track at `path` in the Songs list.
    pub fn song_row_of(&self, path: &Path) -> Option<usize> {
        self.songs.iter().position(|&i| self.library[i].path == path)
    }

    // ---- queue search --------------------------------------------------

    pub fn set_queue_search(&mut self, text: &str) {
        let text = text.trim().to_lowercase();
        if text != self.queue_search {
            self.queue_search = text;
            self.refresh_queue_view();
        }
    }

    pub fn queue_searching(&self) -> bool {
        self.queue_view.is_some()
    }

    /// Recompute the filtered queue rows. Call after every queue change.
    pub fn refresh_queue_view(&mut self) {
        if self.queue_search.is_empty() {
            self.queue_view = None;
            return;
        }
        let terms: Vec<&str> = self.queue_search.split_whitespace().collect();
        self.queue_view = Some(
            self.queue
                .iter()
                .enumerate()
                .filter(|(_, t)| matches_all(&terms, &t.search_text()))
                .map(|(i, _)| i)
                .collect(),
        );
    }

    /// Number of rows the Queue list shows.
    pub fn queue_view_len(&self) -> usize {
        self.queue_view.as_ref().map_or(self.queue.len(), Vec::len)
    }

    /// Queue position (play order) of a row of the Queue list.
    pub fn queue_row(&self, row: usize) -> Option<usize> {
        match &self.queue_view {
            Some(v) => v.get(row).copied(),
            None => (row < self.queue.len()).then_some(row),
        }
    }

    /// Row of the queue position `pos` in the Queue list.
    pub fn queue_view_row(&self, pos: usize) -> Option<usize> {
        match &self.queue_view {
            Some(v) => v.binary_search(&pos).ok(),
            None => Some(pos),
        }
    }

    /// Click on a column header: first ascending, then descending, then library order.
    pub fn sort_by(&mut self, col: i32) {
        match self.sort_col {
            Some(c) if c == col && self.sort_asc => self.sort_asc = false,
            Some(c) if c == col => self.sort_col = None,
            _ => {
                self.sort_col = Some(col);
                self.sort_asc = true;
            }
        }
        self.refresh_views();
    }

    pub fn song(&self, row: usize) -> Option<&Arc<Track>> {
        self.songs.get(row).map(|&i| &self.library[i])
    }

    pub fn album_tracks(&self, row: usize) -> Vec<Arc<Track>> {
        self.album_view
            .get(row)
            .map(|&a| self.albums[a].tracks.iter().map(|&i| self.library[i].clone()).collect())
            .unwrap_or_default()
    }

    // ---- settings ------------------------------------------------------

    pub fn save_settings(&self) {
        if let Err(e) = self.settings.save(&self.paths.settings) {
            eprintln!("resonance: cannot save settings: {e}");
        }
    }

    pub fn lyrics_offset(&self) -> i64 {
        self.queue
            .current()
            .and_then(|t| self.settings.lyrics_offsets.get(&*t.path.to_string_lossy()).copied())
            .unwrap_or(0)
    }

    // ---- lyrics --------------------------------------------------------

    /// Apply the per-track offset and instrumental markers to the base lyrics.
    pub fn apply_lyrics(&mut self) {
        let Some(base) = self.lyrics_base.clone() else {
            self.lyrics_final = None;
            return;
        };
        let offset = self.lyrics_offset();
        let mut l = base;
        if offset != 0 {
            l.shift(offset);
        }
        l.insert_instrumentals(self.queue.current().map(|t| t.duration_ms).filter(|&d| d > 0));
        self.lyrics_final = Some(l);
        self.lyrics_state = LyricsState::Ready;
    }

    pub fn lyrics_description(&self) -> String {
        let Some(l) = &self.lyrics_final else {
            return String::new();
        };
        let mut desc = format!("{} · {}", l.format, self.lyrics_source);
        if l.synced && l.has_word_timing() {
            desc.push_str(" · word-synced");
        } else if !l.synced {
            desc.push_str(" · not synced");
        }
        desc
    }

    pub fn lyrics_json(&self) -> String {
        let Some(l) = &self.lyrics_final else {
            return "{}".into();
        };
        let words = |ws: &[lyrics::Word]| -> Value {
            Value::Array(ws.iter().map(|w| json!([w.start, w.end, w.text])).collect())
        };
        let lines: Vec<Value> = l
            .lines
            .iter()
            .map(|ln| {
                json!({
                    "s": ln.start,
                    "e": ln.end,
                    "t": ln.text,
                    "w": words(&ln.words),
                    "bg": words(&ln.background),
                    "tr": ln.translation,
                    "ro": ln.romanization,
                    "end": ln.alignment == lyrics::Alignment::End,
                    "ins": ln.is_instrumental(),
                })
            })
            .collect();
        json!({ "synced": l.synced, "lines": lines }).to_string()
    }
}

/// Lyrics next to the song or embedded in its tags.
pub fn find_local_lyrics(path: &Path) -> Option<(Lyrics, String)> {
    if let Some((l, file)) = lyrics::load_sidecar(path) {
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        return Some((l, name));
    }
    let text = library::embedded_lyrics(path)?;
    lyrics::parse(&text, None::<LyricsFormat>)
        .ok()
        .map(|l| (l, "embedded in file".to_string()))
}

/// Raw cover image bytes for a song (embedded art, else a cover file in its folder).
pub fn cover_bytes(path: &Path) -> Option<Vec<u8>> {
    library::cover_art(path).or_else(|| {
        let dir = path.parent()?;
        std::fs::read(library::folder_cover(dir)?).ok()
    })
}

/// `#rrggbb` accent, accent text and glow colors for decoded cover pixels
/// (tightly packed RGB, 3 bytes per pixel).
pub fn colors_for_pixels(rgb: &[u8], width: usize, height: usize) -> (String, String, Vec<String>) {
    let p = if width == 0 || height == 0 || rgb.len() < width * height * 3 {
        Palette::default()
    } else {
        palette::analyze(rgb, 3, width, height, width * 3)
    };
    colors_for_palette(&p)
}

pub fn colors_for_palette(p: &Palette) -> (String, String, Vec<String>) {
    let a = palette::accent_from(p);
    let glow = p
        .colors
        .iter()
        .map(|&c| palette::to_hex(palette::glow_color(c)))
        .collect();
    (palette::to_hex(a.bg), palette::to_hex(a.text), glow)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn core_with(titles: &[(&str, &str, &str)]) -> Core {
        let mut c = Core::new();
        let tracks = titles
            .iter()
            .map(|(t, a, al)| Track::new(format!("/music/{t}.flac"), t, a, al))
            .collect();
        c.set_library(tracks);
        c
    }

    #[test]
    fn search_filters_songs_and_albums() {
        let mut c = core_with(&[("Alpha", "Ann", "One"), ("Beta", "Bob", "Two")]);
        assert_eq!(c.songs.len(), 2);
        c.set_search("bob");
        assert_eq!(c.songs.len(), 1);
        assert_eq!(c.album_view.len(), 1);
        assert_eq!(c.song(0).unwrap().title, "Beta");
        c.set_search("");
        assert_eq!(c.songs.len(), 2);
    }

    #[test]
    fn sorting_cycles_asc_desc_off() {
        let mut c = core_with(&[("Beta", "Bob", "Two"), ("Alpha", "Ann", "One")]);
        c.sort_by(COL_TITLE);
        assert_eq!(c.song(0).unwrap().title, "Alpha");
        c.sort_by(COL_TITLE);
        assert_eq!(c.song(0).unwrap().title, "Beta");
        c.sort_by(COL_TITLE);
        assert_eq!(c.sort_col, None);
    }

    #[test]
    fn narrowing_search_matches_full_search() {
        let mut c = core_with(&[
            ("Alpha", "Ann", "One"),
            ("Alpine", "Bob", "Two"),
            ("Beta", "Ann", "Alps"),
            ("Gamma", "Cy", "Three"),
        ]);
        c.sort_by(COL_ARTIST);
        for q in ["a", "al", "alp", "alph", "alp ann"] {
            c.set_search(q);
            let narrowed = (c.songs.clone(), c.album_view.clone());
            c.refresh_views();
            assert_eq!(narrowed, (c.songs.clone(), c.album_view.clone()), "query {q:?}");
        }
        c.set_search("alp");
        let titles: Vec<_> = (0..c.songs.len()).map(|r| c.song(r).unwrap().title.clone()).collect();
        assert_eq!(titles, ["Alpha", "Beta", "Alpine"]);
    }

    #[test]
    fn descending_sort_reverses_cached_order() {
        let mut c = core_with(&[("B", "x", "1"), ("A", "y", "2"), ("C", "z", "3")]);
        c.sort_by(COL_TITLE);
        c.sort_by(COL_TITLE);
        let titles: Vec<_> = (0..3).map(|r| c.song(r).unwrap().title.clone()).collect();
        assert_eq!(titles, ["C", "B", "A"]);
    }

    #[test]
    fn queue_search_maps_rows() {
        let mut c = core_with(&[("Alpha", "Ann", "One"), ("Beta", "Bob", "Two"), ("Alps", "Cy", "Three")]);
        let all: Vec<_> = c.library.clone();
        c.queue.set_shuffle(false);
        c.queue.set_tracks(all, Some(0));
        assert_eq!(c.queue_view_len(), 3);
        c.set_queue_search("alp");
        assert!(c.queue_searching());
        assert_eq!(c.queue_view_len(), 2);
        let pos = c.queue_row(1).unwrap();
        assert_eq!(c.queue.get(pos).unwrap().title, "Alps");
        assert_eq!(c.queue_view_row(pos), Some(1));
        assert_eq!(c.queue_view_row(1), None); // "Beta" is filtered out
        c.set_queue_search("  ");
        assert!(!c.queue_searching());
        assert_eq!(c.queue_row(2), Some(2));
    }

    #[test]
    fn data_dirs_are_absolute_or_home_relative() {
        let p = Paths::new();
        assert!(p.settings.ends_with("resonance/settings.json"));
        assert!(p.library_cache.ends_with("resonance/library.json"));
    }

    #[test]
    fn colors_fall_back_for_bad_pixels() {
        let (bg, text, glow) = colors_for_pixels(&[], 0, 0);
        assert!(bg.starts_with('#') && text.starts_with('#'));
        assert!(!glow.is_empty());
    }
}
