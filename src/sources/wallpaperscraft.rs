//! WallpapersCraft (scraped — no API). Fragile by nature: if the markup
//! changes, `parse` returns nothing and the source just shows no results.
//!
//! Etiquette: robots.txt disallows /search, so we use the tag and catalog
//! listing pages (allowed) and honour its `Crawl-delay: 1`.

use std::sync::LazyLock;
use std::time::{Duration, Instant};

use anyhow::Result;
use regex::Regex;

use super::{Device, Page, Query, Sorting};
use crate::model::Item;

const BASE: &str = "https://wallpaperscraft.com";
const IMAGES: &str = "https://images.wallpaperscraft.com/image/single";
const CRAWL_DELAY: Duration = Duration::from_secs(1);

static LAST_REQUEST: tokio::sync::Mutex<Option<Instant>> = tokio::sync::Mutex::const_new(None);

static ITEM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"href="/download/([A-Za-z0-9_]+)/(\d+)x(\d+)"[^>]*>[\s\S]{0,400}?<img[^>]*?src="([^"]+)""#)
        .expect("valid regex")
});

/// WallpapersCraft serves every wallpaper pre-cropped to a chosen resolution.
fn resolution(q: &Query) -> String {
    let usual = if q.size.device == Device::Phone { "1080x1920" } else { "1920x1080" };
    q.size.min_text().unwrap_or_else(|| usual.into())
}

pub fn listing_url(q: &Query) -> Result<reqwest::Url> {
    let mut url = reqwest::Url::parse(BASE)?;
    {
        let mut path = url.path_segments_mut().expect("base URL has a path");
        let text = q.text.trim().to_lowercase();
        if text.is_empty() {
            path.push("all");
        } else {
            path.push("tag").push(&text);
        }
        match q.sorting {
            Sorting::TopMonth | Sorting::TopYear | Sorting::Favorites | Sorting::Hot => {
                path.push("ratings");
            }
            Sorting::Views => {
                path.push("downloads");
            }
            _ => {}
        }
        path.push(&resolution(q));
        if q.page > 1 {
            path.push(&format!("page{}", q.page));
        }
    }
    Ok(url)
}

pub fn parse(html: &str, page: u32) -> Page {
    let mut items = Vec::new();
    for cap in ITEM.captures_iter(html) {
        let (slug, w, h, thumb) = (&cap[1], &cap[2], &cap[3], &cap[4]);
        let (width, height): (u32, u32) = (w.parse().unwrap_or(0), h.parse().unwrap_or(0));
        let phone = height > width;
        items.push(Item {
            // the phone cut is a file of its own, not the wide one again
            id: format!("wallpaperscraft-{slug}{}", if phone { "-phone" } else { "" }),
            source: "wallpaperscraft".into(),
            page_url: format!("{BASE}/wallpaper/{slug}"),
            full_url: format!("{IMAGES}/{slug}_{w}x{h}.jpg"),
            // the listing's own phone thumbnail is only 168 px wide
            thumb_url: if phone { format!("{IMAGES}/{slug}_360x640.jpg") } else { thumb.to_string() },
            preview_url: format!("{IMAGES}/{slug}_{}.jpg", if phone { "720x1280" } else { "1280x720" }),
            width,
            height,
            ..Item::default()
        });
    }
    let has_more = html.contains(&format!("/page{}\"", page + 1));
    Page { items, has_more, total: None, cursor: None }
}

pub async fn search(http: &reqwest::Client, q: &Query) -> Result<Page> {
    if q.size.device == Device::Tablet {
        return Ok(Page::empty()); // the site has no tablet sizes
    }
    {
        let mut last = LAST_REQUEST.lock().await;
        if let Some(t) = *last {
            let since = t.elapsed();
            if since < CRAWL_DELAY {
                tokio::time::sleep(CRAWL_DELAY - since).await;
            }
        }
        *last = Some(Instant::now());
    }
    let resp = http.get(listing_url(q)?).send().await?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(Page::empty()); // no such tag
    }
    let html = super::check(resp).await?.text().await?;
    Ok(parse(&html, q.page))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_tag_urls() {
        let q = Query { text: "Night City".into(), sorting: Sorting::Views, page: 3, ..Query::default() };
        assert_eq!(
            listing_url(&q).unwrap().as_str(),
            "https://wallpaperscraft.com/tag/night%20city/downloads/1920x1080/page3"
        );
        let q = Query { sorting: Sorting::Latest, ..Query::default() };
        assert_eq!(listing_url(&q).unwrap().as_str(), "https://wallpaperscraft.com/all/1920x1080");
        let phone = super::super::Size { device: Device::Phone, min: None };
        let q = Query { size: phone, ..q };
        assert_eq!(listing_url(&q).unwrap().as_str(), "https://wallpaperscraft.com/all/1080x1920");
    }

    #[test]
    fn parses_listing_markup() {
        let html = r#"
  <li class="wallpapers__item" style="width: 300px">
    <a class="wallpapers__link" href="/download/mountains_sunset_art_146043/1920x1080">
      <span class="wallpapers__canvas">
  <img class="wallpapers__image" src="https://images.wallpaperscraft.com/image/single/mountains_sunset_art_146043_300x168.jpg" alt="x">
</span></a></li>
  <a class="pager__link" href="/tag/mountains/1920x1080/page2">2</a>"#;
        let page = parse(html, 1);
        assert_eq!(page.items.len(), 1);
        let it = &page.items[0];
        assert_eq!(it.full_url, "https://images.wallpaperscraft.com/image/single/mountains_sunset_art_146043_1920x1080.jpg");
        assert_eq!((it.width, it.height), (1920, 1080));
        assert!(it.thumb_url.ends_with("_300x168.jpg"));
        assert!(page.has_more);

        let phone = parse(&html.replace("1920x1080", "1080x1920"), 1);
        assert_eq!((phone.items[0].width, phone.items[0].height), (1080, 1920));
        assert!(phone.items[0].thumb_url.ends_with("_360x640.jpg"));
        assert_ne!(phone.items[0].id, it.id);
    }
}
