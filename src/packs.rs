//! Packs: desktop styling (colours, icons, cursors, Plasma style, GTK and
//! GNOME Shell themes) from the KDE Store / GNOME-Look, which share one
//! catalogue (the OCS API).
//!
//! Most kinds are plain data. Global Themes are the exception: they can carry
//! code (splash and lock screens, layout scripts) written by strangers, so that
//! kind is marked `runs_code` and the view asks before installing one. Widgets
//! are left to System Settings. Archives are checked
//! before unpacking, installed only under the person's home directory, and the
//! previous setting is returned so an apply can be undone.

use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::model::Item;
use crate::sources::Page;

const API: &str = "https://api.kde-look.org/ocs/v1/content/data";
const PER_PAGE: u32 = 30;
/// Icon themes are big, but nothing legitimate is bigger than this.
const MAX_DOWNLOAD_KB: u64 = 600_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Desktop {
    Kde,
    Gnome,
}

/// The running desktop, if it is one whose packs FreePaper can install.
pub fn desktop() -> Option<Desktop> {
    desktop_from(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default())
}

pub fn desktop_from(current: &str) -> Option<Desktop> {
    let names: Vec<String> = current.split(':').map(|s| s.trim().to_lowercase()).collect();
    if names.iter().any(|n| n == "kde") {
        Some(Desktop::Kde)
    } else if names.iter().any(|n| n == "gnome") {
        Some(Desktop::Gnome)
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackKind {
    Colors,
    PlasmaStyle,
    Icons,
    Cursors,
    Gtk,
    Shell,
    /// A whole look in one package. Can carry code — see `runs_code`.
    GlobalTheme,
}

impl PackKind {
    pub fn for_desktop(d: Desktop) -> &'static [PackKind] {
        match d {
            Desktop::Kde => {
                &[PackKind::Colors, PackKind::PlasmaStyle, PackKind::Icons, PackKind::Cursors, PackKind::GlobalTheme]
            }
            Desktop::Gnome => &[PackKind::Gtk, PackKind::Shell, PackKind::Icons, PackKind::Cursors],
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            PackKind::Colors => "colors",
            PackKind::PlasmaStyle => "plasma-style",
            PackKind::Icons => "icons",
            PackKind::Cursors => "cursors",
            PackKind::Gtk => "gtk",
            PackKind::Shell => "shell",
            PackKind::GlobalTheme => "global-theme",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PackKind::Colors => "Colours",
            PackKind::PlasmaStyle => "Plasma style",
            PackKind::Icons => "Icons",
            PackKind::Cursors => "Cursors",
            PackKind::Gtk => "App theme (GTK)",
            PackKind::Shell => "Shell theme",
            PackKind::GlobalTheme => "⚠ Global themes (can run code)",
        }
    }

    /// Category id in the store's catalogue.
    fn category(self) -> u32 {
        match self {
            PackKind::Colors => 112,
            PackKind::PlasmaStyle => 104,
            PackKind::Icons => 132,
            PackKind::Cursors => 107,
            PackKind::Gtk => 135,
            PackKind::Shell => 134,
            PackKind::GlobalTheme => 722,
        }
    }

    /// Where this kind is installed, under the person's own folders.
    fn install_dir(self) -> Result<PathBuf> {
        let data = dirs::data_dir().context("no XDG data dir")?;
        Ok(match self {
            PackKind::Colors => data.join("color-schemes"),
            PackKind::PlasmaStyle => data.join("plasma/desktoptheme"),
            PackKind::Icons | PackKind::Cursors => data.join("icons"),
            PackKind::GlobalTheme => data.join("plasma/look-and-feel"),
            PackKind::Gtk | PackKind::Shell => dirs::home_dir().context("no home dir")?.join(".themes"),
        })
    }

    /// Is `dir` the top folder of a theme of this kind?
    fn is_root(self, dir: &Path) -> bool {
        match self {
            PackKind::Colors => false,
            PackKind::PlasmaStyle => dir.join("metadata.json").is_file() || dir.join("metadata.desktop").is_file(),
            PackKind::Icons => dir.join("index.theme").is_file(),
            PackKind::Cursors => dir.join("cursors").is_dir(),
            PackKind::Gtk => dir.join("gtk-3.0").is_dir() || dir.join("gtk-4.0").is_dir(),
            PackKind::Shell => dir.join("gnome-shell").is_dir(),
            PackKind::GlobalTheme => {
                (dir.join("metadata.json").is_file() || dir.join("metadata.desktop").is_file())
                    && dir.join("contents").is_dir()
            }
        }
    }

    /// Packs of this kind can contain code that the desktop runs (written by
    /// whoever uploaded the pack, checked by nobody). Ask before installing.
    pub fn runs_code(self) -> bool {
        self == PackKind::GlobalTheme
    }
}

// ---- catalogue ----

fn text(v: &Value, key: &str) -> String {
    match &v[key] {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

pub fn parse_listing(body: &Value, page: u32) -> Page {
    let items: Vec<Item> = body["data"]
        .as_array()
        .map(|a| a.as_slice())
        .unwrap_or_default()
        .iter()
        .filter_map(|c| {
            let id = text(c, "id");
            let pic = text(c, "previewpic1");
            if id.is_empty() || !pic.starts_with("https://") {
                return None;
            }
            let downloads = text(c, "downloads");
            let by = text(c, "personid");
            Some(Item {
                id: format!("pack-{id}"),
                source: "KDE Store".into(),
                page_url: text(c, "detailpage"),
                full_url: pic.clone(),
                thumb_url: pic.clone(),
                preview_url: pic,
                category: text(c, "name"),
                credit: format!("by {by} · {downloads} downloads"),
                ..Item::default()
            })
        })
        .collect();
    let total = body["totalitems"].as_u64();
    let has_more = total.is_some_and(|t| ((page + 1) * PER_PAGE) as u64 <= t) && !items.is_empty();
    Page { items, has_more, total, cursor: None }
}

/// One page of packs, most downloaded first. `page` starts at 0.
pub async fn search(http: &reqwest::Client, kind: PackKind, query: &str, page: u32) -> Result<Page> {
    let (cat, page_s, size) = (kind.category().to_string(), page.to_string(), PER_PAGE.to_string());
    let mut params = vec![
        ("categories", cat.as_str()),
        ("sortmode", "down"),
        ("page", &page_s),
        ("pagesize", &size),
        ("format", "json"),
    ];
    if !query.trim().is_empty() {
        params.push(("search", query.trim()));
    }
    let url = reqwest::Url::parse_with_params(API, &params)?;
    let body: Value = crate::sources::check(http.get(url).send().await?).await?.json().await?;
    Ok(parse_listing(&body, page))
}

/// The file to fetch for a pack: (url, file name). Prefers what this kind can use.
pub fn pick_download(kind: PackKind, content: &Value) -> Result<(String, String)> {
    let mut found = Vec::new();
    for n in 1..=40 {
        let (url, name) = (text(content, &format!("downloadlink{n}")), text(content, &format!("downloadname{n}")));
        if url.is_empty() {
            break;
        }
        let size_kb: u64 = text(content, &format!("downloadsize{n}")).parse().unwrap_or(0);
        if url.starts_with("https://") && size_kb <= MAX_DOWNLOAD_KB {
            found.push((url, name));
        }
    }
    let lower = |n: &str| n.to_lowercase();
    let is_archive = |n: &str| {
        let n = lower(n);
        [".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.bz2", ".tar.zst", ".tar", ".zip"].iter().any(|e| n.ends_with(e))
    };
    let direct = found.iter().find(|(_, n)| kind == PackKind::Colors && lower(n).ends_with(".colors"));
    direct
        .or_else(|| found.iter().find(|(_, n)| is_archive(n)))
        .cloned()
        .context("this pack has no file FreePaper can install — use “Open page ↗” to get it by hand")
}

// ---- unpacking ----

/// A file or folder name that is safe to create inside an install folder.
pub fn safe_name(name: &str) -> Option<String> {
    let name = name.trim();
    let ok = !name.is_empty()
        && !name.starts_with('.')
        && name.len() <= 120
        && !name.chars().any(|c| c == '/' || c == '\\' || c.is_control());
    ok.then(|| name.to_string())
}

/// Refuse archive entries that could land outside the folder being unpacked into.
pub fn check_entries(listing: &str) -> Result<()> {
    for line in listing.lines() {
        let p = Path::new(line);
        if p.is_absolute() || p.components().any(|c| matches!(c, Component::ParentDir)) {
            bail!("the pack's archive has an unsafe path ({line}) — not installed");
        }
    }
    Ok(())
}

async fn run(cmd: &str, args: &[&std::ffi::OsStr]) -> Result<String> {
    let out = tokio::process::Command::new(cmd).args(args).output().await.with_context(|| format!("running {cmd}"))?;
    if !out.status.success() {
        bail!("{cmd} failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

async fn unpack(archive: &Path, into: &Path) -> Result<()> {
    let zip = archive.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    let a = archive.as_os_str();
    if zip {
        check_entries(&run("unzip", &["-Z1".as_ref(), a]).await?)?;
        run("unzip", &["-q".as_ref(), "-o".as_ref(), a, "-d".as_ref(), into.as_os_str()]).await?;
    } else {
        check_entries(&run("tar", &["-tf".as_ref(), a]).await?)?;
        let flags = ["--no-same-owner", "--no-same-permissions"];
        run("tar", &["-xf".as_ref(), a, "-C".as_ref(), into.as_os_str(), flags[0].as_ref(), flags[1].as_ref()]).await?;
    }
    Ok(())
}

/// Remove links that point outside the unpacked folder, and anything that is
/// neither a file, a folder nor a link.
pub fn scrub(root: &Path) -> Result<()> {
    let real_root = root.canonicalize()?;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let (path, ty) = (entry.path(), entry.file_type()?);
            if ty.is_symlink() {
                let target = std::fs::read_link(&path)?;
                let inside = !target.is_absolute()
                    && path.canonicalize().map(|p| p.starts_with(&real_root)).unwrap_or(false);
                if !inside {
                    std::fs::remove_file(&path)?;
                }
            } else if ty.is_dir() {
                stack.push(path);
            } else if !ty.is_file() {
                std::fs::remove_file(&path)?;
            }
        }
    }
    Ok(())
}

/// Theme folders (or `.colors` files) of this kind inside an unpacked archive.
pub fn find_roots(kind: PackKind, staging: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![(staging.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        if kind.is_root(&dir) {
            found.push(dir);
            continue; // a theme's own subfolders aren't separate themes
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(ty) = entry.file_type() else { continue };
            if ty.is_dir() && depth < 4 {
                stack.push((path, depth + 1));
            } else if ty.is_file()
                && kind == PackKind::Colors
                && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("colors"))
            {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

/// Move what was found into the install folder. Returns the names to apply by.
fn place(kind: PackKind, staging: &Path, dest: &Path, fallback: &str) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for root in find_roots(kind, staging) {
        let own = if root == staging { None } else { root.file_name().and_then(|n| n.to_str()) };
        let Some(name) = safe_name(own.unwrap_or(fallback)) else { continue };
        let target = dest.join(&name);
        if target.is_dir() {
            std::fs::remove_dir_all(&target)?;
        } else if target.exists() {
            std::fs::remove_file(&target)?;
        }
        std::fs::rename(&root, &target).with_context(|| format!("installing {name}"))?;
        // colour schemes are applied by file name without the extension
        names.push(if kind == PackKind::Colors { name.trim_end_matches(".colors").to_string() } else { name });
        if root == staging {
            break;
        }
    }
    if names.is_empty() {
        bail!("couldn't find a {} theme inside this pack — use “Open page ↗” to install it by hand", kind.label());
    }
    Ok(names)
}

/// Install a downloaded pack file into `dest`. `file_name` is the name the store gave it.
pub async fn install_file(kind: PackKind, file: &Path, file_name: &str, dest: &Path) -> Result<Vec<String>> {
    tokio::fs::create_dir_all(dest).await?;
    // unpack next to the destination so the final move stays on one disk
    let staging = dest.join(format!(".freepaper-unpack-{}", std::process::id()));
    let _ = tokio::fs::remove_dir_all(&staging).await;
    tokio::fs::create_dir_all(&staging).await?;
    let stem = file_name.split('.').next().unwrap_or("pack").to_string();

    let result = async {
        if file_name.to_lowercase().ends_with(".colors") {
            let name = safe_name(file_name).context("the pack's file has an unusable name")?;
            tokio::fs::copy(file, staging.join(name)).await?;
        } else {
            unpack(file, &staging).await?;
        }
        let (staging, dest) = (staging.clone(), dest.to_path_buf());
        tokio::task::spawn_blocking(move || {
            scrub(&staging)?;
            place(kind, &staging, &dest, &stem)
        })
        .await?
    }
    .await;
    let _ = tokio::fs::remove_dir_all(&staging).await;
    result
}

/// Download and install a pack. Returns the installed theme names.
pub async fn install(http: &reqwest::Client, cache: &Path, kind: PackKind, pack_id: &str) -> Result<Vec<String>> {
    let id = pack_id.trim_start_matches("pack-");
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
        bail!("not a pack id: {pack_id}");
    }
    // download links expire, so ask for fresh ones
    let url = reqwest::Url::parse_with_params(&format!("{API}/{id}"), &[("format", "json")])?;
    let body: Value = crate::sources::check(http.get(url).send().await?).await?.json().await?;
    let (link, file_name) = pick_download(kind, &body["data"][0])?;

    let dir = cache.join("packs");
    tokio::fs::create_dir_all(&dir).await?;
    let file = dir.join(format!("{id}.download"));
    let _ = tokio::fs::remove_file(&file).await;
    crate::net::download(http, &link, &file, |_| {}).await?;
    let result = install_file(kind, &file, &file_name, &kind.install_dir()?).await;
    let _ = tokio::fs::remove_file(&file).await;
    result
}

// ---- applying ----

/// The command that makes `name` the current theme of this kind.
pub fn apply_command(desktop: Desktop, kind: PackKind, name: &str) -> (&'static str, Vec<String>) {
    let gsettings = |schema: &str, key: &str| {
        ("gsettings", vec!["set".to_string(), schema.to_string(), key.to_string(), name.to_string()])
    };
    match (desktop, kind) {
        (Desktop::Kde, PackKind::Colors) => ("plasma-apply-colorscheme", vec![name.to_string()]),
        (Desktop::Kde, PackKind::PlasmaStyle) => ("plasma-apply-desktoptheme", vec![name.to_string()]),
        (Desktop::Kde, PackKind::Icons) => ("/usr/libexec/plasma-changeicons", vec![name.to_string()]),
        (Desktop::Kde, PackKind::Cursors) => ("plasma-apply-cursortheme", vec![name.to_string()]),
        // no --resetLayout: panels and widgets stay as they are
        (_, PackKind::GlobalTheme) => ("plasma-apply-lookandfeel", vec!["-a".to_string(), name.to_string()]),
        (_, PackKind::Icons) => gsettings("org.gnome.desktop.interface", "icon-theme"),
        (_, PackKind::Cursors) => gsettings("org.gnome.desktop.interface", "cursor-theme"),
        (_, PackKind::Shell) => gsettings("org.gnome.shell.extensions.user-theme", "name"),
        _ => gsettings("org.gnome.desktop.interface", "gtk-theme"),
    }
}

/// What is in use now, so it can be put back.
pub async fn current(desktop: Desktop, kind: PackKind) -> Option<String> {
    let read = |cmd: &'static str, args: Vec<&'static str>| async move {
        let out = tokio::process::Command::new(cmd).args(args).output().await.ok()?;
        let value = String::from_utf8_lossy(&out.stdout).trim().trim_matches('\'').to_string();
        (out.status.success() && !value.is_empty()).then_some(value)
    };
    let kde = |file: &'static str, group: &'static str, key: &'static str, default: &'static str| {
        read("kreadconfig6", vec!["--file", file, "--group", group, "--key", key, "--default", default])
    };
    let gnome = |schema: &'static str, key: &'static str| read("gsettings", vec!["get", schema, key]);
    match (desktop, kind) {
        (Desktop::Kde, PackKind::Colors) => kde("kdeglobals", "General", "ColorScheme", "BreezeLight").await,
        (Desktop::Kde, PackKind::PlasmaStyle) => kde("plasmarc", "Theme", "name", "default").await,
        (Desktop::Kde, PackKind::Icons) => kde("kdeglobals", "Icons", "Theme", "breeze").await,
        (Desktop::Kde, PackKind::Cursors) => kde("kcminputrc", "Mouse", "cursorTheme", "breeze_cursors").await,
        (_, PackKind::GlobalTheme) => kde("kdeglobals", "KDE", "LookAndFeelPackage", "org.kde.breeze.desktop").await,
        (_, PackKind::Icons) => gnome("org.gnome.desktop.interface", "icon-theme").await,
        (_, PackKind::Cursors) => gnome("org.gnome.desktop.interface", "cursor-theme").await,
        (_, PackKind::Shell) => gnome("org.gnome.shell.extensions.user-theme", "name").await,
        _ => gnome("org.gnome.desktop.interface", "gtk-theme").await,
    }
}

/// Make `name` the current theme. Returns what was in use before.
pub async fn apply(desktop: Desktop, kind: PackKind, name: &str) -> Result<Option<String>> {
    let (cmd, args) = apply_command(desktop, kind, name);
    if std::env::var_os(crate::plasma::DRY_RUN_ENV).is_some() {
        eprintln!("[dry run] not run: {cmd} {}", args.join(" "));
        return Ok(None);
    }
    let previous = current(desktop, kind).await;
    let args: Vec<&std::ffi::OsStr> = args.iter().map(|a| a.as_ref()).collect();
    run(cmd, &args).await.map_err(|e| match (desktop, kind) {
        (Desktop::Gnome, PackKind::Shell) => {
            anyhow::anyhow!("{e:#} — Shell themes need GNOME's “User Themes” extension switched on")
        }
        _ => e,
    })?;
    Ok(previous.filter(|p| p != name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktops() {
        assert_eq!(desktop_from("KDE"), Some(Desktop::Kde));
        assert_eq!(desktop_from("ubuntu:GNOME"), Some(Desktop::Gnome));
        assert_eq!(desktop_from("Hyprland"), None);
        assert!(!PackKind::for_desktop(Desktop::Gnome).contains(&PackKind::Colors));
    }

    #[test]
    fn listing_and_downloads() {
        let body: Value = serde_json::from_str(
            r#"{"totalitems":61,"data":[
              {"id":1294011,"name":"Sweet KDE","personid":"eliverlara","downloads":1113903,
               "detailpage":"https://store.kde.org/p/1294011","previewpic1":"https://images.pling.com/a.png",
               "downloadlink1":"https://files.pling.com/x","downloadname1":"notes.txt","downloadsize1":"1",
               "downloadlink2":"https://files.pling.com/y","downloadname2":"Sweet.tar.xz","downloadsize2":"40",
               "downloadlink3":"https://files.pling.com/z","downloadname3":"Sweet.colors","downloadsize3":2},
              {"id":2,"name":"No picture","previewpic1":""}]}"#,
        )
        .unwrap();
        let page = parse_listing(&body, 0);
        assert_eq!(page.items.len(), 1);
        assert_eq!((page.items[0].id.as_str(), page.items[0].category.as_str()), ("pack-1294011", "Sweet KDE"));
        assert!(page.has_more && !parse_listing(&body, 2).has_more);

        let c = &body["data"][0];
        assert_eq!(pick_download(PackKind::Colors, c).unwrap().1, "Sweet.colors");
        assert_eq!(pick_download(PackKind::Icons, c).unwrap().1, "Sweet.tar.xz");
        assert!(pick_download(PackKind::Icons, &body["data"][1]).is_err());
    }

    #[test]
    fn unsafe_archives_and_names_are_refused() {
        assert!(check_entries("Theme/\nTheme/index.theme\n").is_ok());
        assert!(check_entries("Theme/../../.bashrc\n").is_err());
        assert!(check_entries("/etc/passwd\n").is_err());
        assert_eq!(safe_name(" Sweet-Dark "), Some("Sweet-Dark".into()));
        for bad in ["", ".config", "a/b", ".."] {
            assert_eq!(safe_name(bad), None, "{bad}");
        }
    }

    #[test]
    fn commands() {
        assert_eq!(
            apply_command(Desktop::Kde, PackKind::Cursors, "Bibata"),
            ("plasma-apply-cursortheme", vec!["Bibata".to_string()])
        );
        let (cmd, args) = apply_command(Desktop::Gnome, PackKind::Icons, "Papirus");
        assert_eq!((cmd, args.join(" ")), ("gsettings", "set org.gnome.desktop.interface icon-theme Papirus".into()));
    }

    #[tokio::test]
    async fn installs_an_icon_archive_and_drops_escaping_links() {
        let tmp = std::env::temp_dir().join(format!("freepaper-packs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let src = tmp.join("src/bundle");
        std::fs::create_dir_all(src.join("Papery/apps")).unwrap();
        std::fs::create_dir_all(src.join("Papery-Dark")).unwrap();
        std::fs::write(src.join("Papery/index.theme"), "[Icon Theme]\nName=Papery\n").unwrap();
        std::fs::write(src.join("Papery/apps/a.svg"), "<svg/>").unwrap();
        std::fs::write(src.join("Papery-Dark/index.theme"), "[Icon Theme]\n").unwrap();
        std::os::unix::fs::symlink("a.svg", src.join("Papery/apps/b.svg")).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", src.join("Papery/apps/evil")).unwrap();
        std::os::unix::fs::symlink("../../../../outside", src.join("Papery/apps/evil2")).unwrap();
        let archive = tmp.join("icons.tar.gz");
        let ok = std::process::Command::new("tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(tmp.join("src"))
            .arg("bundle")
            .status()
            .unwrap();
        assert!(ok.success());

        let dest = tmp.join("dest");
        let names = install_file(PackKind::Icons, &archive, "icons.tar.gz", &dest).await.unwrap();
        assert_eq!(names, ["Papery", "Papery-Dark"]);
        assert!(dest.join("Papery/apps/a.svg").is_file());
        assert!(dest.join("Papery/apps/b.svg").is_symlink());
        assert!(!dest.join("Papery/apps/evil").exists() && !dest.join("Papery/apps/evil").is_symlink());
        assert!(!dest.join("Papery/apps/evil2").is_symlink());
        // nothing is left behind from unpacking
        assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 2);

        // a colour scheme is a single file
        let colors = tmp.join("Night.colors");
        std::fs::write(&colors, "[General]\nName=Night\n").unwrap();
        let names = install_file(PackKind::Colors, &colors, "Night.colors", &tmp.join("schemes")).await.unwrap();
        assert_eq!(names, ["Night"]);
        assert!(tmp.join("schemes/Night.colors").is_file());
        // and an archive of the wrong kind installs nothing
        assert!(install_file(PackKind::Cursors, &archive, "icons.tar.gz", &tmp.join("cur")).await.is_err());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Run with `XDG_DATA_HOME` pointing at a scratch folder: it really installs.
    #[test]
    fn global_themes_are_flagged_and_keep_the_layout() {
        let kinds = PackKind::for_desktop(Desktop::Kde);
        assert!(kinds.contains(&PackKind::GlobalTheme) && !PackKind::for_desktop(Desktop::Gnome).contains(&PackKind::GlobalTheme));
        assert_eq!(kinds.iter().filter(|k| k.runs_code()).count(), 1);
        let (cmd, args) = apply_command(Desktop::Kde, PackKind::GlobalTheme, "Sweet");
        assert_eq!((cmd, args.as_slice()), ("plasma-apply-lookandfeel", ["-a".to_string(), "Sweet".to_string()].as_slice()));
    }

    #[tokio::test]
    #[ignore = "downloads from the live KDE Store and installs into XDG_DATA_HOME"]
    async fn live_install() {
        let data = std::env::var("XDG_DATA_HOME").expect("set XDG_DATA_HOME to a scratch folder");
        let http = reqwest::Client::builder().user_agent("FreePaper").build().unwrap();
        for kind in [PackKind::Colors, PackKind::Cursors, PackKind::PlasmaStyle, PackKind::GlobalTheme] {
            let page = search(&http, kind, "", 0).await.unwrap();
            let mut done = false;
            for item in page.items.iter().take(4) {
                match install(&http, Path::new(&data), kind, &item.id).await {
                    Ok(names) => {
                        println!("{:?}: {} → {names:?}", kind, item.category);
                        done = true;
                        break;
                    }
                    Err(e) => println!("{:?}: {} skipped: {e:#}", kind, item.category),
                }
            }
            assert!(done, "no {kind:?} pack could be installed");
        }
    }

    #[tokio::test]
    #[ignore = "hits the live KDE Store"]
    async fn live_listing() {
        let http = reqwest::Client::builder().user_agent("FreePaper").build().unwrap();
        let page = search(&http, PackKind::Colors, "", 0).await.unwrap();
        assert!(page.items.len() > 5, "{}", page.items.len());
        println!("{} · {}", page.items[0].category, page.items[0].credit);
    }
}
