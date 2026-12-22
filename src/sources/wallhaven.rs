//! Wallhaven public API: https://wallhaven.cc/help/api
//! No key needed for SFW/sketchy content; NSFW needs the user's API key
//! (wallhaven.cc → Settings → Account → API Key). Limit is 45 requests/minute.

use anyhow::Result;
use serde::Deserialize;

use super::{Device, Page, Query, Sorting};
use crate::model::Item;

const API: &str = "https://wallhaven.cc/api/v1/search";

#[derive(Deserialize)]
struct Resp {
    data: Vec<Wallpaper>,
    meta: Meta,
}

#[derive(Deserialize)]
struct Meta {
    current_page: u32,
    last_page: u32,
    total: u64,
    #[serde(default)]
    seed: Option<String>,
}

#[derive(Deserialize)]
struct Wallpaper {
    id: String,
    url: String,
    path: String,
    dimension_x: u32,
    dimension_y: u32,
    #[serde(default)]
    file_size: u64,
    #[serde(default)]
    category: String,
    thumbs: Thumbs,
}

#[derive(Deserialize)]
struct Thumbs {
    /// 432×243, cropped to landscape
    large: String,
    /// small, but the picture's own shape
    original: String,
}

fn sorting_params(s: Sorting) -> (&'static str, Option<&'static str>) {
    match s {
        Sorting::Relevance => ("relevance", None),
        Sorting::Latest => ("date_added", None),
        Sorting::TopMonth => ("toplist", Some("1M")),
        Sorting::TopYear => ("toplist", Some("1y")),
        Sorting::Views => ("views", None),
        Sorting::Favorites => ("favorites", None),
        Sorting::Random => ("random", None),
        Sorting::Hot => ("hot", None),
    }
}

/// Purity bits are sfw/sketchy/nsfw. NSFW only works with an API key.
fn purity(q: &Query, has_key: bool) -> &'static str {
    match (q.nsfw, has_key) {
        (false, _) => "100",
        (true, false) => "110",
        (true, true) => "111",
    }
}

pub fn build_url(q: &Query, key: Option<&str>) -> Result<reqwest::Url> {
    let [g, a, p] = q.categories;
    let cats = if g || a || p {
        format!("{}{}{}", g as u8, a as u8, p as u8)
    } else {
        "111".into()
    };
    let sorting = match q.sorting {
        // a month has next to no upright pictures of one subject: all-time favorites then
        Sorting::TopMonth if q.size.tall() && !q.text.trim().is_empty() => Sorting::Favorites,
        s => s,
    };
    let (sorting, top_range) = sorting_params(sorting);

    let mut params: Vec<(&str, String)> = vec![
        ("q", q.text.trim().to_string()),
        ("categories", cats),
        ("purity", purity(q, key.is_some()).into()),
        ("sorting", sorting.into()),
        ("order", "desc".into()),
        ("page", q.page.to_string()),
    ];
    if let Some(r) = top_range {
        params.push(("topRange", r.into()));
    }
    if let Some(min) = q.size.min_text() {
        params.push(("atleast", min));
    }
    match q.size.device {
        Device::Desktop => {}
        Device::Phone => params.push(("ratios", "9x16,9x18,9x19,9x20,9x21".into())),
        Device::Tablet => params.push(("ratios", "3x4,10x16,2x3".into())),
    }
    if let Some(seed) = &q.cursor {
        params.push(("seed", seed.clone()));
    }
    if let Some(key) = key {
        params.push(("apikey", key.to_string()));
    }
    Ok(reqwest::Url::parse_with_params(API, &params)?)
}

pub async fn search(http: &reqwest::Client, key: Option<&str>, q: &Query) -> Result<Page> {
    let resp = http.get(build_url(q, key)?).send().await?;
    let resp: Resp = super::check(resp).await?.json().await?;
    Ok(Page {
        items: resp
            .data
            .into_iter()
            .map(|w| Item {
                id: format!("wallhaven-{}", w.id),
                source: "wallhaven".into(),
                page_url: w.url,
                full_url: w.path,
                // a tall picture's landscape crop would hide most of it
                thumb_url: if w.dimension_y > w.dimension_x { w.thumbs.original } else { w.thumbs.large },
                width: w.dimension_x,
                height: w.dimension_y,
                file_size: w.file_size,
                category: w.category,
                ..Item::default()
            })
            .collect(),
        has_more: resp.meta.current_page < resp.meta.last_page,
        total: Some(resp.meta.total),
        cursor: resp.meta.seed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_has_expected_params() {
        let q = Query {
            text: " neon city ".into(),
            sorting: Sorting::TopMonth,
            categories: [true, false, true],
            size: super::super::Size { min: Some((2560, 1440)), ..Default::default() },
            page: 3,
            cursor: None,
            nsfw: false,
            videos: false,
            everything: false,
        };
        let url = build_url(&q, None).unwrap().to_string();
        assert!(url.contains("q=neon+city"), "{url}");
        assert!(url.contains("categories=101"));
        assert!(url.contains("sorting=toplist"));
        assert!(url.contains("topRange=1M"));
        assert!(url.contains("atleast=2560x1440"));
        assert!(url.contains("page=3"));
        assert!(url.contains("purity=100"));
        assert!(!url.contains("ratios="));
        let phone = Query { size: super::super::Size { device: Device::Phone, min: Some((1080, 1920)) }, ..Query::default() };
        let url = build_url(&phone, None).unwrap().to_string();
        assert!(url.contains("sorting=toplist")); // no words: this month has enough
        assert!(url.contains("ratios=9x16") && url.contains("atleast=1080x1920"), "{url}");
        let words = Query { text: "mountain".into(), ..phone };
        assert!(build_url(&words, None).unwrap().to_string().contains("sorting=favorites"));
    }

    #[test]
    fn nsfw_needs_key() {
        let q = Query { nsfw: true, ..Query::default() };
        assert!(build_url(&q, None).unwrap().to_string().contains("purity=110"));
        let with_key = build_url(&q, Some("k")).unwrap().to_string();
        assert!(with_key.contains("purity=111") && with_key.contains("apikey=k"));
        let sfw = Query::default();
        assert!(build_url(&sfw, Some("k")).unwrap().to_string().contains("purity=100"));
    }

    #[test]
    fn no_categories_means_all() {
        let q = Query { categories: [false; 3], ..Query::default() };
        assert!(build_url(&q, None).unwrap().to_string().contains("categories=111"));
    }
}
