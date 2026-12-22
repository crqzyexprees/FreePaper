//! Pexels API: https://www.pexels.com/api/documentation/
//! Needs a free API key (200 requests/hour). Credit the photographer.

use anyhow::Result;
use serde::Deserialize;

use super::{Page, Query, fit};
use crate::model::Item;

const API: &str = "https://api.pexels.com/v1";
const PER_PAGE: &str = "30";

#[derive(Deserialize)]
struct Resp {
    #[serde(default)]
    total_results: Option<u64>,
    #[serde(default)]
    next_page: Option<String>,
    photos: Vec<Photo>,
}

#[derive(Deserialize)]
struct Photo {
    id: u64,
    width: u32,
    height: u32,
    url: String,
    photographer: String,
    src: Src,
}

#[derive(Deserialize)]
struct Src {
    original: String,
}

pub async fn search(http: &reqwest::Client, key: &str, q: &Query) -> Result<Page> {
    let text = q.text.trim();
    let page = q.page.to_string();
    let url = if text.is_empty() {
        reqwest::Url::parse_with_params(&format!("{API}/curated"), &[("page", page.as_str()), ("per_page", PER_PAGE)])?
    } else {
        reqwest::Url::parse_with_params(
            &format!("{API}/search"),
            &[
                ("query", text),
                ("orientation", if q.size.tall() { "portrait" } else { "landscape" }),
                ("size", "large"),
                ("page", &page),
                ("per_page", PER_PAGE),
            ],
        )?
    };
    let resp = http.get(url).header("Authorization", key).send().await?;
    let r: Resp = super::check(resp).await?.json().await?;

    let items = r
        .photos
        .into_iter()
        .map(|p| {
            let (w, h) = fit(p.width, p.height, 3840);
            let full_url = if w < p.width {
                format!("{}?auto=compress&cs=tinysrgb&w={w}", p.src.original)
            } else {
                p.src.original.clone()
            };
            Item {
                id: format!("pexels-{}", p.id),
                source: "pexels".into(),
                page_url: p.url,
                full_url,
                thumb_url: format!("{}?auto=compress&cs=tinysrgb&fit=crop&{}", p.src.original, super::thumb_box(w, h)),
                preview_url: format!("{}?auto=compress&cs=tinysrgb&w=1600", p.src.original),
                width: w,
                height: h,
                credit: format!("Photo by {} on Pexels", p.photographer),
                ..Item::default()
            }
        })
        .collect();
    Ok(Page { items, has_more: r.next_page.is_some(), total: r.total_results, cursor: None })
}
