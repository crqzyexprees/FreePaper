//! Sources the person adds themselves: any address that answers with a JSON
//! API reply or an ordinary web page. Nothing is configured by hand — the
//! pictures, GIFs and videos are found by looking at what comes back.
//!
//! Address placeholders: `{query}` (search words), `{page}` (1, 2, 3…) and
//! `{key}` (the API key). A key with no `{key}` in the address is sent as the
//! `Authorization` header. Web pages are only read when the site's robots.txt
//! allows it; JSON replies count as an API the site offers to programs.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use regex::Regex;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Page, Query};
use crate::model::{Item, is_animated_ext, url_ext};

const MAX_BODY: usize = 8 * 1024 * 1024;
const MAX_ITEMS: usize = 200;
const STILL_EXTS: [&str; 6] = ["jpg", "jpeg", "png", "webp", "gif", "avif"];

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CustomSource {
    pub name: String,
    /// Address with optional `{query}`, `{page}` and `{key}` placeholders.
    pub url: String,
    #[serde(default)]
    pub key: String,
    /// Added as an API (must answer with JSON) rather than as a website.
    #[serde(default)]
    pub api: bool,
}

fn encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The address to fetch for this search.
pub fn build_url(src: &CustomSource, text: &str, page: u32) -> Result<Url> {
    let filled = src
        .url
        .trim()
        .replace("{query}", &encode(text.trim()))
        .replace("{page}", &page.max(1).to_string())
        .replace("{key}", &encode(src.key.trim()));
    let url = Url::parse(&filled).context("that doesn't look like a web address (it should start with https://)")?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        bail!("only http:// and https:// addresses can be added");
    }
    Ok(url)
}

/// A name for a source the person didn't name: the site's host.
pub fn default_name(address: &str) -> String {
    let cleaned = address.replace(['{', '}'], "");
    Url::parse(cleaned.trim())
        .ok()
        .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").trim_start_matches("api.").to_string()))
        .unwrap_or_else(|| "My source".into())
}

fn id_for(url: &str) -> String {
    // FNV-1a: stable across runs, unlike the standard hasher
    let mut h: u64 = 0xcbf29ce484222325;
    for b in url.bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100000001b3);
    }
    format!("custom-{h:016x}")
}

fn ext_of(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    if path.rsplit('/').next().is_some_and(|last| last.contains('.')) { url_ext(url).to_lowercase() } else { String::new() }
}

fn is_junk(url: &str) -> bool {
    let u = url.to_lowercase();
    const WORDS: [&str; 14] = [
        "logo", "icon", "avatar", "sprite", "emoji", "badge", "gravatar", "favicon", "spacer", "placeholder", "pixel.",
        "/ads/", "tracking", "profile",
    ];
    u.starts_with("data:") || matches!(ext_of(&u).as_str(), "svg" | "ico") || WORDS.iter().any(|w| u.contains(w))
}

// ---- JSON replies ----

struct Leaf {
    path: String,
    url: String,
}

fn leaves(v: &Value, path: &str, depth: u32, out: &mut Vec<Leaf>) {
    match v {
        Value::String(s) if s.starts_with("https://") || s.starts_with("http://") => {
            out.push(Leaf { path: path.to_lowercase(), url: s.clone() });
        }
        Value::Object(map) if depth < 4 => {
            for (k, child) in map {
                leaves(child, &format!("{path}.{k}"), depth + 1, out);
            }
        }
        Value::Array(list) if depth < 4 => {
            for child in list.iter().take(8) {
                leaves(child, path, depth + 1, out);
            }
        }
        _ => {}
    }
}

fn has_word(path: &str, words: &[&str]) -> bool {
    words.iter().any(|w| path.contains(w))
}

/// How likely this field is the full-size file (higher = bigger).
fn size_score(path: &str) -> i32 {
    if has_word(path, &["thumb", "tiny", "nano", "small", "preview", "low", "still", "poster", "downsized", "fixed_"]) {
        10
    } else if has_word(path, &["medium", "webformat", "regular"]) {
        40
    } else if has_word(path, &["original", "raw", "full", "max", "large2x", "uhd", "4k", "hd"]) {
        100
    } else {
        60
    }
}

fn number(v: &Value) -> u32 {
    match v {
        Value::Number(n) => n.as_u64().unwrap_or(0) as u32,
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

fn dimensions(obj: &Value) -> (u32, u32) {
    for (w, h) in [("width", "height"), ("dimension_x", "dimension_y"), ("imageWidth", "imageHeight"), ("w", "h")] {
        let (w, h) = (number(&obj[w]), number(&obj[h]));
        if w > 0 && h > 0 {
            return (w, h);
        }
    }
    obj["resolution"].as_str().and_then(super::parse_resolution).unwrap_or((0, 0))
}

fn item_from_json(obj: &Value, source: &str) -> Option<Item> {
    obj.as_object()?;
    let mut found = Vec::new();
    leaves(obj, "", 0, &mut found);
    const PEOPLE: [&str; 7] = ["avatar", "profile", "user", "author", "owner", "uploader", "channel"];
    const MEDIA_KEYS: [&str; 16] = [
        "image", "img", "photo", "src", "thumb", "preview", "original", "full", "raw", "large", "medium", "small",
        "wallpaper", "file", "media", "picture",
    ];
    let (mut media, mut pages): (Vec<&Leaf>, Vec<&Leaf>) = (Vec::new(), Vec::new());
    for leaf in &found {
        if has_word(&leaf.path, &PEOPLE) || is_junk(&leaf.url) {
            continue;
        }
        let ext = ext_of(&leaf.url);
        let known = STILL_EXTS.contains(&ext.as_str()) || is_animated_ext(&ext);
        // a field named like a picture counts even without a file extension
        // (image CDNs), unless it plainly links to a web page
        if known || (has_word(&leaf.path, &MEDIA_KEYS) && !matches!(ext.as_str(), "html" | "htm" | "php")) {
            media.push(leaf);
        } else {
            pages.push(leaf);
        }
    }
    let animated = |l: &&Leaf| is_animated_ext(&ext_of(&l.url));
    let videos: Vec<&Leaf> = media.iter().copied().filter(|l| ext_of(&l.url) != "gif" && animated(l)).collect();
    let gifs: Vec<&Leaf> = media.iter().copied().filter(|l| ext_of(&l.url) == "gif").collect();
    let stills: Vec<&Leaf> = media.iter().copied().filter(|l| !animated(l)).collect();
    let biggest = |list: &[&Leaf]| list.iter().copied().max_by_key(|l| size_score(&l.path)).map(|l| l.url.clone());
    // a video beats a GIF beats a still: the moving version is what was asked for
    let full = biggest(&videos).or_else(|| biggest(&gifs)).or_else(|| biggest(&stills))?;
    // the grid picture: a smallish still, else the GIF itself
    let thumb = stills
        .iter()
        .copied()
        .min_by_key(|l| match size_score(&l.path) {
            40 => 0, // medium is sharpest without being heavy
            10 => 1,
            60 => 2,
            _ => 3,
        })
        .map(|l| l.url.clone())
        .or_else(|| gifs.iter().copied().min_by_key(|l| size_score(&l.path)).map(|l| l.url.clone()))?;
    let (width, height) = dimensions(obj);
    let title = ["title", "name", "alt", "alt_description", "description", "slug"]
        .iter()
        .filter_map(|k| obj[*k].as_str())
        .find(|s| !s.trim().is_empty())
        .map(|s| s.trim().chars().take(80).collect::<String>())
        .unwrap_or_default();
    let page_url = pages
        .iter()
        .find(|l| has_word(&l.path, &["url", "link", "html", "page", "post", "source"]))
        .map(|l| l.url.clone())
        .unwrap_or_else(|| full.clone());
    Some(Item {
        id: id_for(&full),
        source: source.into(),
        page_url,
        preview_url: if is_animated_ext(&ext_of(&full)) { thumb.clone() } else { String::new() },
        full_url: full,
        thumb_url: thumb,
        width,
        height,
        category: title,
        ..Item::default()
    })
}

fn arrays<'a>(v: &'a Value, depth: u32, out: &mut Vec<&'a Vec<Value>>) {
    match v {
        Value::Array(list) => {
            if list.iter().any(|x| x.is_object()) {
                out.push(list);
            }
            if depth < 6 {
                list.iter().take(3).for_each(|x| arrays(x, depth + 1, out));
            }
        }
        Value::Object(map) if depth < 6 => map.values().for_each(|x| arrays(x, depth + 1, out)),
        _ => {}
    }
}

/// The list in the reply that holds the most pictures, turned into items.
pub fn from_json(body: &Value, source: &str) -> Vec<Item> {
    let mut lists = Vec::new();
    arrays(body, 0, &mut lists);
    let mut best: Vec<Item> = Vec::new();
    for list in lists {
        let items: Vec<Item> = list.iter().take(MAX_ITEMS).filter_map(|o| item_from_json(o, source)).collect();
        if items.len() > best.len() {
            best = items;
        }
    }
    if best.is_empty() {
        // a reply that describes a single picture
        best.extend(item_from_json(body, source));
    }
    best
}

// ---- web pages ----

static LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?is)<a\b[^>]*?\bhref\s*=\s*["']([^"']+)["'][^>]*>(.{0,1200}?)</a>"#).expect("regex"));
static HREF: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?is)<a\b[^>]*?\bhref\s*=\s*["']([^"'#][^"']*)["']"#).expect("regex"));
static SOURCE_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<source\b[^>]*>").expect("regex"));
static IMG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<img\b[^>]*>").expect("regex"));
static VIDEO: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)<video\b([^>]*)>(.{0,2000}?)</video>").expect("regex"));
static ATTR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?is)([a-z][a-z0-9_:-]*)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).expect("regex"));

fn attrs(tag: &str) -> HashMap<String, String> {
    ATTR.captures_iter(tag)
        .map(|c| {
            let value = c.get(2).or(c.get(3)).map(|m| m.as_str()).unwrap_or_default();
            (c[1].to_lowercase(), value.replace("&amp;", "&").trim().to_string())
        })
        .collect()
}

fn resolve(base: &Url, href: &str) -> Option<String> {
    let url = base.join(href.trim()).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.to_string())
}

/// The widest candidate of a `srcset`.
fn widest(srcset: &str) -> Option<&str> {
    srcset
        .split(',')
        .filter_map(|part| {
            let mut bits = part.split_whitespace();
            let url = bits.next()?;
            let size: f32 = bits.next().map(|d| d.trim_end_matches(['w', 'x']).parse().unwrap_or(0.0)).unwrap_or(0.0);
            Some((url, size))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(url, _)| url)
}

/// (small picture, biggest picture, alt text) of an `<img>` tag, if it is worth showing.
fn img_urls(tag: &str, base: &Url) -> Option<(String, String, String)> {
    let a = attrs(tag);
    // decorations say how small they are
    if ["width", "height"].iter().any(|k| a.get(*k).and_then(|v| v.parse::<u32>().ok()).is_some_and(|n| n < 80)) {
        return None;
    }
    let src = ["data-src", "data-original", "data-lazy-src", "data-lazy", "src"]
        .iter()
        .filter_map(|k| a.get(*k))
        .find(|v| !v.is_empty() && !v.starts_with("data:"))?;
    let small = resolve(base, src)?;
    let big = ["data-srcset", "srcset"]
        .iter()
        .filter_map(|k| a.get(*k))
        .find_map(|s| widest(s))
        .and_then(|u| resolve(base, u))
        .unwrap_or_else(|| small.clone());
    if is_junk(&small) || !matches!(ext_of(&small).as_str(), "" | "jpg" | "jpeg" | "png" | "webp" | "gif" | "avif") {
        return None;
    }
    // lazy-loading scripts leave filler text here
    let alt = a.get("alt").filter(|t| !matches!(t.to_lowercase().as_str(), "loading" | "image" | "thumbnail")).cloned();
    Some((small, big, alt.unwrap_or_default()))
}

/// Pictures, GIFs and videos shown on a web page.
pub fn from_html(html: &str, base: &Url, source: &str) -> Vec<Item> {
    let mut items: Vec<Item> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    // `detail`: the page a small picture links to, where the big one lives
    let add = |full: String, thumb: String, title: String, detail: Option<String>, items: &mut Vec<Item>, seen: &mut HashSet<String>| {
        if items.len() < MAX_ITEMS && seen.insert(full.clone()) {
            seen.insert(thumb.clone());
            let animated = is_animated_ext(&ext_of(&full));
            items.push(Item {
                id: id_for(&full),
                source: source.into(),
                resolve_full: detail.is_some(),
                page_url: detail.unwrap_or_else(|| base.to_string()),
                preview_url: if animated { thumb.clone() } else { String::new() },
                full_url: full,
                thumb_url: thumb,
                category: title.chars().take(80).collect(),
                ..Item::default()
            });
        }
    };

    // a video with a poster picture
    for c in VIDEO.captures_iter(html) {
        let (tag, inner) = (attrs(&c[1]), &c[2]);
        let src = tag.get("src").or(tag.get("data-src")).cloned().or_else(|| {
            let source_tag = SOURCE_TAG.find(inner)?;
            let s = attrs(source_tag.as_str());
            s.get("src").or(s.get("data-src")).cloned()
        });
        let poster = tag.get("poster").or(tag.get("data-poster")).cloned();
        if let (Some(src), Some(poster)) = (src, poster)
            && let (Some(full), Some(thumb)) = (resolve(base, &src), resolve(base, &poster))
            && is_animated_ext(&ext_of(&full))
        {
            add(full, thumb, String::new(), None, &mut items, &mut seen);
        }
    }
    // a small picture that links to the big file
    for c in LINK.captures_iter(html) {
        let Some(full) = resolve(base, &c[1].replace("&amp;", "&")) else { continue };
        let Some((small, big, alt)) = IMG.find(&c[2]).and_then(|m| img_urls(m.as_str(), base)) else { continue };
        let ext = ext_of(&full);
        if (STILL_EXTS.contains(&ext.as_str()) || is_animated_ext(&ext)) && !is_junk(&full) {
            add(full, small, alt, None, &mut items, &mut seen);
        } else if let Ok(link) = Url::parse(&full)
            && link.host_str() == base.host_str()
            && (link.path() != base.path() || link.query() != base.query())
        {
            // a small picture that links to its own page on the same site
            add(big, small, alt, Some(full), &mut items, &mut seen);
        }
    }
    // every other picture on the page
    for m in IMG.find_iter(html) {
        if let Some((small, big, alt)) = img_urls(m.as_str(), base)
            && !seen.contains(&small)
        {
            // gallery cards often put the link to the picture's own page right
            // after the picture instead of around it
            let after: String = html[m.end()..].chars().take(700).collect();
            let after = after.split("<img").next().unwrap_or_default();
            let detail = HREF.captures(after).and_then(|c| resolve(base, &c[1].replace("&amp;", "&"))).filter(|link| {
                Url::parse(link).is_ok_and(|l| {
                    l.host_str() == base.host_str() && l.path() != base.path() && l.path() != "/" && ext_of(link).is_empty()
                })
            });
            add(big, small, alt, detail, &mut items, &mut seen);
        }
    }
    items
}

static META: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<(?:meta|link)\b[^>]*>").expect("regex"));

/// The big picture on a wallpaper's own page: an image the page marks as the
/// main one, else the picture it offers for sharing.
pub fn find_full(html: &str, base: &Url, animated: bool) -> Option<String> {
    if animated {
        return find_moving(html, base);
    }
    const MAIN: [&str; 6] = ["wallpaper", "main-image", "main_image", "full", "original", "hero"];
    let marked = IMG.find_iter(html).find_map(|m| {
        let a = attrs(m.as_str());
        let label = format!("{} {}", a.get("id").map(String::as_str).unwrap_or_default(), a.get("class").map(String::as_str).unwrap_or_default());
        has_word(&label.to_lowercase(), &MAIN).then(|| img_urls(m.as_str(), base)).flatten().map(|(_, big, _)| big)
    });
    marked.or_else(|| {
        META.find_iter(html).find_map(|m| {
            let a = attrs(m.as_str());
            let named = |k: &str, v: &str| a.get(k).is_some_and(|x| x.eq_ignore_ascii_case(v));
            let url = if named("property", "og:image") || named("name", "og:image") || named("name", "twitter:image") {
                a.get("content")
            } else if named("rel", "image_src") {
                a.get("href")
            } else {
                None
            }?;
            resolve(base, url).filter(|u| !is_junk(u))
        })
    })
}

/// The file behind a GIF or video on its own page: the page's video if it names
/// one (smaller and smoother than a GIF), else its GIF. Never a still — a page's
/// share picture is often one frame, and that would turn the GIF into a photo.
fn find_moving(html: &str, base: &Url) -> Option<String> {
    let metas: Vec<(HashMap<String, String>, bool)> = META
        .find_iter(html)
        .map(|m| attrs(m.as_str()))
        .map(|a| {
            let name = a.get("property").or(a.get("name")).map(|n| n.to_ascii_lowercase()).unwrap_or_default();
            let video = matches!(name.as_str(), "og:video" | "og:video:url" | "og:video:secure_url" | "twitter:player:stream");
            (a, video)
        })
        .collect();
    let content = |a: &HashMap<String, String>| a.get("content").and_then(|u| resolve(base, u)).filter(|u| !is_junk(u));
    let video = metas.iter().filter(|(_, video)| *video).filter_map(|(a, _)| content(a)).find(|u| {
        let ext = ext_of(u);
        ext != "gif" && is_animated_ext(&ext)
    });
    video.or_else(|| {
        metas.iter().filter(|(a, video)| {
            !video && a.get("property").or(a.get("name")).is_some_and(|n| n.eq_ignore_ascii_case("og:image") || n.eq_ignore_ascii_case("twitter:image"))
        })
        .filter_map(|(a, _)| content(a))
        .find(|u| ext_of(u) == "gif")
    })
}

static FULL_URLS: LazyLock<tokio::sync::Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);

/// For an item that only knows a small picture, look on its own page for the
/// big one. Anything going wrong leaves the item as it was.
pub async fn with_full(http: &reqwest::Client, item: &Item) -> Item {
    let mut item = item.clone();
    if !item.resolve_full {
        return item;
    }
    let mut known = FULL_URLS.lock().await;
    if !known.contains_key(&item.id) {
        let found = async {
            let url = Url::parse(&item.page_url).ok()?;
            if !page_reading_allowed(http, &url).await {
                return None;
            }
            let resp = http.get(url).timeout(Duration::from_secs(15)).send().await.ok()?;
            let base = resp.url().clone();
            let bytes = resp.error_for_status().ok()?.bytes().await.ok()?;
            (bytes.len() <= MAX_BODY).then(|| find_full(&String::from_utf8_lossy(&bytes), &base, item.is_animated())).flatten()
        };
        let full = found.await.unwrap_or_else(|| item.full_url.clone());
        known.insert(item.id.clone(), full);
    }
    item.full_url = known[&item.id].clone();
    item
}

// ---- robots.txt ----

fn pattern_matches(pattern: &str, path: &str) -> bool {
    let (pattern, anchored) = match pattern.strip_suffix('$') {
        Some(p) => (p, true),
        None => (pattern, false),
    };
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    if !path.starts_with(first) {
        return false;
    }
    let mut rest = &path[first.len()..];
    for part in parts {
        match rest.find(part) {
            Some(i) => rest = &rest[i + part.len()..],
            None => return false,
        }
    }
    !anchored || rest.is_empty() || pattern.ends_with('*')
}

/// Does this robots.txt let a general program read `path`? The longest matching rule wins.
pub fn robots_allow(robots: &str, path: &str) -> bool {
    let (mut applies, mut in_agents) = (false, false);
    let mut verdict: (usize, bool) = (0, true);
    for line in robots.lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        let Some((field, value)) = line.split_once(':') else { continue };
        let (field, value) = (field.trim().to_lowercase(), value.trim());
        match field.as_str() {
            "user-agent" => {
                let ours = value == "*" || value.to_lowercase().contains("freepaper");
                applies = if in_agents { applies || ours } else { ours };
                in_agents = true;
            }
            "allow" | "disallow" => {
                in_agents = false;
                let allow = field == "allow";
                if applies && !value.is_empty() && pattern_matches(value, path) {
                    let len = value.len();
                    if len > verdict.0 || (len == verdict.0 && allow) {
                        verdict = (len, allow);
                    }
                }
            }
            _ => in_agents = false,
        }
    }
    verdict.1
}

static ROBOTS: LazyLock<tokio::sync::Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);

async fn page_reading_allowed(http: &reqwest::Client, url: &Url) -> bool {
    let origin = url.origin().ascii_serialization();
    let mut cache = ROBOTS.lock().await;
    if !cache.contains_key(&origin) {
        let fetched = async {
            let resp = http.get(format!("{origin}/robots.txt")).timeout(Duration::from_secs(8)).send().await.ok()?;
            // no robots.txt means no restrictions
            if !resp.status().is_success() {
                return Some(String::new());
            }
            resp.text().await.ok()
        };
        cache.insert(origin.clone(), fetched.await.unwrap_or_default());
    }
    let path = match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_string(),
    };
    robots_allow(&cache[&origin], &path)
}

// ---- fetching ----

/// What an address turned out to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Api,
    WebPage,
}

/// Everything found at the address for this search, pictures and animated alike.
pub async fn fetch(http: &reqwest::Client, src: &CustomSource, text: &str, page: u32) -> Result<(Vec<Item>, Shape)> {
    let url = build_url(src, text, page)?;
    let may_read_pages = page_reading_allowed(http, &url).await;
    let mut req = http.get(url.clone()).header(
        reqwest::header::ACCEPT,
        if may_read_pages && !src.api { "text/html, application/json;q=0.9, */*;q=0.5" } else { "application/json" },
    );
    let key = src.key.trim();
    if !key.is_empty() && !src.url.contains("{key}") {
        req = req.header(reqwest::header::AUTHORIZATION, key);
    }
    let resp = super::check(req.send().await?).await?;
    let base = resp.url().clone();
    let bytes = resp.bytes().await?;
    if bytes.len() > MAX_BODY {
        bail!("the reply is too big to be a list of wallpapers");
    }
    if let Ok(json) = serde_json::from_slice::<Value>(&bytes) {
        return Ok((from_json(&json, &src.name), Shape::Api));
    }
    if src.api {
        bail!("that address didn't answer like an API (no JSON came back) — if it is an ordinary page, put it in the Website field");
    }
    if !may_read_pages {
        bail!("this site asks programs not to read that page (robots.txt) — look for an API address the site offers instead");
    }
    let html = String::from_utf8_lossy(&bytes);
    if html.contains("cf-challenge") || html.contains("Just a moment...") {
        bail!("this site only lets browsers in (bot check), so it can't be added");
    }
    Ok((from_html(&html, &base, &src.name), Shape::WebPage))
}

/// What one source's page adds to a search: its pictures when Pictures are
/// browsed, its animated wallpapers when those are, all of it for Everything.
fn for_mode(items: Vec<Item>, videos: bool, everything: bool) -> Vec<Item> {
    if everything {
        return items;
    }
    items.into_iter().filter(|i| i.is_animated() == videos).collect()
}

/// How many Own sources had animated wallpapers but no pictures to show on the
/// last Pictures search — Browse says so, or such a source would just look empty.
pub static ONLY_ANIMATED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// One page from every added source, mixed together.
pub async fn search(http: &reqwest::Client, list: &[CustomSource], q: &Query) -> Result<Page> {
    let mut jobs = Vec::new();
    for src in list {
        if q.page > 1 && !src.url.contains("{page}") {
            continue; // a single page: nothing more to load
        }
        let (http, src, text, page) = (http.clone(), src.clone(), q.text.clone(), q.page);
        jobs.push(tokio::spawn(async move {
            let result = fetch(&http, &src, &text, page).await;
            (src, result)
        }));
    }
    let (mut lists, mut errors, mut has_more) = (Vec::new(), Vec::new(), false);
    let mut only_animated = 0;
    for job in jobs {
        let (src, result) = job.await?;
        match result {
            Ok((items, _)) => {
                has_more |= src.url.contains("{page}") && !items.is_empty();
                let moving = items.iter().filter(|i| i.is_animated()).count();
                // mostly animated: a GIF page, whose few stills are logos and buttons
                if !q.videos && !q.everything && moving * 2 > items.len() {
                    only_animated += 1;
                    lists.push(Vec::new());
                } else {
                    lists.push(for_mode(items, q.videos, q.everything));
                }
            }
            Err(e) => errors.push(format!("{}: {e:#}", src.name)),
        }
    }
    if q.page <= 1 {
        ONLY_ANIMATED.store(only_animated, std::sync::atomic::Ordering::Relaxed);
    }
    if lists.is_empty() && !errors.is_empty() {
        bail!("{}", errors.join("; "));
    }
    // take turns so one big source doesn't bury the others
    let mut items = Vec::new();
    let longest = lists.iter().map(Vec::len).max().unwrap_or(0);
    let mut lists: Vec<_> = lists.into_iter().map(|l| l.into_iter()).collect();
    for _ in 0..longest {
        items.extend(lists.iter_mut().filter_map(Iterator::next));
    }
    Ok(Page { items, has_more, total: None, cursor: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(url: &str, key: &str) -> CustomSource {
        CustomSource { name: "Mine".into(), url: url.into(), key: key.into(), api: false }
    }

    #[test]
    fn addresses() {
        let s = src("https://api.example.com/search?q={query}&page={page}&key={key}", "a b");
        assert_eq!(
            build_url(&s, " red cars ", 3).unwrap().as_str(),
            "https://api.example.com/search?q=red%20cars&page=3&key=a%20b"
        );
        assert!(build_url(&src("ftp://x.org/a", ""), "", 1).is_err());
        assert!(build_url(&src("not an address", ""), "", 1).is_err());
        assert_eq!(default_name("https://api.example.com/v1?q={query}"), "example.com");
        assert_eq!(id_for("https://a/b.jpg"), id_for("https://a/b.jpg"));
    }

    #[test]
    fn json_photo_api() {
        let body: Value = serde_json::from_str(
            r#"{"total":2,"photos":[
              {"id":1,"width":4000,"height":3000,"url":"https://site.com/photo/1/","alt":"Red car",
               "photographer_url":"https://site.com/@amy",
               "user":{"profile_image":"https://img.site.com/u/amy.jpg"},
               "src":{"original":"https://img.site.com/1.jpeg","medium":"https://img.site.com/1.jpeg?h=350","tiny":"https://img.site.com/1.jpeg?h=100"}},
              {"id":2,"resolution":"1920x1080","path":"https://w.site.cc/full/2.png",
               "thumbs":{"small":"https://th.site.cc/small/2.jpg"}}],
             "ads":[{"logo":"https://site.com/logo.png"}]}"#,
        )
        .unwrap();
        let items = from_json(&body, "Mine");
        assert_eq!(items.len(), 2);
        let a = &items[0];
        assert_eq!(a.full_url, "https://img.site.com/1.jpeg");
        assert_eq!(a.thumb_url, "https://img.site.com/1.jpeg?h=350");
        assert_eq!((a.width, a.height, a.category.as_str()), (4000, 3000, "Red car"));
        assert_eq!(a.page_url, "https://site.com/photo/1/");
        let b = &items[1];
        assert_eq!((b.full_url.as_str(), b.thumb_url.as_str()), ("https://w.site.cc/full/2.png", "https://th.site.cc/small/2.jpg"));
        assert_eq!((b.width, b.height), (1920, 1080));
    }

    #[test]
    fn json_gif_api_and_bare_list() {
        let body: Value = serde_json::from_str(
            r#"{"data":[{"title":"Rain","images":{
                 "original":{"url":"https://m.site.com/a.gif","mp4":"https://m.site.com/a.mp4"},
                 "480w_still":{"url":"https://m.site.com/a_s.jpg"}}},
               {"title":"No still","images":{"original":{"mp4":"https://m.site.com/b.mp4"}}}]}"#,
        )
        .unwrap();
        let items = from_json(&body, "Mine");
        assert_eq!(items.len(), 1, "a video with no still picture can't be shown");
        assert_eq!((items[0].full_url.as_str(), items[0].thumb_url.as_str()), ("https://m.site.com/a.mp4", "https://m.site.com/a_s.jpg"));
        assert!(items[0].is_animated());

        let list: Value = serde_json::from_str(r#"[{"image":"https://cdn.site.com/render?id=7"},{"note":"nothing here"}]"#).unwrap();
        let items = from_json(&list, "Mine");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].thumb_url, "https://cdn.site.com/render?id=7");
    }

    #[test]
    fn web_page() {
        let base = Url::parse("https://site.com/gallery/cars/").unwrap();
        let html = r#"<img src="/static/logo.png" alt="Site">
          <a href="/full/one.jpg" class="x"><div><img src="/thumb/one.jpg" alt="One"></div></a>
          <a href="/w/two"><img src="/thumb/two.jpg" srcset="/thumb/two.jpg 1x, /thumb/two-big.jpg 2x"></a>
          <a href="https://elsewhere.org/x"><img src="/thumb/one.jpg"></a>
          <img data-src="two-400.webp" srcset="two-400.webp 400w, two-1600.webp 1600w" alt="Two &amp; more">
          <img src="/small.png" width="32" height="32">
          <img src="data:image/gif;base64,AAAA">
          <video poster="/stills/clip.jpg" loop><source src="/clips/clip.mp4" type="video/mp4"></video>
          <video><source src="/clips/noposter.mp4"></video>"#;
        let items = from_html(html, &base, "Mine");
        let got: Vec<(&str, &str)> = items.iter().map(|i| (i.full_url.as_str(), i.thumb_url.as_str())).collect();
        assert_eq!(
            got,
            [
                ("https://site.com/clips/clip.mp4", "https://site.com/stills/clip.jpg"),
                ("https://site.com/full/one.jpg", "https://site.com/thumb/one.jpg"),
                ("https://site.com/thumb/two-big.jpg", "https://site.com/thumb/two.jpg"),
                ("https://site.com/gallery/cars/two-1600.webp", "https://site.com/gallery/cars/two-400.webp"),
            ]
        );
        assert!(items[0].is_animated() && !items[1].is_animated());
        assert_eq!(items[1].category, "One");
        assert!(items[2].resolve_full && items[2].page_url == "https://site.com/w/two" && !items[1].resolve_full);

        let detail = r#"<meta property="og:image" content="/social/two.jpg"><img id="wallpaper" src="/full/two.png">"#;
        assert_eq!(find_full(detail, &base, false).as_deref(), Some("https://site.com/full/two.png"));
        let detail = r#"<img src="/x.jpg"><meta content="/social/two.jpg" property="og:image">"#;
        assert_eq!(find_full(detail, &base, false).as_deref(), Some("https://site.com/social/two.jpg"));
        assert_eq!(find_full("<p>nothing</p>", &base, false), None);
    }

    #[test]
    fn gif_sites() {
        let it = |url: &str| Item { full_url: url.into(), ..Item::default() };
        let names = |v: Vec<Item>| v.into_iter().map(|i| i.full_url).collect::<Vec<_>>();
        // each kind shows only its own; Everything shows all
        let gif_site = || vec![it("a.gif"), it("logo.png"), it("b.mp4")];
        assert_eq!(names(for_mode(gif_site(), false, false)), ["logo.png"]);
        assert_eq!(names(for_mode(gif_site(), true, false)), ["a.gif", "b.mp4"]);
        // a picture site keeps the two kinds apart
        let mixed = || vec![it("a.jpg"), it("b.jpg"), it("c.gif")];
        assert_eq!(names(for_mode(mixed(), false, false)), ["a.jpg", "b.jpg"]);
        assert_eq!(names(for_mode(mixed(), false, true)), ["a.jpg", "b.jpg", "c.gif"]);
        assert_eq!(names(for_mode(mixed(), true, false)), ["c.gif"]);

        // opening a GIF: the page's video, else its GIF, never its still share picture
        let base = Url::parse("https://site.com/gifs/1").unwrap();
        let page = r#"<meta property="og:image" content="/m/1.webp"><meta property="og:image" content="/m/1.gif">
            <meta property="og:video" content="/m/1.mp4">"#;
        assert_eq!(find_full(page, &base, true).as_deref(), Some("https://site.com/m/1.mp4"));
        assert_eq!(find_full(page, &base, false).as_deref(), Some("https://site.com/m/1.webp"));
        let no_video = r#"<meta property="og:image" content="/m/1.png"><meta name="twitter:image" content="/m/1.gif">"#;
        assert_eq!(find_full(no_video, &base, true).as_deref(), Some("https://site.com/m/1.gif"));
        assert_eq!(find_full(r#"<meta property="og:image" content="/m/1.png">"#, &base, true), None);
    }

    #[test]
    fn robots() {
        let txt = "User-agent: Googlebot\nDisallow: /\n\nUser-agent: *\nDisallow: /search\nDisallow: /*?do=download\nAllow: /search/help\nDisallow: /private/*.json$\n";
        assert!(robots_allow(txt, "/gallery/cars/"));
        assert!(!robots_allow(txt, "/search?q=cars"));
        assert!(robots_allow(txt, "/search/help"));
        assert!(!robots_allow(txt, "/index.php?do=download"));
        assert!(!robots_allow(txt, "/private/a/b.json") && robots_allow(txt, "/private/a/b.json2"));
        assert!(!robots_allow("User-agent: *\nDisallow: /\n", "/anything"));
        assert!(robots_allow("", "/anything") && robots_allow("User-agent: *\nDisallow:\n", "/x"));
        assert!(!robots_allow("User-agent: a\nUser-agent: *\nDisallow: /x\n", "/x/y"));
    }

    /// Dev aid: `FREEPAPER_PROBE=<address> cargo test live_probe -- --ignored --nocapture`
    /// prints what a source at that address would show.
    #[tokio::test]
    #[ignore = "hits the site named in FREEPAPER_PROBE"]
    async fn live_probe() {
        let Ok(address) = std::env::var("FREEPAPER_PROBE") else { return };
        let http = crate::net::client().unwrap();
        match fetch(&http, &src(&address, ""), "wallpaper", 1).await {
            Ok((items, shape)) => {
                let moving = items.iter().filter(|i| i.is_animated()).count();
                println!("{address}: {shape:?}, {} items, {moving} animated", items.len());
                for i in items.iter().take(4) {
                    println!("  full {}\n  thumb {}\n  detail {} {}", i.full_url, i.thumb_url, i.resolve_full, i.page_url);
                }
                if let Some(first) = items.iter().find(|i| i.resolve_full) {
                    println!("  opened: {}", with_full(&http, first).await.full_url);
                }
            }
            Err(e) => println!("{address}: {e:#}"),
        }
    }

    #[tokio::test]
    #[ignore = "hits live sites"]
    async fn live_api_and_page() {
        let http = crate::net::client().unwrap();
        let mut api = src("https://wallhaven.cc/api/v1/search?q={query}&page={page}", "");
        api.api = true;
        let mut wrong = src("https://wallhaven.cc/toplist", "");
        wrong.api = true;
        assert!(fetch(&http, &wrong, "", 1).await.is_err());
        let (items, shape) = fetch(&http, &api, "forest", 1).await.unwrap();
        println!("api: {} items, first {} thumb {}", items.len(), items[0].full_url, items[0].thumb_url);
        assert_eq!(shape, Shape::Api);
        assert!(items.len() > 10);

        let page = src("https://wallhaven.cc/toplist?page={page}", "");
        let (items, shape) = fetch(&http, &page, "", 1).await.unwrap();
        println!("page: {} items, first {} thumb {} detail {}", items.len(), items[0].full_url, items[0].thumb_url, items[0].page_url);
        assert_eq!(shape, Shape::WebPage);
        assert!(items.len() > 10 && items[0].resolve_full);
        let full = with_full(&http, &items[0]).await;
        println!("full: {}", full.full_url);
        assert_ne!(full.full_url, items[0].full_url);
    }
}
