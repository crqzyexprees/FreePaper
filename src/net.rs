use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::io::AsyncWriteExt;

pub fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(concat!("FreePaper/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .build()?)
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Download `url` to `dest` unless it already exists. Writes to a temp file and
/// renames, so a half-finished download never looks like a cached file.
/// `progress` receives 0.0..=1.0 when the server sends a Content-Length.
pub async fn download(
    http: &reqwest::Client,
    url: &str,
    dest: &Path,
    mut progress: impl FnMut(f32),
) -> Result<()> {
    if tokio::fs::try_exists(dest).await.unwrap_or(false) {
        crate::cache::touch(dest); // in use: among the last the cache limit deletes
        progress(1.0);
        return Ok(());
    }
    // Files the person added from disk: just copy into the cache.
    if let Some(local) = url.strip_prefix("file://") {
        tokio::fs::copy(local, dest).await.with_context(|| format!("reading {local}"))?;
        progress(1.0);
        return Ok(());
    }
    let mut resp = http
        .get(url)
        .send()
        .await
        .with_context(|| format!("requesting {url}"))?
        .error_for_status()?;
    let total = resp.content_length().filter(|&n| n > 0);

    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = dest.with_extension(format!("part{}-{n}", std::process::id()));
    let result = async {
        let mut file = tokio::fs::File::create(&tmp).await?;
        let mut got: u64 = 0;
        while let Some(chunk) = resp.chunk().await? {
            file.write_all(&chunk).await?;
            got += chunk.len() as u64;
            if let Some(total) = total {
                progress((got as f32 / total as f32).min(1.0));
            }
        }
        file.flush().await?;
        drop(file);
        tokio::fs::rename(&tmp, dest).await?;
        anyhow::Ok(())
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&tmp).await;
    }
    result
}

/// Download only the first `max` bytes of `url` to `dest` (unless it exists).
/// Enough to show a GIF's first frame without fetching the whole animation.
/// Asks the server for just that range and stops reading if it sends more anyway.
pub async fn download_start(http: &reqwest::Client, url: &str, dest: &Path, max: usize) -> Result<()> {
    if tokio::fs::try_exists(dest).await.unwrap_or(false) {
        crate::cache::touch(dest);
        return Ok(());
    }
    let mut resp = http
        .get(url)
        .header(reqwest::header::RANGE, format!("bytes=0-{}", max - 1))
        .send()
        .await
        .with_context(|| format!("requesting {url}"))?
        .error_for_status()?;
    let mut bytes = Vec::new();
    while bytes.len() < max
        && let Some(chunk) = resp.chunk().await?
    {
        bytes.extend_from_slice(&chunk);
    }
    bytes.truncate(max);
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = dest.with_extension(format!("part{}-{n}", std::process::id()));
    tokio::fs::write(&tmp, &bytes).await?;
    tokio::fs::rename(&tmp, dest).await?;
    Ok(())
}
