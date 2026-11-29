//! Automatic wallpaper changes.
//!
//! The schedule lives in a systemd *user* timer that runs `FreePaper --next`,
//! so it keeps working when the window is closed and survives reboots. The
//! timer exists only while auto-change is switched on in Settings.

use std::collections::HashSet;
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::config::{Config, Pool};
use crate::model::{Item, url_ext};
use crate::paths::Paths;
use crate::sources::{self, Query, Sorting, SourceKind};
use crate::store::Store;
use crate::{net, plasma};

const UNIT: &str = "FreePaper-autochange";

/// Pseudo-random index in `0..n` (no need for a crypto RNG to pick a wallpaper).
pub fn random_index(n: usize) -> usize {
    let r = std::collections::hash_map::RandomState::new().hash_one(std::time::SystemTime::now());
    (r % n.max(1) as u64) as usize
}

/// Make sure the full-res file is in the wallpapers folder; returns its path.
pub async fn download_full(http: &reqwest::Client, paths: &Paths, item: &Item) -> Result<PathBuf> {
    let ext = url_ext(&item.full_url);
    let dest = paths.wallpapers.join(format!("{}.{ext}", item.id));
    if tokio::fs::try_exists(&dest).await.unwrap_or(false) {
        return Ok(dest);
    }
    let cached = paths.previews.join(format!("{}.{ext}", item.id));
    net::download(http, &item.full_url, &cached, |_| {}).await?;
    tokio::fs::copy(&cached, &dest).await?;
    Ok(dest)
}

/// Download (if needed) and set as wallpaper. Also does the Unsplash download ping.
pub async fn download_and_apply(
    http: &reqwest::Client,
    paths: &Paths,
    item: &Item,
    unsplash_key: Option<String>,
) -> Result<PathBuf> {
    let dest = download_full(http, paths, item).await?;
    plasma::apply_image(&dest).await?;
    if let (Some(url), Some(key)) = (&item.download_ping, unsplash_key)
        && item.source == "unsplash"
    {
        let _ = sources::unsplash::ping_download(http, &key, url).await;
    }
    Ok(dest)
}

/// Pick from favorites/downloads, avoiding recently applied ones when possible.
pub fn pick_local(store: &Store, pool: Pool) -> Result<Option<Item>> {
    let items = match pool {
        Pool::Favorites => store.favorites()?,
        Pool::Downloads => store.downloads()?,
        Pool::Sources => return Ok(None),
    };
    let recent: HashSet<String> = store.history()?.into_iter().take(items.len() / 2).map(|i| i.id).collect();
    let fresh: Vec<&Item> = items.iter().filter(|i| !recent.contains(&i.id)).collect();
    let choices = if fresh.is_empty() { items.iter().collect() } else { fresh };
    Ok(if choices.is_empty() { None } else { Some(choices[random_index(choices.len())].clone()) })
}

/// Fetch something new from one of the active sources.
pub async fn pick_remote(
    http: &reqwest::Client,
    config: &Config,
    reddit: Option<&sources::reddit::Session>,
    recent: &HashSet<String>,
) -> Result<Item> {
    let mut kinds: Vec<SourceKind> = config.active_sources().into_iter().filter(|k| k.uses_query()).collect();
    if kinds.is_empty() {
        bail!("no sites are switched on");
    }
    let mut errors = Vec::new();
    // Try sources in random order until one gives a wallpaper we haven't used.
    while !kinds.is_empty() {
        let kind = kinds.remove(random_index(kinds.len()));
        let q = Query {
            sorting: if kind == SourceKind::Wallhaven { Sorting::Random } else { Sorting::Latest },
            categories: [true, false, false],
            min_resolution: Some("1920x1080".into()),
            ..Query::default()
        };
        match sources::search(kind, http, &config.creds(kind, reddit), &q).await {
            Ok(page) => {
                let fresh: Vec<Item> = page
                    .items
                    .into_iter()
                    .filter(|i| !recent.contains(&i.id) && (i.width == 0 || i.width >= 1920))
                    .collect();
                if !fresh.is_empty() {
                    return Ok(fresh[random_index(fresh.len())].clone());
                }
            }
            Err(e) => errors.push(format!("{}: {e:#}", kind.name())),
        }
    }
    bail!("couldn't find a new wallpaper ({})", errors.join("; "))
}

/// `FreePaper --next`: headless, used by the systemd timer.
pub async fn run_next(paths: &Paths) -> Result<Item> {
    let config = Config::load(&paths.config);
    let store = Store::open(&paths.db)?;
    let http = net::client()?;
    let item = match config.auto.pool {
        Pool::Sources => {
            let recent: HashSet<String> = store.history()?.into_iter().take(200).map(|i| i.id).collect();
            let reddit = config.reddit_session();
            pick_remote(&http, &config, reddit.as_ref(), &recent).await?
        }
        pool => pick_local(&store, pool)?.context(match pool {
            Pool::Favorites => "no favorites yet — add some or pick another source for auto-change",
            _ => "no downloads yet — download some or pick another source for auto-change",
        })?,
    };
    let dest = download_and_apply(&http, paths, &item, config.key(SourceKind::Unsplash)).await?;
    store.add_history(&item)?;
    store.add_download(&item, &dest)?;
    Ok(item)
}

// ---- systemd user timer ----

fn unit_dir() -> Result<PathBuf> {
    Ok(dirs::config_dir().context("no XDG config dir")?.join("systemd/user"))
}

pub fn timer_units(exe: &Path, interval_minutes: u32) -> (String, String) {
    let service = format!(
        "[Unit]\nDescription=FreePaper: change the desktop wallpaper\nAfter=graphical-session.target\n\n\
         [Service]\nType=oneshot\nExecStart=\"{}\" --next\n",
        exe.display()
    );
    let timer = format!(
        "[Unit]\nDescription=FreePaper: change the wallpaper every {interval_minutes} min\n\n\
         [Timer]\nOnActiveSec={interval_minutes}min\nOnUnitActiveSec={interval_minutes}min\n\n\
         [Install]\nWantedBy=timers.target\n"
    );
    (service, timer)
}

/// The program the timer should run. Inside an AppImage, `current_exe` points into
/// a temporary mount that vanishes on exit, so use the .AppImage file itself.
fn executable() -> Result<PathBuf> {
    match std::env::var_os("APPIMAGE") {
        Some(appimage) if Path::new(&appimage).is_file() => Ok(PathBuf::from(appimage)),
        _ => Ok(std::env::current_exe()?),
    }
}

fn systemctl(args: &[&str]) -> Result<()> {
    let out = Command::new("systemctl").arg("--user").args(args).output().context("running systemctl")?;
    if !out.status.success() {
        bail!("systemctl {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

/// Install/refresh or remove the timer to match the config.
pub fn sync_timer(config: &Config) -> Result<()> {
    let dir = unit_dir()?;
    let service_path = dir.join(format!("{UNIT}.service"));
    let timer_path = dir.join(format!("{UNIT}.timer"));
    if config.auto.enabled {
        std::fs::create_dir_all(&dir)?;
        let exe = executable()?;
        let (service, timer) = timer_units(&exe, config.auto.interval_minutes);
        std::fs::write(&service_path, service)?;
        std::fs::write(&timer_path, timer)?;
        systemctl(&["daemon-reload"])?;
        // restart so a changed interval takes effect
        systemctl(&["enable", &format!("{UNIT}.timer")])?;
        systemctl(&["restart", &format!("{UNIT}.timer")])?;
    } else if timer_path.exists() {
        let _ = systemctl(&["disable", "--now", &format!("{UNIT}.timer")]);
        let _ = std::fs::remove_file(&timer_path);
        let _ = std::fs::remove_file(&service_path);
        systemctl(&["daemon-reload"])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_reference_exe_and_interval() {
        let (service, timer) = timer_units(Path::new("/opt/Free Paper/FreePaper"), 30);
        assert!(service.contains("ExecStart=\"/opt/Free Paper/FreePaper\" --next"));
        assert!(timer.contains("OnUnitActiveSec=30min"));
        assert!(timer.contains("WantedBy=timers.target"));
    }

    #[test]
    fn random_index_in_range() {
        for n in 1..20 {
            assert!(random_index(n) < n);
        }
        assert_eq!(random_index(0), 0);
    }
}
