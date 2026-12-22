//! Wallpaper sources. Each adapter turns a `Query` into a `Page` of normalised `Item`s.
//! To add a source: write an adapter module, add a `SourceKind` variant, and wire it
//! into `search()` below. Settings, the source picker and "All sources" pick it up.

pub mod bing;
pub mod custom;
pub mod fandom;
pub mod gifs;
pub mod live;
pub mod local;
pub mod pexels;
pub mod pixabay;
pub mod sites;
pub mod size;
pub mod unsplash;
pub mod videos;
pub mod wallhaven;
pub mod wallpaperscraft;

use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::model::Item;
pub use size::{Device, SIZES, Size};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SourceKind {
    Wallhaven,
    Unsplash,
    Pexels,
    Pixabay,
    WallpapersCraft,
    Bing,
    Giphy,
    Tenor,
    Wallsflow,
    WallHere,
    WallpaperSafari,
    WallpaperCave,
    Safebooru,
    Konachan,
    Yandere,
    DeviantArt,
    MoeWalls,
    MotionBgs,
    DesktopHut,
    WallpaperWaifu,
    /// Wallpapers already installed on this computer.
    Local,
    /// Addresses the person added themselves.
    Custom,
}

/// What a source needs before it can be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Auth {
    None,
    ApiKey,
}

impl SourceKind {
    pub const ALL: [SourceKind; 22] = [
        SourceKind::Wallhaven,
        SourceKind::Unsplash,
        SourceKind::Pexels,
        SourceKind::Pixabay,
        SourceKind::WallpapersCraft,
        SourceKind::Bing,
        SourceKind::Giphy,
        SourceKind::Tenor,
        SourceKind::Wallsflow,
        SourceKind::WallHere,
        SourceKind::WallpaperSafari,
        SourceKind::WallpaperCave,
        SourceKind::Safebooru,
        SourceKind::Konachan,
        SourceKind::Yandere,
        SourceKind::DeviantArt,
        SourceKind::MoeWalls,
        SourceKind::MotionBgs,
        SourceKind::DesktopHut,
        SourceKind::WallpaperWaifu,
        SourceKind::Local,
        SourceKind::Custom,
    ];

    /// Stable id used in config files and item ids.
    pub fn id(self) -> &'static str {
        match self {
            SourceKind::Wallhaven => "wallhaven",
            SourceKind::Unsplash => "unsplash",
            SourceKind::Pexels => "pexels",
            SourceKind::Pixabay => "pixabay",
            SourceKind::WallpapersCraft => "wallpaperscraft",
            SourceKind::Bing => "bing",
            SourceKind::Giphy => "giphy",
            SourceKind::Tenor => "tenor",
            SourceKind::Wallsflow => "wallsflow",
            SourceKind::WallHere => "wallhere",
            SourceKind::WallpaperSafari => "wallpapersafari",
            SourceKind::WallpaperCave => "wallpapercave",
            SourceKind::Safebooru => "safebooru",
            SourceKind::Konachan => "konachan",
            SourceKind::Yandere => "yandere",
            SourceKind::DeviantArt => "deviantart",
            SourceKind::MoeWalls => "moewalls",
            SourceKind::MotionBgs => "motionbgs",
            SourceKind::DesktopHut => "desktophut",
            SourceKind::WallpaperWaifu => "wallpaperwaifu",
            SourceKind::Local => "local",
            SourceKind::Custom => "custom",
        }
    }

    #[cfg(test)]
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.id() == id)
    }

    pub fn name(self) -> &'static str {
        match self {
            SourceKind::Wallhaven => "Wallhaven",
            SourceKind::Unsplash => "Unsplash",
            SourceKind::Pexels => "Pexels",
            SourceKind::Pixabay => "Pixabay",
            SourceKind::WallpapersCraft => "WallpapersCraft",
            SourceKind::Bing => "Bing daily",
            SourceKind::Giphy => "Giphy",
            SourceKind::Tenor => "Tenor",
            SourceKind::Wallsflow => "Wallsflow",
            SourceKind::WallHere => "WallHere",
            SourceKind::WallpaperSafari => "WallpaperSafari",
            SourceKind::WallpaperCave => "Wallpaper Cave",
            SourceKind::Safebooru => "Safebooru",
            SourceKind::Konachan => "Konachan",
            SourceKind::Yandere => "yande.re",
            SourceKind::DeviantArt => "DeviantArt",
            SourceKind::MoeWalls => "MoeWalls",
            SourceKind::MotionBgs => "MotionBGs",
            SourceKind::DesktopHut => "DesktopHut",
            SourceKind::WallpaperWaifu => "WallpaperWaifu",
            SourceKind::Local => "On this computer",
            SourceKind::Custom => "My sources",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            SourceKind::Wallhaven => "Huge wallpaper library — art, anime, photography. Works without a key.",
            SourceKind::Unsplash => "High-quality free photography. Needs a free API key (Access Key).",
            SourceKind::Pexels => "Free stock photos. Needs a free API key.",
            SourceKind::Pixabay => "Free photos and illustrations (max 1280px via the free API). Needs a free API key.",
            SourceKind::WallpapersCraft => "Wallpapers pre-sized to your resolution. Single-tag search. No key needed.",
            SourceKind::Bing => "Bing's photo of the day for the last ~2 weeks. Ignores search text.",
            SourceKind::WallHere => "Large searchable library. Pictures are up to 1600 px wide (the original needs the site's own download page). No key needed.",
            SourceKind::WallpaperSafari => "Themed pages of wallpapers. Your search words pick the closest page. No key needed.",
            SourceKind::WallpaperCave => "Fan-made albums: games, films, anime, teams. Search by album name, e.g. “forest” or “spider man”. The site limits how fast pictures load, so only 8 are shown per search and they appear one by one. No key needed.",
            SourceKind::Safebooru => "Anime and game fan art, safe-for-work only. Search by one series or character name, e.g. “one piece” or “hatsune miku”. Shown only when you search, a few per page. No key needed.",
            SourceKind::Konachan => "Anime wallpapers in high resolution. Search by one series or character name. Shown only when you search. No key needed.",
            SourceKind::Yandere => "High-resolution anime art and scans. Search by one series or character name. Shown only when you search. No key needed.",
            SourceKind::DeviantArt => "Fan art for every fandom. Shown only when you search. Pictures are about 1200 px wide (the original is on the artist's page). No key needed.",
            SourceKind::MoeWalls => "Animated anime and game wallpapers (Filters → Videos & GIFs). These are the site's 720p previews; the full-quality file is on its page. No key needed.",
            SourceKind::MotionBgs => "Live wallpapers in full HD and 4K: anime, games, nature (Filters → Videos & GIFs). No key needed.",
            SourceKind::DesktopHut => "A very large library of animated wallpapers (Filters → Videos & GIFs). These are the site's 540p clips; the full-quality file is on its page. No key needed.",
            SourceKind::WallpaperWaifu => "Animated anime wallpapers (Filters → Videos & GIFs). These are the site's 720p previews; the full-quality file is on its page. No key needed.",
            SourceKind::Local => "Wallpapers already installed here: your system's own (such as Fedora's and KDE's) and any you installed. Works offline.",
            SourceKind::Custom => "The websites and APIs you added yourself under “My sources” below.",
            SourceKind::Giphy => "GIFs (Filters → Videos & GIFs). Mostly small and short; best for fun. Needs a free API key.",
            SourceKind::Tenor => "GIFs (Filters → Videos & GIFs). Mostly small and short. Needs a free Google Cloud API key.",
            SourceKind::Wallsflow => {
                "Live wallpapers, many in 4K (Filters → Videos & GIFs). Search by one category: anime, games, nature, space, cars… Personal use only. No key needed."
            }
        }
    }

    pub fn auth(self) -> Auth {
        match self {
            SourceKind::Unsplash | SourceKind::Pexels | SourceKind::Pixabay | SourceKind::Giphy | SourceKind::Tenor => {
                Auth::ApiKey
            }
            _ => Auth::None,
        }
    }

    /// A key field that isn't required (it unlocks extra content).
    pub fn key_optional(self) -> bool {
        self == SourceKind::Wallhaven
    }

    /// What it takes to see NSFW results here (shown on the source's settings card).
    pub fn nsfw_note(self) -> &'static str {
        match self {
            SourceKind::Wallhaven => "NSFW: needs your free Wallhaven API key (wallhaven.cc → Settings → Account → API Key).",
            SourceKind::Custom => "Not filtered — what you see depends on the addresses you add.",
            SourceKind::Pixabay => "NSFW: switching it on turns off Pixabay's safe search (adult-flagged pictures and videos can appear). No extra key needed.",
            SourceKind::WallHere => "NSFW: switching it on turns off WallHere's own NSFW filter. No key needed.",
            SourceKind::Konachan | SourceKind::Yandere => "NSFW: switching it on also shows posts the site rates questionable or explicit.",
            SourceKind::DeviantArt => "NSFW: switching it on also shows pieces marked mature, where the feed includes them.",
            SourceKind::Giphy | SourceKind::Tenor => "NSFW: switching it on loosens the content filter; nothing explicit is offered.",
            _ => "",
        }
    }

    /// Where to get credentials.
    pub fn key_url(self) -> &'static str {
        match self {
            SourceKind::Wallhaven => "https://wallhaven.cc/settings/account",
            SourceKind::Unsplash => "https://unsplash.com/oauth/applications",
            SourceKind::Pexels => "https://www.pexels.com/api/",
            SourceKind::Pixabay => "https://pixabay.com/api/docs/",
            SourceKind::Giphy => "https://developers.giphy.com/dashboard/",
            SourceKind::Tenor => "https://developers.google.com/tenor/guides/quickstart",
            _ => "",
        }
    }

    /// Every source in the order lists show them: by name, then the two that
    /// aren't websites — "On this computer" and, last, "My sources".
    pub fn listed() -> Vec<SourceKind> {
        let mut kinds = SourceKind::ALL.to_vec();
        let pinned = |k: &SourceKind| match k {
            SourceKind::Custom => 2,
            SourceKind::Local => 1,
            _ => 0,
        };
        kinds.sort_by_key(|k| (pinned(k), k.name().to_lowercase()));
        kinds
    }

    /// Whether search text is used. Sources that ignore it are left out of
    /// "All sources" when you search for something specific.
    pub fn uses_query(self) -> bool {
        self != SourceKind::Bing
    }

    /// Whether the General/Anime/People filter applies.
    pub fn has_categories(self) -> bool {
        self == SourceKind::Wallhaven
    }

    /// Offers video wallpapers as well as pictures.
    pub fn has_videos(self) -> bool {
        matches!(self, SourceKind::Pexels | SourceKind::Pixabay | SourceKind::Custom) || self.animated_only()
    }

    /// Has nothing but GIFs/videos, so it sits out picture searches.
    pub fn animated_only(self) -> bool {
        matches!(
            self,
            SourceKind::Giphy
                | SourceKind::Tenor
                | SourceKind::Wallsflow
                | SourceKind::MoeWalls
                | SourceKind::MotionBgs
                | SourceKind::DesktopHut
                | SourceKind::WallpaperWaifu
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sorting {
    Relevance,
    Latest,
    #[default]
    TopMonth,
    TopYear,
    Views,
    Favorites,
    Random,
    Hot,
}

impl Sorting {
    /// Must match the order of `LABELS`; sources map these as best they can.
    pub const LABELS: [&str; 8] = [
        "Relevance",
        "Latest",
        "Top this month",
        "Top this year",
        "Most viewed",
        "Most favorited",
        "Random",
        "Hot",
    ];

    pub fn from_index(i: i32) -> Self {
        use Sorting::*;
        [Relevance, Latest, TopMonth, TopYear, Views, Favorites, Random, Hot]
            .get(i as usize)
            .copied()
            .unwrap_or_default()
    }
}

pub fn parse_resolution(s: &str) -> Option<(u32, u32)> {
    let (w, h) = s.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

#[derive(Debug, Clone)]
pub struct Query {
    pub text: String,
    pub sorting: Sorting,
    /// general, anime, people (Wallhaven only)
    pub categories: [bool; 3],
    /// the least resolution, and a phone's or tablet's shape
    pub size: Size,
    pub page: u32,
    /// Source-specific paging state: Wallhaven's random seed, a listing page's address.
    pub cursor: Option<String>,
    /// The user opted in to NSFW results (18+) in Settings.
    pub nsfw: bool,
    /// Look for video wallpapers instead of pictures.
    pub videos: bool,
    /// Browsing pictures and animated ones together: a source asked once for
    /// both kinds (the person's own sources) returns all it has.
    pub everything: bool,
}

impl Default for Query {
    fn default() -> Self {
        Query {
            text: String::new(),
            sorting: Sorting::default(),
            categories: [true, true, false],
            size: Size::default(),
            page: 1,
            cursor: None,
            nsfw: false,
            videos: false,
            everything: false,
        }
    }
}

pub struct Page {
    pub items: Vec<Item>,
    pub has_more: bool,
    pub total: Option<u64>,
    pub cursor: Option<String>,
}

impl Page {
    fn empty() -> Self {
        Page { items: Vec::new(), has_more: false, total: Some(0), cursor: None }
    }
}

/// Credentials for one request, cloned from config on the UI thread.
#[derive(Clone, Default)]
pub struct Creds {
    pub key: Option<String>,
    pub custom: Vec<custom::CustomSource>,
}

const SEARCH_TIMEOUT: Duration = Duration::from_secs(20);

pub async fn search(kind: SourceKind, http: &reqwest::Client, creds: &Creds, q: &Query) -> Result<Page> {
    let key = || creds.key.as_deref().context("no API key — add one in Settings");
    let fut = async {
        match kind {
            SourceKind::Custom => custom::search(http, &creds.custom, q).await,
            SourceKind::Pexels if q.videos => videos::pexels(http, key()?, q).await,
            SourceKind::Pixabay if q.videos => videos::pixabay(http, key()?, q).await,
            SourceKind::Giphy if q.videos => gifs::giphy(http, key()?, q).await,
            SourceKind::Tenor if q.videos => gifs::tenor(http, key()?, q).await,
            SourceKind::Wallsflow if q.videos => gifs::wallsflow(http, q).await,
            SourceKind::MoeWalls if q.videos => fandom::moewalls(http, q).await,
            SourceKind::MotionBgs if q.videos => live::motionbgs(http, q).await,
            SourceKind::DesktopHut if q.videos => live::desktophut(http, q).await,
            SourceKind::WallpaperWaifu if q.videos => live::waifu(http, q).await,
            SourceKind::Giphy
            | SourceKind::Tenor
            | SourceKind::Wallsflow
            | SourceKind::MoeWalls
            | SourceKind::MotionBgs
            | SourceKind::DesktopHut
            | SourceKind::WallpaperWaifu => Ok(Page::empty()),
            _ if q.videos => Ok(Page::empty()),
            SourceKind::Wallhaven => wallhaven::search(http, creds.key.as_deref(), q).await,
            SourceKind::Unsplash => unsplash::search(http, key()?, q).await,
            SourceKind::Pexels => pexels::search(http, key()?, q).await,
            SourceKind::Pixabay => pixabay::search(http, key()?, q).await,
            SourceKind::WallpapersCraft => wallpaperscraft::search(http, q).await,
            SourceKind::Local => local::search(q).await,
            SourceKind::Safebooru => fandom::safebooru(http, q).await,
            SourceKind::Konachan => fandom::konachan(http, q).await,
            SourceKind::Yandere => fandom::yandere(http, q).await,
            SourceKind::DeviantArt => fandom::deviantart(http, q).await,
            SourceKind::WallHere => sites::wallhere(http, q).await,
            SourceKind::WallpaperSafari => sites::safari(http, q).await,
            SourceKind::WallpaperCave => sites::cave(http, q).await,
            SourceKind::Bing => bing::search(http, q).await,
        }
    };
    tokio::time::timeout(SEARCH_TIMEOUT, fut).await.context("timed out")?
}

/// Turn HTTP errors into messages a user can act on.
pub(crate) async fn check(resp: reqwest::Response) -> Result<reqwest::Response> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let body = resp.text().await.unwrap_or_default();
    let detail: String = body.chars().take(160).collect();
    match status.as_u16() {
        401 | 403 => bail!("API key or login rejected ({status}) {detail}"),
        429 => bail!("rate limited — try again in a minute"),
        _ => bail!("HTTP {status} {detail}"),
    }
}

/// Scale `(w, h)` down so the long side is at most `max`.
fn fit(w: u32, h: u32, max: u32) -> (u32, u32) {
    if w == 0 || h == 0 || w.max(h) <= max {
        return (w, h);
    }
    if w >= h {
        (max, (h as u64 * max as u64 / w as u64) as u32)
    } else {
        ((w as u64 * max as u64 / h as u64) as u32, max)
    }
}

/// `w=…&h=…` for an image service that crops to the box asked for: 480×270 for
/// wide pictures, a tall box in the picture's own shape (up to 1:2) for tall ones.
pub(crate) fn thumb_box(width: u32, height: u32) -> String {
    if height > width && width > 0 {
        let tall = (360.0 * (height as f32 / width as f32).min(2.0)).round() as u32;
        format!("w=360&h={tall}")
    } else {
        "w=480&h=270".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_roundtrip() {
        for k in SourceKind::ALL {
            assert_eq!(SourceKind::from_id(k.id()), Some(k));
        }
    }

    #[test]
    fn fit_scales_long_side() {
        assert_eq!(fit(6000, 4000, 3840), (3840, 2560));
        assert_eq!(fit(1000, 500, 3840), (1000, 500));
        assert_eq!(fit(0, 0, 10), (0, 0));
    }

    #[test]
    fn resolution_parse() {
        assert_eq!(parse_resolution("2560x1440"), Some((2560, 1440)));
        assert_eq!(parse_resolution("nope"), None);
    }
}

#[cfg(test)]
mod live_tests {
    //! Hit the real sites. Run with: cargo test -- --ignored --nocapture
    use super::*;

    async fn check_source(kind: SourceKind, text: &str) {
        let http = crate::net::client().unwrap();
        let q = Query { text: text.into(), sorting: Sorting::Latest, ..Query::default() };
        let page = search(kind, &http, &Creds::default(), &q).await.unwrap();
        assert!(!page.items.is_empty(), "{kind:?} returned no items");
        let item = &page.items[0];
        for url in [&item.thumb_url, &item.full_url] {
            let resp = http.get(url.as_str()).send().await.unwrap();
            let ctype = resp.headers().get("content-type").map(|v| v.to_str().unwrap_or("").to_string()).unwrap_or_default();
            assert!(resp.status().is_success() && ctype.starts_with("image/"), "{kind:?} {url}: {} {ctype}", resp.status());
        }
        println!("{kind:?}: {} items, has_more={}, first={} {}x{}", page.items.len(), page.has_more, item.id, item.width, item.height);
    }

    /// What each keyless site gives for a phone and a tablet, all asked at once.
    #[tokio::test]
    #[ignore]
    async fn tall_live() {
        use SourceKind::*;
        let http = crate::net::client().unwrap();
        let ask = |kind: SourceKind, index: i32, text: &str| {
            let (http, text) = (http.clone(), text.to_string());
            tokio::spawn(async move {
                let q = Query { text, size: Size::from_index(index), ..Query::default() };
                (kind, q.size, search(kind, &http, &Creds::default(), &q).await)
            })
        };
        let mut asked = Vec::new();
        for index in [4, 7] {
            for kind in [Wallhaven, WallpapersCraft, Bing, WallHere, WallpaperSafari, WallpaperCave] {
                asked.push(ask(kind, index, "mountain"));
            }
            for kind in [Safebooru, Konachan, Yandere, DeviantArt] {
                asked.push(ask(kind, index, "hatsune miku"));
            }
        }
        for job in asked {
            let (kind, size, result) = job.await.unwrap();
            let Ok(page) = result else {
                println!("{:<16} {:?}: {:#}", kind.name(), size.device, result.err().unwrap());
                continue;
            };
            let fit: Vec<&Item> = page.items.iter().filter(|i| size.fits(i)).collect();
            let first = fit.first().map(|i| format!("{}×{} shape {:.2} {}", i.width, i.height, i.shape, i.full_url));
            println!("{:<16} {:?}: {} of {} fit  {}", kind.name(), size.device, fit.len(), page.items.len(), first.unwrap_or_default());
        }
    }

    #[tokio::test]
    #[ignore]
    async fn wallhaven_live() {
        check_source(SourceKind::Wallhaven, "mountains").await;
    }

    #[tokio::test]
    #[ignore]
    async fn wallpaperscraft_live() {
        check_source(SourceKind::WallpapersCraft, "mountains").await;
    }

    #[tokio::test]
    #[ignore]
    async fn bing_live() {
        check_source(SourceKind::Bing, "").await;
    }
}
