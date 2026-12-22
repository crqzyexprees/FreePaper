//! Fan-art sources, tagged by series and character: Safebooru, Konachan and
//! yande.re (public JSON APIs, no key), DeviantArt (its public RSS search feed)
//! and MoeWalls (animated; scraped listing pages).
//!
//! The booru sites search by tag, and a tag is one name with underscores
//! ("one_piece", "hatsune_miku"), so the search words become a single tag.

use std::sync::LazyLock;

use anyhow::Result;
use regex::Regex;
use serde_json::Value;

use super::{Device, Page, Query, Size, Sorting};
use crate::model::Item;

/// Kept small on purpose: these sites answer every series name with hundreds of
/// pictures and would crowd the general wallpaper sites out of the mixed grid.
const PER_PAGE: usize = 16;
/// Smaller than this isn't a desktop wallpaper.
const MIN_WIDTH: u32 = 1280;
/// The same for a phone or tablet held upright.
const MIN_TALL: (u32, u32) = (1080, 1400);

/// How many to ask for. The sites can't filter by shape, and only a few of
/// their tall pictures are as narrow as a phone, so more are asked for then.
fn per_page(size: Size) -> usize {
    match size.device {
        Device::Desktop => PER_PAGE,
        Device::Tablet => 40,
        Device::Phone => 100,
    }
}

/// "One Piece" → "one_piece"
pub fn tag(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join("_").to_lowercase()
}

fn num(v: &Value, key: &str) -> u64 {
    v[key].as_u64().or_else(|| v[key].as_str().and_then(|s| s.parse().ok())).unwrap_or(0)
}

fn text(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_string()
}

/// The first few tags, readable: "naruto, sunset, sky".
fn tag_line(tags: &str) -> String {
    tags.split_whitespace().take(5).map(|t| t.replace('_', " ")).collect::<Vec<_>>().join(", ")
}

fn wallpaper_shaped(size: Size, width: u32, height: u32) -> bool {
    if size.tall() {
        width >= MIN_TALL.0 && size.shape_fits(height as f32 / width as f32)
    } else {
        width >= MIN_WIDTH && width >= height
    }
}

// ---- Safebooru ----

pub fn safebooru_parse(body: &Value, nsfw: bool, size: Size) -> Vec<Item> {
    body.as_array()
        .map(|a| a.as_slice())
        .unwrap_or_default()
        .iter()
        .filter_map(|p| {
            let (id, width, height) = (num(p, "id"), num(p, "width") as u32, num(p, "height") as u32);
            let (file, rating) = (text(p, "file_url"), text(p, "rating"));
            let safe = matches!(rating.as_str(), "general" | "safe" | "");
            if id == 0 || !file.starts_with("https://") || !wallpaper_shaped(size, width, height) || !(safe || nsfw) {
                return None;
            }
            let sample = Some(text(p, "sample_url")).filter(|s| p["sample"].as_bool() == Some(true) && s.starts_with("https://"));
            Some(Item {
                id: format!("safebooru-{id}"),
                source: "safebooru".into(),
                page_url: format!("https://safebooru.org/index.php?page=post&s=view&id={id}"),
                thumb_url: text(p, "preview_url"),
                preview_url: sample.unwrap_or_else(|| file.clone()),
                full_url: file,
                width,
                height,
                category: tag_line(&text(p, "tags")),
                credit: "Fan art from Safebooru — the artist is named on the page".into(),
                ..Item::default()
            })
        })
        .collect()
}

pub async fn safebooru(http: &reqwest::Client, q: &Query) -> Result<Page> {
    if q.text.trim().is_empty() {
        return Ok(Page::empty()); // fan art only when a series or character is searched for
    }
    let mut tags = vec![tag(&q.text)];
    if q.size.tall() {
        tags.extend([format!("width:>={}", MIN_TALL.0), format!("height:>={}", MIN_TALL.1)]);
    } else {
        tags.push(format!("width:>={MIN_WIDTH}"));
    }
    match q.sorting {
        Sorting::Latest => {}
        Sorting::Random => tags.push("sort:random".into()),
        _ => tags.push("sort:score".into()),
    }
    let tags = tags.into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ");
    let (limit, pid) = (per_page(q.size).to_string(), q.page.saturating_sub(1).to_string());
    let url = reqwest::Url::parse_with_params(
        "https://safebooru.org/index.php",
        &[("page", "dapi"), ("s", "post"), ("q", "index"), ("json", "1"), ("limit", &limit), ("pid", &pid), ("tags", &tags)],
    )?;
    let Some((body, _)) = super::sites::get(http, "safebooru", url.as_str()).await? else { return Ok(Page::empty()) };
    // no results come back as an empty reply, not as "[]"
    let body: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let got = body.as_array().map(|a| a.len()).unwrap_or(0);
    Ok(Page { items: safebooru_parse(&body, q.nsfw, q.size), has_more: got == per_page(q.size), total: None, cursor: None })
}

// ---- Konachan and yande.re (the same software, "Moebooru") ----

pub fn moebooru_parse(body: &Value, site: &str, base: &str, nsfw: bool, size: Size) -> Vec<Item> {
    body.as_array()
        .map(|a| a.as_slice())
        .unwrap_or_default()
        .iter()
        .filter_map(|p| {
            let (id, width, height) = (num(p, "id"), num(p, "width") as u32, num(p, "height") as u32);
            // the full-size JPEG; the original is often a 15 MB PNG
            let full = Some(text(p, "jpeg_url")).filter(|u| !u.is_empty()).unwrap_or_else(|| text(p, "file_url"));
            let safe = text(p, "rating") == "s";
            if id == 0 || !full.starts_with("https://") || !wallpaper_shaped(size, width, height) || !(safe || nsfw) {
                return None;
            }
            let bytes = Some(num(p, "jpeg_file_size")).filter(|n| *n > 0).unwrap_or_else(|| num(p, "file_size"));
            Some(Item {
                id: format!("{site}-{id}"),
                source: site.into(),
                page_url: format!("{base}/post/show/{id}"),
                full_url: full,
                thumb_url: text(p, "preview_url"),
                preview_url: text(p, "sample_url"),
                width,
                height,
                file_size: bytes,
                category: tag_line(&text(p, "tags")),
                credit: format!("Fan art posted by {} — the artist is named on the page", text(p, "author")),
                ..Item::default()
            })
        })
        .collect()
}

async fn moebooru(http: &reqwest::Client, site: &'static str, base: &str, q: &Query) -> Result<Page> {
    if q.text.trim().is_empty() {
        return Ok(Page::empty());
    }
    let mut tags = vec![tag(&q.text)];
    if !q.nsfw {
        tags.push("rating:safe".into());
    }
    if q.size.tall() {
        tags.extend([format!("width:{}..", MIN_TALL.0), format!("height:{}..", MIN_TALL.1)]);
    }
    match q.sorting {
        Sorting::Latest => {}
        Sorting::Random => tags.push("order:random".into()),
        _ => tags.push("order:score".into()),
    }
    let tags = tags.into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ");
    let (limit, page) = (per_page(q.size).to_string(), q.page.max(1).to_string());
    let url = reqwest::Url::parse_with_params(&format!("{base}/post.json"), &[("limit", limit.as_str()), ("page", &page), ("tags", &tags)])?;
    let Some((body, _)) = super::sites::get(http, site, url.as_str()).await? else { return Ok(Page::empty()) };
    let body: Value = serde_json::from_str(&body)?;
    let got = body.as_array().map(|a| a.len()).unwrap_or(0);
    Ok(Page { items: moebooru_parse(&body, site, base, q.nsfw, q.size), has_more: got == per_page(q.size), total: None, cursor: None })
}

pub async fn konachan(http: &reqwest::Client, q: &Query) -> Result<Page> {
    moebooru(http, "konachan", "https://konachan.net", q).await
}

pub async fn yandere(http: &reqwest::Client, q: &Query) -> Result<Page> {
    moebooru(http, "yandere", "https://yande.re", q).await
}

// ---- DeviantArt (public RSS search feed) ----

const DA_PER_PAGE: u32 = 16;

/// The feed sends 60 at a time; only the first few are taken (the next page
/// starts after them), but all of them when looking for tall ones, which are rarer.
fn da_per_page(size: Size) -> u32 {
    if size.tall() { 60 } else { DA_PER_PAGE }
}

static DA_CONTENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"<media:content url="([^"]+)" height="(\d+)" width="(\d+)" medium="image""#).expect("regex")
});
static DA_THUMB: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"<media:thumbnail url="([^"]+)""#).expect("regex"));
static DA_FIELD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<(title|link|media:rating|media:credit[^>]*)>([^<]*)<").expect("regex"));

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#039;", "'").replace("&amp;", "&")
}

pub fn deviantart_parse(xml: &str, nsfw: bool, size: Size) -> Page {
    let mut items = Vec::new();
    for entry in xml.split("<item>").skip(1).take(da_per_page(size) as usize) {
        let (mut title, mut link, mut rating, mut artist) = (String::new(), String::new(), String::new(), String::new());
        for c in DA_FIELD.captures_iter(entry) {
            let slot = match &c[1] {
                "title" => &mut title,
                "link" => &mut link,
                "media:rating" => &mut rating,
                _ => &mut artist, // the first credit is the artist's name, the second their avatar
            };
            if slot.is_empty() {
                *slot = unescape(c[2].trim());
            }
        }
        let Some(content) = DA_CONTENT.captures(entry) else { continue };
        let (height, width): (u32, u32) = (content[2].parse().unwrap_or(0), content[3].parse().unwrap_or(0));
        let id: String = link.rsplit('-').next().unwrap_or_default().chars().filter(|c| c.is_ascii_digit()).collect();
        // the feed's pictures are about 1200 px on their long side
        let shaped = if size.tall() {
            width >= 600 && size.shape_fits(height as f32 / width as f32)
        } else {
            width >= 1000 && width >= height
        };
        if id.is_empty() || !shaped || (rating == "adult" && !nsfw) {
            continue;
        }
        let full = unescape(&content[1]);
        // thumbnails are listed small to large
        let thumb = DA_THUMB.captures_iter(entry).last().map(|c| unescape(&c[1])).unwrap_or_else(|| full.clone());
        items.push(Item {
            id: format!("deviantart-{id}"),
            source: "deviantart".into(),
            page_url: link,
            preview_url: full.clone(),
            full_url: full,
            thumb_url: thumb,
            width,
            height,
            category: title,
            credit: format!("by {artist} on DeviantArt"),
            ..Item::default()
        });
    }
    Page { items, has_more: xml.contains(r#"rel="next""#), total: None, cursor: None }
}

pub async fn deviantart(http: &reqwest::Client, q: &Query) -> Result<Page> {
    if q.text.trim().is_empty() {
        return Ok(Page::empty());
    }
    let words = format!("{} wallpaper", q.text.trim());
    let search = match q.sorting {
        Sorting::Latest => format!("sort:time {}", words.trim()),
        _ => format!("boost:popular {}", words.trim()),
    };
    let offset = (q.page.saturating_sub(1) * da_per_page(q.size)).to_string();
    let url = reqwest::Url::parse_with_params(
        "https://backend.deviantart.com/rss.xml",
        &[("type", "deviation"), ("q", search.as_str()), ("offset", &offset)],
    )?;
    Ok(match super::sites::get(http, "deviantart", url.as_str()).await? {
        Some((xml, _)) => deviantart_parse(&xml, q.nsfw, q.size),
        None => Page::empty(),
    })
}

// ---- MoeWalls (animated; scraped) ----
//
// robots.txt forbids only /download*, which is where the full-quality file is,
// so the wallpaper used is the 720p preview clip the site's own page plays.

static MOE_CARD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"<a title="([^"]*)" class="g1-frame" href="(https://moewalls\.com/[^"]+)">[\s\S]{0,400}?src="https://moewalls\.com/wp-content/uploads/(\d{4})/(\d+)/([a-z0-9-]+)-thumb-364x205\.jpg""#,
    )
    .expect("regex")
});

pub fn moewalls_parse(html: &str, page: u32) -> Page {
    let mut seen = std::collections::HashSet::new();
    let items = MOE_CARD
        .captures_iter(html)
        .filter(|c| seen.insert(c[5].to_string()))
        .map(|c| {
            let (year, month, name) = (&c[3], &c[4], &c[5]);
            // the page lists the 364 px still; a 728 px one exists for most, not all,
            // so only the Peek asks for it
            let uploads = format!("https://moewalls.com/wp-content/uploads/{year}/{month}/{name}");
            let (thumb, bigger) = (format!("{uploads}-thumb-364x205.jpg"), format!("{uploads}-thumb-728x410.jpg"));
            Item {
                id: format!("moewalls-{name}"),
                source: "moewalls".into(),
                page_url: c[2].to_string(),
                full_url: format!("https://moewalls.com/wp-content/uploads/preview/{year}/{name}-preview.webm"),
                preview_url: bigger,
                thumb_url: thumb,
                width: 1280,
                height: 720,
                category: unescape(c[1].trim_end_matches(" Live Wallpaper")),
                credit: "moewalls.com — 720p preview; the full-quality file is on its page".into(),
                ..Item::default()
            }
        })
        .collect();
    let has_more = html.contains(&format!("/page/{}/", page.max(1) + 1));
    Page { items, has_more, total: None, cursor: None }
}

pub async fn moewalls(http: &reqwest::Client, q: &Query) -> Result<Page> {
    let mut url = "https://moewalls.com/".to_string();
    if q.page > 1 {
        url.push_str(&format!("page/{}/", q.page));
    }
    let url = match q.text.trim() {
        "" => reqwest::Url::parse(&url)?,
        words => reqwest::Url::parse_with_params(&url, &[("s", words)])?,
    };
    Ok(match super::sites::get(http, "moewalls", url.as_str()).await? {
        Some((html, _)) => moewalls_parse(&html, q.page),
        None => Page::empty(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_from_words() {
        assert_eq!(tag("  One   Piece "), "one_piece");
        assert_eq!(tag(""), "");
        assert_eq!(tag_line("hatsune_miku sky a b c d e"), "hatsune miku, sky, a, b, c");
    }

    #[test]
    fn booru_items_keep_only_safe_landscape_wallpapers() {
        let body = serde_json::json!([
            {"id": 1, "width": 3840, "height": 2160, "rating": "s", "author": "ann", "tags": "naruto sky",
             "jpeg_url": "https://k/jpeg/a.jpg", "file_url": "https://k/image/a.png", "preview_url": "https://k/p/a.jpg",
             "sample_url": "https://k/s/a.jpg", "jpeg_file_size": 0, "file_size": 99},
            {"id": 2, "width": 3840, "height": 2160, "rating": "e", "jpeg_url": "https://k/jpeg/b.jpg"},
            {"id": 3, "width": 1000, "height": 2000, "rating": "s", "jpeg_url": "https://k/jpeg/c.jpg"},
        ]);
        let items = moebooru_parse(&body, "konachan", "https://konachan.net", false, Size::default());
        assert_eq!(items.len(), 1);
        let it = &items[0];
        assert_eq!((it.id.as_str(), it.full_url.as_str(), it.file_size), ("konachan-1", "https://k/jpeg/a.jpg", 99));
        assert_eq!(it.page_url, "https://konachan.net/post/show/1");
        assert_eq!(moebooru_parse(&body, "konachan", "https://konachan.net", true, Size::default()).len(), 2);

        let body = serde_json::json!([
            {"id": 7, "width": 2000, "height": 1000, "rating": "general", "sample": true, "tags": "a",
             "file_url": "https://s/images/1/x.jpg", "sample_url": "https://s/samples/1/x.jpg", "preview_url": "https://s/t/x.jpg"},
            {"id": 8, "width": 2000, "height": 1000, "rating": "questionable", "sample": false, "file_url": "https://s/images/1/y.png"},
        ]);
        let items = safebooru_parse(&body, false, Size::default());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].preview_url, "https://s/samples/1/x.jpg");
        assert!(safebooru_parse(&serde_json::Value::Null, false, Size::default()).is_empty());
    }

    #[test]
    fn deviantart_feed_items() {
        let xml = r#"<channel><atom:link rel="next" href="x" />
        <item><title>Wall &amp; Paper</title><link>https://www.deviantart.com/ann/art/Wall-Paper-1413907019</link>
          <media:rating>nonadult</media:rating><media:credit role="author" scheme="urn:ebu">Ann</media:credit>
          <media:credit role="author" scheme="urn:ebu">https://a/avatar.jpg</media:credit>
          <media:thumbnail url="https://i/150.jpg?token=a&amp;b" height="84" width="150"/><media:thumbnail url="https://i/300.jpg" height="167" width="300"/>
          <media:content url="https://i/full.jpg?token=a&amp;b" height="668" width="1197" medium="image"/></item>
        <item><title>Adult</title><link>https://www.deviantart.com/b/art/X-2</link><media:rating>adult</media:rating>
          <media:content url="https://i/a.jpg" height="668" width="1197" medium="image"/></item>
        <item><title>Tall</title><link>https://www.deviantart.com/b/art/Y-3</link><media:rating>nonadult</media:rating>
          <media:content url="https://i/t.jpg" height="1668" width="1197" medium="image"/></item></channel>"#;
        let page = deviantart_parse(xml, false, Size::default());
        assert!(page.has_more);
        assert_eq!(page.items.len(), 1);
        let it = &page.items[0];
        assert_eq!((it.id.as_str(), it.category.as_str(), it.credit.as_str()), ("deviantart-1413907019", "Wall & Paper", "by Ann on DeviantArt"));
        assert_eq!((it.full_url.as_str(), it.thumb_url.as_str()), ("https://i/full.jpg?token=a&b", "https://i/300.jpg"));
        assert_eq!(deviantart_parse(xml, true, Size::default()).items.len(), 2);
    }

    #[test]
    fn moewalls_cards() {
        let html = r#"<a title="Naruto Sunset Over Konoha Live Wallpaper" class="g1-frame" href="https://moewalls.com/anime/naruto-sunset/"><div class="g1-frame-inner"><img width="364" height="205" src="https://moewalls.com/wp-content/uploads/2026/11/naruto-sunset-thumb-364x205.jpg" class="x" />
            <a href="https://moewalls.com/page/2/?s=naruto">2</a>"#;
        let page = moewalls_parse(html, 1);
        let it = &page.items[0];
        assert_eq!(it.full_url, "https://moewalls.com/wp-content/uploads/preview/2026/naruto-sunset-preview.webm");
        assert_eq!(it.thumb_url, "https://moewalls.com/wp-content/uploads/2026/11/naruto-sunset-thumb-364x205.jpg");
        assert_eq!(it.category, "Naruto Sunset Over Konoha");
        assert!(it.is_animated() && page.has_more);
    }

    #[tokio::test]
    #[ignore = "hits the live sites"]
    async fn live_fandom() {
        let http = crate::net::client().unwrap();
        let q = Query { text: "naruto".into(), ..Query::default() };
        let (a, b, c, d) =
            (safebooru(&http, &q).await.unwrap(), konachan(&http, &q).await.unwrap(), yandere(&http, &q).await.unwrap(), deviantart(&http, &q).await.unwrap());
        let m = moewalls(&http, &Query { videos: true, ..q.clone() }).await.unwrap();
        println!("safebooru {} konachan {} yandere {} deviantart {} moewalls {}", a.items.len(), b.items.len(), c.items.len(), d.items.len(), m.items.len());
        println!("{}\n{}", d.items[0].thumb_url, m.items[0].full_url);
        assert!(a.items.len() > 3 && b.items.len() > 3 && !c.items.is_empty() && d.items.len() > 3 && m.items.len() > 3);
        let none = Query { text: "zzqqxxnothing".into(), ..Query::default() };
        assert!(safebooru(&http, &none).await.unwrap().items.is_empty() && konachan(&http, &none).await.unwrap().items.is_empty());
    }
}
