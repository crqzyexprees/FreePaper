//! Wallpaper sites without an API, read from the pages their robots.txt
//! leaves open: WallHere, WallpaperSafari and Wallpaper Cave.
//!
//! WallpaperSafari and Wallpaper Cave forbid /search, so the search words pick
//! a tag page instead. Each site gets at most one request a second.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use anyhow::Result;
use regex::Regex;

use super::{Device, Page, Query, Size};
use crate::model::Item;

const CRAWL_DELAY: Duration = Duration::from_secs(1);
static LAST_REQUEST: LazyLock<tokio::sync::Mutex<HashMap<&'static str, Instant>>> = LazyLock::new(Default::default);

/// Wallpaper Cave has no small pictures (a tile is the ~1 MB file itself) and
/// refuses clients that fetch more than roughly 12–20 of them a minute, so only
/// a few are shown per search and they are fetched one at a time, spaced out.
const CAVE_MAX: usize = 8;
const CAVE_IMAGE_DELAY: Duration = Duration::from_secs(4);

/// Wait for this picture's turn if its site limits how fast pictures may be fetched.
pub async fn image_turn(url: &str) {
    if !url.starts_with("https://wallpapercave.com/") {
        return;
    }
    let wait = {
        let mut last = LAST_REQUEST.lock().await;
        let now = Instant::now();
        let at = last.get("wallpapercave-images").map(|t| (*t + CAVE_IMAGE_DELAY).max(now)).unwrap_or(now);
        last.insert("wallpapercave-images", at);
        at - now
    };
    tokio::time::sleep(wait).await;
}

/// Fetch a page politely. `None` when the site has no such page.
pub(crate) async fn get(http: &reqwest::Client, site: &'static str, url: &str) -> Result<Option<(String, reqwest::Url)>> {
    let wait = {
        let mut last = LAST_REQUEST.lock().await;
        let now = Instant::now();
        let at = last.get(site).map(|t| (*t + CRAWL_DELAY).max(now)).unwrap_or(now);
        last.insert(site, at);
        at - now
    };
    if !wait.is_zero() {
        tokio::time::sleep(wait).await;
    }
    let resp = http.get(url).send().await?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let resp = super::check(resp).await?;
    let landed = resp.url().clone();
    Ok(Some((resp.text().await?, landed)))
}

/// "Dark Forest!" → "dark-forest"
pub fn slug(text: &str) -> String {
    let dashed: String = text.trim().to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    dashed.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-")
}

fn title_case(slug: &str) -> String {
    slug.replace('-', " ")
}

// ---- WallHere ----

static WALLHERE_ITEM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:data-w=(\d+) data-h=(\d+)[^>]*>\s*(?:<div[^>]*>\s*)?)?<a href="(/en/wallpaper/(\d+))"\s+class="current-item-photo">\s*<img[^>]*?alt="([^"]*)"[^>]*?data-src="(https://c\.wallhere\.com/[^"!]+)!s2""#)
        .expect("regex")
});

pub fn wallhere_parse(html: &str, page: u32) -> Page {
    let items = WALLHERE_ITEM
        .captures_iter(html)
        .map(|c| Item {
            id: format!("wallhere-{}", &c[4]),
            source: "wallhere".into(),
            page_url: format!("https://wallhere.com{}", &c[3]),
            // "!d" is the picture the wallpaper's own page shows (up to 1600 px
            // wide); the original sits behind the site's captcha download
            full_url: format!("{}!d", &c[6]),
            thumb_url: format!("{}!s2", &c[6]),
            category: c[5].split(',').take(4).collect::<Vec<_>>().join(", "),
            // the listing gives the thumbnail's size, which has the picture's shape
            shape: match (c.get(1).and_then(|m| m.as_str().parse::<f32>().ok()), c.get(2).and_then(|m| m.as_str().parse::<f32>().ok())) {
                (Some(w), Some(h)) if w > 0.0 => h / w,
                _ => 0.0,
            },
            ..Item::default()
        })
        .collect();
    let has_more = html.contains(&format!("page={}\"", page.max(1) + 1));
    Page { items, has_more, total: None, cursor: None }
}

pub async fn wallhere(http: &reqwest::Client, q: &Query) -> Result<Page> {
    let page = q.page.max(1).to_string();
    // the site shows NSFW pictures unless told not to
    let mut params = vec![("page", page.as_str()), ("NSFW", if q.nsfw { "on" } else { "off" })];
    if !q.text.trim().is_empty() {
        params.push(("q", q.text.trim()));
    }
    if q.size.tall() {
        params.push(("direction", "vertical"));
    }
    let url = reqwest::Url::parse_with_params("https://wallhere.com/en/wallpapers", &params)?;
    Ok(match get(http, "wallhere", url.as_str()).await? {
        Some((html, _)) => wallhere_parse(&html, q.page),
        None => Page::empty(),
    })
}

// ---- WallpaperSafari ----

static SAFARI_ITEM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"<a href="(/w/[^"]+)"(?: class="imgshadow(?: bg-(\w+))?")?[^>]*?data-img="https://mcdn\.wallpapersafari\.com/medium/([^"]+)"[^>]*?data-id="([^"]+)""#)
        .expect("regex")
});

pub fn safari_parse(html: &str, title: &str) -> Page {
    let mut seen = HashSet::new();
    let items = SAFARI_ITEM
        .captures_iter(html)
        .filter(|c| seen.insert(c[4].to_string()))
        .map(|c| Item {
            id: format!("wallpapersafari-{}", &c[4]),
            source: "wallpapersafari".into(),
            page_url: format!("https://wallpapersafari.com{}", &c[1]),
            full_url: format!("https://cdn.wallpapersafari.com/{}", &c[3]),
            thumb_url: format!("https://mcdn.wallpapersafari.com/medium/{}", &c[3]),
            preview_url: format!("https://mcdn.wallpapersafari.com/medium/{}", &c[3]),
            category: title.into(),
            // the page only says which way up the picture is
            shape: if c.get(2).is_some_and(|m| m.as_str() == "portrait") { 16.0 / 9.0 } else { 0.0 },
            ..Item::default()
        })
        .collect();
    Page { items, has_more: false, total: None, cursor: None }
}

pub async fn safari(http: &reqwest::Client, q: &Query) -> Result<Page> {
    if q.page > 1 {
        return Ok(Page::empty()); // a tag page is one long page
    }
    let slug = slug(&q.text);
    if q.size.device == Device::Phone && !slug.is_empty() {
        // the site has pages of phone wallpapers for many subjects
        let page = safari_page(http, &format!("{slug}-phone"), true).await?;
        if !page.items.is_empty() {
            return Ok(page);
        }
    }
    safari_page(http, &slug, q.size.tall()).await
}

async fn safari_page(http: &reqwest::Client, slug: &str, tall: bool) -> Result<Page> {
    // the site forwards a tag address to its closest page
    let url = if slug.is_empty() { "https://wallpapersafari.com/".to_string() } else { format!("https://wallpapersafari.com/{slug}-wallpaper/") };
    let Some((html, _)) = get(http, "wallpapersafari", &url).await? else { return Ok(Page::empty()) };
    let mut page = safari_parse(&html, &title_case(slug));
    if tall {
        // upright is all the page says; the thumbnail tells a phone's shape from a tablet's
        page.items.retain(|i| i.shape > 1.0);
        page.items.iter_mut().for_each(|i| i.shape = 0.0);
    }
    Ok(page)
}

// ---- Wallpaper Cave ----

static CAVE_ITEM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"<div class="wallpaper" id="wp(\d+)">[\s\S]{0,4000}?<img src="(/wp/[^"]+)" width="(\d+)" height="(\d+)" alt="([^"]*)" class="wimg""#)
        .expect("regex")
});

pub fn cave_parse(html: &str, album: &str, size: Size) -> Page {
    let items = CAVE_ITEM
        .captures_iter(html)
        .map(|c| {
            let file = format!("https://wallpapercave.com{}", &c[2]);
            Item {
                id: format!("wallpapercave-{}", &c[1]),
                source: "wallpapercave".into(),
                page_url: format!("{album}#wp{}", &c[1]),
                // the album page shows the full-size file itself; there is no smaller one
                thumb_url: file.clone(),
                full_url: file,
                width: c[3].parse().unwrap_or(0),
                height: c[4].parse().unwrap_or(0),
                category: c[5].to_string(),
                ..Item::default()
            }
        })
        .filter(|i| size.fits(i))
        .take(CAVE_MAX)
        .collect();
    Page { items, has_more: false, total: None, cursor: None }
}

pub async fn cave(http: &reqwest::Client, q: &Query) -> Result<Page> {
    let slug = slug(&q.text);
    if q.page > 1 || slug.is_empty() {
        return Ok(Page::empty()); // albums are found by name, one page each
    }
    let url = format!("https://wallpapercave.com/{slug}-wallpapers");
    Ok(match get(http, "wallpapercave", &url).await? {
        Some((html, landed)) => cave_parse(&html, landed.as_str(), q.size),
        None => Page::empty(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        assert_eq!(slug("  Dark   Forest! "), "dark-forest");
        assert_eq!(slug("4K"), "4k");
        assert_eq!(slug(" ?? "), "");
    }

    #[test]
    fn wallhere_items() {
        let html = r#"<div class="item" data-w=510 data-h=340>
            <a href="/en/wallpaper/1520111"  class="current-item-photo">
                <img width=510 height=340   alt="forest,field,trees,nature,mother nature,sunset"
                     src="https://c.wallhere.com/images/d0/d0/3c92-1520111.jpg!s1"
                     data-src="https://c.wallhere.com/images/d0/d0/3c92-1520111.jpg!s2"></a>
            <a href="/en/wallpapers?q=forest&amp;page=2">2</a>"#;
        let page = wallhere_parse(html, 1);
        assert_eq!(page.items.len(), 1);
        let it = &page.items[0];
        assert_eq!(it.id, "wallhere-1520111");
        assert_eq!(it.full_url, "https://c.wallhere.com/images/d0/d0/3c92-1520111.jpg!d");
        assert_eq!(it.category, "forest, field, trees, nature");
        assert!((it.shape - 340.0 / 510.0).abs() < 0.001);
        assert_eq!(crate::model::url_ext(&it.full_url), "jpg");
        assert!(page.has_more && !wallhere_parse(html, 2).has_more);

        // how the site writes it since 2026-12
        let newer = html.replace("data-h=340>\n", "data-h=340 style=\"grid-row-end: span 3\">\n<div class=\"item-container\">\n");
        assert_ne!(newer, html);
        assert!((wallhere_parse(&newer, 1).items[0].shape - 340.0 / 510.0).abs() < 0.001);
    }

    #[test]
    fn safari_and_cave_items() {
        let html = r#"<a href="/w/04FkQ1" class="imgshadow" data-img="https://mcdn.wallpapersafari.com/medium/25/23/04FkQ1.jpg" data-id="04FkQ1" data-pageslug="x">
                      <a href="/w/04FkQ1" class="imgshadow" data-img="https://mcdn.wallpapersafari.com/medium/25/23/04FkQ1.jpg" data-id="04FkQ1">"#;
        let page = safari_parse(html, "forest");
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].full_url, "https://cdn.wallpapersafari.com/25/23/04FkQ1.jpg");
        assert_eq!(page.items[0].page_url, "https://wallpapersafari.com/w/04FkQ1");
        assert_eq!(page.items[0].shape, 0.0);
        let tall = safari_parse(r#"<a href="/w/a1" class="imgshadow bg-portrait" data-img="https://mcdn.wallpapersafari.com/medium/1/2/a1.jpg" data-id="a1">"#, "x");
        assert!(tall.items[0].shape > 1.7);

        let html = r#"<div class="wallpaper" id="wp422315">
            <a href="/w/wp422315"><img src="/wp/tNh9fpm.jpg" width="2880" height="1800" alt="Forest Wallpaper" class="wimg" /></a>"#;
        let page = cave_parse(html, "https://wallpapercave.com/forest-wallpapers", Size::default());
        let it = &page.items[0];
        assert_eq!((it.id.as_str(), it.width, it.height), ("wallpapercave-422315", 2880, 1800));
        assert_eq!(it.full_url, "https://wallpapercave.com/wp/tNh9fpm.jpg");
        assert_eq!(it.page_url, "https://wallpapercave.com/forest-wallpapers#wp422315");
    }

    #[tokio::test]
    #[ignore = "hits the live sites"]
    async fn live_sites() {
        let http = crate::net::client().unwrap();
        let q = |text: &str| Query { text: text.into(), ..Query::default() };
        for text in ["forest", "zzqqxxnothing"] {
            let (a, b, c) = (wallhere(&http, &q(text)).await.unwrap(), safari(&http, &q(text)).await.unwrap(), cave(&http, &q(text)).await.unwrap());
            println!("{text}: wallhere {} safari {} cave {}", a.items.len(), b.items.len(), c.items.len());
            if text == "forest" {
                assert!(a.items.len() > 10 && b.items.len() > 10 && c.items.len() == CAVE_MAX);
            } else {
                assert!(b.items.is_empty() && c.items.is_empty());
            }
        }
        assert!(safari(&http, &q("")).await.unwrap().items.len() > 10);
    }
}
