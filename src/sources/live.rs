//! Live-wallpaper sites without an API, read from the pages their robots.txt
//! leaves open: MotionBGs, DesktopHut and WallpaperWaifu. Animated only.
//!
//! - MotionBGs: robots.txt allows everything but /ajax, /admin and /a2, and the
//!   site's own HD / 4K file links are used.
//! - DesktopHut: /download/ is forbidden, so the wallpaper is the 540p clip the
//!   wallpaper's own page plays.
//! - WallpaperWaifu: the 720p preview clip its page plays (same site software as
//!   MoeWalls).

use std::collections::HashSet;
use std::sync::LazyLock;

use anyhow::Result;
use regex::Regex;

use super::{Page, Query};
use crate::model::Item;

fn unescape(s: &str) -> String {
    s.replace("&#8211;", "–").replace("&#039;", "'").replace("&quot;", "\"").replace("&amp;", "&")
}

// ---- MotionBGs ----

const MOTIONBGS: &str = "https://motionbgs.com";
// the site's HTML is minified: attribute values are mostly unquoted
static MOTION_CARD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"<a title="([^"]*?)(?: live wallpaper)?" href=(/[^ >]+)> <figure>[\s\S]{0,900}?src=/i/c/364x205/media/(\d+)/([^ >]+\.jpg)[\s\S]{0,300}?<span class=frm>\s*(4K|HD)"#,
    )
    .expect("regex")
});

pub fn motionbgs_parse(html: &str, listing: &str, page: u32) -> Page {
    let mut seen = HashSet::new();
    let items = MOTION_CARD
        .captures_iter(html)
        .filter(|c| seen.insert(c[3].to_string()))
        .map(|c| {
            let (id, still, four_k) = (&c[3], &c[4], &c[5] == "4K");
            let poster = format!("{MOTIONBGS}/i/c/546x308/media/{id}/{still}");
            Item {
                id: format!("motionbgs-{id}"),
                source: "motionbgs".into(),
                page_url: format!("{MOTIONBGS}{}", &c[2]),
                // the link has no file name, so the type rides in the fragment
                full_url: format!("{MOTIONBGS}/dl/{}/{id}/#.mp4", if four_k { "4k" } else { "hd" }),
                preview_url: format!("{MOTIONBGS}/i/c/960x540/media/{id}/{still}"),
                thumb_url: poster,
                width: if four_k { 3840 } else { 1920 },
                height: if four_k { 2160 } else { 1080 },
                category: unescape(&c[1]),
                credit: "motionbgs.com".into(),
                ..Item::default()
            }
        })
        .collect();
    let has_more = html.contains(&format!("{}{}/", listing_path(listing), page.max(1) + 1));
    Page { items, has_more, total: None, cursor: Some(listing.to_string()) }
}

/// "https://motionbgs.com/tag:naruto/" → "/tag:naruto/"
fn listing_path(listing: &str) -> &str {
    listing.strip_prefix(MOTIONBGS).unwrap_or("/")
}

pub async fn motionbgs(http: &reqwest::Client, q: &Query) -> Result<Page> {
    // Page 1 asks the site's search, which forwards to the matching tag page;
    // later pages are that tag page's own (its address comes back as the cursor).
    let url = match (&q.cursor, q.page > 1) {
        (Some(listing), true) if listing.starts_with(MOTIONBGS) => format!("{listing}{}/", q.page),
        (_, true) => return Ok(Page::empty()),
        _ if q.text.trim().is_empty() => format!("{MOTIONBGS}/"),
        _ => reqwest::Url::parse_with_params(&format!("{MOTIONBGS}/search"), &[("q", q.text.trim())])?.to_string(),
    };
    let Some((html, landed)) = super::sites::get(http, "motionbgs", &url).await? else { return Ok(Page::empty()) };
    let listing = match &q.cursor {
        Some(listing) if q.page > 1 => listing.clone(),
        _ if landed.path().starts_with("/search") => return Ok(Page::empty()), // nothing matched
        _ => format!("{MOTIONBGS}{}", landed.path()),
    };
    Ok(motionbgs_parse(&html, &listing, q.page))
}

// ---- DesktopHut ----

static HUT_CARD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"<a href="/([A-Za-z0-9_-]+)" class="wallpaper-card[^"]*" title="([^"]*)"[\s\S]{0,600}?<img src="(https://www\.desktophut\.com/images/[^"]+)""#)
        .expect("regex")
});

pub fn desktophut_parse(html: &str, page: u32) -> Page {
    let mut seen = HashSet::new();
    let items = HUT_CARD
        .captures_iter(html)
        .filter(|c| seen.insert(c[1].to_string()))
        .map(|c| {
            let slug = &c[1];
            let title = unescape(&c[2]);
            let title = title.split(" — ").next().unwrap_or(&title).trim_start_matches("Wallpaper of the Day: ");
            Item {
                id: format!("desktophut-{}", slug.to_lowercase()),
                source: "desktophut".into(),
                page_url: format!("https://www.desktophut.com/{slug}"),
                full_url: format!("https://media.desktophut.com/previews/{slug}-player.mp4"),
                thumb_url: c[3].to_string(),
                preview_url: c[3].to_string(),
                // no size: the listing says 480×270 for every card, phone wallpapers
                // included, so the tile takes its shape from the picture itself
                category: title.trim_end_matches(" Live Wallpaper").to_string(),
                credit: "desktophut.com — 540p clip; the full-quality file is on its page".into(),
                ..Item::default()
            }
        })
        .collect();
    let has_more = html.contains(&format!("page={}\"", page.max(1) + 1));
    Page { items, has_more, total: None, cursor: None }
}

pub async fn desktophut(http: &reqwest::Client, q: &Query) -> Result<Page> {
    let mut url = reqwest::Url::parse("https://www.desktophut.com/")?;
    let words = q.text.trim();
    if !words.is_empty() {
        url.path_segments_mut().map_err(|_| anyhow::anyhow!("bad address"))?.push("search").push(words);
    }
    if q.page > 1 {
        if words.is_empty() {
            return Ok(Page::empty()); // the home page is one page
        }
        url.query_pairs_mut().append_pair("page", &q.page.to_string());
    }
    Ok(match super::sites::get(http, "desktophut", url.as_str()).await? {
        Some((html, _)) => desktophut_parse(&html, q.page),
        None => Page::empty(),
    })
}

// ---- WallpaperWaifu ----

static WAIFU_CARD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"<a href="(https://wallpaperwaifu\.com/[^"]+)" title="([^"]*)"[^>]*>\s*<img[^>]*?src="https://wallpaperwaifu\.com/wp-content/uploads/(\d{4})/(\d+)/([a-z0-9-]+)-thumb-350x233\.jpg""#,
    )
    .expect("regex")
});

pub fn waifu_parse(html: &str, page: u32) -> Page {
    let mut seen = HashSet::new();
    let items = WAIFU_CARD
        .captures_iter(html)
        .filter(|c| seen.insert(c[5].to_string()))
        .map(|c| {
            let (year, month, name) = (&c[3], &c[4], &c[5]);
            let uploads = format!("https://wallpaperwaifu.com/wp-content/uploads/{year}");
            Item {
                id: format!("wallpaperwaifu-{name}"),
                source: "wallpaperwaifu".into(),
                page_url: c[1].to_string(),
                full_url: format!("https://wallpaperwaifu.com/wp-content/uploads/preview/{year}/{name}-preview.webm"),
                thumb_url: format!("{uploads}/{month}/{name}-thumb-350x233.jpg"),
                preview_url: format!("{uploads}/{month}/{name}-thumb.jpg"),
                width: 1280,
                height: 720,
                category: unescape(c[2].trim_end_matches(" Live Wallpaper")),
                credit: "wallpaperwaifu.com — 720p preview; the full-quality file is on its page".into(),
                ..Item::default()
            }
        })
        .collect();
    let has_more = html.contains(&format!("/page/{}/", page.max(1) + 1));
    Page { items, has_more, total: None, cursor: None }
}

pub async fn waifu(http: &reqwest::Client, q: &Query) -> Result<Page> {
    let mut url = "https://wallpaperwaifu.com/".to_string();
    if q.page > 1 {
        url.push_str(&format!("page/{}/", q.page));
    }
    let url = match q.text.trim() {
        "" => reqwest::Url::parse(&url)?,
        words => reqwest::Url::parse_with_params(&url, &[("s", words)])?,
    };
    Ok(match super::sites::get(http, "wallpaperwaifu", url.as_str()).await? {
        Some((html, _)) => waifu_parse(&html, q.page),
        None => Page::empty(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motionbgs_cards() {
        let html = r#"<a title="Naruto's Halloween Party live wallpaper" href=/narutos-halloween-party> <figure><picture><source srcset=/i/c/364x205/media/10216/narutos-halloween-party.3840x2160.jpg.webp type=image/webp><img alt="x" height=205 src=/i/c/364x205/media/10216/narutos-halloween-party.3840x2160.jpg width=364></picture></figure> <span class=ttl>Naruto's Halloween Party</span> <span class=frm> 4K </span> </a><a href=/tag:naruto-art/2/>2</a>"#;
        let page = motionbgs_parse(html, "https://motionbgs.com/tag:naruto-art/", 1);
        let it = &page.items[0];
        assert_eq!(it.id, "motionbgs-10216");
        assert_eq!(it.full_url, "https://motionbgs.com/dl/4k/10216/#.mp4");
        assert_eq!(it.thumb_url, "https://motionbgs.com/i/c/546x308/media/10216/narutos-halloween-party.3840x2160.jpg");
        assert_eq!((it.category.as_str(), it.width), ("Naruto's Halloween Party", 3840));
        assert!(it.is_animated() && page.has_more);
        assert_eq!(page.cursor.as_deref(), Some("https://motionbgs.com/tag:naruto-art/"));
        assert_eq!(crate::model::url_ext(&it.full_url), "mp4");
    }

    #[test]
    fn desktophut_and_waifu_cards() {
        let html = r#"<a href="/Naruto-Akatsuki" class="wallpaper-card" title="Naruto Akatsuki - Itachi Live Wallpaper — animated wallpaper" aria-label="x">
            <img src="https://www.desktophut.com/images/1715799638.webp" width="480" height="270" alt="x">
            <a href="https://www.desktophut.com/search/naruto?page=2">2</a>"#;
        let page = desktophut_parse(html, 1);
        let it = &page.items[0];
        assert_eq!(it.full_url, "https://media.desktophut.com/previews/Naruto-Akatsuki-player.mp4");
        assert_eq!((it.id.as_str(), it.category.as_str()), ("desktophut-naruto-akatsuki", "Naruto Akatsuki - Itachi"));
        assert!(page.has_more && it.is_animated());

        let html = r#"<a href="https://wallpaperwaifu.com/anime/itachi-uchiha-crows-live-wallpaper-2777/" title="Itachi Uchiha Crows Live Wallpaper" target="_blank">
            <img class="img-responsive" data-src="x" src="https://wallpaperwaifu.com/wp-content/uploads/2026/10/itachi-uchiha-crows-thumb-350x233.jpg" alt="t">"#;
        let page = waifu_parse(html, 1);
        let it = &page.items[0];
        assert_eq!(it.full_url, "https://wallpaperwaifu.com/wp-content/uploads/preview/2026/itachi-uchiha-crows-preview.webm");
        assert_eq!(it.category, "Itachi Uchiha Crows");
        assert!(!page.has_more);
    }

    #[tokio::test]
    #[ignore = "hits the live sites"]
    async fn live_live() {
        let http = crate::net::client().unwrap();
        let q = Query { text: "naruto".into(), videos: true, ..Query::default() };
        let (a, b, c) = (motionbgs(&http, &q).await.unwrap(), desktophut(&http, &q).await.unwrap(), waifu(&http, &q).await.unwrap());
        println!("motionbgs {} desktophut {} wallpaperwaifu {}", a.items.len(), b.items.len(), c.items.len());
        println!("{}\n{}\n{}", a.items[0].full_url, b.items[0].full_url, c.items[0].full_url);
        assert!(a.items.len() > 5 && b.items.len() > 5 && c.items.len() > 5);
        let next = motionbgs(&http, &Query { page: 2, cursor: a.cursor.clone(), ..q.clone() }).await.unwrap();
        assert!(next.items.len() > 5 && next.items[0].id != a.items[0].id);
        let none = Query { text: "zzqqxxnothing".into(), ..q.clone() };
        assert!(motionbgs(&http, &none).await.unwrap().items.is_empty() && waifu(&http, &none).await.unwrap().items.is_empty());
        // the file link (no file name; type in the fragment) really downloads a video
        let hd = a.items[0].full_url.replace("/dl/4k/", "/dl/hd/");
        let file = std::env::temp_dir().join(format!("freepaper-live-{}.{}", std::process::id(), crate::model::url_ext(&hd)));
        crate::net::download(&http, &hd, &file, |_| {}).await.unwrap();
        let bytes = std::fs::read(&file).unwrap();
        let _ = std::fs::remove_file(&file);
        println!("downloaded {} bytes as {}", bytes.len(), file.display());
        assert!(bytes.len() > 500_000 && &bytes[4..8] == b"ftyp");
        let home = Query { text: String::new(), ..q };
        assert!(motionbgs(&http, &home).await.unwrap().items.len() > 5);
    }
}
