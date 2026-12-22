//! FreePaper: browse wallpaper sites and apply wallpapers on KDE Plasma.
//!
//! Threading model, which is what keeps the UI responsive:
//! - The UI thread runs the Slint event loop and owns all UI state (`App`, `State`).
//! - All network I/O, disk I/O, image decoding and D-Bus calls run on a tokio
//!   runtime (`Io`). Decoding additionally goes through `spawn_blocking`.
//! - The UI thread awaits that work with `slint::spawn_local`, so results land
//!   back on the UI thread with no locking. Each list and the preview carry a
//!   generation counter, so results from a superseded search are dropped.
//!
//! `FreePaper --next` runs headless (no window) and applies the next wallpaper;
//! the Rotation's systemd timer calls it. `FreePaper --tray` starts hidden in the tray.

#![allow(non_snake_case)] // the crate is named "FreePaper"

mod autochange;
mod cache;
mod config;
mod custom_view;
mod device;
mod imaging;
mod model;
mod net;
mod paths;
mod plasma;
mod sources;
mod store;
mod theme;
mod library;
mod packs;
mod packs_view;
mod setups;
mod setups_view;
mod transfer;
mod transfer_view;
mod update;
mod upscale;

use std::cell::RefCell;
use std::collections::HashSet;
use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, VecModel};

use config::{Config, Pool};
use model::{Item, url_ext};
use sources::{Auth, Page, Query, SIZES, Size, Sorting, SourceKind};

slint::include_modules!();

/// Thumbnails are decoded no larger than this (most sources serve ~432–640px thumbs).
const THUMB_MAX: u32 = 640;
/// How much of a GIF is fetched to show its first frame in a tile.
const GIF_START: usize = 384 * 1024;
/// Concurrent thumbnail downloads.
const THUMB_SLOTS: usize = 8;
const DECODE_SLOTS: usize = 3;
/// Stop auto-paging a source after this many pages in a row added nothing
/// (e.g. everything filtered out by the minimum resolution).
const MAX_EMPTY_PAGES: u32 = 3;
/// Fewer tiles than this may not fill the window (see `App::refill`)…
const FEW_TILES: usize = 24;
/// …and how often one search asks for more because of that.
const MAX_REFILLS: u32 = 3;
/// How long the first page to arrive waits for the other sources before showing.
const MIX_WINDOW: Duration = Duration::from_millis(900);
/// Browsing Everything: the longest the first tiles wait for an animated source.
const MIX_ANIMATED_WAIT: Duration = Duration::from_millis(3500);
/// Thumbnails applied per tick, and the tick (≈ one frame at 120 Hz).
const THUMBS_PER_TICK: usize = 3;
const THUMB_DRIP_INTERVAL: Duration = Duration::from_millis(8);

/// Open a URL in the default browser without blocking.
pub fn open_url(url: &str) -> Result<()> {
    let mut child = std::process::Command::new("xdg-open").arg(url).spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Everything background tasks need. `Send + Sync`, shared via `Arc`.
struct Io {
    http: reqwest::Client,
    paths: paths::Paths,
    thumb_slots: tokio::sync::Semaphore,
    /// Limits how many thumbnails are decoded at once, so decoding a whole page
    /// of results doesn't take every CPU core away from drawing.
    decode_slots: tokio::sync::Semaphore,
    rt: tokio::runtime::Handle,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListKind {
    /// Search results; kept while you look at other tabs.
    Browse,
    /// Favorites / downloads / history; rebuilt each time the tab opens.
    Other,
}

struct Listing {
    model: Rc<VecModel<Tile>>,
    items: Vec<Item>,
    generation: u64,
}

impl Listing {
    fn new() -> Self {
        Listing { model: Rc::new(VecModel::default()), items: Vec::new(), generation: 0 }
    }

    /// Work out where every tile sits for a grid `cols` wide and move the ones
    /// that are somewhere else. Returns the tallest column's (tiles, ratios summed).
    fn relayout(&self, cols: usize, extra: f32) -> (i32, f32) {
        let (places, bottom) = pack_columns(self.items.iter().map(tile_ratio), cols, extra);
        for (row, (col, above, top)) in places.into_iter().enumerate() {
            let Some(mut tile) = self.model.row_data(row) else { break };
            let ratio = tile_ratio(&self.items[row]);
            if tile.col != col || tile.above != above || tile.top != top || tile.ratio != ratio {
                (tile.col, tile.above, tile.top, tile.ratio) = (col, above, top, ratio);
                self.model.set_row_data(row, tile);
            }
        }
        bottom
    }

    /// Replace the contents. Returns the new generation.
    fn fill(&mut self, items: Vec<Item>, favorites: &HashSet<String>) -> u64 {
        self.generation += 1;
        self.model
            .set_vec(items.iter().map(|i| tile_for(i, favorites.contains(&i.id))).collect::<Vec<_>>());
        self.items = items;
        self.generation
    }
}

/// Paging state for one source within the current search.
struct Cursor {
    kind: SourceKind,
    /// asks the source for its videos and GIFs rather than its pictures
    videos: bool,
    page: u32,
    cursor: Option<String>,
    has_more: bool,
    busy: bool,
    count: usize,
    total: Option<u64>,
    empty_pages: u32,
    error: Option<String>,
    /// the source itself has more pages (`has_more` also counts `held`)
    source_more: bool,
    /// Everything: animated wallpapers over the per-page cap, shown with later pages
    held: std::collections::VecDeque<Item>,
}

impl Cursor {
    fn new(kind: SourceKind, videos: bool) -> Self {
        Cursor { kind, videos, page: 1, cursor: None, has_more: true, busy: false, count: 0, total: None, empty_pages: 0, error: None, source_more: true, held: Default::default() }
    }
}

struct State {
    view: i32,
    browse: Listing,
    other: Listing,
    browse_scroll: f32,
    query: Option<Query>,
    cursors: Vec<Cursor>,
    favorites: HashSet<String>,
    downloaded: HashSet<String>,
    preview: Option<Item>,
    preview_generation: u64,
    /// Bumped on every hover-peek start/stop; stale peek loads are dropped.
    peek_generation: u64,
    /// The Collection shown in view 4.
    collection: Option<i64>,
    /// A Rotation member was applied by hand; waiting for "keep on / switch off".
    pending_keep: Option<String>,
    /// Rotation pop-up rows → set (Favorites, Downloads, then each Collection).
    rotation_choices: Vec<(Pool, Option<i64>)>,
    /// A system tray exists, so closing the window hides instead of quitting.
    tray_available: bool,
    packs: packs_view::PacksState,
    /// Result pages (one list per source page) waiting to be mixed into the grid,
    /// and the search generation they belong to.
    pending: Vec<Vec<Item>>,
    pending_generation: u64,
    /// when the current search began
    search_started: std::time::Instant,
    /// Fingerprints of the pictures showing in Browse: (fingerprint, item id, pixels),
    /// the search generation they belong to, and how many duplicates were dropped.
    prints: Vec<(u64, String, u64)>,
    prints_generation: u64,
    duplicates: usize,
    /// how often this search asked for more because too few tiles were left
    refills: u32,
    applying: bool,
    /// the screen's height ÷ width when the crop pop-up was opened
    crop_screen: f32,
    /// and the wallpaper's own height ÷ width
    crop_shape: f32,
    /// and the screen's size, for enlarging to
    crop_size: Option<(u32, u32)>,
    /// where the last copy for a phone or tablet went
    copy_folder: Option<std::path::PathBuf>,
    downloading: bool,
    config: Config,
    /// Config as it was when Settings opened, to see what changed on close.
    config_before: Config,
    /// Source ComboBox index → source (None = all selected sites).
    source_choices: Vec<Option<SourceKind>>,
    /// Settings card index → source.
    settings_rows: Vec<SourceKind>,
    /// "Put back" row index → removed source.
    removed_rows: Vec<SourceKind>,
}

impl State {
    fn listing(&self, kind: ListKind) -> &Listing {
        match kind {
            ListKind::Browse => &self.browse,
            ListKind::Other => &self.other,
        }
    }

    fn listing_mut(&mut self, kind: ListKind) -> &mut Listing {
        match kind {
            ListKind::Browse => &mut self.browse,
            ListKind::Other => &mut self.other,
        }
    }

    fn current(&self) -> &Listing {
        self.listing(if self.view == 0 { ListKind::Browse } else { ListKind::Other })
    }

    fn loading(&self) -> bool {
        self.cursors.iter().any(|c| c.busy)
    }

    fn find_item(&self, id: &str) -> Option<Item> {
        self.browse
            .items
            .iter()
            .chain(&self.other.items)
            .chain(&self.preview)
            .find(|i| i.id == id)
            .cloned()
    }
}

fn tile_for(item: &Item, favorite: bool) -> Tile {
    Tile {
        id: item.id.as_str().into(),
        thumb: Image::default(),
        loaded: false,
        label: item.label().into(),
        favorite,
        motion: match url_ext(&item.full_url).to_ascii_lowercase().as_str() {
            _ if !item.is_animated() => "",
            "gif" => "GIF",
            _ => "VIDEO",
        }
        .into(),
        // placed by `Listing::relayout`
        ratio: tile_ratio(item),
        col: 0,
        above: 0,
        top: 0.0,
    }
}

/// Whether a wallpaper of unknown shape turned out, by its `w`×`h` thumbnail,
/// not to be shaped for the phone or tablet asked for.
fn wrong_shape(size: Size, item: &Item, w: u32, h: u32) -> bool {
    let known = (item.width > 0 && item.height > 0) || item.shape > 0.0;
    size.tall() && !known && w > 0 && !size.shape_fits(h as f32 / w as f32)
}

/// The shape a wallpaper's tile takes: photo height ÷ width. Unknown → 16:9.
/// Extreme shapes are reined in so one panorama or screenshot can't wreck a column.
fn tile_ratio(item: &Item) -> f32 {
    let ratio = if item.width > 0 && item.height > 0 {
        item.height as f32 / item.width as f32
    } else if item.shape > 0.0 {
        item.shape
    } else {
        9.0 / 16.0
    };
    ratio.clamp(0.42, 2.0)
}

/// How far (as a log ratio, about 15 %) a wallpaper's shape may be from the
/// screen's before "Set as wallpaper" asks which part to show.
const CROP_ASK: f32 = 0.14;

/// Store key saying a wallpaper's file was saved because it was favorited.
fn kept_key(id: &str) -> String {
    format!("favorite.kept.{id}")
}

/// A short, stable mark of an address (FNV-1a), for cache file names.
fn url_mark(url: &str) -> u32 {
    url.bytes().fold(0x811c9dc5, |h, b| (h ^ b as u32).wrapping_mul(0x01000193))
}

/// Height ÷ width of a picture that size for the Peek, or `fallback` if unknown.
fn shape_of(width: u32, height: u32, fallback: f32) -> f32 {
    if width == 0 || height == 0 { fallback } else { (height as f32 / width as f32).clamp(0.3, 2.2) }
}

/// Where a tile sits: (column, tiles above it, their ratios summed).
type Place = (i32, i32, f32);

/// Put tiles into `cols` columns, each new tile under the shortest column.
/// Returns (column, tiles above, their ratios summed) per tile, and the same
/// two numbers for the tallest column's bottom.
fn pack_columns(ratios: impl Iterator<Item = f32>, cols: usize, extra: f32) -> (Vec<Place>, (i32, f32)) {
    let cols = cols.max(1);
    let mut columns = vec![(0i32, 0f32); cols];
    // `extra`: what each tile adds besides its photo (mat + gap), in photo widths
    let height = |c: &(i32, f32)| c.1 + c.0 as f32 * extra;
    let mut places = Vec::new();
    for ratio in ratios {
        let mut at = 0;
        for i in 1..cols {
            if height(&columns[i]) < height(&columns[at]) - 0.001 {
                at = i;
            }
        }
        places.push((at as i32, columns[at].0, columns[at].1));
        columns[at] = (columns[at].0 + 1, columns[at].1 + ratio);
    }
    let bottom = columns.iter().copied().fold((0, 0.0), |a, c| if height(&c) > height(&a) { c } else { a });
    (places, bottom)
}

fn source_row(kind: SourceKind, cfg: &Config) -> SourceRow {
    let enabled = cfg.is_enabled(kind);
    let ready = cfg.is_ready(kind);
    SourceRow {
        id: kind.id().into(),
        name: kind.name().into(),
        about: kind.about().into(),
        enabled,
        needs_key: kind.auth() == Auth::ApiKey,
        key_optional: kind.key_optional(),
        nsfw_note: kind.nsfw_note().into(),
        removable: Config::removable(kind),
        has_key: cfg.key(kind).is_some(),
        status: match (enabled, ready) {
            (false, _) => "Off",
            (true, true) if kind.key_optional() && cfg.key(kind).is_some() => "● Ready · key added",
            (true, true) => "● Ready",
            (true, false) => "Needs an API key",
        }
        .into(),
        ready,
    }
}

/// Sorting for Favorites / Downloads / History. Order matches the "Sort by" ComboBox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LocalSort {
    /// Most recently added first (the order the store returns).
    New,
    Old,
    /// Most often set as wallpaper.
    Hot,
    /// Highest resolution.
    Best,
    Random,
    BySite,
}

impl LocalSort {
    fn from_index(i: i32) -> Self {
        use LocalSort::*;
        [New, Old, Hot, Best, Random, BySite].get(i as usize).copied().unwrap_or(New)
    }
}

/// `items` arrive newest-first; every sort is stable so ties stay newest-first.
fn sort_local(items: &mut [Item], sort: LocalSort, apply_counts: &std::collections::HashMap<String, u32>) {
    match sort {
        LocalSort::New => {}
        LocalSort::Old => items.reverse(),
        LocalSort::Hot => items.sort_by_key(|i| std::cmp::Reverse(apply_counts.get(&i.id).copied().unwrap_or(0))),
        LocalSort::Best => items.sort_by_key(|i| std::cmp::Reverse(i.width as u64 * i.height as u64)),
        LocalSort::Random => {
            for n in (1..items.len()).rev() {
                items.swap(n, autochange::random_index(n + 1));
            }
        }
        LocalSort::BySite => items.sort_by(|a, b| a.source.cmp(&b.source)),
    }
}

fn apply_theme(ui: &AppWindow, id: &str) {
    let def = theme::get(id);
    ui.global::<Theme>().set_look((def.look)());
    ui.set_theme_index(theme::index_of(def.id) as i32);
    ui.set_has_dark_pair(def.pair.is_some());
}

/// Get `url` onto disk and say where it is: local files are used in place,
/// everything else is downloaded to `cache` (unless already there).
async fn fetch(http: &reqwest::Client, url: &str, cache: std::path::PathBuf, progress: impl FnMut(f32)) -> Result<std::path::PathBuf> {
    if let Some(local) = url.strip_prefix("file://") {
        return Ok(local.into());
    }
    net::download(http, url, &cache, progress).await?;
    Ok(cache)
}

/// At most this many videos and GIFs per page from each source while browsing
/// everything, so pictures stay about two thirds of the grid.
const MIXED_ANIMATED_MAX: usize = 10;

/// What to ask each source for in a Browse kind (0 pictures, 1 videos & GIFs,
/// 2 everything): (source, ask for its videos and GIFs). Browsing everything asks
/// a source that has both kinds twice; the person's own sources answer once with all.
fn source_asks(kinds: &[SourceKind], mode: i32) -> Vec<(SourceKind, bool)> {
    let mut asks = Vec::new();
    for &k in kinds {
        let (stills, moving) = (!k.animated_only(), k.has_videos());
        match mode {
            0 if stills => asks.push((k, false)),
            1 if moving => asks.push((k, true)),
            2 if k == SourceKind::Custom => asks.push((k, false)),
            2 => {
                if stills {
                    asks.push((k, false));
                }
                if moving {
                    asks.push((k, true));
                }
            }
            _ => {}
        }
    }
    asks
}

/// Merge several lists so each one is spread evenly through the result: a short
/// list is sprinkled across a long one, and every list keeps its own order.
fn mix_evenly<T>(lists: Vec<Vec<T>>) -> Vec<T> {
    let mut keyed: Vec<(f64, usize, T)> = Vec::new();
    for (li, list) in lists.into_iter().enumerate() {
        let len = list.len() as f64;
        keyed.extend(list.into_iter().enumerate().map(|(i, item)| ((i as f64 + 0.5) / len, li, item)));
    }
    keyed.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    keyed.into_iter().map(|(_, _, item)| item).collect()
}

fn spawn_local(fut: impl Future<Output = ()> + 'static) {
    slint::spawn_local(fut).expect("Slint event loop is available");
}

struct ReadyThumb {
    kind: ListKind,
    generation: u64,
    id: String,
    /// The picture and its fingerprint (for spotting the same picture from two sites).
    result: Result<(slint::SharedPixelBuffer<slint::Rgb8Pixel>, u64)>,
}

struct App {
    thumb_queue: RefCell<std::collections::VecDeque<ReadyThumb>>,
    thumb_timer: slint::Timer,
    /// Plays a GIF or video in the Preview: its frames, and the timer stepping through them.
    motion: RefCell<Vec<Image>>,
    /// the frames are playing in the hover Peek rather than the Preview
    motion_in_peek: std::cell::Cell<bool>,
    /// Favorites whose files are being saved right now, so none is fetched twice.
    saving: RefCell<HashSet<String>>,
    /// the frames still being read; stopped when nobody is waiting for them
    motion_task: RefCell<Option<tokio::task::AbortHandle>>,
    motion_timer: slint::Timer,
    /// Holds arriving pages briefly so sources can be mixed together.
    mix_timer: slint::Timer,
    ui: slint::Weak<AppWindow>,
    io: Arc<Io>,
    store: store::Store,
    collections_model: Rc<VecModel<CollectionRow>>,
    tray: RefCell<Option<Tray>>,
    state: RefCell<State>,
    settings_model: Rc<VecModel<SourceRow>>,
}

impl App {
    /// Run `fut` on the I/O runtime; the returned future can be awaited on the UI thread.
    fn spawn_io<T: Send + 'static>(
        &self,
        fut: impl Future<Output = Result<T>> + Send + 'static,
    ) -> impl Future<Output = Result<T>> + 'static {
        let handle = self.io.rt.spawn(fut);
        async move { handle.await? }
    }

    fn set_status(&self, text: impl Into<SharedString>) {
        if let Some(ui) = self.ui.upgrade() {
            ui.set_status(text.into());
        }
    }

    fn sync_busy(&self) {
        if let Some(ui) = self.ui.upgrade() {
            let st = self.state.borrow();
            ui.set_busy((st.view == 0 && st.loading()) || (st.view == packs_view::VIEW && st.packs.busy));
        }
    }

    fn browse_status(&self) -> String {
        let st = self.state.borrow();
        let mut parts = Vec::new();
        if !st.browse.items.is_empty() {
            match st.cursors.as_slice() {
                [c] if c.total.is_some() => {
                    parts.push(format!("showing {} of {} on {}", st.browse.items.len(), c.total.unwrap_or(0), c.kind.name()))
                }
                _ => parts.push(format!("{} wallpapers", st.browse.items.len())),
            }
        }
        if st.cursors.len() > 1 {
            // a source asked for pictures and for videos counts once
            let mut counts: Vec<(SourceKind, usize)> = Vec::new();
            for c in st.cursors.iter().filter(|c| c.count > 0) {
                match counts.iter_mut().find(|(k, _)| *k == c.kind) {
                    Some((_, n)) => *n += c.count,
                    None => counts.push((c.kind, c.count)),
                }
            }
            parts.extend(counts.into_iter().map(|(k, n)| format!("{} {n}", k.name())));
        }
        if st.duplicates > 0 && st.prints_generation == st.browse.generation {
            parts.push(format!("{} duplicate{} hidden", st.duplicates, if st.duplicates == 1 { "" } else { "s" }));
        }
        if st.loading() {
            let mut names: Vec<&str> = st.cursors.iter().filter(|c| c.busy).map(|c| c.kind.name()).collect();
            names.dedup();
            parts.push(format!("loading {}…", names.join(", ")));
        }
        for c in &st.cursors {
            if let Some(err) = &c.error {
                let part = format!("⚠ {}: {err}", c.kind.name());
                if !parts.contains(&part) {
                    parts.push(part);
                }
            }
        }
        // a GIF page among My sources would otherwise just look empty
        let pictures_only = st.query.as_ref().is_some_and(|q| !q.videos && !q.everything);
        let hidden = sources::custom::ONLY_ANIMATED.load(std::sync::atomic::Ordering::Relaxed);
        if pictures_only && hidden > 0 && st.cursors.iter().any(|c| c.kind == SourceKind::Custom && !c.busy) {
            parts.push(format!(
                "{hidden} of your sources {} only animated wallpapers — choose Animated or Everything in Filters",
                if hidden == 1 { "has" } else { "have" }
            ));
        }
        parts.join("  ·  ")
    }

    // ---- sources & searching ----

    fn refresh_source_choices(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let mut st = self.state.borrow_mut();
        let current = st.source_choices.get(ui.get_source_index() as usize).copied().flatten();
        let mut choices = vec![None];
        let mut labels: Vec<SharedString> = vec!["All selected sources".into()];
        for kind in SourceKind::listed() {
            if st.config.is_enabled(kind) {
                choices.push(Some(kind));
                labels.push(if st.config.is_ready(kind) {
                    kind.name().into()
                } else {
                    format!("{} (needs setup)", kind.name()).into()
                });
            }
        }
        let idx = choices.iter().position(|c| *c == current).unwrap_or(0);
        st.source_choices = choices;
        ui.set_source_labels(ModelRc::new(VecModel::from(labels)));
        ui.set_source_index(idx as i32);
    }

    fn search(self: &Rc<Self>) {
        if self.state.borrow().view == packs_view::VIEW {
            return self.packs_reload();
        }
        let Some(ui) = self.ui.upgrade() else { return };
        self.end_peek();
        let text = ui.get_query_text().trim().to_string();
        let choice = self.state.borrow().source_choices.get(ui.get_source_index() as usize).copied().flatten();

        let kinds: Vec<SourceKind> = {
            let st = self.state.borrow();
            match choice {
                Some(kind) if !st.config.is_ready(kind) => {
                    drop(st);
                    self.set_status(format!("{} needs setup first — add it in Settings", kind.name()));
                    self.open_settings();
                    return;
                }
                Some(kind) => vec![kind],
                None => st
                    .config
                    .active_sources()
                    .into_iter()
                    .filter(|k| k.uses_query() || text.is_empty())
                    .collect(),
            }
        };
        // 0 pictures, 1 videos & GIFs, 2 everything
        let mode = ui.get_media_index();
        let (videos, everything) = (mode == 1, mode == 2);
        if self.state.borrow().config.browse_kind != mode as u32 {
            self.state.borrow_mut().config.browse_kind = mode as u32;
            self.save_config();
        }
        let asks = source_asks(&kinds, mode);
        let kinds: Vec<SourceKind> = kinds.into_iter().filter(|k| asks.iter().any(|(a, _)| a == k)).collect();
        ui.set_show_categories(match choice {
            Some(k) => k.has_categories(),
            None => kinds.contains(&SourceKind::Wallhaven),
        });

        let query = Query {
            text,
            sorting: Sorting::from_index(ui.get_sorting_index()),
            categories: [ui.get_cat_general(), ui.get_cat_anime(), ui.get_cat_people()],
            size: Size::from_index(ui.get_min_res_index()),
            page: 1,
            cursor: None,
            nsfw: self.state.borrow().config.show_nsfw,
            videos,
            everything,
        };
        let was_other_view = {
            let mut guard = self.state.borrow_mut();
            let st = &mut *guard;
            st.browse.fill(Vec::new(), &st.favorites);
            st.search_started = std::time::Instant::now();
            st.query = Some(query);
            st.refills = 0;
            st.cursors = asks.iter().map(|&(k, videos)| Cursor::new(k, videos)).collect();
            st.browse_scroll = 0.0;
            st.view != 0
        };
        if was_other_view {
            self.show_view(0);
        }
        self.sync_layout();
        ui.set_scroll_y(0.0);
        ui.set_empty_text(if kinds.is_empty() && videos {
            "No video or GIF source is ready — switch on Wallsflow, or add a free API key for Pexels, Pixabay, Giphy or Tenor under ⚙ Settings → Advanced.".into()
        } else if kinds.is_empty() {
            "No sources are switched on and ready — open ⚙ Settings to choose sources or add API keys.".into()
        } else {
            "No wallpapers found — try a different search, source, or resolution.".into()
        });
        if kinds.is_empty() {
            self.set_status("");
            self.sync_busy();
            return;
        }
        self.fetch_more();
    }

    fn load_more(self: &Rc<Self>) {
        if self.state.borrow().view == packs_view::VIEW {
            return self.packs_more();
        }
        let ok = {
            let st = self.state.borrow();
            st.view == 0 && !st.loading() && st.cursors.iter().any(|c| c.has_more)
        };
        if ok {
            self.fetch_more();
        }
    }

    /// Request the next page from every source that has more.
    fn fetch_more(self: &Rc<Self>) {
        let (jobs, generation, served) = {
            let mut guard = self.state.borrow_mut();
            let st = &mut *guard;
            let Some(base) = st.query.clone() else { return };
            let mut jobs = Vec::new();
            let mut served = false;
            for (idx, c) in st.cursors.iter_mut().enumerate() {
                // wallpapers held back earlier come first: no need to ask the source yet
                if !c.busy && !c.held.is_empty() && (c.held.len() >= MIXED_ANIMATED_MAX || !c.source_more) {
                    let n = c.held.len().min(MIXED_ANIMATED_MAX);
                    let batch: Vec<Item> = c.held.drain(..n).collect();
                    c.count += batch.len();
                    c.has_more = c.source_more || !c.held.is_empty();
                    if st.pending_generation != st.browse.generation {
                        st.pending.clear();
                        st.pending_generation = st.browse.generation;
                    }
                    st.pending.push(batch);
                    served = true;
                } else if c.has_more && !c.busy {
                    c.busy = true;
                    let mut q = base.clone();
                    q.page = c.page;
                    q.cursor = c.cursor.clone();
                    q.videos = c.videos;
                    jobs.push((idx, c.kind, q, st.config.creds(c.kind)));
                }
            }
            (jobs, st.browse.generation, served)
        };
        if served && jobs.is_empty() {
            self.flush_mixed();
            self.set_status(self.browse_status());
        }
        if jobs.is_empty() {
            return;
        }
        self.sync_busy();
        self.set_status(self.browse_status());

        for (idx, kind, query, creds) in jobs {
            let io = self.io.clone();
            let fut = self.spawn_io(async move { sources::search(kind, &io.http, &creds, &query).await });
            let app = self.clone();
            spawn_local(async move {
                let result = fut.await;
                app.on_page(generation, idx, result);
            });
        }
    }

    fn on_page(self: &Rc<Self>, generation: u64, idx: usize, result: Result<Page>) {
        let (retry, all_in) = {
            let mut guard = self.state.borrow_mut();
            let st = &mut *guard;
            if st.browse.generation != generation {
                return; // a newer search replaced this one
            }
            if st.pending_generation != generation {
                st.pending.clear();
                st.pending_generation = generation;
            }
            let size = st.query.as_ref().map(|q| q.size).unwrap_or_default();
            let seen: HashSet<&str> =
                st.browse.items.iter().chain(st.pending.iter().flatten()).map(|i| i.id.as_str()).collect();
            let everything = st.query.as_ref().is_some_and(|q| q.everything);
            let c = &mut st.cursors[idx];
            // browsing everything: animated pages are kept short so pictures stay the
            // bulk; what is over the cap waits in `held` for the next pages
            let capped = everything && c.videos;
            c.busy = false;
            let new_items: Vec<Item> = match result {
                Ok(page) => {
                    c.page += 1;
                    c.cursor = page.cursor;
                    c.source_more = page.has_more && !page.items.is_empty();
                    c.total = page.total.or(c.total);
                    page.items
                        .into_iter()
                        .filter(|i| !seen.contains(i.id.as_str()))
                        .filter(|i| size.fits(i))
                        .collect()
                }
                Err(e) => {
                    c.source_more = false;
                    c.error = Some(format!("{e:#}"));
                    Vec::new()
                }
            };
            let new_items = if capped {
                c.held.extend(new_items);
                let n = c.held.len().min(MIXED_ANIMATED_MAX);
                c.held.drain(..n).collect()
            } else {
                new_items
            };
            c.has_more = c.source_more || !c.held.is_empty();
            c.count += new_items.len();
            c.empty_pages = if new_items.is_empty() { c.empty_pages + 1 } else { 0 };
            // If a page added nothing (all filtered/duplicates), the grid won't grow
            // and scrolling can't trigger another load, so fetch again ourselves.
            let retry = c.has_more && new_items.is_empty() && c.empty_pages < MAX_EMPTY_PAGES;
            drop(seen);
            if !new_items.is_empty() {
                st.pending.push(new_items);
            }
            (retry, !st.loading())
        };
        // Pages are held for a moment so the sources can be shuffled together
        // instead of showing as one block per site. Slow sources aren't waited for.
        if all_in {
            self.mix_timer.stop();
            self.flush_mixed();
        } else if !self.mix_timer.running() {
            let app = self.clone();
            self.mix_timer.start(slint::TimerMode::SingleShot, MIX_WINDOW, move || app.flush_when_mixed());
        }
        if self.state.borrow().view == 0 {
            self.set_status(self.browse_status());
        }
        self.sync_busy();
        if retry {
            self.fetch_more();
        }
    }

    /// The mixing wait is over: show what has arrived. Browsing Everything, the
    /// first tiles wait a little longer for an animated source — those answer
    /// slower than the picture sources, and without this the top of the grid
    /// would be pictures only, with every animated wallpaper far below.
    fn flush_when_mixed(self: &Rc<Self>) {
        let wait_more = {
            let st = self.state.borrow();
            let everything = st.query.as_ref().is_some_and(|q| q.everything);
            let moving: Vec<&Cursor> = st.cursors.iter().filter(|c| c.videos).collect();
            everything
                && st.browse.items.is_empty()
                && st.search_started.elapsed() < MIX_ANIMATED_WAIT
                && moving.iter().any(|c| c.busy)
                && moving.iter().all(|c| c.count == 0)
        };
        if wait_more {
            let app = self.clone();
            self.mix_timer.start(slint::TimerMode::SingleShot, Duration::from_millis(250), move || app.flush_when_mixed());
        } else {
            self.flush_mixed();
        }
    }

    /// Add the waiting pages to the grid, sources spread evenly through each other.
    fn flush_mixed(self: &Rc<Self>) {
        let (model, new_items, tiles, generation) = {
            let mut guard = self.state.borrow_mut();
            let st = &mut *guard;
            let lists = std::mem::take(&mut st.pending);
            if st.pending_generation != st.browse.generation || lists.is_empty() {
                return;
            }
            let new_items = mix_evenly(lists);
            if std::env::var_os("FREEPAPER_BENCH").is_some() {
                let moving = new_items.iter().filter(|i| i.is_animated()).count();
                eprintln!("tiles added: {} ({moving} animated) after {} already shown", new_items.len(), st.browse.items.len());
            }
            st.browse.items.extend(new_items.iter().cloned());
            let tiles: Vec<Tile> = new_items.iter().map(|i| tile_for(i, st.favorites.contains(&i.id))).collect();
            (st.browse.model.clone(), new_items, tiles, st.browse.generation)
        };
        // one notification for the whole batch instead of one per tile
        model.extend(tiles);
        self.sync_layout();
        self.load_thumbs(ListKind::Browse, new_items, generation);
    }

    /// The tiles are being replaced: a Peek over one of them has nothing left to show.
    fn end_peek(&self) {
        self.state.borrow_mut().peek_generation += 1;
        if self.motion_in_peek.get() || self.state.borrow().preview.is_none() {
            self.stop_motion();
        }
        if let Some(ui) = self.ui.upgrade() {
            ui.set_peek_open(false);
        }
    }

    /// Place the tiles of both lists for the grid's current width and tell the
    /// grid how tall the list on screen is. Call after tiles are added or removed.
    pub(crate) fn sync_layout(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let cols = ui.get_grid_cols().max(1) as usize;
        let st = self.state.borrow();
        let extra = ui.get_grid_extra();
        let (browse, other) = (st.browse.relayout(cols, extra), st.other.relayout(cols, extra));
        let (count, top) = if st.view == 0 { browse } else { other };
        ui.set_grid_count(count);
        ui.set_grid_top(top);
    }

    fn load_thumbs(self: &Rc<Self>, kind: ListKind, items: Vec<Item>, generation: u64) {
        for item in items {
            let id = item.id.clone();
            let io = self.io.clone();
            let fut = self.spawn_io(async move {
                // named after the address too: when a source starts giving a different
                // thumbnail for a wallpaper (an uncropped one, say), the old file isn't reused
                let cache = io.paths.thumbs.join(format!(
                    "{}-{:08x}.{}",
                    item.id,
                    url_mark(&item.thumb_url),
                    url_ext(&item.thumb_url)
                ));
                // a tile shows a GIF's first frame, which sits at the start of the file
                let start_only = url_ext(&item.thumb_url).eq_ignore_ascii_case("gif") && item.thumb_url.starts_with("http");
                let path = {
                    sources::sites::image_turn(&item.thumb_url).await;
                    let _slot = io.thumb_slots.acquire().await?;
                    if start_only {
                        let start = cache.with_extension("start.gif");
                        net::download_start(&io.http, &item.thumb_url, &start, GIF_START).await?;
                        start
                    } else {
                        fetch(&io.http, &item.thumb_url, cache.clone(), |_| {}).await?
                    }
                };
                let decode = |path: std::path::PathBuf| async {
                    let _decoding = io.decode_slots.acquire().await?;
                    tokio::task::spawn_blocking(move || {
                        let buf = imaging::load_scaled(&path, THUMB_MAX)?;
                        let print = imaging::fingerprint(&buf);
                        Ok((buf, print))
                    })
                    .await?
                };
                match decode(path).await {
                    // a first frame bigger than the part fetched: get the whole GIF after all
                    Err(_) if start_only => {
                        let whole = {
                            let _slot = io.thumb_slots.acquire().await?;
                            fetch(&io.http, &item.thumb_url, cache, |_| {}).await?
                        };
                        decode(whole).await
                    }
                    result => result,
                }
            });
            let app = self.clone();
            spawn_local(async move {
                let result = fut.await;
                app.thumb_queue.borrow_mut().push_back(ReadyThumb { kind, generation, id, result });
                app.start_thumb_drip();
            });
        }
    }

    /// Hand finished thumbnails to the grid a few per frame. Applying a whole page
    /// at once means dozens of texture uploads in one frame, which shows as a stutter.
    fn start_thumb_drip(self: &Rc<Self>) {
        if self.thumb_timer.running() {
            return;
        }
        let weak = Rc::downgrade(self);
        self.thumb_timer.start(slint::TimerMode::Repeated, THUMB_DRIP_INTERVAL, move || {
            let Some(app) = weak.upgrade() else { return };
            for _ in 0..THUMBS_PER_TICK {
                let Some(ready) = app.thumb_queue.borrow_mut().pop_front() else {
                    app.thumb_timer.stop();
                    app.refill();
                    return;
                };
                app.apply_thumb(ready);
            }
        });
    }

    /// Phone or tablet wallpapers: when most tiles turned out to be another shape,
    /// the grid is too short to scroll and would never ask for more by itself.
    fn refill(self: &Rc<Self>) {
        let short = {
            let mut st = self.state.borrow_mut();
            let tall = st.query.as_ref().is_some_and(|q| q.size.tall());
            let short = tall && st.browse.items.len() < FEW_TILES && st.refills < MAX_REFILLS && !st.loading();
            if short {
                st.refills += 1;
            }
            short
        };
        if short {
            self.load_more();
        }
    }

    fn apply_thumb(&self, ready: ReadyThumb) {
        let moved = self.place_thumb(ready);
        if moved {
            self.sync_layout();
        }
    }

    /// Put a decoded thumbnail on its tile. True when tiles have to be placed
    /// again: one was removed as a duplicate, or this one's shape was learned.
    fn place_thumb(&self, ready: ReadyThumb) -> bool {
        let mut moved = false;
        let (model, idx) = {
            let mut guard = self.state.borrow_mut();
            let st = &mut *guard;
            if st.listing(ready.kind).generation != ready.generation {
                return false;
            }
            // looking for phone or tablet wallpapers: a site that gave no size shows
            // the picture's shape only now, and one of another shape goes
            let size = st.query.as_ref().map(|q| q.size).unwrap_or_default();
            if let (ListKind::Browse, Ok((buf, _))) = (ready.kind, &ready.result)
                && let Some(idx) = st.browse.items.iter().position(|i| i.id == ready.id)
                && wrong_shape(size, &st.browse.items[idx], buf.width(), buf.height())
            {
                st.browse.items.remove(idx);
                st.browse.model.remove(idx);
                return true;
            }
            // Browse mixes many sites, and they share pictures: keep one tile per
            // picture, the one with the most pixels.
            if let (ListKind::Browse, Ok((_, print))) = (ready.kind, &ready.result) {
                if st.prints_generation != ready.generation {
                    st.prints.clear();
                    st.duplicates = 0;
                    st.prints_generation = ready.generation;
                }
                let listing = &mut st.browse;
                let Some(idx) = listing.items.iter().position(|i| i.id == ready.id) else { return false };
                let (quality, animated) = {
                    let it = &listing.items[idx];
                    (it.width as u64 * it.height as u64, it.is_animated())
                };
                if !animated {
                    match st.prints.iter().position(|(p, _, _)| imaging::same_picture(*p, *print)) {
                        Some(at) if st.prints[at].2 >= quality => {
                            // the tile already showing is as good or better: drop this one
                            listing.items.remove(idx);
                            listing.model.remove(idx);
                            st.duplicates += 1;
                            return true;
                        }
                        Some(at) => {
                            // this one is bigger: it takes the place of the earlier tile
                            let old_id = std::mem::replace(&mut st.prints[at], (*print, ready.id.clone(), quality)).1;
                            if let Some(old) = listing.items.iter().position(|i| i.id == old_id) {
                                listing.items.remove(old);
                                listing.model.remove(old);
                                st.duplicates += 1;
                                moved = true;
                            }
                        }
                        None => st.prints.push((*print, ready.id.clone(), quality)),
                    }
                }
            }
            let listing = st.listing_mut(ready.kind);
            let Some(idx) = listing.items.iter().position(|i| i.id == ready.id) else { return moved };
            // a site that gave no size: the thumbnail shows the picture's shape
            let it = &mut listing.items[idx];
            if (it.width == 0 || it.height == 0) && it.shape == 0.0
                && let Ok((buf, _)) = &ready.result
                && buf.width() > 0
            {
                it.shape = buf.height() as f32 / buf.width() as f32;
                moved |= (tile_ratio(it) - 9.0 / 16.0).abs() > 0.02;
            }
            (listing.model.clone(), idx)
        };
        if let Some(mut tile) = model.row_data(idx) {
            match ready.result {
                Ok((buf, _)) => tile.thumb = Image::from_rgb8(buf),
                Err(e) => eprintln!("thumbnail {}: {e:#}", ready.id),
            }
            tile.loaded = true; // fade in (or reveal the placeholder) either way
            model.set_row_data(idx, tile);
        }
        moved
    }

    // ---- tabs ----

    fn show_view(self: &Rc<Self>, view: i32) {
        let Some(ui) = self.ui.upgrade() else { return };
        self.end_peek();
        let mut guard = self.state.borrow_mut();
        let st = &mut *guard;
        if st.view == 0 && view != 0 {
            st.browse_scroll = ui.get_scroll_y();
        }
        st.view = view;
        ui.set_view(view);
        if view == packs_view::VIEW {
            drop(guard);
            return self.packs_reload();
        }
        if view == setups_view::VIEW {
            drop(guard);
            return self.setups_reload();
        }
        if view == 2 {
            // pick up files put into the folder from outside; re-shows if any are new
            self.adopt_downloads();
        }

        if view == 0 {
            ui.set_tiles(ModelRc::from(st.browse.model.clone()));
            ui.set_empty_text("No wallpapers found — try a different search, source, or resolution.".into());
            let scroll = st.browse_scroll;
            drop(guard);
            self.sync_layout();
            ui.set_scroll_y(scroll);
            self.set_status(self.browse_status());
            self.sync_busy();
            return;
        }

        let (items, empty, noun) = match (view, st.collection) {
            (1, _) => (self.store.favorites(), "No favorites yet — click ♡ on any wallpaper.", "favorite"),
            (2, _) => (self.store.downloads(), "No downloads yet — open a wallpaper and click ⤓ Download.", "download"),
            (4, Some(id)) => (
                self.store.collection_items(id),
                "This collection is empty — open any wallpaper and click ＋ Collection, or use ＋ Add files.",
                "wallpaper",
            ),
            _ => (self.store.history(), "Nothing applied yet.", "wallpaper applied"),
        };
        ui.set_view_title(
            match view {
                1 => "Favorites".to_string(),
                2 => "Downloads".to_string(),
                4 => {
                    let all = self.store.collections().unwrap_or_default();
                    all.iter().find(|c| Some(c.id) == st.collection).map(|c| c.name.clone()).unwrap_or_default()
                }
                _ => "History".to_string(),
            }
            .into(),
        );
        ui.set_current_collection(if view == 4 { st.collection.unwrap_or(-1) as i32 } else { -1 });
        let mut items = items.unwrap_or_else(|e| {
            eprintln!("loading list: {e:#}");
            Vec::new()
        });
        // a Collection keeps the order the person arranged
        let sort = if view == 4 { LocalSort::New } else { LocalSort::from_index(ui.get_local_sort_index()) };
        let counts = if sort == LocalSort::Hot { self.store.apply_counts().unwrap_or_default() } else { Default::default() };
        sort_local(&mut items, sort, &counts);
        let count = items.len();
        let generation = st.other.fill(items.clone(), &st.favorites);
        ui.set_tiles(ModelRc::from(st.other.model.clone()));
        ui.set_empty_text(empty.into());
        drop(guard);
        self.sync_layout();
        ui.set_scroll_y(0.0);

        self.set_status(if count == 0 {
            String::new()
        } else if view == 2 {
            format!("{count} download{} in {}", if count == 1 { "" } else { "s" }, self.io.paths.wallpapers.display())
        } else {
            format!("{count} {noun}{}", if count == 1 || view == 3 { "" } else { "s" })
        });
        self.sync_busy();
        self.load_thumbs(ListKind::Other, items, generation);
    }

    // ---- preview ----

    fn open_tile(self: &Rc<Self>, id: &str) {
        let Some(ui) = self.ui.upgrade() else { return };
        self.peek(id, false, false);
        let (item, placeholder, generation, favorite, downloaded) = {
            let mut guard = self.state.borrow_mut();
            let st = &mut *guard;
            let listing = st.current();
            let Some(idx) = listing.items.iter().position(|i| i.id == id) else { return };
            let item = listing.items[idx].clone();
            let placeholder = listing.model.row_data(idx).map(|t| t.thumb).unwrap_or_default();
            st.preview_generation += 1;
            st.preview = Some(item.clone());
            (item, placeholder, st.preview_generation, st.favorites.contains(id), st.downloaded.contains(id))
        };

        self.stop_motion();
        // Show the thumbnail immediately; the full image cross-fades in when ready.
        ui.set_preview_thumb(placeholder);
        ui.set_preview_image(Image::default());
        ui.set_preview_loading(true);
        ui.set_preview_progress(0.0);
        ui.set_preview_info(item.info().into());
        ui.set_device_status("".into());
        ui.set_device_saved(false);
        ui.set_preview_credit(item.credit.as_str().into());
        ui.set_preview_id(item.id.as_str().into());
        ui.set_preview_favorite(favorite);
        ui.set_preview_downloaded(downloaded);
        ui.set_pack_risk_ok(false);
        // a Setup that came from a file needs a yes before it is applied
        let from_file = self.state.borrow().view == setups_view::VIEW && self.preview_setup().is_some_and(|s| s.imported);
        ui.set_setup_risky(from_file);
        ui.set_preview_open(true);

        // Decode no larger than the window needs — less to upload, no hitch.
        let size = ui.window().size();
        let max_px = size.width.max(size.height).clamp(1280, 3840);

        let io = self.io.clone();
        let weak = self.ui.clone();
        let animated = item.is_animated();
        let fut = self.spawn_io(async move {
            let item = sources::custom::with_full(&io.http, &item).await;
            // A video or GIF shows its still picture first and starts moving once
            // its frames are read. JPEG XL / AVIF files (installed system
            // wallpapers) can't be drawn here at all: their still stands in.
            let undrawable = matches!(url_ext(&item.full_url), "jxl" | "avif");
            let (url, name) = if item.is_animated() || undrawable {
                (item.peek_url().to_string(), format!("{}-peek.{}", item.id, url_ext(item.peek_url())))
            } else {
                (item.full_url.clone(), format!("{}.{}", item.id, url_ext(&item.full_url)))
            };
            let mut last_pct = -1;
            let path = fetch(&io.http, &url, io.paths.previews.join(name), move |p| {
                let pct = (p * 100.0) as i32;
                if pct != last_pct {
                    last_pct = pct;
                    let weak = weak.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = weak.upgrade() {
                            ui.set_preview_progress(p);
                        }
                    });
                }
            })
            .await?;
            let still = tokio::task::spawn_blocking(move || imaging::load_scaled(&path, max_px)).await?;
            Ok((still?, item))
        });
        let app = self.clone();
        spawn_local(async move {
            let result = fut.await;
            if app.state.borrow().preview_generation != generation {
                return; // closed or replaced
            }
            let Some(ui) = app.ui.upgrade() else { return };
            let item = match result {
                Ok((buf, item)) => {
                    ui.set_preview_image(Image::from_rgb8(buf));
                    Some(item)
                }
                Err(e) => {
                    app.set_status(format!("Couldn't load full image: {e:#}"));
                    None
                }
            };
            ui.set_preview_loading(false);
            if let Some(item) = item.filter(|_| animated) {
                app.play_motion(item, generation, false).await;
            }
        });
    }

    /// Play the first seconds of a GIF or video on a loop, in the open Preview or
    /// (`in_peek`) the hover Peek. `generation` is that view's counter when asked.
    async fn play_motion(self: &Rc<Self>, item: Item, generation: u64, in_peek: bool) {
        // a file already on disk (Downloads, Collections) is read from there
        let wallpapers = self.io.paths.wallpapers.clone();
        let handle = self.io.rt.spawn(async move {
            let saved = wallpapers.join(format!("{}.{}", item.id, url_ext(&item.full_url)));
            let src = match item.local_path() {
                Some(path) => path.display().to_string(),
                None if saved.exists() => saved.display().to_string(),
                // "#.mp4" only tells us the file type
                None => item.full_url.split('#').next().unwrap_or_default().to_string(),
            };
            imaging::motion_frames(&src).await
        });
        // one read at a time: starting this one ends the last (ffmpeg is stopped with it)
        if let Some(old) = self.motion_task.borrow_mut().replace(handle.abort_handle()) {
            old.abort();
        }
        let frames = match handle.await {
            Ok(Ok(frames)) => frames,
            Ok(Err(e)) => return eprintln!("preview motion: {e:#}"),
            Err(_) => return, // stopped: the pointer moved on or the Preview closed
        };
        let current = {
            let st = self.state.borrow();
            if in_peek { st.peek_generation } else { st.preview_generation }
        };
        if current != generation || frames.len() < 2 {
            return; // closed or replaced meanwhile, or nothing moves
        }
        self.motion_in_peek.set(in_peek);
        // a GIF or video plays in its own shape, whatever size the site listed
        if let (true, Some(ui), Some(first)) = (in_peek, self.ui.upgrade(), frames.first()) {
            ui.set_peek_ratio(shape_of(first.width(), first.height(), ui.get_peek_ratio()));
        }
        *self.motion.borrow_mut() = frames.into_iter().map(Image::from_rgb8).collect();
        let app = self.clone();
        let mut at = 0;
        let step = Duration::from_millis(1000 / imaging::MOTION_FPS as u64);
        self.motion_timer.start(slint::TimerMode::Repeated, step, move || {
            let frames = app.motion.borrow();
            if let (Some(ui), Some(frame)) = (app.ui.upgrade(), frames.get(at)) {
                if in_peek { ui.set_peek_image(frame.clone()) } else { ui.set_preview_image(frame.clone()) }
            }
            at = (at + 1) % frames.len().max(1);
        });
    }

    fn stop_motion(&self) {
        if let Some(task) = self.motion_task.borrow_mut().take() {
            task.abort();
        }
        self.motion_in_peek.set(false);
        self.motion_timer.stop();
        self.motion.borrow_mut().clear();
    }

    /// Hover peek: a bigger view of a tile. Shows the stretched thumbnail at once
    /// (soft, like a blur) and reveals a medium-size image when it arrives.
    fn peek(self: &Rc<Self>, id: &str, on: bool, show_left: bool) {
        let Some(ui) = self.ui.upgrade() else { return };
        let (item, thumb, generation) = {
            let mut guard = self.state.borrow_mut();
            let st = &mut *guard;
            st.peek_generation += 1;
            // ends a Peek's playing frames and any read still under way for one
            // (the Preview's are left alone: no Peek starts while it is open)
            if st.preview.is_none() {
                self.stop_motion();
            }
            // the Preview is open over the grid: nothing to peek at
            let on = on && st.preview.is_none();
            if !on {
                // a later hover may already have replaced this one
                if ui.get_peek_id() == id {
                    ui.set_peek_open(false);
                }
                return;
            }
            let listing = st.current();
            let Some(idx) = listing.items.iter().position(|i| i.id == id) else { return };
            let thumb = listing.model.row_data(idx).map(|t| t.thumb).unwrap_or_default();
            ui.set_peek_ratio(tile_ratio(&listing.items[idx]));
            (listing.items[idx].clone(), thumb, st.peek_generation)
        };
        ui.set_peek_id(id.into());
        ui.set_peek_thumb(thumb);
        ui.set_peek_image(Image::default());
        ui.set_peek_loaded(false);
        ui.set_peek_left(show_left);
        ui.set_peek_info(item.info().into());
        ui.set_peek_open(true);

        let io = self.io.clone();
        let (moving, item_for_motion) = (item.is_animated(), item.clone());
        let fut = self.spawn_io(async move {
            // Reuse the full image if the preview already fetched it.
            let full = io.paths.previews.join(format!("{}.{}", item.id, url_ext(&item.full_url)));
            let path = if !item.is_animated() && tokio::fs::try_exists(&full).await.unwrap_or(false) {
                full
            } else {
                let cache = io.paths.previews.join(format!("{}-peek.{}", item.id, url_ext(item.peek_url())));
                fetch(&io.http, item.peek_url(), cache, |_| {}).await?
            };
            tokio::task::spawn_blocking(move || imaging::load_scaled(&path, 1600)).await?
        });
        let app = self.clone();
        spawn_local(async move {
            let result = fut.await;
            if app.state.borrow().peek_generation != generation {
                return; // pointer moved on
            }
            let Some(ui) = app.ui.upgrade() else { return };
            match result {
                Ok(buf) => {
                    // the file itself says its shape best
                    ui.set_peek_ratio(shape_of(buf.width(), buf.height(), ui.get_peek_ratio()));
                    ui.set_peek_image(Image::from_rgb8(buf));
                    ui.set_peek_loaded(true);
                }
                Err(e) => eprintln!("peek {}: {e:#}", ui.get_peek_id()),
            }
            // still hovering over a GIF or video: let it move
            if moving {
                app.play_motion(item_for_motion, generation, true).await;
            }
        });
    }

    fn close_preview(self: &Rc<Self>) {
        if let Some(ui) = self.ui.upgrade() {
            ui.set_crop_open(false);
        }
        self.stop_motion();
        let generation = {
            let mut st = self.state.borrow_mut();
            st.preview_generation += 1;
            st.preview = None;
            st.preview_generation
        };
        if let Some(ui) = self.ui.upgrade() {
            ui.set_preview_open(false);
        }
        // Free the big textures once the fade-out has finished.
        let app = self.clone();
        slint::Timer::single_shot(Duration::from_millis(400), move || {
            if app.state.borrow().preview_generation == generation
                && let Some(ui) = app.ui.upgrade()
            {
                ui.set_preview_image(Image::default());
                ui.set_preview_thumb(Image::default());
            }
        });
    }

    fn mark_downloaded(&self, item: &Item, path: &std::path::Path) {
        if let Err(e) = self.store.add_download(item, path) {
            eprintln!("saving download: {e:#}");
        }
        self.state.borrow_mut().downloaded.insert(item.id.clone());
        if let Some(ui) = self.ui.upgrade()
            && ui.get_preview_id() == item.id.as_str()
        {
            ui.set_preview_downloaded(true);
        }
    }

    fn download_preview(self: &Rc<Self>) {
        if self.state.borrow().view >= packs_view::VIEW {
            return;
        }
        let item = {
            let mut st = self.state.borrow_mut();
            let Some(item) = st.preview.clone() else { return };
            if st.downloading || st.downloaded.contains(&item.id) {
                return;
            }
            st.downloading = true;
            item
        };
        if let Some(ui) = self.ui.upgrade() {
            ui.set_downloading(true);
        }
        let io = self.io.clone();
        let job_item = item.clone();
        let fut = self.spawn_io(async move { autochange::download_full(&io.http, &io.paths, &job_item).await });
        let app = self.clone();
        spawn_local(async move {
            let result = fut.await;
            app.state.borrow_mut().downloading = false;
            if let Some(ui) = app.ui.upgrade() {
                ui.set_downloading(false);
            }
            match result {
                Ok(path) => {
                    if item.local_path().is_none() {
                        app.mark_downloaded(&item, &path);
                    }
                    app.set_status(format!("Downloaded ✓  {}", path.display()));
                }
                Err(e) => app.set_status(format!("Download failed: {e:#}")),
            }
        });
    }

    fn apply_preview(self: &Rc<Self>) {
        if self.state.borrow().view == packs_view::VIEW {
            return self.pack_install();
        }
        if self.state.borrow().view == setups_view::VIEW {
            return self.setup_apply();
        }
        self.ask_framing(false);
    }

    /// Set the wallpaper in the Preview — after asking how to show it when its
    /// shape is unlike the screen's, or (`always`, the "Crop / rotate…" button)
    /// whenever the person wants to turn it or choose a part themselves.
    fn ask_framing(self: &Rc<Self>, always: bool) {
        if self.state.borrow().view >= packs_view::VIEW {
            return;
        }
        let item = {
            let st = self.state.borrow();
            if st.applying {
                return;
            }
            let Some(item) = st.preview.clone() else { return };
            item
        };
        // a wallpaper shaped unlike the screen: the person chooses the part to show
        let app = self.clone();
        spawn_local(async move {
            let size = app.spawn_io(async { Ok(plasma::screen_size().await) }).await.ok().flatten();
            let screen = size.map(|(w, h)| h as f32 / w as f32);
            let still_open = app.state.borrow().preview.as_ref().is_some_and(|p| p.id == item.id);
            if !still_open {
                return;
            }
            let Some(ui) = app.ui.upgrade() else { return };
            // asked for by hand: a wallpaper of unknown size is as its thumbnail shows it
            let seen = ui.get_preview_thumb().size();
            let shape = app
                .shape_of_item(&item)
                .or_else(|| (always && seen.width > 0).then(|| seen.height as f32 / seen.width as f32));
            match screen.zip(shape) {
                Some((screen, shape)) if always || (shape / screen).ln().abs() > CROP_ASK => {
                    {
                        let mut st = app.state.borrow_mut();
                        st.crop_screen = screen;
                        // Plasma gives the scaled size; the display has this many more pixels
                        let dots = ui.window().scale_factor().max(1.0);
                        st.crop_size = size.map(|(w, h)| ((w as f32 * dots).round() as u32, (h as f32 * dots).round() as u32));
                        st.crop_shape = shape;
                    }
                    ui.set_crop_save(false);
                    ui.set_crop_shape(shape);
                    ui.set_crop_screen(screen);
                    ui.set_crop_at(0.5);
                    ui.set_crop_turn(0);
                    ui.set_crop_upscale(false);
                    ui.set_crop_tab(0);
                    ui.set_ai_on(false);
                    ui.set_ai_status("".into());
                    ui.set_ai_installed(upscale::find(&app.data_dir()).is_some());
                    ui.set_crop_whole(false);
                    ui.set_crop_open(true);
                }
                _ if always => app.set_status("Couldn't read your screen's shape from Plasma, so there is nothing to crop to."),
                _ => app.apply_item(item, plasma::Shown::default()),
            }
        });
    }

    /// A wallpaper's height ÷ width, as far as it is known.
    fn shape_of_item(&self, item: &Item) -> Option<f32> {
        let st = self.state.borrow();
        // the list's copy may have learned its shape from the thumbnail since
        let item = st.find_item(&item.id).unwrap_or_else(|| item.clone());
        if item.width > 0 && item.height > 0 {
            Some(item.height as f32 / item.width as f32)
        } else {
            (item.shape > 0.0).then_some(item.shape)
        }
    }

    /// The crop pop-up was answered: the wallpaper turned `turn` quarter turns
    /// clockwise, then shown whole or as the chosen part.
    fn crop_apply(self: &Rc<Self>, whole: bool, at: f32, turn: i32, upscale: bool, ai: bool, four: bool) {
        if let Some(ui) = self.ui.upgrade() {
            ui.set_crop_open(false);
            if ui.get_crop_save() {
                return self.device_save(at, turn, upscale, ai, four);
            }
        }
        let (item, screen, shape, size) = {
            let st = self.state.borrow();
            let Some(item) = st.preview.clone() else { return };
            (item, st.crop_screen, st.crop_shape, st.crop_size)
        };
        let turn = turn.rem_euclid(4) as u8;
        let turned = if turn % 2 == 1 { 1.0 / shape.max(0.01) } else { shape };
        let framing = if whole {
            plasma::Framing::Whole
        } else if (turned / screen).ln().abs() < 0.01 {
            plasma::Framing::Fill // already the screen's shape: nothing to cut
        } else {
            plasma::Framing::Crop { at, screen }
        };
        // AI upscaling only if the person switched it on and the upscaler is there
        let ai = ai
            .then(|| upscale::find(&self.data_dir()))
            .flatten()
            .map(|engine| plasma::Ai { engine, by: if four { 4 } else { 2 }, screen: size });
        self.apply_item(item, plasma::Shown { framing, turn, upscale: size.filter(|_| upscale), ai, exact: None });
    }

    /// At startup: ask GitHub whether a newer FreePaper is out, and say so if it is.
    fn check_for_update(self: &Rc<Self>) {
        if self.state.borrow().config.skip_update_check {
            return;
        }
        let io = self.io.clone();
        let fut = self.spawn_io(async move { update::check(&io.http).await });
        let app = self.clone();
        spawn_local(async move {
            match fut.await {
                Ok(Some(version)) => {
                    if let Some(ui) = app.ui.upgrade() {
                        ui.set_update_version(version.as_str().into());
                    }
                }
                Ok(None) => {}
                // offline, or GitHub is busy: not worth a message
                Err(e) => eprintln!("update check: {e:#}"),
            }
        });
    }

    fn update_check_toggled(self: &Rc<Self>, on: bool) {
        self.state.borrow_mut().config.skip_update_check = !on;
        if let Some(ui) = self.ui.upgrade() {
            ui.set_update_check(on);
            if !on {
                ui.set_update_version("".into());
            }
        }
        self.save_config();
        if on {
            self.check_for_update();
        }
    }

    /// FreePaper's data folder (the Library's file sits in it).
    fn data_dir(&self) -> std::path::PathBuf {
        self.io.paths.db.parent().unwrap_or(&self.io.paths.previews).to_path_buf()
    }

    /// "Install" on the AI upscaling tab: fetch the upscaler, check it, unpack it.
    fn ai_install(self: &Rc<Self>) {
        let Some(ui) = self.ui.upgrade() else { return };
        if ui.get_ai_busy() {
            return;
        }
        ui.set_ai_busy(true);
        ui.set_ai_status(format!("Downloading {} ({} MB)…", upscale::NAME, upscale::DOWNLOAD_BYTES / 1_000_000).into());
        let (io, data) = (self.io.clone(), self.data_dir());
        let scratch = self.io.paths.previews.parent().unwrap_or(&self.io.paths.previews).join("transfer");
        let fut = self.spawn_io(async move { upscale::install(&io.http, &data, &scratch).await });
        let app = self.clone();
        spawn_local(async move {
            let result = fut.await;
            let Some(ui) = app.ui.upgrade() else { return };
            ui.set_ai_busy(false);
            ui.set_ai_installed(result.is_ok());
            ui.set_ai_status(match result {
                Ok(_) => "Installed ✓  Switch it on below for this wallpaper.".into(),
                Err(e) => format!("Not installed — {e:#}").into(),
            });
        });
    }

    /// "Remove the upscaler": delete the copy FreePaper installed.
    fn ai_remove(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let data = self.data_dir();
        let said = match upscale::remove(&data) {
            Ok(()) if upscale::find(&data).is_some() => "FreePaper's copy is removed; the one installed on this computer is still used.".to_string(),
            Ok(()) => "The upscaler is removed.".to_string(),
            Err(e) => format!("Couldn't remove it: {e:#}"),
        };
        ui.set_ai_installed(upscale::find(&data).is_some());
        ui.set_ai_on(false);
        ui.set_ai_status(said.into());
    }

    fn apply_item(self: &Rc<Self>, item: Item, shown: plasma::Shown) {
        let unsplash_key = {
            let mut st = self.state.borrow_mut();
            if st.applying {
                return;
            }
            st.applying = true;
            st.config.key(SourceKind::Unsplash)
        };
        if let Some(ui) = self.ui.upgrade() {
            ui.set_applying(true);
        }
        let remaking = matches!(shown.framing, plasma::Framing::Crop { .. }) || shown.turn != 0 || shown.upscale.is_some();
        self.set_status(if shown.ai.is_some() && item.is_animated() {
            "Setting wallpaper — AI upscaling redraws every frame; this can take several minutes…"
        } else if shown.ai.is_some() {
            "Setting wallpaper — AI upscaling…"
        } else if remaking && item.is_animated() { "Setting wallpaper — remaking a video takes a moment…" } else { "Setting wallpaper…" });

        let io = self.io.clone();
        let job_item = item.clone();
        let fut = self.spawn_io(async move {
            autochange::download_and_apply(&io.http, &io.paths, &job_item, unsplash_key, shown).await
        });
        let app = self.clone();
        spawn_local(async move {
            let result = fut.await;
            app.state.borrow_mut().applying = false;
            if let Some(ui) = app.ui.upgrade() {
                ui.set_applying(false);
            }
            match result {
                Ok(dest) => {
                    if let Err(e) = app.store.add_history(&item) {
                        eprintln!("saving history: {e:#}");
                    }
                    if item.local_path().is_none() {
                        app.mark_downloaded(&item, &dest);
                    }
                    app.set_status(format!("Wallpaper set ✓  ({})", dest.display()));
                    app.applied_by_hand(&item);
                }
                Err(e) => app.set_status(format!("Couldn't set wallpaper: {e:#}")),
            }
        });
    }

    fn open_in_browser(&self) {
        let Some(url) = self.state.borrow().preview.as_ref().map(|i| i.page_url.clone()) else {
            return;
        };
        if let Err(e) = open_url(&url) {
            self.set_status(format!("Couldn't open browser: {e}"));
        }
    }

    // ---- favorites ----

    /// Keep the cache under its limit, in the background: the files used longest
    /// ago go first. Run at startup and when the limit is changed.
    fn trim_cache(&self) {
        let (io, limit_mb) = (self.io.clone(), self.state.borrow().config.cache_limit_mb);
        let limit_mb = if limit_mb == 0 { cache::DEFAULT_LIMIT_MB } else { limit_mb };
        self.io.rt.spawn_blocking(move || {
            let (deleted, freed) = cache::trim(&[&io.paths.thumbs, &io.paths.previews], limit_mb * 1024 * 1024);
            if deleted > 0 {
                eprintln!("cache: removed {deleted} old files ({} MB) to stay under {limit_mb} MB", freed / (1024 * 1024));
            }
        });
    }

    /// A Favorite is kept on disk: save its file to the wallpapers folder unless
    /// it is already there (or is being saved, or is the person's own file).
    async fn keep_favorite(self: Rc<Self>, item: Item, quiet: bool) {
        if item.local_path().is_some()
            || self.state.borrow().downloaded.contains(&item.id)
            || !self.saving.borrow_mut().insert(item.id.clone())
        {
            return;
        }
        let io = self.io.clone();
        let unsplash_key = self.state.borrow().config.key(SourceKind::Unsplash);
        let job_item = item.clone();
        let result = self
            .spawn_io(async move {
                let path = autochange::download_full(&io.http, &io.paths, &job_item).await?;
                // Unsplash asks to be told when one of its photos is downloaded
                if let (Some(url), Some(key)) = (&job_item.download_ping, unsplash_key)
                    && job_item.source == "unsplash"
                {
                    let _ = sources::unsplash::ping_download(&io.http, &key, url).await;
                }
                Ok(path)
            })
            .await;
        self.saving.borrow_mut().remove(&item.id);
        match result {
            Ok(path) => {
                // remembered, so removing the Favorite can take the file with it
                let _ = self.store.set_state(&kept_key(&item.id), "1");
                self.mark_downloaded(&item, &path);
                if !self.state.borrow().favorites.contains(&item.id) {
                    return self.drop_favorite_file(&item.id); // un-favorited meanwhile
                }
                if !quiet {
                    self.set_status(format!("Favorited and saved ✓  {}", path.display()));
                }
            }
            Err(e) if quiet => eprintln!("saving favorite {}: {e:#}", item.id),
            Err(e) => self.set_status(format!("Favorited, but its file couldn't be saved: {e:#}")),
        }
    }

    /// A Favorite was removed: delete the file that favoriting saved. A file the
    /// person downloaded themselves is left alone, and so is one that has been
    /// set as wallpaper or sits in a Collection — it is still wanted there.
    fn drop_favorite_file(&self, id: &str) {
        let key = kept_key(id);
        if self.store.state(&key).is_none_or(|v| v.is_empty()) {
            return;
        }
        let _ = self.store.set_state(&key, "");
        if self.store.in_use(id) {
            return;
        }
        let Ok(Some(path)) = self.store.remove_download(id) else { return };
        self.state.borrow_mut().downloaded.remove(id);
        // only ever a file inside FreePaper's own wallpapers folder
        if path.parent() == Some(self.io.paths.wallpapers.as_path()) {
            match std::fs::remove_file(&path) {
                Ok(()) => self.set_status(format!("Removed from Favorites; its file was deleted ({})", path.display())),
                Err(e) => eprintln!("deleting {}: {e}", path.display()),
            }
        }
        if let Some(ui) = self.ui.upgrade()
            && ui.get_preview_id() == id
        {
            ui.set_preview_downloaded(false);
        }
    }

    /// Save the files of Favorites that have none yet (favorited before files
    /// were kept, or a save that failed). One at a time, in the background.
    fn keep_all_favorites(self: &Rc<Self>) {
        let missing: Vec<Item> = {
            let st = self.state.borrow();
            self.store.favorites().unwrap_or_default().into_iter().filter(|i| !st.downloaded.contains(&i.id)).collect()
        };
        let app = self.clone();
        spawn_local(async move {
            for item in missing {
                app.clone().keep_favorite(item, true).await;
            }
        });
    }

    fn toggle_favorite(self: &Rc<Self>, id: &str) {
        if self.state.borrow().view >= packs_view::VIEW {
            return; // packs aren't wallpapers
        }
        let Some(item) = self.state.borrow().find_item(id) else { return };
        let on = !self.state.borrow().favorites.contains(id);
        if let Err(e) = self.store.set_favorite(&item, on) {
            self.set_status(format!("Couldn't save favorite: {e:#}"));
            return;
        }

        let updates: Vec<(Rc<VecModel<Tile>>, usize)> = {
            let mut st = self.state.borrow_mut();
            if on {
                st.favorites.insert(id.to_string());
            } else {
                st.favorites.remove(id);
            }
            [&st.browse, &st.other]
                .into_iter()
                .filter_map(|l| l.items.iter().position(|i| i.id == id).map(|idx| (l.model.clone(), idx)))
                .collect()
        };
        for (model, idx) in updates {
            if let Some(mut tile) = model.row_data(idx) {
                tile.favorite = on;
                model.set_row_data(idx, tile);
            }
        }
        if let Some(ui) = self.ui.upgrade()
            && ui.get_preview_id() == id
        {
            ui.set_preview_favorite(on);
        }
        if on {
            spawn_local(self.clone().keep_favorite(item, false));
        } else {
            self.drop_favorite_file(id);
        }
    }

    // ---- settings ----

    fn open_settings(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        {
            let mut st = self.state.borrow_mut();
            st.config_before = st.config.clone();
        }
        self.fill_settings_rows();
        {
            let st = self.state.borrow();
            let cfg = &st.config;
            ui.set_show_nsfw(cfg.show_nsfw);
            ui.set_start_in_tray(cfg.start_in_tray);
            ui.set_update_check(!cfg.skip_update_check);
            ui.set_tray_available(st.tray_available);
        }
        ui.set_video_plugin_ok(plasma::video_plugin_installed());
        ui.set_settings_advanced(false);
        ui.set_settings_open(true);
    }

    fn update_settings_row(&self, i: usize) {
        let st = self.state.borrow();
        if let Some(&kind) = st.settings_rows.get(i) {
            self.settings_model.set_row_data(i, source_row(kind, &st.config));
        }
    }

    /// The source cards in Settings, and the list of removed sources under them.
    fn fill_settings_rows(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let (rows, removed): (Vec<SourceRow>, Vec<SharedString>) = {
            let mut guard = self.state.borrow_mut();
            let st = &mut *guard;
            let (gone, shown): (Vec<SourceKind>, Vec<SourceKind>) =
                SourceKind::listed().into_iter().partition(|&k| st.config.is_removed(k));
            st.settings_rows = shown;
            st.removed_rows = gone;
            (
                st.settings_rows.iter().map(|&k| source_row(k, &st.config)).collect(),
                st.removed_rows.iter().map(|k| k.name().into()).collect(),
            )
        };
        self.settings_model.set_vec(rows);
        ui.set_removed_sources(ModelRc::new(VecModel::from(removed)));
    }

    /// "Remove" on a built-in source: off every list until it is put back.
    fn source_removed(&self, i: usize) {
        {
            let mut st = self.state.borrow_mut();
            let Some(&kind) = st.settings_rows.get(i) else { return };
            if !Config::removable(kind) {
                return;
            }
            st.config.removed.insert(kind.id().into());
        }
        self.fill_settings_rows();
    }

    fn source_restored(&self, i: usize) {
        {
            let mut st = self.state.borrow_mut();
            let Some(&kind) = st.removed_rows.get(i) else { return };
            st.config.removed.remove(kind.id());
        }
        self.fill_settings_rows();
    }

    fn source_toggled(&self, i: usize, on: bool) {
        {
            let mut st = self.state.borrow_mut();
            let Some(&kind) = st.settings_rows.get(i) else { return };
            st.config.enabled.insert(kind.id().into(), on);
        }
        self.update_settings_row(i);
    }

    fn source_key_edited(&self, i: usize, key: &str) {
        {
            let mut st = self.state.borrow_mut();
            let Some(&kind) = st.settings_rows.get(i) else { return };
            st.config.keys.insert(kind.id().into(), key.trim().into());
        }
        // Only the status badge changes; the LineEdit keeps its own text.
        let st = self.state.borrow();
        if let (Some(&kind), Some(mut row)) = (st.settings_rows.get(i), self.settings_model.row_data(i)) {
            let fresh = source_row(kind, &st.config);
            row.status = fresh.status;
            row.ready = fresh.ready;
            row.has_key = fresh.has_key;
            self.settings_model.set_row_data(i, row);
        }
    }

    fn source_get_key(&self, i: usize) {
        let url = self.state.borrow().settings_rows.get(i).map(|k| k.key_url());
        if let Some(url) = url.filter(|u| !u.is_empty())
            && let Err(e) = open_url(url)
        {
            self.set_status(format!("Couldn't open browser: {e}"));
        }
    }

    fn set_theme(&self, id: &str) {
        self.state.borrow_mut().config.theme = id.to_string();
        if let Some(ui) = self.ui.upgrade() {
            apply_theme(&ui, id);
        }
        self.save_config();
    }

    fn save_config(&self) {
        let st = self.state.borrow();
        if let Err(e) = st.config.save(&self.io.paths.config) {
            drop(st);
            self.set_status(format!("Couldn't save settings: {e:#}"));
        }
    }

    fn close_settings(self: &Rc<Self>) {
        if let Some(ui) = self.ui.upgrade() {
            ui.set_settings_open(false);
        }
        let (changed, sources_changed) = {
            let mut st = self.state.borrow_mut();
            let (before, now) = (&st.config_before, &st.config);
            let sources_changed = before.enabled != now.enabled
                || before.removed != now.removed
                || before.keys != now.keys
                || before.custom_sources != now.custom_sources
                || before.show_nsfw != now.show_nsfw;
            let changed = before != now;
            st.config_before = st.config.clone();
            (changed, sources_changed)
        };
        if !changed {
            return;
        }
        self.save_config();
        self.refresh_source_choices();
        if sources_changed {
            self.search();
        }
    }
}

fn run_headless_next() -> Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let paths = paths::Paths::new()?;
    match rt.block_on(autochange::run_next(&paths)) {
        Ok(item) => {
            println!("Wallpaper set: {} ({})", item.id, item.page_url);
            Ok(())
        }
        Err(e) => {
            eprintln!("FreePaper --next: {e:#}");
            std::process::exit(1);
        }
    }
}

/// One window per person: a second launch asks the running one to show itself.
/// Returns false if another instance took the request.
fn claim_single_instance(show: impl Fn() + Send + 'static) -> bool {
    use std::io::{Read, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    // dev aid: FREEPAPER_SECOND_INSTANCE=1 runs alongside an open window
    if std::env::var_os("FREEPAPER_SECOND_INSTANCE").is_some() {
        return true;
    }
    let Some(dir) = dirs::runtime_dir() else { return true };
    let path = dir.join("FreePaper.sock");
    if let Ok(mut running) = UnixStream::connect(&path) {
        let _ = running.write_all(b"show");
        return false;
    }
    let _ = std::fs::remove_file(&path); // stale socket from a crash
    if let Ok(listener) = UnixListener::bind(&path) {
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let mut buf = [0u8; 4];
                let mut conn = conn;
                if conn.read(&mut buf).is_ok() {
                    show();
                }
            }
        });
    }
    true
}

/// Is there a system tray to sit in? (KDE and most desktops run this watcher.)
async fn tray_exists() -> bool {
    let Ok(conn) = zbus::Connection::session().await else { return false };
    let Ok(dbus) = zbus::fdo::DBusProxy::new(&conn).await else { return false };
    let Ok(name) = zbus::names::BusName::try_from("org.kde.StatusNotifierWatcher") else { return false };
    dbus.name_has_owner(name).await.unwrap_or(false)
}

fn main() -> Result<()> {
    if std::env::args().any(|a| a == "--next") {
        return run_headless_next();
    }
    // `FreePaper --apply <file>`: set a picture, GIF or video on disk as the wallpaper and exit.
    let args: Vec<String> = std::env::args().collect();
    if let Some(at) = args.iter().position(|a| a == "--apply") {
        use anyhow::Context as _;
        let file = args.get(at + 1).context("--apply needs a file")?;
        let file = std::fs::canonicalize(file).with_context(|| format!("no such file: {file}"))?;
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        rt.block_on(plasma::apply(&file))?;
        println!("Wallpaper set: {}", file.display());
        return Ok(());
    }
    let start_hidden = std::env::args().any(|a| a == "--tray");

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .thread_name("FreePaper-io")
        .enable_all()
        .build()?;
    let io = Arc::new(Io {
        http: net::client()?,
        paths: paths::Paths::new()?,
        thumb_slots: tokio::sync::Semaphore::new(THUMB_SLOTS),
        decode_slots: tokio::sync::Semaphore::new(DECODE_SLOTS),
        rt: rt.handle().clone(),
    });
    let store = store::Store::open(&io.paths.db)?;
    let favorites = store.favorite_ids()?;
    let downloaded: HashSet<String> = store.downloads()?.into_iter().map(|i| i.id).collect();
    let config = Config::load(&io.paths.config);
    let tray_available = rt.block_on(tray_exists());

    let ui = AppWindow::new()?;
    {
        let weak = ui.as_weak();
        let claimed = claim_single_instance(move || {
            let _ = weak.upgrade_in_event_loop(|ui| {
                let _ = ui.show();
            });
        });
        if !claimed {
            println!("FreePaper is already running — showing its window.");
            return Ok(());
        }
    }
    // Wayland app id = name of the .desktop file, so KDE shows the right icon/name.
    if let Err(e) = slint::set_xdg_app_id("FreePaper") {
        eprintln!("couldn't set app id: {e}");
    }
    ui.set_sorting_labels(ModelRc::new(VecModel::from(
        Sorting::LABELS.iter().map(|s| SharedString::from(*s)).collect::<Vec<_>>(),
    )));
    ui.set_device_targets(ModelRc::new(VecModel::from(
        device::TARGETS.iter().map(|t| SharedString::from(t.label)).collect::<Vec<_>>(),
    )));
    ui.set_size_labels(ModelRc::new(VecModel::from(
        SIZES.iter().map(|(label, _)| SharedString::from(*label)).collect::<Vec<_>>(),
    )));
    let browse = Listing::new();
    ui.set_tiles(ModelRc::from(browse.model.clone()));
    let settings_model = Rc::new(VecModel::<SourceRow>::default());
    ui.set_source_rows(ModelRc::from(settings_model.clone()));
    ui.set_theme_names(ModelRc::new(VecModel::from(
        theme::THEMES.iter().map(|t| SharedString::from(t.name)).collect::<Vec<_>>(),
    )));
    // nothing chosen yet (first launch): Simple, matching the system, until they pick
    let first_launch = config.theme.is_empty();
    apply_theme(&ui, if first_launch { theme::simple_for(ui.get_system_dark()) } else { &config.theme });
    let collections_model = Rc::new(VecModel::<CollectionRow>::default());
    ui.set_media_index(config.browse_kind.min(2) as i32);
    ui.set_cache_index(cache::LIMITS_MB.iter().position(|&mb| mb == config.cache_limit_mb).unwrap_or(1) as i32);
    ui.set_columns_index(match config.columns {
        0 => 0,
        n => n.clamp(2, 6) as i32 - 1,
    });

    // The taskbar and launcher take the icon and name from an installed app entry.
    rt.spawn_blocking(|| {
        if let Err(e) = autochange::install_desktop_entry() {
            eprintln!("app entry: {e:#}");
        }
    });

    // Keep the timer and login entry pointing at this binary (or gone, if switched off).
    {
        let cfg = config.clone();
        rt.spawn_blocking(move || {
            if let Err(e) = autochange::sync_timer(&cfg) {
                eprintln!("rotation timer: {e:#}");
            }
            if cfg.start_in_tray
                && let Err(e) = autochange::sync_autostart(true)
            {
                eprintln!("login entry: {e:#}");
            }
        });
    }

    let app = Rc::new(App {
        thumb_queue: RefCell::default(),
        thumb_timer: slint::Timer::default(),
        motion: RefCell::default(),
        motion_in_peek: Default::default(),
        motion_task: RefCell::default(),
        saving: RefCell::default(),
        motion_timer: slint::Timer::default(),
        mix_timer: slint::Timer::default(),
        ui: ui.as_weak(),
        io,
        store,
        collections_model,
        tray: RefCell::new(None),
        settings_model,
        state: RefCell::new(State {
            view: 0,
            browse,
            other: Listing::new(),
            browse_scroll: 0.0,
            query: None,
            cursors: Vec::new(),
            favorites,
            downloaded,
            preview: None,
            preview_generation: 0,
            peek_generation: 0,
            collection: None,
            pending_keep: None,
            rotation_choices: Vec::new(),
            tray_available,
            packs: Default::default(),
            pending: Vec::new(),
            pending_generation: 0,
            search_started: std::time::Instant::now(),
            prints: Vec::new(),
            prints_generation: 0,
            duplicates: 0,
            applying: false,
            refills: 0,
            crop_screen: 0.0,
            crop_shape: 1.0,
            crop_size: None,
            copy_folder: None,
            downloading: false,
            config_before: config.clone(),
            config,
            source_choices: Vec::new(),
            settings_rows: Vec::new(),
            removed_rows: Vec::new(),
        }),
    });

    macro_rules! on {
        ($setter:ident, |$app:ident $(, $arg:ident)*| $body:expr) => {{
            let $app = app.clone();
            ui.$setter(move |$($arg),*| $body);
        }};
    }
    on!(on_search, |a| a.search());
    on!(on_load_more, |a| a.load_more());
    on!(on_grid_cols_changed, |a| a.sync_layout());
    on!(on_switch_view, |a, v| a.show_view(v));
    on!(on_local_sort_changed, |a| {
        let view = a.state.borrow().view;
        if view != 0 {
            a.show_view(view);
        }
    });
    on!(on_open_tile, |a, id| a.open_tile(&id));
    on!(on_peek_tile, |a, id, on, left| a.peek(&id, on, left));
    on!(on_columns_changed, |a| {
        if let Some(ui) = a.ui.upgrade() {
            a.state.borrow_mut().config.columns = match ui.get_columns_index() {
                0 => 0,
                i => i as u32 + 1,
            };
            a.save_config();
        }
    });
    on!(on_cache_changed, |a| {
        if let Some(ui) = a.ui.upgrade() {
            let mb = cache::LIMITS_MB.get(ui.get_cache_index() as usize).copied().unwrap_or(cache::DEFAULT_LIMIT_MB);
            a.state.borrow_mut().config.cache_limit_mb = mb;
            a.save_config();
            a.trim_cache();
        }
    });
    on!(on_theme_selected, |a| {
        if let Some(ui) = a.ui.upgrade() {
            let id = theme::THEMES.get(ui.get_theme_index() as usize).map_or(theme::DEFAULT, |t| t.id);
            a.set_theme(id);
        }
    });
    on!(on_toggle_dark, |a| {
        let pair = theme::get(&a.state.borrow().config.theme).pair;
        if let Some(pair) = pair {
            a.set_theme(pair);
        }
    });
    on!(on_nsfw_toggled, |a, on| {
        a.state.borrow_mut().config.show_nsfw = on;
        if let Some(ui) = a.ui.upgrade() {
            ui.set_show_nsfw(on);
        }
    });
    on!(on_toggle_favorite, |a, id| a.toggle_favorite(&id));
    on!(on_apply_preview, |a| a.apply_preview());
    on!(on_crop_apply, |a, whole, at, turn, upscale, ai, four| a.crop_apply(whole, at, turn, upscale, ai, four));
    on!(on_crop_ask, |a| a.ask_framing(true));
    on!(on_device_ask, |a| a.device_ask());
    on!(on_device_chosen, |a, i| a.device_chosen(i));
    on!(on_device_open_folder, |a| a.device_open_folder());
    on!(on_update_check_toggled, |a, on| a.update_check_toggled(on));
    on!(on_open_update_page, |a| {
        if let Err(e) = open_url(update::RELEASES_PAGE) {
            a.set_status(format!("Couldn't open browser: {e}"));
        }
    });
    on!(on_ai_install, |a| a.ai_install());
    on!(on_ai_remove, |a| a.ai_remove());
    on!(on_ai_open_page, |a| {
        if let Err(e) = open_url(upscale::PAGE) {
            a.set_status(format!("Couldn't open browser: {e}"));
        }
    });
    on!(on_download_preview, |a| a.download_preview());
    on!(on_open_in_browser, |a| a.open_in_browser());
    on!(on_close_preview, |a| a.close_preview());
    on!(on_open_settings, |a| a.open_settings());
    on!(on_close_settings, |a| a.close_settings());
    on!(on_source_toggled, |a, i, on| a.source_toggled(i as usize, on));
    on!(on_source_key_edited, |a, i, key| a.source_key_edited(i as usize, &key));
    on!(on_source_get_key, |a, i| a.source_get_key(i as usize));
    on!(on_source_removed, |a, i| a.source_removed(i.max(0) as usize));
    on!(on_source_restored, |a, i| a.source_restored(i.max(0) as usize));
    library::wire(&ui, &app);
    packs_view::wire(&ui, &app);
    setups_view::wire(&ui, &app);
    transfer_view::wire(&ui, &app);
    custom_view::wire(&ui, &app);

    app.refresh_source_choices();
    app.refresh_library();
    app.adopt_downloads();
    app.keep_all_favorites();
    app.trim_cache();
    app.check_for_update();
    // Dev aid: FREEPAPER_BENCH=<words> benchmarks a search for those words ("1" = the home feed).
    if let Some(words) = std::env::var("FREEPAPER_BENCH").ok().filter(|w| w != "1") {
        ui.set_query_text(words.into());
    }
    // Dev aid: FREEPAPER_KIND=1|2 starts Browse on videos & GIFs / everything.
    if let Some(kind) = std::env::var("FREEPAPER_KIND").ok().and_then(|k| k.parse::<i32>().ok()) {
        ui.set_media_index(kind.clamp(0, 2));
    }
    // Dev aid: FREEPAPER_SIZE=<n> starts on that entry of the resolution list (4 = Phone, 7 = Tablet).
    if let Some(n) = std::env::var("FREEPAPER_SIZE").ok().and_then(|n| n.parse::<i32>().ok()) {
        ui.set_min_res_index(n.clamp(0, SIZES.len() as i32 - 1));
    }
    app.search();
    if first_launch {
        app.offer_theme_choice();
    }

    // The tray is a remote control; without one, closing the window quits.
    if tray_available {
        match Tray::new() {
            Ok(tray) => {
                let weak = ui.as_weak();
                tray.on_open(move || {
                    if let Some(ui) = weak.upgrade() {
                        let _ = ui.show();
                    }
                });
                let a = app.clone();
                tray.on_next(move || a.rotation_next());
                let a = app.clone();
                tray.on_toggle_pause(move || a.rotation_toggle_pause());
                tray.on_quit(|| {
                    let _ = slint::quit_event_loop();
                });
                *app.tray.borrow_mut() = Some(tray);
                app.refresh_library();
            }
            Err(e) => {
                eprintln!("no tray icon: {e}");
                app.state.borrow_mut().tray_available = false;
            }
        }
    }
    {
        let a = app.clone();
        ui.window().on_close_requested(move || {
            if !a.state.borrow().tray_available {
                let _ = slint::quit_event_loop();
            }
            slint::CloseRequestResponse::HideWindow
        });
    }



    // Dev aid: `FREEPAPER_BENCH=1 SLINT_DEBUG_PERFORMANCE=refresh_full_speed,console cargo run`
    // scrolls continuously (pulling in new pages) so frame drops show in the FPS log.
    let _bench = std::env::var_os("FREEPAPER_BENCH").map(|_| {
        let timer = slint::Timer::default();
        let weak = ui.as_weak();
        timer.start(slint::TimerMode::Repeated, Duration::from_millis(4), move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_scroll_y(ui.get_scroll_y() - 3.0);
            }
        });
        timer
    });

    if !(start_hidden && app.state.borrow().tray_available) {
        ui.show()?;
    }
    slint::run_event_loop_until_quit()?;
    rt.shutdown_background();
    Ok(())
}

#[cfg(test)]
mod layout_tests {
    use super::*;

    #[test]
    fn browse_kinds_and_source_order() {
        use SourceKind::*;
        let kinds = [Wallhaven, Pexels, MotionBgs, Custom];
        assert_eq!(source_asks(&kinds, 0), [(Wallhaven, false), (Pexels, false), (Custom, false)]);
        assert_eq!(source_asks(&kinds, 1), [(Pexels, true), (MotionBgs, true), (Custom, true)]);
        assert_eq!(
            source_asks(&kinds, 2),
            [(Wallhaven, false), (Pexels, false), (Pexels, true), (MotionBgs, true), (Custom, false)]
        );

        let listed = SourceKind::listed();
        assert_eq!(listed.len(), SourceKind::ALL.len());
        assert_eq!(&listed[listed.len() - 2..], [Local, Custom]);
        let names: Vec<String> = listed[..listed.len() - 2].iter().map(|k| k.name().to_lowercase()).collect();
        assert!(names.is_sorted());
    }

    #[test]
    fn tiles_keep_their_shape_and_fill_the_shortest_column() {
        let tall = Item { width: 1080, height: 1920, ..Item::default() };
        let wide = Item { width: 1920, height: 1080, ..Item::default() };
        let unknown = Item::default();
        let hinted = Item { shape: 1.5, ..Item::default() };
        let strip = Item { width: 500, height: 9000, ..Item::default() };
        assert!((tile_ratio(&tall) - 16.0 / 9.0).abs() < 0.001);
        assert_eq!(tile_ratio(&unknown), tile_ratio(&wide));
        assert_eq!(tile_ratio(&hinted), 1.5);
        assert_eq!(tile_ratio(&strip), 2.0);

        // a thumbnail settles the shape only when nothing else did
        let phone = Size::from_index(4);
        assert!(wrong_shape(phone, &unknown, 480, 270));
        assert!(!wrong_shape(phone, &unknown, 270, 480));
        assert!(!wrong_shape(phone, &tall, 480, 270));
        assert!(!wrong_shape(Size::default(), &unknown, 270, 480));

        // tall, wide, wide, wide in two columns: the three wide ones stack beside the tall one
        let r = [tile_ratio(&tall), tile_ratio(&wide), tile_ratio(&wide), tile_ratio(&wide)];
        let (places, bottom) = pack_columns(r.into_iter(), 2, 0.1);
        let cols: Vec<i32> = places.iter().map(|p| p.0).collect();
        assert_eq!(cols, [0, 1, 1, 1]);
        assert_eq!((places[3].1, places[3].2), (2, r[1] * 2.0));
        assert_eq!(bottom.0, 3);
        // nothing to place
        assert_eq!(pack_columns(std::iter::empty(), 3, 0.1), (Vec::new(), (0, 0.0)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, source: &str, w: u32) -> Item {
        Item { id: id.into(), source: source.into(), width: w, height: w / 2, ..Item::default() }
    }

    fn ids(items: &[Item]) -> Vec<&str> {
        items.iter().map(|i| i.id.as_str()).collect()
    }

    #[test]
    fn mixing_spreads_sources_and_keeps_their_order() {
        let mixed = mix_evenly(vec![vec!["a1", "a2", "a3", "a4", "a5", "a6"], vec!["b1", "b2"], vec![], vec!["c1", "c2", "c3"]]);
        assert_eq!(mixed, ["a1", "c1", "a2", "b1", "a3", "c2", "a4", "a5", "b2", "c3", "a6"]);
        assert_eq!(mix_evenly(vec![vec![1, 2], vec![3, 4]]), [1, 3, 2, 4]);
        assert!(mix_evenly::<u8>(Vec::new()).is_empty());
    }

    #[test]
    fn local_sorts() {
        let base = vec![item("a", "pexels", 1920), item("b", "bing", 3840), item("c", "pexels", 2560)];
        let counts = std::collections::HashMap::from([("c".to_string(), 5), ("a".to_string(), 1)]);
        let sorted = |s| {
            let mut v = base.clone();
            sort_local(&mut v, s, &counts);
            v
        };
        assert_eq!(ids(&sorted(LocalSort::New)), ["a", "b", "c"]);
        assert_eq!(ids(&sorted(LocalSort::Old)), ["c", "b", "a"]);
        assert_eq!(ids(&sorted(LocalSort::Hot)), ["c", "a", "b"]);
        assert_eq!(ids(&sorted(LocalSort::Best)), ["b", "c", "a"]);
        assert_eq!(ids(&sorted(LocalSort::BySite)), ["b", "a", "c"]);
        let shuffled = sorted(LocalSort::Random);
        let mut r = ids(&shuffled);
        r.sort();
        assert_eq!(r, ["a", "b", "c"]);
    }
}
