//! Pixabay API: https://pixabay.com/api/docs/
//! Needs a free API key. The free tier only exposes images up to 1280px
//! (`largeImageURL`); full-size needs Pixabay's approval.

use anyhow::Result;
use serde::Deserialize;

use super::{Page, Query, Sorting, fit};
use crate::model::Item;

const API: &str = "https://pixabay.com/api/";
const PER_PAGE: u64 = 30;
/// Pixabay caps how deep you can page into results.
const MAX_HITS: u64 = 500;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Resp {
    total_hits: u64,
    hits: Vec<Hit>,
}

#[derive(Deserialize)]
struct Hit {
    id: u64,
    #[serde(rename = "pageURL")]
    page_url: String,
    #[serde(rename = "webformatURL")]
    webformat_url: String,
    #[serde(rename = "largeImageURL")]
    large_image_url: String,
    #[serde(rename = "imageWidth")]
    image_width: u32,
    #[serde(rename = "imageHeight")]
    image_height: u32,
    #[serde(default)]
    user: String,
}

pub async fn search(http: &reqwest::Client, key: &str, q: &Query) -> Result<Page> {
    let text: String = q.text.trim().chars().take(100).collect();
    let order = if q.sorting == Sorting::Latest { "latest" } else { "popular" };
    let mut params = vec![
        ("key", key.to_string()),
        ("q", text),
        ("image_type", "photo".into()),
        ("orientation", "horizontal".into()),
        // off only when the person opted in to NSFW; Pixabay then also returns adult-flagged pictures
        ("safesearch", (!q.nsfw).to_string()),
        ("order", order.into()),
        ("per_page", PER_PAGE.to_string()),
        ("page", q.page.to_string()),
    ];
    if let Some((w, h)) = q.min_resolution.as_deref().and_then(super::parse_resolution) {
        params.push(("min_width", w.to_string()));
        params.push(("min_height", h.to_string()));
    }
    let url = reqwest::Url::parse_with_params(API, &params)?;
    let r: Resp = super::check(http.get(url).send().await?).await?.json().await?;

    let items = r
        .hits
        .into_iter()
        .map(|h| {
            // largeImageURL is the original scaled to 1280px on the long side.
            let (w, hgt) = fit(h.image_width, h.image_height, 1280);
            Item {
                id: format!("pixabay-{}", h.id),
                source: "pixabay".into(),
                page_url: h.page_url,
                full_url: h.large_image_url,
                thumb_url: h.webformat_url,
                width: w,
                height: hgt,
                credit: if h.user.is_empty() { String::new() } else { format!("Image by {} on Pixabay", h.user) },
                ..Item::default()
            }
        })
        .collect();
    let reachable = r.total_hits.min(MAX_HITS);
    Ok(Page {
        items,
        has_more: (q.page as u64) * PER_PAGE < reachable,
        total: Some(r.total_hits),
        cursor: None,
    })
}
