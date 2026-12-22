//! Video wallpapers from Pexels and Pixabay (same API keys as their photos).
//! Each result carries a still picture for the grid and an mp4 to download.

use anyhow::Result;
use serde::Deserialize;

use super::{Page, Query, Sorting};
use crate::model::Item;

/// Don't download anything wider than this (4K).
const MAX_WIDTH: u32 = 3840;

// ---- Pexels: https://www.pexels.com/api/documentation/#videos ----

#[derive(Deserialize)]
struct PexelsResp {
    #[serde(default)]
    total_results: Option<u64>,
    #[serde(default)]
    next_page: Option<String>,
    videos: Vec<PexelsVideo>,
}

#[derive(Deserialize)]
struct PexelsVideo {
    id: u64,
    url: String,
    image: String,
    #[serde(default)]
    user: Option<PexelsUser>,
    video_files: Vec<PexelsFile>,
}

#[derive(Deserialize)]
struct PexelsUser {
    name: String,
}

#[derive(Deserialize)]
struct PexelsFile {
    link: String,
    #[serde(default)]
    file_type: String,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
}

fn pexels_items(resp: PexelsResp) -> Vec<Item> {
    resp.videos
        .into_iter()
        .filter_map(|v| {
            // the sharpest mp4 that isn't bigger than 4K
            let file = v
                .video_files
                .iter()
                .filter(|f| f.file_type == "video/mp4" && f.width.unwrap_or(0) <= MAX_WIDTH)
                .max_by_key(|f| f.width.unwrap_or(0))?;
            Some(Item {
                id: format!("pexels-video-{}", v.id),
                source: "pexels".into(),
                page_url: v.url,
                full_url: file.link.clone(),
                thumb_url: v.image.clone(),
                preview_url: v.image,
                width: file.width.unwrap_or(0),
                height: file.height.unwrap_or(0),
                category: "video".into(),
                credit: v.user.map(|u| format!("Video by {} on Pexels", u.name)).unwrap_or_default(),
                ..Item::default()
            })
        })
        .collect()
}

pub async fn pexels(http: &reqwest::Client, key: &str, q: &Query) -> Result<Page> {
    let text = q.text.trim();
    let page = q.page.to_string();
    let url = if text.is_empty() {
        reqwest::Url::parse_with_params(
            "https://api.pexels.com/videos/popular",
            &[("page", page.as_str()), ("per_page", "30")],
        )?
    } else {
        reqwest::Url::parse_with_params(
            "https://api.pexels.com/videos/search",
            &[("query", text), ("orientation", if q.size.tall() { "portrait" } else { "landscape" }), ("page", &page), ("per_page", "30")],
        )?
    };
    let resp = http.get(url).header("Authorization", key).send().await?;
    let r: PexelsResp = super::check(resp).await?.json().await?;
    let (has_more, total) = (r.next_page.is_some(), r.total_results);
    Ok(Page { items: pexels_items(r), has_more, total, cursor: None })
}

// ---- Pixabay: https://pixabay.com/api/docs/#api_search_videos ----

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PixabayResp {
    total_hits: u64,
    hits: Vec<PixabayHit>,
}

#[derive(Deserialize)]
struct PixabayHit {
    id: u64,
    #[serde(rename = "pageURL")]
    page_url: String,
    videos: PixabayVideos,
    #[serde(default)]
    user: String,
}

#[derive(Deserialize)]
struct PixabayVideos {
    #[serde(default)]
    large: Option<PixabayFile>,
    #[serde(default)]
    medium: Option<PixabayFile>,
}

#[derive(Deserialize)]
struct PixabayFile {
    #[serde(default)]
    url: String,
    #[serde(default)]
    width: u32,
    #[serde(default)]
    height: u32,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    thumbnail: String,
}

fn pixabay_items(resp: PixabayResp) -> Vec<Item> {
    resp.hits
        .into_iter()
        .filter_map(|h| {
            // "large" is sometimes an empty placeholder; fall back to "medium"
            let file = [h.videos.large, h.videos.medium]
                .into_iter()
                .flatten()
                .find(|f| !f.url.is_empty() && f.width <= MAX_WIDTH)?;
            Some(Item {
                id: format!("pixabay-video-{}", h.id),
                source: "pixabay".into(),
                page_url: h.page_url,
                full_url: file.url,
                thumb_url: file.thumbnail.clone(),
                preview_url: file.thumbnail,
                width: file.width,
                height: file.height,
                file_size: file.size,
                category: "video".into(),
                credit: if h.user.is_empty() { String::new() } else { format!("Video by {} on Pixabay", h.user) },
                ..Item::default()
            })
        })
        .collect()
}

pub async fn pixabay(http: &reqwest::Client, key: &str, q: &Query) -> Result<Page> {
    let text: String = q.text.trim().chars().take(100).collect();
    let order = if q.sorting == Sorting::Latest { "latest" } else { "popular" };
    let url = reqwest::Url::parse_with_params(
        "https://pixabay.com/api/videos/",
        &[
            ("key", key),
            ("q", text.as_str()),
            ("safesearch", if q.nsfw { "false" } else { "true" }),
            ("order", order),
            ("per_page", "30"),
            ("page", &q.page.to_string()),
        ],
    )?;
    let r: PixabayResp = super::check(http.get(url).send().await?).await?.json().await?;
    let has_more = (q.page as u64) * 30 < r.total_hits.min(500);
    let total = Some(r.total_hits);
    Ok(Page { items: pixabay_items(r), has_more, total, cursor: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pexels_picks_sharpest_mp4_up_to_4k() {
        let r: PexelsResp = serde_json::from_str(
            r#"{"total_results":1,"next_page":"x","videos":[
              {"id":7,"url":"https://www.pexels.com/video/7/","image":"https://i/7.jpg","user":{"name":"Ann"},
               "video_files":[
                 {"link":"https://v/hd.mp4","file_type":"video/mp4","width":1920,"height":1080},
                 {"link":"https://v/8k.mp4","file_type":"video/mp4","width":7680,"height":4320},
                 {"link":"https://v/uhd.mp4","file_type":"video/mp4","width":3840,"height":2160},
                 {"link":"https://v/x.m3u8","file_type":"application/x-mpegURL","width":3840,"height":2160}]},
              {"id":8,"url":"u","image":"i","video_files":[]}]}"#,
        )
        .unwrap();
        let items = pexels_items(r);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].full_url, "https://v/uhd.mp4");
        assert_eq!((items[0].width, items[0].thumb_url.as_str()), (3840, "https://i/7.jpg"));
        assert!(items[0].is_animated());
        assert_eq!(items[0].credit, "Video by Ann on Pexels");
    }

    #[test]
    fn pixabay_falls_back_to_medium() {
        let r: PixabayResp = serde_json::from_str(
            r#"{"total":9,"totalHits":9,"hits":[
              {"id":3,"pageURL":"https://pixabay.com/videos/id-3/","user":"Bo","videos":{
                 "large":{"url":"","width":0,"height":0,"size":0,"thumbnail":""},
                 "medium":{"url":"https://cdn/3_medium.mp4","width":1920,"height":1080,"size":123,"thumbnail":"https://cdn/3.jpg"}}}]}"#,
        )
        .unwrap();
        let items = pixabay_items(r);
        assert_eq!(items[0].full_url, "https://cdn/3_medium.mp4");
        assert_eq!(items[0].thumb_url, "https://cdn/3.jpg");
        assert_eq!(items[0].id, "pixabay-video-3");
    }
}
