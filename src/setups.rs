//! Setups: a person's whole desktop as it is now — colours, icons, cursors,
//! Plasma style, window decoration, fonts, and the panels, widgets and wallpaper
//! — saved under a name so it can be looked at and brought back later.
//!
//! FreePaper never fetches a Setup from anywhere: it only records what is already
//! working on this machine, and restoring one only points the desktop back at
//! pieces that are still installed. A Setup can be exported to a file and
//! imported from one the person chooses; an imported Setup is marked (`imported`)
//! and applying it needs their say-so, since its panel layout was written by
//! someone else. KDE Plasma only.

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
/// A Setup's description inside its folder (and inside an exported file).
pub const SETUP_JSON: &str = "setup.json";
/// The wallpaper picture travels in an exported file under this name (plus its extension).
const WALLPAPER_STEM: &str = "wallpaper";
const WALLPAPER_EXTS: [&str; 10] = ["jpg", "jpeg", "png", "webp", "avif", "jxl", "gif", "mp4", "webm", "mkv"];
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
    /// came from a file rather than from this desktop
    #[serde(default)]
    pub imported: bool,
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
        imported: false,
    };
    screenshot(&dir, clear_for_shot).await;
    tokio::fs::write(dir.join(SETUP_JSON), serde_json::to_vec_pretty(&setup)?).await?;
    Ok(setup)
}

/// Every saved Setup, newest first.
pub fn list(root: &Path) -> Vec<Setup> {
    let mut all: Vec<Setup> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| std::fs::read(e.path().join(SETUP_JSON)).ok())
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

fn file_path(address: &str) -> &Path {
    Path::new(address.strip_prefix("file://").unwrap_or(address))
}

/// Write a saved Setup to `out` as one file: its description, picture, panel
/// layout and, when it is a single file, its wallpaper. Blocking.
pub fn export(root: &Path, setup: &Setup, out: &Path, scratch: &Path) -> Result<()> {
    if !safe_id(&setup.id) {
        bail!("not a setup: {}", setup.id);
    }
    let dir = root.join(&setup.id);
    let mut entries: Vec<(String, PathBuf)> = [SETUP_JSON, "screenshot.png", "thumb.jpg"]
        .into_iter()
        .chain(LAYOUT_FILES)
        .map(|f| (f.to_string(), dir.join(f)))
        .filter(|(_, path)| path.is_file())
        .collect();
    let wallpaper = file_path(&setup.wallpaper);
    let ext = wallpaper.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    if wallpaper.is_file() && WALLPAPER_EXTS.contains(&ext.as_str()) {
        entries.push((format!("{WALLPAPER_STEM}.{ext}"), wallpaper.to_path_buf()));
    }
    crate::transfer::pack(out, &entries, scratch)
}

/// Take in a Setup from an unpacked export. Only the files a Setup is made of
/// are copied, under a new id; its wallpaper goes to the wallpapers folder and
/// the layout is pointed at it. Blocking.
pub fn import(unpacked: &Path, root: &Path, wallpapers: &Path) -> Result<Setup> {
    let plain = |p: &Path| p.symlink_metadata().is_ok_and(|m| m.is_file());
    let described = unpacked.join(SETUP_JSON);
    if !plain(&described) {
        bail!("this isn't a setup FreePaper exported");
    }
    let mut setup: Setup = serde_json::from_slice(&std::fs::read(&described)?).context("this isn't a setup FreePaper exported")?;
    let id = new_id();
    let dir = root.join(&id);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let copied = (|| -> Result<()> {
        for file in ["screenshot.png", "thumb.jpg"].into_iter().chain(LAYOUT_FILES) {
            if plain(&unpacked.join(file)) {
                std::fs::copy(unpacked.join(file), dir.join(file)).with_context(|| format!("copying {file}"))?;
            }
        }
        let packed = WALLPAPER_EXTS.iter().map(|ext| (unpacked.join(format!("{WALLPAPER_STEM}.{ext}")), ext)).find(|(p, _)| plain(p));
        if let Some((from, ext)) = packed {
            let dest = wallpapers.join(format!("setup-{id}.{ext}"));
            std::fs::copy(&from, &dest).with_context(|| format!("saving {}", dest.display()))?;
            let here = format!("file://{}", dest.display());
            let layout = dir.join(LAYOUT_FILES[0]);
            // the layout names the picture where it was on the other computer
            if !setup.wallpaper.is_empty()
                && let Ok(text) = std::fs::read_to_string(&layout)
            {
                std::fs::write(&layout, text.replace(&setup.wallpaper, &here))?;
            }
            setup.wallpaper = here;
        }
        setup.id = id.clone();
        setup.name = setup.name.trim().chars().take(120).collect();
        if setup.name.is_empty() {
            setup.name = "Imported setup".to_string();
        }
        setup.has_layout = dir.join(LAYOUT_FILES[0]).is_file();
        setup.imported = true;
        std::fs::write(dir.join(SETUP_JSON), serde_json::to_vec_pretty(&setup)?)?;
        Ok(())
    })();
    if let Err(e) = copied {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }
    Ok(setup)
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

        // a Setup goes out as one file and comes back as a new, marked one
        let root = std::env::temp_dir().join(format!("freepaper-setups-move-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (from, to, walls, scratch) = (root.join("from"), root.join("to"), root.join("walls"), root.join("scratch"));
        for d in [&from.join("s1"), &to, &walls, &scratch] {
            std::fs::create_dir_all(d).unwrap();
        }
        let wall = root.join("old wall.png");
        std::fs::write(&wall, b"picture").unwrap();
        let s = Setup {
            id: "s1".into(),
            name: " Glass ".into(),
            wallpaper: format!("file://{}", wall.display()),
            has_layout: true,
            ..Setup::default()
        };
        std::fs::write(from.join("s1").join(SETUP_JSON), serde_json::to_vec(&s).unwrap()).unwrap();
        std::fs::write(from.join("s1").join(LAYOUT_FILES[0]), format!("[Wallpaper]\nImage={}\n", s.wallpaper)).unwrap();
        let out = root.join("glass.tar");
        export(&from, &s, &out, &scratch).unwrap();
        assert!(export(&from, &Setup { id: "../s1".into(), ..Setup::default() }, &out, &scratch).is_err());
        let places = crate::transfer::Places { wallpapers: walls.clone(), thumbs: root.join("t"), scratch, setups: to.clone() };
        let crate::transfer::Imported::Setup(got) = crate::transfer::read(&out, &places).unwrap() else { panic!("not a setup") };
        assert!(got.imported && got.has_layout && got.id != "s1" && safe_id(&got.id));
        assert_eq!(got.name, "Glass");
        let new_wall = walls.join(format!("setup-{}.png", got.id));
        assert_eq!(got.wallpaper, format!("file://{}", new_wall.display()));
        assert_eq!(std::fs::read(&new_wall).unwrap(), b"picture");
        let layout = std::fs::read_to_string(to.join(&got.id).join(LAYOUT_FILES[0])).unwrap();
        assert_eq!(wallpaper_in(&layout), got.wallpaper);
        assert_eq!(list(&to), vec![got]);
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(wallpaper_in("[Containments][1][Wallpaper]\nImage=file:///a/b.jpg\nImage=x"), "file:///a/b.jpg");
        assert!(safe_id(&new_id()));
    }
}
