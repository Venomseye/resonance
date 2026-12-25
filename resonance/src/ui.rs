//! Widget tree construction (no behaviour; see `app.rs`).

/// Upper bound for the queue slice size. Must stay well below `u32::MAX`: GTK adds the offset to the size.
pub const QUEUE_SLICE_MAX: u32 = i32::MAX as u32;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use resonance_core::lyrics::format_time;

use crate::glow::GlowBackground;
use crate::lyrics_view::LyricsView;

/// Cover size in song / queue rows, and the fixed column widths that keep the
/// sortable header aligned with the rows.
pub const ROW_COVER: i32 = 44;
pub const ALBUM_COL_W: i32 = 210;
pub const TIME_COL_W: i32 = 60;

/// Small square album art with rounded corners and a placeholder.
pub struct CoverWidget {
    pub frame: gtk::Box,
    pub image: gtk::Image,
}

impl CoverWidget {
    pub fn new(size: i32) -> Self {
        let image = gtk::Image::builder()
            .pixel_size(size)
            .icon_name("audio-x-generic-symbolic")
            .build();
        let frame = gtk::Box::builder()
            .overflow(gtk::Overflow::Hidden)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .width_request(size)
            .height_request(size)
            .build();
        frame.add_css_class("cover");
        frame.add_css_class("placeholder");
        if size <= 56 {
            frame.add_css_class("small");
        }
        frame.append(&image);
        // Never let the cover claim extra space from its row.
        frame.set_hexpand(false);
        frame.set_vexpand(false);
        let c = Self { frame, image };
        c.set(None);
        let img = c.image.clone();
        c.frame.connect_notify_local(Some("width-request"), move |f, _| {
            let size = f.width_request();
            img.set_pixel_size(if f.has_css_class("placeholder") {
                (size * 2 / 5).max(16)
            } else {
                size
            });
        });
        c
    }

    pub fn set(&self, texture: Option<&gtk::gdk::Texture>) {
        match texture {
            Some(t) => {
                self.image.set_paintable(Some(t));
                self.image.set_pixel_size(self.frame.width_request());
                self.frame.remove_css_class("placeholder");
            }
            None => {
                self.image.set_icon_name(Some("audio-x-generic-symbolic"));
                self.image.set_pixel_size((self.frame.width_request() * 2 / 5).max(16));
                self.frame.add_css_class("placeholder");
            }
        }
    }
}

/// Three animated bars shown on the song that is playing. Only animates
/// while visible.
pub fn eq_bars() -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder().content_width(16).content_height(14).build();
    area.add_css_class("eq-bars");
    let t0 = std::time::Instant::now();
    area.set_draw_func(move |a, cr, _w, h| {
        let c = a.color();
        cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, c.alpha() as f64);
        let t = t0.elapsed().as_secs_f64();
        let (bw, gap) = (3.0, 2.5);
        for k in 0..3 {
            let kf = k as f64;
            let level = 0.28 + 0.72 * ((t * (4.6 + kf * 1.7) + kf * 1.9).sin() * 0.5 + 0.5);
            let bar_h = (h as f64 * level).max(2.0);
            cr.rectangle(kf * (bw + gap), h as f64 - bar_h, bw, bar_h);
        }
        let _ = cr.fill();
    });
    // Animate only while on screen: a tick callback keeps the frame clock
    // running even when its widget is hidden.
    let tick: Rc<RefCell<Option<gtk::TickCallbackId>>> = Rc::default();
    let started = tick.clone();
    area.connect_map(move |a| {
        let id = a.add_tick_callback(|a, _| {
            a.queue_draw();
            glib::ControlFlow::Continue
        });
        if let Some(old) = started.replace(Some(id)) {
            old.remove();
        }
    });
    area.connect_unmap(move |_| {
        if let Some(id) = tick.take() {
            id.remove();
        }
    });
    area
}

/// A column header you can click to sort by.
pub struct SortButton {
    pub button: gtk::Button,
    arrow: gtk::Image,
}

impl SortButton {
    /// `right`: right-aligned column (arrow first so the text lines up with
    /// the values below it).
    fn new(label: &str, right: bool) -> Self {
        let text = gtk::Label::new(Some(label));
        let arrow = gtk::Image::from_icon_name("pan-up-symbolic");
        arrow.set_opacity(0.0);
        let content = gtk::Box::builder().spacing(4).build();
        if right {
            content.set_halign(gtk::Align::End);
            content.append(&arrow);
            content.append(&text);
        } else {
            content.append(&text);
            content.append(&arrow);
        }
        let button = gtk::Button::builder().child(&content).build();
        button.add_css_class("flat");
        button.add_css_class("sort-button");
        Self { button, arrow }
    }

    /// `None` = not the sort column; `Some(true)` = ascending.
    pub fn show_direction(&self, dir: Option<bool>) {
        match dir {
            None => {
                self.arrow.set_opacity(0.0);
                self.button.remove_css_class("sorted");
            }
            Some(asc) => {
                self.arrow
                    .set_icon_name(Some(if asc { "pan-up-symbolic" } else { "pan-down-symbolic" }));
                self.arrow.set_opacity(1.0);
                self.button.add_css_class("sorted");
            }
        }
    }
}

/// Widgets that disappear in narrow windows. The breakpoints keep a counter
/// so the narrow → tiny switch doesn't flicker.
#[derive(Default)]
pub struct Compact {
    narrow: Cell<i32>,
    widgets: RefCell<Vec<glib::WeakRef<gtk::Widget>>>,
}

impl Compact {
    pub fn is_compact(&self) -> bool {
        self.narrow.get() > 0
    }

    /// Hide `w` whenever the window is narrow (also for widgets created later,
    /// such as rows of a list).
    pub fn register(&self, w: &impl IsA<gtk::Widget>) {
        w.set_visible(!self.is_compact());
        let mut list = self.widgets.borrow_mut();
        list.retain(|x| x.upgrade().is_some());
        list.push(w.upcast_ref::<gtk::Widget>().downgrade());
    }

    fn adjust(&self, delta: i32) {
        self.narrow.set((self.narrow.get() + delta).max(0));
        let show = !self.is_compact();
        for w in self.widgets.borrow().iter().filter_map(|w| w.upgrade()) {
            w.set_visible(show);
        }
    }
}

pub struct Ui {
    pub window: adw::ApplicationWindow,
    pub toasts: adw::ToastOverlay,
    pub stack: adw::ViewStack,
    pub compact: Rc<Compact>,
    pub toolbar: adw::ToolbarView,
    pub search_revealer: gtk::Revealer,
    pub search_entry: gtk::SearchEntry,
    pub scan_spinner: gtk::Spinner,

    pub songs_stack: gtk::Stack,
    pub songs_view: gtk::ListView,
    pub songs_store: gio::ListStore,
    pub songs_filter: gtk::CustomFilter,
    pub songs_sorter: gtk::CustomSorter,
    pub songs_sorted: gtk::SortListModel,
    /// Title, Artist, Album, Time.
    pub sort_buttons: Vec<SortButton>,
    pub empty_add_button: gtk::Button,

    pub albums_nav: adw::NavigationView,
    pub albums_grid: gtk::GridView,
    pub albums_store: gio::ListStore,
    pub albums_filter: gtk::CustomFilter,

    pub queue_stack: gtk::Stack,
    pub queue_list: gtk::ListView,
    pub queue_store: gio::ListStore,
    pub queue_slice: gtk::SliceListModel,
    pub queue_now: gtk::Box,
    pub queue_up_title: gtk::Label,
    pub queue_summary: gtk::Label,
    pub queue_clear: gtk::Button,
    pub queue_locate: gtk::Button,
    pub queue_history: gtk::ToggleButton,

    pub np_stack: gtk::Stack,
    pub np_cover: CoverWidget,
    pub np_title: gtk::Label,
    pub np_artist: gtk::Label,
    pub np_source: gtk::Label,
    pub np_offset: gtk::Label,
    pub np_offset_minus: gtk::Button,
    pub np_offset_plus: gtk::Button,
    pub np_offset_reset: gtk::Button,
    pub lyrics: Rc<LyricsView>,
    pub glow: GlowBackground,

    pub bar_cover: CoverWidget,
    pub bar_info: gtk::Box,
    pub bar_title: gtk::Label,
    pub bar_artist: gtk::Label,
    pub format_badge: gtk::Button,
    pub info_button: gtk::Button,
    pub play_button: gtk::Button,
    pub prev_button: gtk::Button,
    pub next_button: gtk::Button,
    pub shuffle_button: gtk::ToggleButton,
    pub repeat_button: gtk::Button,
    pub seek: gtk::Scale,
    pub elapsed: gtk::Label,
    pub duration: gtk::Label,
    pub mute_button: gtk::Button,
    pub volume: gtk::Scale,
}

fn icon_button(icon: &str, tooltip: &str) -> gtk::Button {
    let b = gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tooltip)
        .valign(gtk::Align::Center)
        .build();
    b.add_css_class("flat");
    b.add_css_class("circular");
    b
}

/// Floating time label that follows the pointer along the progress bar and
/// shows the time under it while hovering or dragging.
fn attach_seek_tooltip(seek: &gtk::Scale) {
    let tip = gtk::Label::new(Some("0:00"));
    let pop = gtk::Popover::builder()
        .autohide(false)
        .can_target(false)
        .has_arrow(false)
        .position(gtk::PositionType::Top)
        .child(&tip)
        .build();
    pop.add_css_class("seek-tip");
    pop.set_parent(seek);

    let show = {
        let (seek, pop, tip) = (seek.clone(), pop.clone(), tip.clone());
        move |x: f64| {
            let r = seek.range_rect();
            let width = r.width().max(1) as f64;
            let frac = ((x - r.x() as f64) / width).clamp(0.0, 1.0);
            tip.set_text(&format_time((seek.adjustment().upper() * frac) as u64));
            pop.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32, r.y(), 1, r.height())));
            if !pop.is_visible() {
                pop.popup();
            }
            pop.present();
        }
    };
    let motion = gtk::EventControllerMotion::new();
    let show2 = show.clone();
    motion.connect_motion(move |_, x, _| show2(x));
    let pop2 = pop.clone();
    motion.connect_leave(move |_| pop2.popdown());
    seek.add_controller(motion);
    // While dragging, follow the value (keyboard changes too).
    let (seek2, show3) = (seek.clone(), show);
    seek.connect_change_value(move |_, _, v| {
        let r = seek2.range_rect();
        let upper = seek2.adjustment().upper().max(1.0);
        show3(r.x() as f64 + r.width() as f64 * (v / upper).clamp(0.0, 1.0));
        glib::Propagation::Proceed
    });
}

fn primary_menu() -> gio::Menu {
    let menu = gio::Menu::new();
    let s1 = gio::Menu::new();
    s1.append(Some("_Add Music Folder…"), Some("win.add-folder"));
    s1.append(Some("_Rescan Library"), Some("win.rescan"));
    menu.append_section(None, &s1);
    let s2 = gio::Menu::new();
    let shuffle = gio::Menu::new();
    shuffle.append(
        Some("_Balanced (spread artists & albums)"),
        Some("win.shuffle-mode::balanced"),
    );
    shuffle.append(Some("_Random"), Some("win.shuffle-mode::random"));
    s2.append_submenu(Some("_Shuffle Mode"), &shuffle);
    s2.append(Some("P_lugins"), Some("win.plugins"));
    s2.append(Some("_Preferences"), Some("win.preferences"));
    menu.append_section(None, &s2);
    let s3 = gio::Menu::new();
    s3.append(Some("_Keyboard Shortcuts"), Some("win.show-help-overlay"));
    s3.append(Some("_About Resonance"), Some("win.about"));
    s3.append(Some("_Quit"), Some("app.quit"));
    menu.append_section(None, &s3);
    menu
}

pub fn build(app: &adw::Application) -> Ui {
    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Resonance")
        .default_width(1180)
        .default_height(760)
        .width_request(360)
        .height_request(420)
        .build();
    window.add_css_class("resonance");
    let compact = Rc::new(Compact::default());

    // ----- header: tabs + menu -----
    let header = adw::HeaderBar::new();
    header.add_css_class("flat");
    let stack = adw::ViewStack::new();
    let switcher = adw::ViewSwitcher::builder()
        .stack(&stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .build();
    header.set_title_widget(Some(&switcher));
    let scan_spinner = gtk::Spinner::builder()
        .tooltip_text("Scanning library…")
        .visible(false)
        .build();
    header.pack_start(&scan_spinner);
    let menu_button = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .menu_model(&primary_menu())
        .tooltip_text("Main Menu")
        .primary(true)
        .build();
    header.pack_end(&menu_button);

    // ----- the one search field (Songs and Albums only) -----
    let search_entry = gtk::SearchEntry::builder()
        .placeholder_text("Search songs, artists, albums")
        .hexpand(true)
        .width_chars(46)
        .build();
    search_entry.add_css_class("search-pill");
    let search_clamp = adw::Clamp::builder()
        .hexpand(true)
        .maximum_size(560)
        .tightening_threshold(420)
        .child(&search_entry)
        .margin_start(16)
        .margin_end(16)
        .margin_bottom(8)
        .build();
    let search_revealer = gtk::Revealer::builder()
        .hexpand(true)
        .transition_type(gtk::RevealerTransitionType::SlideDown)
        .transition_duration(220)
        .reveal_child(true)
        .child(&search_clamp)
        .build();

    // ----- songs page -----
    let songs_store = gio::ListStore::new::<glib::BoxedAnyObject>();
    let songs_filter = gtk::CustomFilter::new(|_| true);
    let songs_filtered = gtk::FilterListModel::new(Some(songs_store.clone()), Some(songs_filter.clone()));
    let songs_sorter = gtk::CustomSorter::new(|_, _| gtk::Ordering::Equal);
    let songs_sorted = gtk::SortListModel::new(Some(songs_filtered), Some(songs_sorter.clone()));
    let selection = gtk::SingleSelection::builder()
        .model(&songs_sorted)
        .autoselect(false)
        .can_unselect(true)
        .build();
    let songs_view = gtk::ListView::builder().model(&selection).build();
    songs_view.add_css_class("songs-list");
    let songs_scroller = gtk::ScrolledWindow::builder()
        .child(&songs_view)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();

    // Sortable column headers, aligned with the row layout.
    let sort_buttons: Vec<SortButton> = ["Title", "Artist", "Album", "Time"]
        .into_iter()
        .map(|l| SortButton::new(l, l == "Time"))
        .collect();
    let header_left = gtk::Box::builder().spacing(12).hexpand(true).build();
    header_left.set_margin_start(ROW_COVER + 14);
    header_left.append(&sort_buttons[0].button);
    header_left.append(&sort_buttons[1].button);
    sort_buttons[2].button.set_width_request(ALBUM_COL_W);
    sort_buttons[2].button.set_halign(gtk::Align::Start);
    sort_buttons[3].button.set_width_request(TIME_COL_W);
    sort_buttons[3].button.set_halign(gtk::Align::End);
    sort_buttons[3].button.set_hexpand(true);
    for i in [1, 3] {
        sort_buttons[i].button.add_css_class("end");
    }
    // Fixed slots as wide as the row columns, whatever the buttons' margins.
    let album_head = gtk::Box::builder().width_request(ALBUM_COL_W).hexpand(false).build();
    album_head.append(&sort_buttons[2].button);
    let time_head = gtk::Box::builder().width_request(TIME_COL_W).hexpand(false).build();
    time_head.append(&sort_buttons[3].button);
    let songs_header = gtk::Box::builder().spacing(14).build();
    songs_header.add_css_class("songs-header");
    songs_header.append(&header_left);
    songs_header.append(&album_head);
    songs_header.append(&time_head);
    compact.register(&album_head);
    let songs_list_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    songs_list_box.append(&songs_header);
    songs_list_box.append(&songs_scroller);

    let empty_add_button = gtk::Button::builder()
        .label("Add Music Folder")
        .halign(gtk::Align::Center)
        .build();
    empty_add_button.add_css_class("pill");
    empty_add_button.add_css_class("suggested-action");
    let empty = adw::StatusPage::builder()
        .icon_name("folder-music-symbolic")
        .title("No Music Yet")
        .description("Add a folder with your music. Everything stays on this computer.")
        .child(&empty_add_button)
        .build();
    let no_results = adw::StatusPage::builder()
        .icon_name("system-search-symbolic")
        .title("No Results")
        .description("Try a different search.")
        .build();
    let songs_stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .transition_duration(180)
        .build();
    songs_stack.add_named(&empty, Some("empty"));
    songs_stack.add_named(&songs_list_box, Some("list"));
    songs_stack.add_named(&no_results, Some("no-results"));

    // ----- albums page -----
    let albums_store = gio::ListStore::new::<glib::BoxedAnyObject>();
    let albums_filter = gtk::CustomFilter::new(|_| true);
    let albums_filtered = gtk::FilterListModel::new(Some(albums_store.clone()), Some(albums_filter.clone()));
    let albums_grid = gtk::GridView::builder()
        .model(&gtk::NoSelection::new(Some(albums_filtered)))
        .single_click_activate(true)
        .max_columns(12)
        .min_columns(1)
        .build();
    albums_grid.add_css_class("albums-grid");
    let albums_scroller = gtk::ScrolledWindow::builder()
        .child(&albums_grid)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let albums_root_page = adw::NavigationPage::builder()
        .title("Albums")
        .tag("albums")
        .child(&albums_scroller)
        .build();
    let albums_nav = adw::NavigationView::new();
    albums_nav.add(&albums_root_page);

    // ----- queue page: "Now playing" on top, "Up next" below -----
    let queue_store = gio::ListStore::new::<glib::BoxedAnyObject>();
    let queue_slice = gtk::SliceListModel::new(Some(queue_store.clone()), 0, QUEUE_SLICE_MAX);
    let queue_list = gtk::ListView::builder()
        .model(&gtk::NoSelection::new(Some(queue_slice.clone())))
        .single_click_activate(false)
        .build();
    queue_list.add_css_class("queue-list");
    let queue_summary = gtk::Label::builder().xalign(0.0).hexpand(true).build();
    queue_summary.add_css_class("dim-label");
    let queue_history = gtk::ToggleButton::builder()
        .label("Played")
        .tooltip_text("Show songs that already played")
        .valign(gtk::Align::Center)
        .build();
    queue_history.add_css_class("flat");
    queue_history.add_css_class("pill-toggle");
    let queue_locate = icon_button("go-top-symbolic", "Scroll to Top");
    let queue_clear = gtk::Button::builder()
        .label("Clear")
        .tooltip_text("Clear Queue")
        .valign(gtk::Align::Center)
        .build();
    queue_clear.add_css_class("flat");
    queue_clear.add_css_class("pill-toggle");
    let queue_tools = gtk::Box::builder().spacing(6).build();
    queue_tools.add_css_class("queue-tools");
    queue_tools.append(&queue_summary);
    queue_tools.append(&queue_history);
    queue_tools.append(&queue_locate);
    queue_tools.append(&queue_clear);
    let now_title = gtk::Label::builder().label("Now Playing").xalign(0.0).build();
    now_title.add_css_class("section-title");
    let queue_now = gtk::Box::new(gtk::Orientation::Vertical, 0);
    queue_now.add_css_class("queue-now");
    let queue_up_title = gtk::Label::builder().label("Up Next").xalign(0.0).build();
    queue_up_title.add_css_class("section-title");
    let queue_scroller = gtk::ScrolledWindow::builder()
        .child(&queue_list)
        .vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    let queue_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    queue_box.append(&queue_tools);
    queue_box.append(&now_title);
    queue_box.append(&queue_now);
    queue_box.append(&queue_up_title);
    queue_box.append(&queue_scroller);
    let queue_empty = adw::StatusPage::builder()
        .icon_name("view-list-symbolic")
        .title("Queue Is Empty")
        .description("Play a song or album, or use “Add to Queue” from the right-click menu.")
        .build();
    let queue_stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .transition_duration(180)
        .build();
    queue_stack.add_named(&queue_empty, Some("empty"));
    queue_stack.add_named(&queue_box, Some("list"));

    // ----- now playing page: glow background + compact info + lyrics -----
    let lyrics = LyricsView::new();
    let glow = GlowBackground::new();
    let np_cover = CoverWidget::new(216);
    np_cover.frame.add_css_class("np-cover");
    let np_title = gtk::Label::builder()
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .justify(gtk::Justification::Center)
        .lines(2)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    np_title.add_css_class("np-title");
    let np_artist = gtk::Label::builder()
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .justify(gtk::Justification::Center)
        .lines(2)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    np_artist.add_css_class("np-artist");
    let np_source = gtk::Label::builder()
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .justify(gtk::Justification::Center)
        .lines(2)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    np_source.add_css_class("np-source");

    // Lyrics timing lives behind a small button.
    let np_offset_minus = gtk::Button::builder()
        .icon_name("list-remove-symbolic")
        .tooltip_text("Lyrics Earlier (Ctrl+[)")
        .build();
    let np_offset_plus = gtk::Button::builder()
        .icon_name("list-add-symbolic")
        .tooltip_text("Lyrics Later (Ctrl+])")
        .build();
    let np_offset_reset = gtk::Button::builder()
        .icon_name("edit-undo-symbolic")
        .tooltip_text("Reset Lyrics Timing")
        .build();
    for b in [&np_offset_minus, &np_offset_plus, &np_offset_reset] {
        b.add_css_class("circular");
    }
    let np_offset = gtk::Label::new(Some("Sync +0.00 s"));
    np_offset.add_css_class("numeric");
    np_offset.set_width_chars(13);
    let offset_row = gtk::Box::builder()
        .spacing(8)
        .margin_top(10)
        .margin_bottom(10)
        .margin_start(10)
        .margin_end(10)
        .build();
    offset_row.append(&np_offset_minus);
    offset_row.append(&np_offset);
    offset_row.append(&np_offset_plus);
    offset_row.append(&np_offset_reset);
    let offset_title = gtk::Label::builder()
        .label("Lyrics timing")
        .xalign(0.0)
        .margin_top(10)
        .margin_start(14)
        .build();
    offset_title.add_css_class("dim-label");
    let offset_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    offset_box.append(&offset_title);
    offset_box.append(&offset_row);
    let offset_popover = gtk::Popover::builder().child(&offset_box).build();
    offset_popover.add_css_class("offset-popover");
    let offset_button = gtk::MenuButton::builder()
        .icon_name("preferences-system-time-symbolic")
        .tooltip_text("Adjust Lyrics Timing")
        .popover(&offset_popover)
        .halign(gtk::Align::Center)
        .build();
    offset_button.add_css_class("circular");
    offset_button.add_css_class("np-sync");

    let np_side = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .valign(gtk::Align::Center)
        .width_request(260)
        .margin_start(40)
        .margin_end(8)
        .margin_top(18)
        .margin_bottom(18)
        .build();
    np_side.add_css_class("np-side");
    // The text sits over a blank block with the most lines it can have, so
    // this column is the same size for every song and the cover never moves.
    let reserve = gtk::Box::new(gtk::Orientation::Vertical, 6);
    for class in ["np-title", "np-artist", "np-source"] {
        let two_lines = gtk::Label::new(Some(" \n "));
        two_lines.add_css_class(class);
        reserve.append(&two_lines);
    }
    reserve.append(&gtk::Box::builder().height_request(48).build());
    let text_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
    text_box.append(&np_title);
    text_box.append(&np_artist);
    text_box.append(&np_source);
    text_box.append(&offset_button);
    let np_text = gtk::Overlay::new();
    np_text.set_child(Some(&reserve));
    np_text.add_overlay(&text_box);
    np_side.append(&np_cover.frame);
    np_side.append(&np_text);

    let np_content = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    np_content.append(&np_side);
    np_content.append(&lyrics.root);
    // Keep cover and lyrics together in the middle of very wide windows.
    let np_clamp = adw::Clamp::builder()
        .maximum_size(1550)
        .tightening_threshold(1550)
        .child(&np_content)
        .vexpand(true)
        .build();
    // A blank strip as tall as the header: the glow runs behind the menu, the
    // lyrics stop below it.
    let header_space = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let header_height = gtk::SizeGroup::new(gtk::SizeGroupMode::Vertical);
    header_height.add_widget(&header);
    header_height.add_widget(&header_space);
    let np_page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    np_page.append(&header_space);
    np_page.append(&np_clamp);
    let nothing = adw::StatusPage::builder()
        .icon_name("audio-x-generic-symbolic")
        .title("Nothing Playing")
        .description("Pick a song to see its lyrics here.")
        .build();
    nothing.add_css_class("np-empty");
    let np_stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .transition_duration(250)
        .build();
    np_stack.add_named(&nothing, Some("nothing"));
    np_stack.add_named(&np_page, Some("playing"));
    np_stack.set_vexpand(true);
    let np_overlay = gtk::Overlay::new();
    np_overlay.add_css_class("now-playing");
    np_overlay.set_child(Some(&glow));
    np_overlay.add_overlay(&np_stack);
    np_overlay.set_measure_overlay(&np_stack, true);

    stack.add_titled_with_icon(&songs_stack, Some("songs"), "Songs", "audio-x-generic-symbolic");
    stack.add_titled_with_icon(&albums_nav, Some("albums"), "Albums", "view-grid-symbolic");
    stack.add_titled_with_icon(&queue_stack, Some("queue"), "Queue", "view-list-symbolic");
    stack.add_titled_with_icon(&np_overlay, Some("lyrics"), "Lyrics", "media-view-subtitles-symbolic");

    // ----- player bar -----
    let bar_cover = CoverWidget::new(64);
    let bar_title = gtk::Label::builder()
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .label("Not playing")
        .build();
    bar_title.add_css_class("bar-title");
    let bar_artist = gtk::Label::builder()
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    bar_artist.add_css_class("bar-artist");
    let format_badge = gtk::Button::builder()
        .halign(gtk::Align::Start)
        .tooltip_text("Audio Info")
        .visible(false)
        .build();
    format_badge.add_css_class("format-badge");
    format_badge.add_css_class("flat");
    let titles = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .valign(gtk::Align::Center)
        .spacing(2)
        .hexpand(true)
        .build();
    titles.append(&bar_title);
    titles.append(&bar_artist);
    titles.append(&format_badge);
    let bar_info = gtk::Box::builder().spacing(14).width_request(300).build();
    bar_info.append(&bar_cover.frame);
    bar_info.append(&titles);
    bar_info.set_cursor_from_name(Some("pointer"));
    bar_info.set_tooltip_text(Some("Show Lyrics"));

    let shuffle_button = gtk::ToggleButton::builder()
        .icon_name("media-playlist-shuffle-symbolic")
        .tooltip_text("Shuffle (Ctrl+S)")
        .valign(gtk::Align::Center)
        .build();
    shuffle_button.add_css_class("flat");
    shuffle_button.add_css_class("circular");
    shuffle_button.add_css_class("mode-toggle");
    let prev_button = icon_button("media-skip-backward-symbolic", "Previous (Ctrl+←)");
    prev_button.add_css_class("transport");
    let play_button = gtk::Button::builder()
        .icon_name("media-playback-start-symbolic")
        .tooltip_text("Play (Space)")
        .valign(gtk::Align::Center)
        .build();
    play_button.add_css_class("circular");
    play_button.add_css_class("play-button");
    let next_button = icon_button("media-skip-forward-symbolic", "Next (Ctrl+→)");
    next_button.add_css_class("transport");
    let repeat_button = icon_button("media-playlist-repeat-symbolic", "Repeat: Off (Ctrl+R)");
    repeat_button.add_css_class("mode-toggle");
    let controls = gtk::Box::builder().spacing(10).halign(gtk::Align::Center).build();
    for w in [
        shuffle_button.upcast_ref::<gtk::Widget>(),
        prev_button.upcast_ref(),
        play_button.upcast_ref(),
        next_button.upcast_ref(),
        repeat_button.upcast_ref(),
    ] {
        controls.append(w);
    }

    let seek = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 1.0);
    seek.set_hexpand(true);
    seek.set_draw_value(false);
    seek.set_valign(gtk::Align::Center);
    seek.add_css_class("seek");
    attach_seek_tooltip(&seek);
    let elapsed = gtk::Label::builder().label("0:00").width_chars(5).xalign(1.0).build();
    elapsed.add_css_class("numeric");
    elapsed.add_css_class("time-label");
    let duration = gtk::Label::builder().label("0:00").width_chars(5).xalign(0.0).build();
    duration.add_css_class("numeric");
    duration.add_css_class("time-label");
    let seek_row = gtk::Box::builder().spacing(12).margin_top(2).build();
    seek_row.append(&elapsed);
    seek_row.append(&seek);
    seek_row.append(&duration);
    let center = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    center.append(&controls);
    center.append(&seek_row);
    let center_clamp = adw::Clamp::builder()
        .maximum_size(640)
        .child(&center)
        .hexpand(true)
        .build();

    let info_button = icon_button("resonance-info-symbolic", "Audio Info");
    info_button.set_sensitive(false);
    let mute_button = icon_button("audio-volume-high-symbolic", "Mute (M)");
    let volume = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0.0, 1.0, 0.01);
    volume.set_draw_value(false);
    volume.set_width_request(110);
    volume.set_valign(gtk::Align::Center);
    volume.set_tooltip_text(Some("Volume (Ctrl+↑/↓)"));
    volume.add_css_class("volume");
    let right = gtk::Box::builder()
        .spacing(4)
        .halign(gtk::Align::End)
        .width_request(300)
        .build();
    right.append(&info_button);
    right.append(&mute_button);
    right.append(&volume);

    let bar = gtk::CenterBox::new();
    bar.add_css_class("player-bar");
    bar.set_start_widget(Some(&bar_info));
    bar.set_center_widget(Some(&center_clamp));
    bar.set_end_widget(Some(&right));

    // ----- assemble -----
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&header);
    toolbar.add_top_bar(&search_revealer);
    toolbar.set_content(Some(&stack));
    toolbar.add_bottom_bar(&bar);
    let switcher_bar = adw::ViewSwitcherBar::builder().stack(&stack).build();
    toolbar.add_bottom_bar(&switcher_bar);
    toolbar.set_bottom_bar_style(adw::ToolbarStyle::Flat);
    toolbar.set_top_bar_style(adw::ToolbarStyle::Flat);
    let narrow_title = adw::WindowTitle::new("Resonance", "");
    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&toolbar));
    window.set_content(Some(&toasts));

    // Responsive layout. libadwaita applies only ONE breakpoint at a time
    // (the first that matches), so each one lists every setter it needs and
    // the width ranges don't overlap.
    let bp = |cond: &str| adw::Breakpoint::new(adw::BreakpointCondition::parse(cond).expect("valid breakpoint"));
    let count = |b: &adw::Breakpoint| {
        let c = compact.clone();
        b.connect_apply(move |_| c.adjust(1));
        let c = compact.clone();
        b.connect_unapply(move |_| c.adjust(-1));
    };
    let shared = |b: &adw::Breakpoint| {
        // Tabs move to the bottom bar; header shows the app title.
        b.add_setter(&header, "title-widget", Some(&narrow_title.to_value()));
        b.add_setter(&switcher_bar, "reveal", Some(&true.to_value()));
        b.add_setter(&np_side, "visible", Some(&false.to_value()));
        b.add_setter(&right, "width-request", Some(&(-1).to_value()));
        b.add_setter(&bar_info, "width-request", Some(&(-1).to_value()));
        b.add_setter(&volume, "visible", Some(&false.to_value()));
        count(b);
    };
    let tiny = bp("max-width: 519sp");
    shared(&tiny);
    tiny.add_setter(&titles, "visible", Some(&false.to_value()));
    tiny.add_setter(&shuffle_button, "visible", Some(&false.to_value()));
    tiny.add_setter(&repeat_button, "visible", Some(&false.to_value()));
    tiny.add_setter(&info_button, "visible", Some(&false.to_value()));
    let narrow = bp("min-width: 520sp and max-width: 820sp");
    shared(&narrow);
    // Wide but short: smaller cover so the lyrics page side column fits.
    let short = bp("min-width: 821sp and max-height: 640sp");
    for prop in ["width-request", "height-request"] {
        short.add_setter(&np_cover.frame, prop, Some(&150.to_value()));
    }
    // Big windows: a larger cover.
    let wide = bp("min-width: 1400sp and min-height: 850sp");
    for prop in ["width-request", "height-request"] {
        wide.add_setter(&np_cover.frame, prop, Some(&320.to_value()));
    }
    for b in [tiny, narrow, short, wide] {
        window.add_breakpoint(b);
    }

    #[allow(deprecated)]
    window.set_help_overlay(Some(&shortcuts_window()));

    Ui {
        window,
        toasts,
        stack,
        compact,
        toolbar,
        search_revealer,
        search_entry,
        scan_spinner,
        songs_stack,
        songs_view,
        songs_store,
        songs_filter,
        songs_sorter,
        songs_sorted,
        sort_buttons,
        empty_add_button,
        albums_nav,
        albums_grid,
        albums_store,
        albums_filter,
        queue_stack,
        queue_list,
        queue_store,
        queue_slice,
        queue_now,
        queue_up_title,
        queue_summary,
        queue_clear,
        queue_locate,
        queue_history,
        np_stack,
        np_cover,
        np_title,
        np_artist,
        np_source,
        np_offset,
        np_offset_minus,
        np_offset_plus,
        np_offset_reset,
        lyrics,
        glow,
        bar_cover,
        bar_info,
        bar_title,
        bar_artist,
        format_badge,
        info_button,
        play_button,
        prev_button,
        next_button,
        shuffle_button,
        repeat_button,
        seek,
        elapsed,
        duration,
        mute_button,
        volume,
    }
}

pub const SHORTCUTS: &[(&str, &[(&str, &str)])] = &[
    (
        "Playback",
        &[
            ("space", "Play / Pause"),
            ("<Ctrl>Right", "Next track"),
            ("<Ctrl>Left", "Previous track"),
            ("<Shift>Right", "Seek forward 5 s"),
            ("<Shift>Left", "Seek backward 5 s"),
            ("<Ctrl>period", "Stop"),
            ("<Ctrl>s", "Toggle shuffle"),
            ("<Ctrl>r", "Cycle repeat (off / all / one)"),
        ],
    ),
    (
        "Volume",
        &[
            ("<Ctrl>Up", "Volume up"),
            ("<Ctrl>Down", "Volume down"),
            ("m", "Mute / unmute"),
        ],
    ),
    (
        "Lyrics",
        &[
            ("<Ctrl>l", "Show lyrics"),
            ("<Ctrl>bracketleft", "Lyrics earlier (−0.25 s)"),
            ("<Ctrl>bracketright", "Lyrics later (+0.25 s)"),
        ],
    ),
    (
        "Navigation",
        &[
            ("<Ctrl>1", "Songs"),
            ("<Ctrl>2", "Albums"),
            ("<Ctrl>3", "Queue"),
            ("<Ctrl>4", "Lyrics"),
            ("<Ctrl>f", "Search"),
        ],
    ),
    (
        "General",
        &[
            ("<Ctrl>o", "Add music folder"),
            ("F5", "Rescan library"),
            ("<Ctrl><Shift>p", "Plugins"),
            ("<Ctrl>comma", "Preferences"),
            ("<Ctrl>question", "Keyboard shortcuts"),
            ("<Ctrl>q", "Quit"),
        ],
    ),
];

#[allow(deprecated)]
fn shortcuts_window() -> gtk::ShortcutsWindow {
    let mut xml = String::from(
        r#"<interface><object class="GtkShortcutsWindow" id="w"><property name="modal">1</property><child><object class="GtkShortcutsSection"><property name="section-name">main</property><property name="max-height">12</property>"#,
    );
    for (group, items) in SHORTCUTS {
        xml.push_str(&format!(
            r#"<child><object class="GtkShortcutsGroup"><property name="title">{}</property>"#,
            glib::markup_escape_text(group)
        ));
        for (accel, title) in *items {
            xml.push_str(&format!(
                r#"<child><object class="GtkShortcutsShortcut"><property name="accelerator">{}</property><property name="title">{}</property></object></child>"#,
                glib::markup_escape_text(accel),
                glib::markup_escape_text(title)
            ));
        }
        xml.push_str("</object></child>");
    }
    xml.push_str("</object></child></object></interface>");
    gtk::Builder::from_string(&xml).object("w").expect("shortcuts window")
}
