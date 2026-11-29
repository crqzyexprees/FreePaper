//! Animated sources: Giphy and Tenor (API keys) and Wallsflow (scraped).
//! They only answer when the search is for videos/GIFs. Wherever an mp4 is
//! offered it is preferred over the GIF: smaller, and Plasma plays it directly.

use std::sync::LazyLock;
use std::time::{Duration, Instant};

use anyhow::Result;
use regex::Regex;
use serde::Deserialize;

use super::{Page, Query};
use crate::model::Item;

const PER_PAGE: u32 = 30;

// ---- Giphy: https://developers.giphy.com/docs/api/endpoint ----

#[derive(Deserialize)]
struct GiphyResp {
    data: Vec<GiphyGif>,
    #[serde(default)]
    pagination: Option<GiphyPagination>,
}

#[derive(Deserialize)]
struct GiphyPagination {
    #[serde(default)]
    total_count: u64,
}

#[derive(Deserialize)]
struct GiphyGif {
    id: String,
    url: String,
    #[serde(default)]
    title: String,
    images: GiphyImages,
}

#[derive(Deserialize)]
struct GiphyImages {
    original: GiphyRendition,
    #[serde(default, rename = "480w_still")]
    still_480: Option<GiphyRendition>,
    #[serde(default)]
    original_still: Option<GiphyRendition>,
}

#[derive(Deserialize, Default)]
struct GiphyRendition {
    #[serde(default)]
    url: String,
    #[serde(default)]
    mp4: String,
    // Giphy sends numbers as strings
    #[serde(default)]
    width: String,
    #[serde(default)]
    height: String,
    #[serde(default)]
    mp4_size: String,
}

fn giphy_items(resp: GiphyResp) -> Vec<Item> {
    resp.data
        .into_iter()
        .filter_map(|g| {
            let o = &g.images.original;
            let full = if o.mp4.is_empty() { o.url.clone() } else { o.mp4.clone() };
            let still = [&g.images.still_480, &g.images.original_still]
                .into_iter()
                .flatten()
                .map(|r| r.url.clone())
                .find(|u| !u.is_empty())?;
            if full.is_empty() {
                return None;
            }
            Some(Item {
                id: format!("giphy-{}", g.id),
                source: "giphy".into(),
                page_url: g.url,
                full_url: full,
                thumb_url: still.clone(),
                preview_url: still,
                width: o.width.parse().unwrap_or(0),
                height: o.height.parse().unwrap_or(0),
                file_size: o.mp4_size.parse().unwrap_or(0),
                category: g.title,
                credit: "Powered by GIPHY".into(),
                ..Item::default()
            })
        })
        .collect()
}

pub async fn giphy(http: &reqwest::Client, key: &str, q: &Query) -> Result<Page> {
    let text = q.text.trim();
    let offset = ((q.page.max(1) - 1) * PER_PAGE).to_string();
    let limit = PER_PAGE.to_string();
    let rating = if q.nsfw { "r" } else { "pg" };
    let mut params = vec![("api_key", key), ("limit", &limit), ("offset", &offset), ("rating", rating)];
    let endpoint = if text.is_empty() {
        "https://api.giphy.com/v1/gifs/trending"
    } else {
        params.push(("q", text));
        "https://api.giphy.com/v1/gifs/search"
    };
    let url = reqwest::Url::parse_with_params(endpoint, &params)?;
    let r: GiphyResp = super::check(http.get(url).send().await?).await?.json().await?;
    let total = r.pagination.as_ref().map(|p| p.total_count);
    let has_more = total.is_some_and(|t| (q.page.max(1) * PER_PAGE) as u64 <= t.min(4999));
    Ok(Page { items: giphy_items(r), has_more, total, cursor: None })
}

// ---- Tenor v2: https://developers.google.com/tenor/guides/endpoints ----

#[derive(Deserialize)]
struct TenorResp {
    results: Vec<TenorGif>,
    #[serde(default)]
    next: String,
}

#[derive(Deserialize)]
struct TenorGif {
    id: String,
    #[serde(default)]
    itemurl: String,
    #[serde(default)]
    content_description: String,
    media_formats: std::collections::HashMap<String, TenorMedia>,
}

#[derive(Deserialize)]
struct TenorMedia {
    url: String,
    #[serde(default)]
    dims: Vec<u32>,
    #[serde(default)]
    size: u64,
}

fn tenor_items(resp: TenorResp) -> Vec<Item> {
    resp.results
        .into_iter()
        .filter_map(|g| {
            let full = g.media_formats.get("mp4").or_else(|| g.media_formats.get("gif"))?;
            let still = g.media_formats.get("gifpreview").or_else(|| g.media_formats.get("tinygifpreview"))?;
            Some(Item {
                id: format!("tenor-{}", g.id),
                source: "tenor".into(),
                page_url: g.itemurl,
                full_url: full.url.clone(),
                thumb_url: still.url.clone(),
                preview_url: still.url.clone(),
                width: full.dims.first().copied().unwrap_or(0),
                height: full.dims.get(1).copied().unwrap_or(0),
                file_size: full.size,
                category: g.content_description,
                credit: "Via Tenor".into(),
                ..Item::default()
            })
        })
        .collect()
}

pub async fn tenor(http: &reqwest::Client, key: &str, q: &Query) -> Result<Page> {
    let text = q.text.trim();
    let limit = PER_PAGE.to_string();
    let mut params = vec![
        ("key", key),
        ("client_key", "FreePaper"),
        ("limit", limit.as_str()),
        ("media_filter", "mp4,gif,gifpreview,tinygifpreview"),
        ("contentfilter", if q.nsfw { "low" } else { "high" }),
        ("ar_range", "wide"),
    ];
    if let Some(pos) = &q.cursor {
        params.push(("pos", pos));
    }
    let endpoint = if text.is_empty() {
        "https://tenor.googleapis.com/v2/featured"
    } else {
        params.push(("q", text));
        "https://tenor.googleapis.com/v2/search"
    };
    let url = reqwest::Url::parse_with_params(endpoint, &params)?;
    let r: TenorResp = super::check(http.get(url).send().await?).await?.json().await?;
    let next = Some(r.next.clone()).filter(|n| !n.is_empty());
    Ok(Page { has_more: next.is_some(), cursor: next, items: tenor_items(r), total: None })
}

// ---- Wallsflow (scraped; no API) ----
//
// robots.txt allows the category listings and forbids search and the download
// endpoint, so a search word is treated as a category name and the video used
// is the one the listing page itself embeds. The site's wallpapers are
// "personal, non-commercial use only".

const WALLSFLOW: &str = "https://wallsflow.com/live-wallpapers";
const CRAWL_DELAY: Duration = Duration::from_secs(1);
static LAST_REQUEST: tokio::sync::Mutex<Option<Instant>> = tokio::sync::Mutex::const_new(None);

static CARD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"data-video-src="(https://[^"]+\.mp4)"[\s\S]{0,900}?<img src="(https://[^"]+)"[^>]*?alt="([^"]*)"[\s\S]{0,2500}?<a href="(https://wallsflow\.com/live-wallpapers/[^"]+?/(\d+)-[^"/]+\.html)""#,
    )
    .expect("valid regex")
});

pub fn wallsflow_url(q: &Query) -> String {
    let slug: String = q
        .text
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let slug = slug.trim_matches('-');
    let mut url = WALLSFLOW.to_string();
    if !slug.is_empty() {
        url.push('/');
        url.push_str(slug);
    }
    if q.page > 1 {
        url.push_str(&format!("/page/{}", q.page));
    }
    url.push('/');
    url
}

pub fn wallsflow_parse(html: &str, page: u32) -> Page {
    let mut seen = std::collections::HashSet::new();
    let items = CARD
        .captures_iter(html)
        .filter(|c| seen.insert(c[5].to_string()))
        .map(|c| {
            let title = c[3].trim_end_matches(" live wallpaper for desktop").to_string();
            Item {
                id: format!("wallsflow-{}", &c[5]),
                source: "wallsflow".into(),
                page_url: c[4].to_string(),
                full_url: c[1].to_string(),
                thumb_url: c[2].to_string(),
                preview_url: c[2].to_string(),
                // the listing doesn't say; most are 4K
                category: title,
                credit: "wallsflow.com — personal use only".into(),
                ..Item::default()
            }
        })
        .collect();
    let has_more = html.contains(&format!("/page/{}/\"", page.max(1) + 1));
    Page { items, has_more, total: None, cursor: None }
}

pub async fn wallsflow(http: &reqwest::Client, q: &Query) -> Result<Page> {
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
    let resp = http.get(wallsflow_url(q)).send().await?;
    // an unknown category is sent back to the home page
    if resp.status() == reqwest::StatusCode::NOT_FOUND || !resp.url().path().starts_with("/live-wallpapers") {
        return Ok(Page::empty());
    }
    let html = super::check(resp).await?.text().await?;
    Ok(wallsflow_parse(&html, q.page))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn giphy_prefers_mp4_and_needs_a_still() {
        let r: GiphyResp = serde_json::from_str(
            r#"{"data":[
              {"id":"a1","url":"https://giphy.com/gifs/a1","title":"Rain","images":{
                 "original":{"url":"https://m/a1.gif","mp4":"https://m/a1.mp4","width":"480","height":"270","mp4_size":"900"},
                 "480w_still":{"url":"https://m/a1_s.jpg"}}},
              {"id":"b2","url":"u","images":{"original":{"url":"https://m/b2.gif"},"original_still":{"url":"https://m/b2_s.gif"}}},
              {"id":"c3","url":"u","images":{"original":{"url":"https://m/c3.gif"}}}],
             "pagination":{"total_count":2,"count":2,"offset":0}}"#,
        )
        .unwrap();
        let items = giphy_items(r);
        assert_eq!(items.len(), 2);
        assert_eq!((items[0].full_url.as_str(), items[0].width, items[0].file_size), ("https://m/a1.mp4", 480, 900));
        assert_eq!(items[1].full_url, "https://m/b2.gif");
        assert!(items.iter().all(|i| i.is_animated()));
    }

    #[test]
    fn tenor_reads_media_formats() {
        let r: TenorResp = serde_json::from_str(
            r#"{"results":[{"id":"77","itemurl":"https://tenor.com/view/77","content_description":"Waves",
               "media_formats":{"mp4":{"url":"https://t/77.mp4","dims":[640,360],"size":5},
                                "gifpreview":{"url":"https://t/77.png","dims":[640,360],"size":1}}},
              {"id":"78","media_formats":{"mp4":{"url":"https://t/78.mp4"}}}],"next":"CAgQ"}"#,
        )
        .unwrap();
        assert_eq!(r.next, "CAgQ");
        let items = tenor_items(r);
        assert_eq!(items.len(), 1);
        assert_eq!((items[0].width, items[0].height, items[0].thumb_url.as_str()), (640, 360, "https://t/77.png"));
    }

    #[test]
    fn wallsflow_urls_and_cards() {
        let q = |text: &str, page| Query { text: text.into(), page, ..Query::default() };
        assert_eq!(wallsflow_url(&q("", 1)), "https://wallsflow.com/live-wallpapers/");
        assert_eq!(wallsflow_url(&q(" Pixel Art ", 3)), "https://wallsflow.com/live-wallpapers/pixel-art/page/3/");
        let html = r#"<article class="story" data-video-src="https://play.wallsflow.com/files/2026-11/13_tree.mp4">
  <div><img src="https://cloud.wallsflow.com/posts/2026-11/thumbs/cee_tree.webp" width="800" height="450" alt="Tree Of The Eternal Night live wallpaper for desktop" loading="lazy" />
    <video><source data-src="https://play.wallsflow.com/files/2026-11/13_tree.mp4" type="video/mp4"></video>
    <a href="https://wallsflow.com/live-wallpapers/nature/1854-tree-of-the-eternal-night.html" class="x"></a></div></article>
<a href="https://wallsflow.com/live-wallpapers/nature/page/2/">2</a>"#;
        let page = wallsflow_parse(html, 1);
        assert_eq!(page.items.len(), 1);
        let it = &page.items[0];
        assert_eq!(it.id, "wallsflow-1854");
        assert_eq!(it.category, "Tree Of The Eternal Night");
        assert!(it.full_url.ends_with("13_tree.mp4") && it.thumb_url.ends_with(".webp") && it.is_animated());
        assert!(page.has_more);
    }

    #[tokio::test]
    #[ignore = "hits the live site"]
    async fn live_wallsflow() {
        let http = reqwest::Client::builder().user_agent("FreePaper").build().unwrap();
        for text in ["", "nature", "no-such-category-xyz"] {
            let q = Query { text: text.into(), page: 1, videos: true, ..Query::default() };
            let page = wallsflow(&http, &q).await.unwrap();
            println!("{text:?}: {} items, more: {}", page.items.len(), page.has_more);
            assert_eq!(page.items.is_empty(), text.starts_with("no-such"));
        }
    }
}
