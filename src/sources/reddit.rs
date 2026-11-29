//! Reddit, using each person's own account via OAuth ("installed app" flow).
//!
//! Setup per person/device (free — no Reddit Premium involved):
//!   1. At https://www.reddit.com/prefs/apps create an app of type **installed app**
//!      with redirect URI `http://127.0.0.1:65010/callback`.
//!   2. Paste its client ID into FreePaper → Settings → Reddit, click "Log in".
//!   3. The browser shows Reddit's own consent page; FreePaper never sees the password.
//!      It receives a refresh token, stored only in this device's config file.

use std::collections::HashMap;
use std::hash::BuildHasher;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail};
use reqwest::header::{CONTENT_TYPE, USER_AGENT};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{Page, Query, Sorting};
use crate::model::Item;

pub const REDIRECT_PORT: u16 = 65010;
pub const REDIRECT_URI: &str = "http://127.0.0.1:65010/callback";
const SCOPES: &str = "identity read";
/// Reddit requires a descriptive, unique user agent.
const UA: &str = concat!("linux:FreePaper:v", env!("CARGO_PKG_VERSION"), " (personal wallpaper browser)");
const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

/// A logged-in Reddit session. Cheap to clone; clones share the access-token cache.
#[derive(Clone)]
pub struct Session {
    client_id: String,
    refresh_token: String,
    subreddits: Vec<String>,
    token: Arc<tokio::sync::Mutex<Option<(String, Instant)>>>,
}

impl Session {
    pub fn new(client_id: String, refresh_token: String, subreddits: Vec<String>) -> Self {
        Session { client_id, refresh_token, subreddits, token: Arc::default() }
    }

    async fn access_token(&self, http: &reqwest::Client) -> Result<String> {
        let mut cached = self.token.lock().await;
        if let Some((token, expires)) = &*cached
            && Instant::now() < *expires
        {
            return Ok(token.clone());
        }
        let tok = token_request(
            http,
            &self.client_id,
            &[("grant_type", "refresh_token"), ("refresh_token", &self.refresh_token)],
        )
        .await
        .context("Reddit session expired — log in again in Settings")?;
        let expires = Instant::now() + Duration::from_secs(tok.expires_in.saturating_sub(60));
        *cached = Some((tok.access_token.clone(), expires));
        Ok(tok.access_token)
    }
}

/// Split "r/wallpaper, wallpapers EarthPorn" into valid subreddit names.
pub fn parse_subreddits(s: &str) -> Vec<String> {
    s.split([',', ' ', '\n', '+'])
        .map(|p| p.trim().trim_start_matches("/r/").trim_start_matches("r/"))
        .filter(|p| (2..=21).contains(&p.len()) && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .map(String::from)
        .collect()
}

#[derive(Deserialize)]
struct TokenResp {
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default = "default_expiry")]
    expires_in: u64,
    #[serde(default)]
    error: Option<String>,
}

fn default_expiry() -> u64 {
    3600
}

fn form_body(params: &[(&str, &str)]) -> Result<String> {
    // Url's query serializer is application/x-www-form-urlencoded.
    let url = reqwest::Url::parse_with_params("http://localhost/", params)?;
    Ok(url.query().unwrap_or_default().to_string())
}

async fn token_request(http: &reqwest::Client, client_id: &str, params: &[(&str, &str)]) -> Result<TokenResp> {
    let resp = http
        .post("https://www.reddit.com/api/v1/access_token")
        .basic_auth(client_id, Some(""))
        .header(USER_AGENT, UA)
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(form_body(params)?)
        .send()
        .await?;
    let status = resp.status();
    let tok: TokenResp = resp.json().await.with_context(|| format!("Reddit token request failed ({status})"))?;
    if let Some(err) = tok.error {
        bail!("Reddit refused the login: {err}");
    }
    if tok.access_token.is_empty() {
        bail!("Reddit returned no access token ({status})");
    }
    Ok(tok)
}

pub struct LoginResult {
    pub refresh_token: String,
    pub username: String,
}

pub fn authorize_url(client_id: &str, state: &str) -> Result<reqwest::Url> {
    Ok(reqwest::Url::parse_with_params(
        "https://www.reddit.com/api/v1/authorize",
        &[
            ("client_id", client_id),
            ("response_type", "code"),
            ("state", state),
            ("redirect_uri", REDIRECT_URI),
            ("duration", "permanent"),
            ("scope", SCOPES),
        ],
    )?)
}

fn random_state() -> String {
    let a = std::collections::hash_map::RandomState::new().hash_one(SystemTime::now());
    let b = std::collections::hash_map::RandomState::new().hash_one(std::process::id());
    format!("{a:016x}{b:016x}")
}

/// Full login: listen on localhost, open the consent page, wait for the redirect,
/// exchange the code for tokens.
pub async fn login(http: &reqwest::Client, client_id: &str) -> Result<LoginResult> {
    let state = random_state();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", REDIRECT_PORT))
        .await
        .with_context(|| format!("port {REDIRECT_PORT} is busy — is another login running?"))?;
    crate::open_url(authorize_url(client_id, &state)?.as_str())?;

    let code = tokio::time::timeout(LOGIN_TIMEOUT, accept_code(&listener, &state))
        .await
        .context("timed out waiting for Reddit login")??;
    let tok = token_request(
        http,
        client_id,
        &[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", REDIRECT_URI)],
    )
    .await?;
    let refresh_token = tok.refresh_token.context("Reddit returned no refresh token")?;
    let username = whoami(http, &tok.access_token).await.unwrap_or_default();
    Ok(LoginResult { refresh_token, username })
}

async fn accept_code(listener: &tokio::net::TcpListener, state: &str) -> Result<String> {
    loop {
        let (mut sock, _) = listener.accept().await?;
        let mut buf = vec![0u8; 8192];
        let n = sock.read(&mut buf).await?;
        let request = String::from_utf8_lossy(&buf[..n]);
        let path = request.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
        if !path.starts_with("/callback") {
            respond(&mut sock, 404, "Not found").await;
            continue; // e.g. the browser asking for /favicon.ico
        }
        let url = reqwest::Url::parse(&format!("http://localhost{path}"))?;
        let params: HashMap<String, String> = url.query_pairs().into_owned().collect();

        let result = if params.get("state").map(String::as_str) != Some(state) {
            Err("Login state didn't match — please try again from FreePaper.".to_string())
        } else if let Some(err) = params.get("error") {
            Err(if err == "access_denied" { "You declined access.".into() } else { format!("Reddit error: {err}") })
        } else if let Some(code) = params.get("code") {
            Ok(code.clone())
        } else {
            Err("Reddit didn't send a login code.".into())
        };
        match result {
            Ok(code) => {
                respond(&mut sock, 200, "Logged in to Reddit ✓ — you can close this tab and return to FreePaper.").await;
                return Ok(code);
            }
            Err(msg) => {
                respond(&mut sock, 400, &msg).await;
                bail!(msg);
            }
        }
    }
}

async fn respond(sock: &mut tokio::net::TcpStream, status: u16, message: &str) {
    let body = format!(
        "<!doctype html><meta charset=utf-8><title>FreePaper</title>\
         <body style=\"font:18px system-ui;display:grid;place-items:center;height:90vh;background:#1b1b1f;color:#eee\">\
         <p>{}</p></body>",
        message.replace('<', "&lt;")
    );
    let reply = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = sock.write_all(reply.as_bytes()).await;
    let _ = sock.shutdown().await;
}

async fn whoami(http: &reqwest::Client, access_token: &str) -> Result<String> {
    #[derive(Deserialize)]
    struct Me {
        name: String,
    }
    let resp = http
        .get("https://oauth.reddit.com/api/v1/me")
        .bearer_auth(access_token)
        .header(USER_AGENT, UA)
        .send()
        .await?;
    Ok(super::check(resp).await?.json::<Me>().await?.name)
}

// ---- listings ----

#[derive(Deserialize)]
struct Listing {
    data: ListingData,
}

#[derive(Deserialize)]
struct ListingData {
    #[serde(default)]
    after: Option<String>,
    children: Vec<Child>,
}

#[derive(Deserialize)]
struct Child {
    data: Post,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Post {
    id: String,
    title: String,
    permalink: String,
    url: String,
    subreddit: String,
    author: String,
    over_18: bool,
    is_gallery: bool,
    preview: Option<Preview>,
    media_metadata: Option<HashMap<String, Media>>,
    gallery_data: Option<Gallery>,
}

#[derive(Deserialize)]
struct Preview {
    images: Vec<PreviewImage>,
}

#[derive(Deserialize)]
struct PreviewImage {
    source: Res,
    #[serde(default)]
    resolutions: Vec<Res>,
}

#[derive(Deserialize)]
struct Res {
    url: String,
    width: u32,
    height: u32,
}

#[derive(Deserialize)]
struct Media {
    #[serde(default)]
    status: String,
    #[serde(default)]
    s: Option<MediaRes>,
    #[serde(default)]
    p: Vec<MediaRes>,
}

#[derive(Deserialize)]
struct MediaRes {
    #[serde(default)]
    u: Option<String>,
    x: u32,
    y: u32,
}

#[derive(Deserialize)]
struct Gallery {
    items: Vec<GalleryItem>,
}

#[derive(Deserialize)]
struct GalleryItem {
    media_id: String,
}

fn is_image_url(url: &str) -> bool {
    let path = url.split('?').next().unwrap_or(url).to_ascii_lowercase();
    path.starts_with("https://i.redd.it/")
        || [".jpg", ".jpeg", ".png", ".webp"].iter().any(|e| path.ends_with(e))
}

/// One wallpaper per post: direct image posts and the first image of galleries.
/// Skips NSFW, videos, link posts and portrait (phone) images.
fn post_to_item(p: Post, allow_nsfw: bool) -> Option<Item> {
    if p.over_18 && !allow_nsfw {
        return None;
    }
    let (full_url, width, height, thumb_url, preview_url) = if p.is_gallery {
        let first = p.gallery_data.as_ref()?.items.first()?;
        let media = p.media_metadata.as_ref()?.get(&first.media_id)?;
        if media.status != "valid" {
            return None;
        }
        let s = media.s.as_ref()?;
        let thumb = media.p.iter().find(|r| r.x >= 400).or(media.p.last()).and_then(|r| r.u.clone());
        let medium = media.p.iter().rev().find(|r| r.x <= 1920).and_then(|r| r.u.clone());
        (s.u.clone()?, s.x, s.y, thumb, medium)
    } else {
        if !is_image_url(&p.url) {
            return None;
        }
        let img = p.preview.as_ref().and_then(|pr| pr.images.first());
        let (w, h) = img.map(|i| (i.source.width, i.source.height)).unwrap_or((0, 0));
        let thumb = img.and_then(|i| i.resolutions.iter().find(|r| r.width >= 400).or(i.resolutions.last()).map(|r| r.url.clone()));
        let medium = img.and_then(|i| i.resolutions.iter().rev().find(|r| r.width <= 1920).map(|r| r.url.clone()));
        (p.url.clone(), w, h, thumb, medium)
    };
    if width > 0 && height > width {
        return None; // portrait — phone wallpaper
    }
    Some(Item {
        id: format!("reddit-{}", p.id),
        source: "reddit".into(),
        page_url: format!("https://www.reddit.com{}", p.permalink),
        thumb_url: thumb_url.unwrap_or_else(|| full_url.clone()),
        preview_url: preview_url.unwrap_or_default(),
        full_url,
        width,
        height,
        category: format!("r/{}", p.subreddit),
        credit: format!("“{}” — u/{}", p.title.chars().take(80).collect::<String>(), p.author),
        ..Item::default()
    })
}

pub async fn search(http: &reqwest::Client, session: &Session, q: &Query) -> Result<Page> {
    if session.subreddits.is_empty() {
        bail!("no subreddits chosen — add some in Settings");
    }
    let token = session.access_token(http).await?;
    let subs = session.subreddits.join("+");
    let (sort, range) = match q.sorting {
        Sorting::Latest | Sorting::Relevance | Sorting::Random => ("new", None),
        Sorting::TopMonth => ("top", Some("month")),
        Sorting::TopYear => ("top", Some("year")),
        Sorting::Views | Sorting::Favorites => ("top", Some("all")),
        Sorting::Hot => ("hot", None),
    };
    let mut params: Vec<(&str, String)> = vec![("limit", "50".into()), ("raw_json", "1".into())];
    if let Some(after) = &q.cursor {
        params.push(("after", after.clone()));
    }
    if let Some(t) = range {
        params.push(("t", t.into()));
    }
    let text = q.text.trim();
    let base = if text.is_empty() {
        format!("https://oauth.reddit.com/r/{subs}/{sort}")
    } else {
        params.push(("q", text.into()));
        params.push(("restrict_sr", "1".into()));
        params.push(("sort", sort.into()));
        format!("https://oauth.reddit.com/r/{subs}/search")
    };
    let url = reqwest::Url::parse_with_params(&base, &params)?;
    let resp = http.get(url).bearer_auth(token).header(USER_AGENT, UA).send().await?;
    let listing: Listing = super::check(resp).await?.json().await?;
    let items = listing.data.children.into_iter().filter_map(|c| post_to_item(c.data, q.nsfw)).collect();
    Ok(Page {
        has_more: listing.data.after.is_some(),
        cursor: listing.data.after,
        total: None,
        items,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subreddit_parsing() {
        assert_eq!(
            parse_subreddits("r/wallpaper, wallpapers  /r/EarthPorn x bad-name"),
            ["wallpaper", "wallpapers", "EarthPorn"]
        );
    }

    #[test]
    fn auth_url_has_redirect_and_scopes() {
        let u = authorize_url("abc", "st").unwrap().to_string();
        assert!(u.contains("client_id=abc"));
        assert!(u.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A65010%2Fcallback"));
        assert!(u.contains("duration=permanent"));
        assert!(u.contains("scope=identity+read"));
    }

    #[test]
    fn posts_become_items() {
        let json = r#"{"data":{"after":"t3_x","children":[
          {"data":{"id":"a","title":"Peaks","permalink":"/r/wallpaper/comments/a/","url":"https://i.redd.it/a.jpg",
            "subreddit":"wallpaper","author":"me","over_18":false,
            "preview":{"images":[{"source":{"url":"https://preview.redd.it/a.jpg?s=1","width":3840,"height":2160},
              "resolutions":[{"url":"https://preview.redd.it/a.jpg?w=320","width":320,"height":180},
                             {"url":"https://preview.redd.it/a.jpg?w=640","width":640,"height":360}]}]}}},
          {"data":{"id":"b","title":"nsfw","permalink":"/b","url":"https://i.redd.it/b.jpg","over_18":true}},
          {"data":{"id":"c","title":"phone","permalink":"/c","url":"https://i.redd.it/c.jpg",
            "preview":{"images":[{"source":{"url":"x","width":1080,"height":2400},"resolutions":[]}]}}},
          {"data":{"id":"d","title":"link","permalink":"/d","url":"https://example.com/article"}},
          {"data":{"id":"e","title":"gal","permalink":"/e","is_gallery":true,
            "gallery_data":{"items":[{"media_id":"m1"}]},
            "media_metadata":{"m1":{"status":"valid","s":{"u":"https://preview.redd.it/m1.png?s=1","x":2560,"y":1440},
              "p":[{"u":"https://preview.redd.it/m1.png?w=640","x":640,"y":360}]}}}}
        ]}}"#;
        let listing: Listing = serde_json::from_str(json).unwrap();
        let items: Vec<Item> = listing.data.children.into_iter().filter_map(|c| post_to_item(c.data, false)).collect();
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["reddit-a", "reddit-e"]);
        assert_eq!(items[0].thumb_url, "https://preview.redd.it/a.jpg?w=640");
        assert_eq!((items[0].width, items[0].height), (3840, 2160));
        assert_eq!(items[1].full_url, "https://preview.redd.it/m1.png?s=1");
        assert_eq!(items[0].preview_url, "https://preview.redd.it/a.jpg?w=640");
    }
}
