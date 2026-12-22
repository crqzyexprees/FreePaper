//! The Rotation: cycling the desktop through a chosen set of wallpapers.
//!
//! The schedule lives in a systemd *user* timer that runs `FreePaper --next`,
//! so it keeps working when the window is closed and survives reboots. The
//! timer exists only while the Rotation is switched on (and not paused).

use std::hash::BuildHasher;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::config::{AutoConfig, Config, Pool};
use crate::model::{Item, url_ext};
use crate::paths::Paths;
use crate::sources::{self, SourceKind};
use crate::store::Store;
use crate::{net, plasma};

const UNIT: &str = "FreePaper-autochange";
/// Store keys remembering where the Rotation is up to.
const LAST: &str = "rotation.last";
const SHOWN: &str = "rotation.shown";

/// Pseudo-random index in `0..n` (no need for a crypto RNG to pick a wallpaper).
pub fn random_index(n: usize) -> usize {
    let r = std::collections::hash_map::RandomState::new().hash_one(std::time::SystemTime::now());
    (r % n.max(1) as u64) as usize
}

/// Make sure the full-res file is on disk; returns its path.
pub async fn download_full(http: &reqwest::Client, paths: &Paths, item: &Item) -> Result<PathBuf> {
    // Files added from the person's own disk are used where they are.
    if item.local_path().is_some() {
        return full_file(http, paths, item).await;
    }
    let found = full_file(http, paths, item).await?;
    let dest = paths.wallpapers.join(found.file_name().context("a file without a name")?);
    if found != dest {
        tokio::fs::copy(&found, &dest).await?;
    }
    Ok(dest)
}

/// The full-res file wherever it is: the person's own, the downloaded one, or
/// one fetched into the cache, which doesn't make it a Download.
async fn full_file(http: &reqwest::Client, paths: &Paths, item: &Item) -> Result<PathBuf> {
    if let Some(local) = item.local_path() {
        if !tokio::fs::try_exists(local).await.unwrap_or(false) {
            bail!("{} is no longer there", local.display());
        }
        return Ok(local.to_path_buf());
    }
    let item = &sources::custom::with_full(http, item).await;
    let name = format!("{}.{}", item.id, url_ext(&item.full_url));
    let dest = paths.wallpapers.join(&name);
    if tokio::fs::try_exists(&dest).await.unwrap_or(false) {
        return Ok(dest);
    }
    let cached = paths.previews.join(&name);
    net::download(http, &item.full_url, &cached, |_| {}).await?;
    Ok(cached)
}

/// Save a copy cut to a phone's or tablet's screen into `folder` (inside the
/// wallpapers folder). The desktop and Downloads stay as they are.
pub async fn save_copy(
    http: &reqwest::Client,
    paths: &Paths,
    item: &Item,
    unsplash_key: Option<String>,
    shown: plasma::Shown,
    folder: &str,
    name: &str,
) -> Result<PathBuf> {
    let full = full_file(http, paths, item).await?;
    let made = plasma::save_shaped(&full, &shown, &paths.wallpapers.join(folder), name).await?;
    if let (Some(url), Some(key)) = (&item.download_ping, unsplash_key)
        && item.source == "unsplash"
    {
        let _ = sources::unsplash::ping_download(http, &key, url).await;
    }
    Ok(made)
}

/// Download (if needed) and set as wallpaper. Also does the Unsplash download ping.
pub async fn download_and_apply(
    http: &reqwest::Client,
    paths: &Paths,
    item: &Item,
    unsplash_key: Option<String>,
    shown: plasma::Shown,
) -> Result<PathBuf> {
    let dest = download_full(http, paths, item).await?;
    // a part the person chose is cut out into a hidden folder beside the wallpapers
    plasma::apply_framed(&dest, &shown, &paths.wallpapers.join(".crops")).await?;
    if let (Some(url), Some(key)) = (&item.download_ping, unsplash_key)
        && item.source == "unsplash"
    {
        let _ = sources::unsplash::ping_download(http, &key, url).await;
    }
    Ok(dest)
}

// ---- the Rotation set and what comes next ----

/// The wallpapers the Rotation cycles through, in their natural order.
pub fn rotation_set(store: &Store, auto: &AutoConfig) -> Result<Vec<Item>> {
    match auto.pool {
        Pool::Favorites => store.favorites(),
        Pool::Downloads => store.downloads(),
        Pool::Collection => store.collection_items(auto.collection_id.context("no collection chosen")?),
        Pool::Unknown => Ok(Vec::new()),
    }
}

/// Collections go in the arranged order, looping.
fn next_in_order(ids: &[&str], last: Option<&str>) -> usize {
    match last.and_then(|l| ids.iter().position(|i| *i == l)) {
        Some(i) => (i + 1) % ids.len(),
        None => 0,
    }
}

/// Favorites/Downloads go at random, showing every wallpaper once before any repeats.
/// Returns the index and the updated "already shown" list.
fn next_random(ids: &[&str], shown: &[String], last: Option<&str>, random: usize) -> (usize, Vec<String>) {
    let mut shown: Vec<String> = shown.iter().filter(|s| ids.contains(&s.as_str())).cloned().collect();
    let mut fresh: Vec<usize> = (0..ids.len()).filter(|&i| !shown.iter().any(|s| s == ids[i])).collect();
    if fresh.is_empty() {
        // Everything has had its turn: start a new round, but not with the one on screen.
        shown.clear();
        fresh = (0..ids.len()).filter(|&i| ids.len() == 1 || Some(ids[i]) != last).collect();
    }
    let pick = fresh[random % fresh.len()];
    shown.push(ids[pick].to_string());
    (pick, shown)
}

/// Choose the next wallpaper and remember it. Animated entries are skipped when
/// the video wallpaper plugin is missing.
pub fn pick_next(store: &Store, auto: &AutoConfig, video_ok: bool) -> Result<Item> {
    let all = rotation_set(store, auto)?;
    let items: Vec<&Item> = all.iter().filter(|i| video_ok || !i.is_animated()).collect();
    if items.is_empty() {
        bail!(if all.is_empty() {
            "the Rotation set is empty"
        } else {
            "every wallpaper in the Rotation set is animated, and the video plugin is missing"
        });
    }
    let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
    let last = store.state(LAST);
    let pick = if auto.pool == Pool::Collection {
        next_in_order(&ids, last.as_deref())
    } else {
        let shown: Vec<String> = store.state(SHOWN).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let (pick, shown) = next_random(&ids, &shown, last.as_deref(), random_index(usize::MAX));
        store.set_state(SHOWN, &serde_json::to_string(&shown)?)?;
        pick
    };
    mark_shown(store, ids[pick])?;
    Ok(items[pick].clone())
}

/// The person applied a member by hand and kept the Rotation on: carry on from it.
pub fn mark_shown(store: &Store, id: &str) -> Result<()> {
    store.set_state(LAST, id)
}

/// Start the next Rotation from the beginning (a new set was chosen).
pub fn reset_progress(store: &Store) -> Result<()> {
    store.set_state(LAST, "")?;
    store.set_state(SHOWN, "[]")
}

/// `FreePaper --next`: headless, used by the systemd timer.
pub async fn run_next(paths: &Paths) -> Result<Item> {
    let config = Config::load(&paths.config);
    if !config.auto.running() {
        bail!("the Rotation is switched off or paused");
    }
    let store = Store::open(&paths.db)?;
    let http = net::client()?;
    if config.auto.pool == Pool::Downloads {
        // files put into the wallpapers folder by hand count as Downloads
        crate::library::adopt_folder_files(&store, &paths.wallpapers, &paths.thumbs);
    }
    let item = pick_next(&store, &config.auto, plasma::video_plugin_installed())?;
    let dest = download_and_apply(&http, paths, &item, config.key(SourceKind::Unsplash), plasma::Shown::default()).await?;
    store.add_history(&item)?;
    if item.local_path().is_none() {
        store.add_download(&item, &dest)?;
    }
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

const ICON: &[u8] = include_bytes!("../packaging/FreePaper.png");

/// Make sure the desktop knows FreePaper: an app-menu entry and its icon in the
/// person's own data folder. The window's app id ("FreePaper") matches the entry,
/// which is how the taskbar finds the logo. Rewritten only when something changed.
pub fn install_desktop_entry() -> Result<()> {
    let data = dirs::data_dir().context("no XDG data dir")?;
    let icon = data.join("icons/hicolor/256x256/apps/FreePaper.png");
    if std::fs::read(&icon).ok().as_deref() != Some(ICON) {
        std::fs::create_dir_all(icon.parent().context("icon path")?)?;
        std::fs::write(&icon, ICON)?;
    }
    let entry = desktop_entry(&executable()?);
    let path = data.join("applications/FreePaper.desktop");
    if std::fs::read_to_string(&path).ok().as_deref() != Some(entry.as_str()) {
        std::fs::create_dir_all(path.parent().context("entry path")?)?;
        std::fs::write(&path, entry)?;
    }
    Ok(())
}

pub fn desktop_entry(exe: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=FreePaper\n\
         Comment=Browse, download and apply wallpapers\nExec=\"{}\"\nIcon=FreePaper\n\
         Terminal=false\nCategories=Graphics;\nStartupWMClass=FreePaper\n",
        exe.display()
    )
}

/// Add or remove the login entry that starts FreePaper hidden in the tray.
pub fn sync_autostart(on: bool) -> Result<()> {
    let dir = dirs::config_dir().context("no XDG config dir")?.join("autostart");
    let path = dir.join("FreePaper.desktop");
    if on {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(&path, autostart_entry(&executable()?))?;
    } else if path.exists() {
        std::fs::remove_file(&path)?;
    }
    Ok(())
}

pub fn autostart_entry(exe: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=FreePaper\nComment=Start FreePaper in the tray\n\
         Exec=\"{}\" --tray\nIcon=FreePaper\nX-GNOME-Autostart-enabled=true\n",
        exe.display()
    )
}

/// Install/refresh or remove the timer to match the config.
pub fn sync_timer(config: &Config) -> Result<()> {
    let dir = unit_dir()?;
    let service_path = dir.join(format!("{UNIT}.service"));
    let timer_path = dir.join(format!("{UNIT}.timer"));
    if config.auto.running() {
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
    fn desktop_entry_matches_app_id() {
        let e = desktop_entry(Path::new("/opt/FreePaper"));
        assert!(e.contains("Exec=\"/opt/FreePaper\"\n") && e.contains("Icon=FreePaper\n"));
        assert!(e.contains("StartupWMClass=FreePaper\n"));
    }

    #[test]
    fn autostart_starts_in_tray() {
        let e = autostart_entry(Path::new("/opt/Free Paper/FreePaper"));
        assert!(e.contains("Exec=\"/opt/Free Paper/FreePaper\" --tray\n"), "{e}");
    }

    #[test]
    fn collection_order_loops() {
        let ids = ["a", "b", "c"];
        assert_eq!(next_in_order(&ids, None), 0);
        assert_eq!(next_in_order(&ids, Some("a")), 1);
        assert_eq!(next_in_order(&ids, Some("c")), 0);
        assert_eq!(next_in_order(&ids, Some("gone")), 0);
    }

    #[test]
    fn random_shows_each_once_before_repeating() {
        let ids = ["a", "b", "c"];
        let (mut shown, mut last, mut seen) = (Vec::new(), None::<String>, Vec::new());
        for r in [7usize, 7, 7] {
            let (i, s) = next_random(&ids, &shown, last.as_deref(), r);
            shown = s;
            last = Some(ids[i].to_string());
            seen.push(ids[i]);
        }
        seen.sort();
        assert_eq!(seen, ids);
        // new round: never starts with the one on screen, and forgets removed wallpapers
        for r in 0..6 {
            let (i, s) = next_random(&ids, &shown, last.as_deref(), r);
            assert_ne!(Some(ids[i]), last.as_deref());
            assert_eq!(s, [ids[i].to_string()]);
        }
        let (i, s) = next_random(&["x"], &["a".into(), "x".into()], Some("x"), 3);
        assert_eq!((i, s), (0, vec!["x".to_string()]));
    }

    #[test]
    fn pick_next_walks_a_collection_and_skips_animated() {
        let store = Store::in_memory().unwrap();
        let c = store.create_collection("Work").unwrap();
        for url in ["https://x/a.jpg", "file:///v/b.mp4", "https://x/c.png"] {
            let id = url.rsplit('/').next().unwrap().to_string();
            store.add_to_collection(c, &Item { id, full_url: url.into(), ..Item::default() }).unwrap();
        }
        let auto = AutoConfig { pool: Pool::Collection, collection_id: Some(c), ..AutoConfig::default() };
        let next = |video| pick_next(&store, &auto, video).unwrap().id;
        assert_eq!([next(false), next(false), next(false)], ["a.jpg", "c.png", "a.jpg"]);
        assert_eq!([next(true), next(true)], ["b.mp4", "c.png"]);
        mark_shown(&store, "a.jpg").unwrap(); // applied by hand, Rotation kept on
        assert_eq!(next(true), "b.mp4");
        reset_progress(&store).unwrap();
        assert_eq!(next(true), "a.jpg");
        let empty = AutoConfig { pool: Pool::Favorites, ..AutoConfig::default() };
        assert!(pick_next(&store, &empty, true).is_err());
    }

    #[test]
    fn random_index_in_range() {
        for n in 1..20 {
            assert!(random_index(n) < n);
        }
        assert_eq!(random_index(0), 0);
    }
}
