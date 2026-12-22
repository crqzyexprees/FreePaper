//! Bing's "image of the day" archive. No key; about two weeks of history.

use anyhow::Result;
use serde::Deserialize;

use super::{Device, Page, Query};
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
    if q.size.device == Device::Tablet {
        return Ok(Page::empty()); // the photo comes wide or phone-shaped only
    }
    let phone = q.size.device == Device::Phone;
    let (full, thumb, preview) =
        if phone { ("1080x1920", "480x800", "720x1280") } else { ("UHD", "400x240", "1920x1080") };
    let (width, height) = if phone { (1080, 1920) } else { (3840, 2160) };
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
            // the phone photo is a file of its own, not the wide one again
            id: format!("bing-{}{}", i.hsh, if phone { "-phone" } else { "" }),
            source: "bing".into(),
            page_url: i.copyrightlink,
            full_url: format!("{BASE}{}_{full}.jpg", i.urlbase),
            thumb_url: format!("{BASE}{}_{thumb}.jpg", i.urlbase),
            preview_url: format!("{BASE}{}_{preview}.jpg", i.urlbase),
            width,
            height,
            category: i.title,
            credit: i.copyright,
            ..Item::default()
        })
        .collect();
    Ok(Page { items, has_more: q.page <= 1, total: None, cursor: None })
}
