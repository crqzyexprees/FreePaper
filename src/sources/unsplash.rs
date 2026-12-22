//! Unsplash API: https://unsplash.com/documentation
//! Needs an "Access Key" (free; demo apps get 50 requests/hour).
//! Guidelines: hotlink the returned image URLs, credit the photographer, and
//! hit `download_location` when a photo is downloaded (see `ping_download`).

use anyhow::Result;
use serde::Deserialize;

use super::{Page, Query, Sorting, fit};
use crate::model::Item;

const API: &str = "https://api.unsplash.com";
const PER_PAGE: usize = 30;

#[derive(Deserialize)]
struct SearchResp {
    total: u64,
    total_pages: u32,
    results: Vec<Photo>,
}

#[derive(Deserialize)]
struct Photo {
    id: String,
    width: u32,
    height: u32,
    urls: Urls,
    links: Links,
    user: User,
}

#[derive(Deserialize)]
struct Urls {
    raw: String,
}

#[derive(Deserialize)]
struct Links {
    html: String,
    download_location: String,
}

#[derive(Deserialize)]
struct User {
    name: String,
}

fn get(http: &reqwest::Client, key: &str, url: reqwest::Url) -> reqwest::RequestBuilder {
    http.get(url).header("Authorization", format!("Client-ID {key}")).header("Accept-Version", "v1")
}

pub async fn search(http: &reqwest::Client, key: &str, q: &Query) -> Result<Page> {
    let text = q.text.trim();
    let page = q.page.to_string();
    let per_page = PER_PAGE.to_string();

    let (photos, has_more, total) = if text.is_empty() {
        let order = if q.sorting == Sorting::Latest { "latest" } else { "popular" };
        let url = reqwest::Url::parse_with_params(
            &format!("{API}/photos"),
            &[("page", page.as_str()), ("per_page", &per_page), ("order_by", order)],
        )?;
        let photos: Vec<Photo> = super::check(get(http, key, url).send().await?).await?.json().await?;
        let more = photos.len() == PER_PAGE;
        (photos, more, None)
    } else {
        let order = if q.sorting == Sorting::Latest { "latest" } else { "relevant" };
        let url = reqwest::Url::parse_with_params(
            &format!("{API}/search/photos"),
            &[
                ("query", text),
                ("page", &page),
                ("per_page", &per_page),
                ("orientation", if q.size.tall() { "portrait" } else { "landscape" }),
                ("order_by", order),
                // Unsplash's stricter safety level unless the person opted in to NSFW
                ("content_filter", if q.nsfw { "low" } else { "high" }),
            ],
        )?;
        let r: SearchResp = super::check(get(http, key, url).send().await?).await?.json().await?;
        (r.results, q.page < r.total_pages, Some(r.total))
    };

    let items = photos
        .into_iter()
        .map(|p| {
            let (w, h) = fit(p.width, p.height, 3840);
            // `raw` already has a query string; Imgix params resize on Unsplash's CDN.
            Item {
                id: format!("unsplash-{}", p.id),
                source: "unsplash".into(),
                page_url: p.links.html,
                full_url: format!("{}&w={w}&fm=jpg&q=88", p.urls.raw),
                thumb_url: format!("{}&{}&fit=crop&fm=jpg&q=70", p.urls.raw, super::thumb_box(w, h)),
                preview_url: format!("{}&w=1600&fm=jpg&q=80", p.urls.raw),
                width: w,
                height: h,
                credit: format!("Photo by {} on Unsplash", p.user.name),
                download_ping: Some(p.links.download_location),
                ..Item::default()
            }
        })
        .collect();
    Ok(Page { items, has_more, total, cursor: None })
}

/// Required by the Unsplash API guidelines when a user downloads/applies a photo.
pub async fn ping_download(http: &reqwest::Client, key: &str, url: &str) -> Result<()> {
    super::check(get(http, key, reqwest::Url::parse(url)?).send().await?).await?;
    Ok(())
}
