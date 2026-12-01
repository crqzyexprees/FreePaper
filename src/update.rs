//! A look at FreePaper's GitHub releases when the app starts, to say when a
//! newer version is out. It only reads one public address and tells the
//! person; it never downloads or installs anything. Can be switched off in
//! Settings.

use anyhow::Result;

const LATEST: &str = "https://api.github.com/repos/crqzyexprees/FreePaper/releases/latest";
pub const RELEASES_PAGE: &str = "https://github.com/crqzyexprees/FreePaper/releases/latest";

/// "v0.2.10" → [0, 2, 10]
fn parse(version: &str) -> Option<Vec<u32>> {
    let parts: Option<Vec<u32>> = version.trim().trim_start_matches('v').split('.').map(|p| p.parse().ok()).collect();
    parts.filter(|p| !p.is_empty())
}

/// Is `latest` a later version than `mine`?
pub fn newer(latest: &str, mine: &str) -> bool {
    match (parse(latest), parse(mine)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// The newest released version, if it is later than this one.
pub async fn check(http: &reqwest::Client) -> Result<Option<String>> {
    let reply: serde_json::Value = http
        .get(LATEST)
        .header("Accept", "application/vnd.github+json")
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let tag = reply.get("tag_name").and_then(|t| t.as_str()).unwrap_or_default().trim_start_matches('v').to_string();
    Ok(newer(&tag, env!("CARGO_PKG_VERSION")).then_some(tag))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number_not_by_text() {
        assert!(newer("v0.2.10", "0.2.9"));
        assert!(newer("0.3.0", "0.2.99") && newer("1.0", "0.9.9"));
        assert!(!newer("0.2.9", "0.2.9") && !newer("0.2.8", "0.2.9"));
        assert!(!newer("nightly", "0.2.9") && !newer("", "0.2.9"));
    }

    #[tokio::test]
    #[ignore = "asks GitHub"]
    async fn live_check() {
        let http = crate::net::client().unwrap();
        println!("newer than {}: {:?}", env!("CARGO_PKG_VERSION"), check(&http).await.unwrap());
    }
}
