//! Asynchronous, cached album-art loading.
//!
//! Decoding happens on a worker thread. Results are cached per (album, size)
//! in a memory-bounded LRU so scrolling through a huge library can't use
//! unbounded memory.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gdk_pixbuf, gio, glib};
use resonance_core::palette::{self, Palette};

/// Upper bound for decoded covers kept in memory.
const CACHE_BUDGET_BYTES: usize = 160 * 1024 * 1024;
/// Side of the tiny, saturated texture used for the lyrics background glow.
const GLOW_SIDE: i32 = 96;
/// Debug counters (`RES_COVER_DEBUG=1`): list rows GTK currently has set up.
pub static SONG_ROWS: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
pub static ALBUM_ROWS: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
pub static SONG_BOUND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
pub static ALBUM_BOUND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// Decoded, downscaled cover plus what the UI derives from its colors.
#[derive(Clone)]
pub struct Cover {
    pub texture: gdk::Texture,
    pub palette: Palette,
    /// Tiny, smooth, vivid version of the art for the blurred glow.
    pub glow: Option<gdk::Texture>,
}

struct Decoded {
    bytes: glib::Bytes,
    width: i32,
    height: i32,
    stride: usize,
    alpha: bool,
    palette: Palette,
    glow: Option<Vec<u8>>,
}

type Waiter = Box<dyn FnOnce(Option<Cover>)>;
type Key = (String, i32);

struct Entry {
    cover: Option<Cover>,
    cost: usize,
    stamp: u64,
}

#[derive(Default)]
pub struct Covers {
    cache: RefCell<HashMap<Key, Entry>>,
    bytes: Cell<usize>,
    clock: Cell<u64>,
    waiting: RefCell<HashMap<Key, Vec<Waiter>>>,
    /// Debug aid (`RES_COVER_DEBUG=1`): every texture ever made, weakly, so
    /// the number still alive can be compared with what the cache holds.
    live: RefCell<Vec<glib::WeakRef<gdk::Texture>>>,
}

impl Covers {
    /// Load the cover for `album_key` (read from `track_path`) at `size` px.
    /// `done` runs on the main thread, possibly immediately.
    pub fn load(
        self: &Rc<Self>,
        album_key: &str,
        track_path: &Path,
        size: i32,
        done: impl FnOnce(Option<Cover>) + 'static,
    ) {
        let key = (album_key.to_string(), size);
        let stamp = self.clock.get() + 1;
        self.clock.set(stamp);
        if let Some(e) = self.cache.borrow_mut().get_mut(&key) {
            e.stamp = stamp;
            let c = e.cover.clone();
            done(c);
            return;
        }
        {
            let mut waiting = self.waiting.borrow_mut();
            if let Some(list) = waiting.get_mut(&key) {
                list.push(Box::new(done));
                return;
            }
            waiting.insert(key.clone(), vec![Box::new(done)]);
        }
        let path = track_path.to_path_buf();
        let this = self.clone();
        glib::spawn_future_local(async move {
            let decoded = gio::spawn_blocking(move || decode(&path, size)).await.ok().flatten();
            let cover = decoded.map(|d| {
                let format = if d.alpha {
                    gdk::MemoryFormat::R8g8b8a8
                } else {
                    gdk::MemoryFormat::R8g8b8
                };
                let texture: gdk::Texture =
                    gdk::MemoryTexture::new(d.width, d.height, format, &d.bytes, d.stride).upcast();
                if debug_on() {
                    this.live.borrow_mut().push(texture.downgrade());
                }
                let glow = d.glow.map(|px| {
                    let bytes = glib::Bytes::from_owned(px);
                    gdk::MemoryTexture::new(
                        GLOW_SIDE,
                        GLOW_SIDE,
                        gdk::MemoryFormat::R8g8b8,
                        &bytes,
                        GLOW_SIDE as usize * 3,
                    )
                    .upcast::<gdk::Texture>()
                });
                Cover {
                    texture,
                    palette: d.palette,
                    glow,
                }
            });
            // What the picture occupies: its pixels in RAM plus a second copy
            // once GTK has uploaded it to the GPU (on an integrated GPU that
            // is system RAM too). The old estimate (size * size * 4) counted
            // only one copy.
            let cost = cover.as_ref().map_or(64, |c| {
                let px = c.texture.width() as usize * c.texture.height() as usize * 4;
                let glow = if c.glow.is_some() {
                    GLOW_SIDE as usize * GLOW_SIDE as usize * 3
                } else {
                    0
                };
                ((px + glow) * 2).max(64)
            });
            this.insert(key.clone(), cover.clone(), cost);
            let waiters = this.waiting.borrow_mut().remove(&key).unwrap_or_default();
            for w in waiters {
                w(cover.clone());
            }
        });
    }

    fn insert(&self, key: Key, cover: Option<Cover>, cost: usize) {
        let stamp = self.clock.get() + 1;
        self.clock.set(stamp);
        let mut cache = self.cache.borrow_mut();
        if let Some(old) = cache.insert(key, Entry { cover, cost, stamp }) {
            self.bytes.set(self.bytes.get().saturating_sub(old.cost));
        }
        self.bytes.set(self.bytes.get() + cost);
        if self.bytes.get() > CACHE_BUDGET_BYTES {
            // Evict least recently used entries until 20 % under budget.
            let mut by_age: Vec<(u64, Key, usize)> = cache.iter().map(|(k, e)| (e.stamp, k.clone(), e.cost)).collect();
            by_age.sort_unstable_by_key(|(s, ..)| *s);
            let target = CACHE_BUDGET_BYTES / 10 * 8;
            for (_, k, c) in by_age {
                if self.bytes.get() <= target {
                    break;
                }
                cache.remove(&k);
                self.bytes.set(self.bytes.get().saturating_sub(c));
            }
        }
        if debug_on() {
            let alive = {
                let mut live = self.live.borrow_mut();
                live.retain(|w| w.upgrade().is_some());
                live.len()
            };
            eprintln!(
                "covers: cache entries={} cost={:.1} MB | textures alive={} | rows (bound/created) songs={}/{} albums={}/{}",
                cache.len(),
                self.bytes.get() as f64 / 1_048_576.0,
                alive,
                SONG_BOUND.load(std::sync::atomic::Ordering::Relaxed),
                SONG_ROWS.load(std::sync::atomic::Ordering::Relaxed),
                ALBUM_BOUND.load(std::sync::atomic::Ordering::Relaxed),
                ALBUM_ROWS.load(std::sync::atomic::Ordering::Relaxed)
            );
        }
    }

    pub fn clear(&self) {
        self.cache.borrow_mut().clear();
        self.bytes.set(0);
    }
}

/// `RES_COVER_DEBUG` is read once: the cover code checks it for every decode.
fn debug_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RES_COVER_DEBUG").is_some())
}

fn decode(path: &Path, size: i32) -> Option<Decoded> {
    let data = resonance_core::library::cover_art(path)?;
    let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(data));
    let pb = gdk_pixbuf::Pixbuf::from_stream_at_scale(&stream, size, size, true, gio::Cancellable::NONE).ok()?;
    let bytes = pb.read_pixel_bytes();
    let palette = palette::analyze(
        &bytes,
        pb.n_channels() as usize,
        pb.width() as usize,
        pb.height() as usize,
        pb.rowstride() as usize,
    );
    // The glow is only worth computing for the large covers.
    let glow = (size >= 300).then(|| glow_pixels(&pb)).flatten();
    Some(Decoded {
        width: pb.width(),
        height: pb.height(),
        stride: pb.rowstride() as usize,
        alpha: pb.has_alpha(),
        bytes,
        palette,
        glow,
    })
}

/// A small, smooth, saturated copy of the art: shrink hard (averaging away
/// detail), enlarge again (smooth gradients) and push saturation up.
fn glow_pixels(pb: &gdk_pixbuf::Pixbuf) -> Option<Vec<u8>> {
    let tiny = pb.scale_simple(12, 12, gdk_pixbuf::InterpType::Hyper)?;
    let big = tiny.scale_simple(GLOW_SIDE, GLOW_SIDE, gdk_pixbuf::InterpType::Bilinear)?;
    let (n, stride) = (big.n_channels() as usize, big.rowstride() as usize);
    let src = big.read_pixel_bytes();
    let side = GLOW_SIDE as usize;
    let mut out = Vec::with_capacity(side * side * 3);
    for y in 0..side {
        for x in 0..side {
            let i = y * stride + x * n;
            let px = src.get(i..i + 3)?;
            let (h, s, l) = palette::rgb_to_hsl([px[0], px[1], px[2]]);
            let rgb = palette::hsl_to_rgb(h, (s * 1.35).clamp(0.0, 0.95), l.clamp(0.14, 0.66));
            out.extend_from_slice(&rgb);
        }
    }
    Some(out)
}

/// Write the cover to the cache dir as a file (for MPRIS `mpris:artUrl`).
pub fn export_art(cache_dir: &Path, album_key: &str, track_path: &Path) -> Option<PathBuf> {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    album_key.hash(&mut h);
    let file = cache_dir.join(format!("{:016x}.img", h.finish()));
    if file.is_file() {
        return Some(file);
    }
    let data = resonance_core::library::cover_art(track_path)?;
    std::fs::create_dir_all(cache_dir).ok()?;
    std::fs::write(&file, data).ok()?;
    Some(file)
}
