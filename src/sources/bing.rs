//! Bing's "image of the day" archive. No key; about two weeks of history.

use anyhow::Result;
use serde::Deserialize;

use super::{Page, Query};
use crate::model::Item;

const BASE: &str = "https://www.bing.com";

#[derive(Deserialize)]
struct Resp {
    images: Vec<Img>,
}

#[derive(Deserialize)]
struct Img {
    urlbase: String,
    copyright: String,
    copyrightlink: String,
    #[serde(default)]
    title: String,
    hsh: String,
}

pub async fn search(http: &reqwest::Client, q: &Query) -> Result<Page> {
    // The archive serves 8 images per request; idx is how many days back to start.
    let idx = if q.page <= 1 { "0" } else { "7" };
    let url = reqwest::Url::parse_with_params(
        &format!("{BASE}/HPImageArchive.aspx"),
        &[("format", "js"), ("idx", idx), ("n", "8"), ("mkt", "en-US")],
    )?;
    let r: Resp = super::check(http.get(url).send().await?).await?.json().await?;
    let items = r
        .images
        .into_iter()
        .map(|i| Item {
            id: format!("bing-{}", i.hsh),
            source: "bing".into(),
            page_url: i.copyrightlink,
            full_url: format!("{BASE}{}_UHD.jpg", i.urlbase),
            thumb_url: format!("{BASE}{}_400x240.jpg", i.urlbase),
            preview_url: format!("{BASE}{}_1920x1080.jpg", i.urlbase),
            width: 3840,
            height: 2160,
            category: i.title,
            credit: i.copyright,
            ..Item::default()
        })
        .collect();
    Ok(Page { items, has_more: q.page <= 1, total: None, cursor: None })
}
