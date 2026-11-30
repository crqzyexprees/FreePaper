//! Setups: a person's whole desktop as it is now — colours, icons, cursors,
//! Plasma style, window decoration, fonts, and the panels, widgets and wallpaper
//! — saved under a name so it can be looked at and brought back later.
//!
//! FreePaper never fetches a Setup from anywhere: it only records what is already
//! working on this machine, and restoring one only points the desktop back at
//! pieces that are still installed. KDE Plasma only.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::model::Item;
use crate::packs::{self, Desktop, PackKind};
use crate::plasma::DRY_RUN_ENV;

/// The auto-saved Setup holding the desktop as it was before the last apply.
pub const PREVIOUS: &str = "previous";
/// Plasma's panels, widgets and wallpaper live in these two config files.
const LAYOUT_FILES: [&str; 2] = ["plasma-org.kde.plasma.desktop-appletsrc", "plasmashellrc"];
/// Font settings in `kdeglobals`: (group, key).
const FONT_KEYS: [(&str, &str); 6] = [
    ("General", "font"),
    ("General", "fixed"),
    ("General", "smallestReadableFont"),
    ("General", "toolBarFont"),
    ("General", "menuFont"),
    ("WM", "activeFont"),
];

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Setup {
    pub id: String,
    pub name: String,
    pub saved_at: u64,
    #[serde(default)]
    pub colors: String,
    #[serde(default)]
    pub icons: String,
    #[serde(default)]
    pub cursors: String,
    #[serde(default)]
    pub plasma_style: String,
    /// window decoration: (plugin, theme)
    #[serde(default)]
    pub decoration: (String, String),
    /// shown only; applying a Global Theme would undo the pieces above
    #[serde(default)]
    pub global_theme: String,
    #[serde(default)]
    pub wallpaper: String,
    /// "group/key" → value
    #[serde(default)]
    pub fonts: BTreeMap<String, String>,
    /// the panels-and-widgets files were saved with it
    #[serde(default)]
    pub has_layout: bool,
}

impl Setup {
    /// What it holds, for the Preview.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        let mut add = |label: &str, value: &str| {
            if !value.is_empty() {
                parts.push(format!("{label}: {value}"));
            }
        };
        add("Colours", &self.colors);
        add("Plasma style", &self.plasma_style);
        add("Icons", &self.icons);
        add("Cursors", &self.cursors);
        add("Window decoration", &self.decoration.1);
        add("Global theme", &self.global_theme);
        if self.has_layout {
            parts.push("panels, widgets and wallpaper".to_string());
        }
        parts.join("  ·  ")
    }

    /// The tile and Preview for it in the "My setups" list.
    pub fn item(&self, root: &Path) -> Item {
        let dir = root.join(&self.id);
        Item {
            id: format!("setup-{}", self.id),
            source: "setup".into(),
            full_url: format!("file://{}", dir.join("screenshot.png").display()),
            thumb_url: format!("file://{}", dir.join("thumb.jpg").display()),
            category: self.name.clone(),
            credit: self.summary(),
            ..Item::default()
        }
    }
}

fn config_dir() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".config"))
}

async fn read_key(file: &str, group: &str, key: &str) -> String {
    let out = tokio::process::Command::new("kreadconfig6")
        .args(["--file", file, "--group", group, "--key", key])
        .output()
        .await;
    out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

async fn write_key(file: &str, group: &str, key: &str, value: &str) -> Result<()> {
    let status = tokio::process::Command::new("kwriteconfig6")
        .args(["--file", file, "--group", group, "--key", key, value])
        .status()
        .await
        .context("running kwriteconfig6")?;
    if !status.success() {
        bail!("kwriteconfig6 could not write {key}");
    }
    Ok(())
}

/// The first wallpaper picture named in Plasma's layout file.
fn wallpaper_in(layout: &str) -> String {
    layout.lines().find_map(|l| l.strip_prefix("Image=")).unwrap_or_default().trim().to_string()
}

/// Ask KWin to show or hide the bare desktop (it is a toggle).
async fn toggle_show_desktop() {
    let Ok(conn) = zbus::Connection::session().await else { return };
    let _ = conn
        .call_method(
            Some("org.kde.kglobalaccel"),
            "/component/kwin",
            Some("org.kde.kglobalaccel.Component"),
            "invokeShortcut",
            &("Show Desktop",),
        )
        .await;
}

/// A picture of the desktop, plus a small one for the tile. With `clear`, windows
/// are moved out of the way for the shot. Best effort: a Setup without a picture
/// still works.
async fn screenshot(dir: &Path, clear: bool) {
    let shot = dir.join("screenshot.png");
    if clear {
        toggle_show_desktop().await;
        tokio::time::sleep(std::time::Duration::from_millis(900)).await;
    }
    let taken = tokio::process::Command::new("spectacle").args(["-b", "-n", "-f", "-o"]).arg(&shot).status().await;
    if clear {
        toggle_show_desktop().await;
    }
    if !taken.is_ok_and(|s| s.success()) || !shot.exists() {
        return eprintln!("setup: no screenshot could be taken (is Spectacle installed?)");
    }
    let small = dir.join("thumb.jpg");
    let _ = tokio::task::spawn_blocking(move || {
        let img = image::open(&shot)?;
        img.thumbnail(960, 960).to_rgb8().save(&small)?;
        anyhow::Ok(())
    })
    .await;
}

/// Record the desktop as it is now under `name`. `id` is its folder name.
pub async fn capture(root: &Path, id: &str, name: &str, clear_for_shot: bool) -> Result<Setup> {
    if packs::desktop() != Some(Desktop::Kde) {
        bail!("Setups work on KDE Plasma only for now");
    }
    let dir = root.join(id);
    tokio::fs::create_dir_all(&dir).await.with_context(|| format!("creating {}", dir.display()))?;

    let mut has_layout = false;
    let mut wallpaper = String::new();
    for file in LAYOUT_FILES {
        let from = config_dir().join(file);
        if tokio::fs::try_exists(&from).await.unwrap_or(false) {
            tokio::fs::copy(&from, dir.join(file)).await.with_context(|| format!("copying {file}"))?;
            if file == LAYOUT_FILES[0] {
                has_layout = true;
                wallpaper = wallpaper_in(&tokio::fs::read_to_string(&from).await.unwrap_or_default());
            }
        }
    }
    let mut fonts = BTreeMap::new();
    for (group, key) in FONT_KEYS {
        let value = read_key("kdeglobals", group, key).await;
        if !value.is_empty() {
            fonts.insert(format!("{group}/{key}"), value);
        }
    }
    let current = |kind| async move { packs::current(Desktop::Kde, kind).await.unwrap_or_default() };
    let setup = Setup {
        id: id.to_string(),
        name: name.trim().to_string(),
        saved_at: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
        colors: current(PackKind::Colors).await,
        icons: current(PackKind::Icons).await,
        cursors: current(PackKind::Cursors).await,
        plasma_style: current(PackKind::PlasmaStyle).await,
        decoration: (
            read_key("kwinrc", "org.kde.kdecoration2", "library").await,
            read_key("kwinrc", "org.kde.kdecoration2", "theme").await,
        ),
        global_theme: current(PackKind::GlobalTheme).await,
        wallpaper,
        fonts,
        has_layout,
    };
    screenshot(&dir, clear_for_shot).await;
    tokio::fs::write(dir.join("setup.json"), serde_json::to_vec_pretty(&setup)?).await?;
    Ok(setup)
}

/// Every saved Setup, newest first.
pub fn list(root: &Path) -> Vec<Setup> {
    let mut all: Vec<Setup> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| std::fs::read(e.path().join("setup.json")).ok())
        .filter_map(|bytes| serde_json::from_slice(&bytes).ok())
        .collect();
    all.sort_by_key(|s: &Setup| std::cmp::Reverse(s.saved_at));
    all
}

/// A folder name for a new Setup: only ever letters, digits and dashes.
pub fn new_id() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    format!("s{now:x}")
}

fn safe_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

pub fn delete(root: &Path, id: &str) -> Result<()> {
    if !safe_id(id) {
        bail!("not a setup: {id}");
    }
    std::fs::remove_dir_all(root.join(id)).with_context(|| format!("deleting setup {id}"))
}

/// Put the panels-and-widgets files back. Plasma's shell writes its own copy when
/// it stops, so it is stopped first, the files are replaced, then it is started.
async fn restore_layout(dir: &Path) -> Result<()> {
    let run = |cmd: &'static str, args: &'static [&'static str]| async move {
        tokio::process::Command::new(cmd).args(args).status().await.is_ok_and(|s| s.success())
    };
    // Plasma 6 usually runs the shell as a systemd user service
    let service = run("systemctl", &["--user", "is-active", "--quiet", "plasma-plasmashell.service"]).await;
    let stopped = if service {
        run("systemctl", &["--user", "stop", "plasma-plasmashell.service"]).await
    } else {
        run("kquitapp6", &["plasmashell"]).await
    };
    if !stopped {
        bail!("the desktop shell could not be stopped, so panels and widgets were left as they are");
    }
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    let mut copied = Ok(());
    for file in LAYOUT_FILES {
        let from = dir.join(file);
        if from.exists()
            && let Err(e) = tokio::fs::copy(&from, config_dir().join(file)).await
        {
            copied = Err(anyhow::anyhow!("copying {file}: {e}"));
        }
    }
    // whatever happened, the shell comes back
    let started = if service {
        run("systemctl", &["--user", "start", "plasma-plasmashell.service"]).await
    } else {
        tokio::process::Command::new("kstart").arg("plasmashell").spawn().is_ok()
    };
    if !started {
        bail!("the desktop shell did not start again — run “kstart plasmashell” from a terminal (Alt+F2)");
    }
    copied
}

/// Make the desktop look like `setup` again. Returns what could not be put back
/// (a piece that is no longer installed, say) — the rest is still applied.
pub async fn apply(root: &Path, setup: &Setup) -> Result<Vec<String>> {
    if !safe_id(&setup.id) {
        bail!("not a setup: {}", setup.id);
    }
    let dir = root.join(&setup.id);
    if std::env::var_os(DRY_RUN_ENV).is_some() {
        eprintln!("[dry run] setup “{}” not applied: {}", setup.name, setup.summary());
        return Ok(Vec::new());
    }
    let mut problems = Vec::new();
    if setup.has_layout
        && let Err(e) = restore_layout(&dir).await
    {
        problems.push(format!("{e:#}"));
    }
    for (kind, name, label) in [
        (PackKind::Colors, &setup.colors, "colours"),
        (PackKind::PlasmaStyle, &setup.plasma_style, "Plasma style"),
        (PackKind::Icons, &setup.icons, "icons"),
        (PackKind::Cursors, &setup.cursors, "cursors"),
    ] {
        if !name.is_empty()
            && let Err(e) = packs::apply(Desktop::Kde, kind, name).await
        {
            problems.push(format!("{label} “{name}”: {e:#}"));
        }
    }
    let (plugin, theme) = &setup.decoration;
    if !plugin.is_empty() || !theme.is_empty() {
        let wrote = async {
            write_key("kwinrc", "org.kde.kdecoration2", "library", plugin).await?;
            write_key("kwinrc", "org.kde.kdecoration2", "theme", theme).await
        };
        match wrote.await {
            Ok(()) => {
                if let Ok(conn) = zbus::Connection::session().await {
                    let _ = conn.call_method(Some("org.kde.KWin"), "/KWin", Some("org.kde.KWin"), "reconfigure", &()).await;
                }
            }
            Err(e) => problems.push(format!("window decoration: {e:#}")),
        }
    }
    for (place, value) in &setup.fonts {
        if let Some((group, key)) = place.split_once('/')
            && FONT_KEYS.contains(&(group, key))
        {
            let _ = write_key("kdeglobals", group, key, value).await;
        }
    }
    Ok(problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads this desktop's real settings and takes a screenshot; changes nothing.
    #[tokio::test]
    #[ignore = "reads the real desktop and takes a screenshot"]
    async fn live_capture() {
        let root = std::env::temp_dir().join(format!("freepaper-setup-live-{}", std::process::id()));
        let s = capture(&root, "s1", "  Test  ", false).await.unwrap();
        println!("{}\nwallpaper: {}\nfonts: {}", s.summary(), s.wallpaper, s.fonts.len());
        assert_eq!(s.name, "Test");
        assert!(s.has_layout && !s.colors.is_empty());
        for f in ["setup.json", "screenshot.png", "thumb.jpg", LAYOUT_FILES[0]] {
            let size = std::fs::metadata(root.join("s1").join(f)).map(|m| m.len()).unwrap_or(0);
            println!("{f}: {size} bytes");
            assert!(size > 0, "{f} missing");
        }
        assert_eq!(list(&root), vec![s]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn setups_are_listed_described_and_deleted() {
        let root = std::env::temp_dir().join(format!("freepaper-setups-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (id, name, at) in [("s1", "Dark glass", 10), ("s2", "Work", 20)] {
            std::fs::create_dir_all(root.join(id)).unwrap();
            let s = Setup {
                id: id.into(),
                name: name.into(),
                saved_at: at,
                colors: "BreezeDark".into(),
                decoration: ("org.kde.breeze".into(), "Breeze".into()),
                has_layout: true,
                ..Setup::default()
            };
            std::fs::write(root.join(id).join("setup.json"), serde_json::to_vec(&s).unwrap()).unwrap();
        }
        std::fs::create_dir_all(root.join("junk")).unwrap(); // no setup.json: ignored
        let all = list(&root);
        assert_eq!(all.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Work", "Dark glass"]);
        assert_eq!(all[0].summary(), "Colours: BreezeDark  ·  Window decoration: Breeze  ·  panels, widgets and wallpaper");
        let item = all[0].item(&root);
        assert_eq!((item.id.as_str(), item.category.as_str()), ("setup-s2", "Work"));
        assert!(item.thumb_url.ends_with("/s2/thumb.jpg") && !item.is_animated());

        assert!(delete(&root, "../s1").is_err());
        delete(&root, "s1").unwrap();
        assert_eq!(list(&root).len(), 1);
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(wallpaper_in("[Containments][1][Wallpaper]\nImage=file:///a/b.jpg\nImage=x"), "file:///a/b.jpg");
        assert!(safe_id(&new_id()));
    }
}
