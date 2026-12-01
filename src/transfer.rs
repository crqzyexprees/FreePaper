//! Export and import: the person's own sources, their Library (Favorites and
//! Collections) and their Setups as files they can carry to another computer.
//!
//! A list is one JSON file. An export "with files" is a plain tar archive of
//! that list plus the pictures, GIFs and videos themselves. Everything read on
//! import is treated as coming from a stranger: names are checked, files only
//! ever land in FreePaper's own folders, and nothing in a file is run.
//! All of this blocks — call it off the UI thread.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::library::item_from_file;
use crate::model::{Item, url_ext};
use crate::setups::{self, Setup};
use crate::sources::custom::{self, CustomSource};

const SOURCES: &str = "sources";
const LIBRARY: &str = "library";
const VERSION: u32 = 1;
/// The list inside an archive, and the folder its files sit in.
const LIBRARY_JSON: &str = "library.json";
const FILES_DIR: &str = "files";
/// A list bigger than this is not one of ours.
const MAX_JSON: u64 = 64 * 1024 * 1024;

#[derive(Debug, Default, Serialize, Deserialize)]
struct SourcesFile {
    freepaper: String,
    version: u32,
    sources: Vec<CustomSource>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CollectionFile {
    pub name: String,
    pub items: Vec<Item>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct LibraryFile {
    freepaper: String,
    version: u32,
    #[serde(default)]
    favorites: Vec<Item>,
    #[serde(default)]
    collections: Vec<CollectionFile>,
    /// wallpaper id → its file's name under `files/` (archives only)
    #[serde(default)]
    files: BTreeMap<String, String>,
}

/// What an export is made from.
#[derive(Debug, Default)]
pub struct LibraryOut {
    pub favorites: Vec<Item>,
    pub collections: Vec<CollectionFile>,
    /// wallpaper id → where its file is on this computer; `None` = export the list only
    pub files: Option<Vec<(String, PathBuf)>>,
}

/// What an import found, ready for the store.
#[derive(Debug, Default)]
pub struct LibraryIn {
    pub favorites: Vec<Item>,
    pub collections: Vec<CollectionFile>,
    /// wallpapers whose files are now in the wallpapers folder
    pub saved: Vec<(Item, PathBuf)>,
    /// wallpapers left out (a file of someone's own that isn't on this computer, or a broken entry)
    pub skipped: usize,
}

#[derive(Debug)]
pub enum Imported {
    Sources(Vec<CustomSource>),
    Library(LibraryIn),
    Setup(Setup),
}

/// The folders an import may write into.
pub struct Places {
    pub wallpapers: PathBuf,
    pub thumbs: PathBuf,
    /// for unpacking; emptied afterwards
    pub scratch: PathBuf,
    pub setups: PathBuf,
}

// ---- own sources ----

/// The person's own sources as a file. API keys stay out unless asked for.
pub fn sources_json(sources: &[CustomSource], with_keys: bool) -> Result<String> {
    let sources = sources
        .iter()
        .map(|s| CustomSource { key: if with_keys { s.key.clone() } else { String::new() }, ..s.clone() })
        .collect();
    Ok(serde_json::to_string_pretty(&SourcesFile { freepaper: SOURCES.into(), version: VERSION, sources })?)
}

/// Add imported sources the person doesn't have yet (same address = same source).
/// Returns how many were added and how many were skipped.
pub fn merge_sources(mine: &mut Vec<CustomSource>, theirs: Vec<CustomSource>) -> (usize, usize) {
    let (mut added, mut skipped) = (0, 0);
    for mut src in theirs {
        src.url = src.url.trim().to_string();
        let web = src.url.starts_with("https://") || src.url.starts_with("http://");
        if !web || mine.iter().any(|m| m.url == src.url) {
            skipped += 1;
            continue;
        }
        src.name = src.name.trim().to_string();
        if src.name.is_empty() {
            src.name = custom::default_name(&src.url);
        }
        src.key = src.key.trim().to_string();
        mine.push(src);
        added += 1;
    }
    (added, skipped)
}

// ---- archives ----

fn run(cmd: &mut Command) -> Result<String> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    let out = cmd.output().with_context(|| format!("running {name}"))?;
    if !out.status.success() {
        bail!("{name} failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Make `out` a tar archive of `entries` (name in the archive → file on disk).
/// The files are linked into a staging folder, not copied.
pub fn pack(out: &Path, entries: &[(String, PathBuf)], scratch: &Path) -> Result<()> {
    let staging = scratch.join(format!("export-{}", setups::new_id()));
    let made = (|| {
        let mut tops = Vec::new();
        for (name, file) in entries {
            let link = staging.join(name);
            std::fs::create_dir_all(link.parent().unwrap_or(&staging))?;
            std::os::unix::fs::symlink(file, &link).with_context(|| format!("adding {}", file.display()))?;
            let top = name.split('/').next().unwrap_or(name).to_string();
            if !tops.contains(&top) {
                tops.push(top);
            }
        }
        // -h: store the files the links point at
        run(Command::new("tar").arg("-chf").arg(out).arg("-C").arg(&staging).arg("--").args(&tops))
    })();
    let _ = std::fs::remove_dir_all(&staging);
    made.map(|_| ())
}

/// The names in an archive, after refusing any that could leave the folder it is unpacked into.
fn entries(archive: &Path) -> Result<Vec<String>> {
    let listing = run(Command::new("tar").arg("-tf").arg(archive)).context("this isn't a file FreePaper exported")?;
    crate::packs::check_entries(&listing)?;
    Ok(listing.lines().map(|l| l.trim_start_matches("./").trim_end_matches('/').to_string()).collect())
}

fn unpack(archive: &Path, into: &Path) -> Result<()> {
    std::fs::create_dir_all(into)?;
    run(Command::new("tar").arg("-xf").arg(archive).arg("-C").arg(into).args(["--no-same-owner", "--no-same-permissions"]))?;
    crate::packs::scrub(into)
}

/// A real file (not a link, not a folder).
fn plain_file(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_file())
}

/// Text that is safe as a single file name.
fn plain_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 200 && !name.starts_with('.') && !name.contains(['/', '\\', '\0'])
}

fn move_file(from: &Path, to: &Path) -> Result<()> {
    if std::fs::rename(from, to).is_err() {
        std::fs::copy(from, to).with_context(|| format!("saving {}", to.display()))?;
        let _ = std::fs::remove_file(from);
    }
    Ok(())
}

// ---- Library ----

/// A file name made only of ordinary characters, for a suggested export name.
pub fn file_stem(text: &str) -> String {
    let cleaned: String = text.chars().map(|c| if c.is_alphanumeric() || " -_".contains(c) { c } else { '_' }).collect();
    let cleaned = cleaned.trim().to_string();
    if cleaned.is_empty() { "FreePaper".into() } else { cleaned }
}

/// Write Favorites and/or Collections to `out`. Returns how many wallpapers are
/// listed and how many of them have their file inside.
pub fn write_library(out: &Path, lib: LibraryOut, scratch: &Path) -> Result<(usize, usize)> {
    let mut seen = HashSet::new();
    let listed = lib.favorites.iter().chain(lib.collections.iter().flat_map(|c| &c.items)).filter(|i| seen.insert(&i.id)).count();
    let mut file = LibraryFile {
        freepaper: LIBRARY.into(),
        version: VERSION,
        favorites: lib.favorites.clone(),
        collections: lib.collections.clone(),
        files: BTreeMap::new(),
    };
    let Some(paths) = lib.files else {
        std::fs::write(out, serde_json::to_string_pretty(&file)?).with_context(|| format!("writing {}", out.display()))?;
        return Ok((listed, 0));
    };
    let mut entries = Vec::new();
    for (n, (id, path)) in paths.iter().filter(|(id, path)| seen.contains(id) && path.is_file()).enumerate() {
        let base = path.file_name().and_then(|f| f.to_str()).filter(|f| plain_name(f)).unwrap_or("wallpaper");
        // numbered, so two files with one name can't collide
        let name = format!("{n:05}-{base}");
        if file.files.insert(id.clone(), name.clone()).is_none() {
            entries.push((format!("{FILES_DIR}/{name}"), path.clone()));
        }
    }
    std::fs::create_dir_all(scratch)?;
    let list = scratch.join(format!("library-{}.json", setups::new_id()));
    std::fs::write(&list, serde_json::to_string_pretty(&file)?)?;
    entries.insert(0, (LIBRARY_JSON.to_string(), list.clone()));
    let packed = pack(out, &entries, scratch);
    let _ = std::fs::remove_file(&list);
    packed?;
    Ok((listed, entries.len() - 1))
}

/// A wallpaper entry FreePaper can safely keep.
fn sound(item: &Item) -> bool {
    plain_name(&item.id)
        && (item.full_url.starts_with("https://") || item.full_url.starts_with("http://") || item.local_path().is_some())
}

/// Where a wallpaper's file goes in the wallpapers folder: `wanted` if that name
/// is free or already holds the same file, else the name with a number added.
fn free_place(folder: &Path, wanted: &str, size: u64) -> PathBuf {
    let same = |p: &Path| !p.exists() || p.metadata().is_ok_and(|m| m.len() == size);
    let first = folder.join(wanted);
    if same(&first) {
        return first;
    }
    (2..).map(|n| folder.join(format!("{n}-{wanted}"))).find(|p| same(p)).unwrap_or(first)
}

/// Bring an imported list onto this computer: files from `unpacked` (an unpacked
/// archive, if there was one) move into the wallpapers folder, and entries that
/// can't work here are dropped.
fn settle(file: LibraryFile, unpacked: Option<&Path>, places: &Places) -> LibraryIn {
    let mut out = LibraryIn::default();
    // id in the file → the wallpaper as it is known here (None = left out)
    let mut known: HashMap<String, Option<Item>> = HashMap::new();
    let mut place = |item: &Item, out: &mut LibraryIn| -> Option<Item> {
        if let Some(done) = known.get(&item.id) {
            return done.clone();
        }
        let packed = unpacked
            .zip(file.files.get(&item.id).filter(|n| plain_name(n)))
            .map(|(dir, name)| dir.join(FILES_DIR).join(name))
            .filter(|p| plain_file(p));
        let result = (|| {
            if !sound(item) {
                return None;
            }
            match (item.local_path(), packed) {
                // someone's own file, carried in the archive: it becomes a file of this person's
                (Some(old), Some(packed)) => {
                    let base = old.file_name().and_then(|f| f.to_str()).filter(|f| plain_name(f))?;
                    let dest = free_place(&places.wallpapers, base, packed.metadata().ok()?.len());
                    if !dest.exists() {
                        move_file(&packed, &dest).ok()?;
                    }
                    match item_from_file(&dest, &places.thumbs) {
                        Ok(new) => Some(new),
                        Err(_) => {
                            let _ = std::fs::remove_file(&dest);
                            None
                        }
                    }
                }
                // their own file, not carried: only useful if this computer has it too
                (Some(old), None) => old.is_file().then(|| item.clone()),
                (None, Some(packed)) => {
                    let dest = places.wallpapers.join(format!("{}.{}", item.id, url_ext(&item.full_url)));
                    if dest.exists() || move_file(&packed, &dest).is_ok() {
                        out.saved.push((item.clone(), dest));
                    }
                    Some(item.clone())
                }
                (None, None) => Some(item.clone()),
            }
        })();
        if result.is_none() {
            out.skipped += 1;
        }
        known.insert(item.id.clone(), result.clone());
        result
    };
    let favorites: Vec<Item> = file.favorites.iter().filter_map(|i| place(i, &mut out)).collect();
    let collections: Vec<CollectionFile> = file
        .collections
        .iter()
        .filter(|c| !c.name.trim().is_empty())
        .map(|c| CollectionFile {
            name: c.name.trim().chars().take(120).collect(),
            items: c.items.iter().filter_map(|i| place(i, &mut out)).collect(),
        })
        .collect();
    out.favorites = favorites;
    out.collections = collections;
    out
}

// ---- reading any FreePaper file ----

fn read_json(path: &Path) -> Result<Vec<u8>> {
    if std::fs::metadata(path)?.len() > MAX_JSON {
        bail!("this isn't a file FreePaper exported");
    }
    Ok(std::fs::read(path)?)
}

fn from_json(bytes: &[u8], unpacked: Option<&Path>, places: &Places) -> Result<Imported> {
    let value: serde_json::Value = serde_json::from_slice(bytes).context("this isn't a file FreePaper exported")?;
    match value.get("freepaper").and_then(|k| k.as_str()) {
        Some(SOURCES) => Ok(Imported::Sources(serde_json::from_value::<SourcesFile>(value)?.sources)),
        Some(LIBRARY) => Ok(Imported::Library(settle(serde_json::from_value(value)?, unpacked, places))),
        _ => bail!("this isn't a file FreePaper exported"),
    }
}

/// Read a file made by one of the exports and put its files in place. The
/// caller still has to record the result (store, config).
pub fn read(path: &Path, places: &Places) -> Result<Imported> {
    let mut start = [0u8; 1];
    {
        use std::io::Read;
        std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?.read_exact(&mut start)?;
    }
    if start[0] == b'{' || start[0].is_ascii_whitespace() {
        return from_json(&read_json(path)?, None, places);
    }
    let names = entries(path)?;
    let has = |name: &str| names.iter().any(|n| n == name);
    let is_library = has(LIBRARY_JSON);
    if !is_library && !has(setups::SETUP_JSON) {
        bail!("this isn't a file FreePaper exported");
    }
    // a Library archive is unpacked next to where its files will live, so they can be moved, not copied
    let into = if is_library { places.wallpapers.join(format!(".import-{}", setups::new_id())) } else { places.scratch.join(format!("import-{}", setups::new_id())) };
    let result = unpack(path, &into).and_then(|()| {
        if is_library {
            from_json(&read_json(&into.join(LIBRARY_JSON))?, Some(&into), places)
        } else {
            setups::import(&into, &places.setups, &places.wallpapers).map(Imported::Setup)
        }
    });
    let _ = std::fs::remove_dir_all(&into);
    result
}

// ---- file dialogs ----

fn dialog(kdialog: &[&str], zenity: &[&str]) -> Result<Option<PathBuf>> {
    let out = match Command::new("kdialog").args(kdialog).output() {
        Ok(out) => out,
        Err(_) => Command::new("zenity").args(zenity).output().context("no file dialog found (install kdialog or zenity)")?,
    };
    // a cancelled dialog exits non-zero with no output: that's just "nothing chosen"
    let chosen = String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or_default().trim().to_string();
    Ok((!chosen.is_empty()).then(|| PathBuf::from(chosen)))
}

fn start_dir() -> PathBuf {
    dirs::document_dir().or_else(dirs::home_dir).unwrap_or_default()
}

/// Ask where to save an export. `None` = cancelled.
pub fn ask_save(title: &str, name: &str) -> Result<Option<PathBuf>> {
    let suggested = start_dir().join(name).display().to_string();
    let ext = name.rsplit('.').next().unwrap_or_default();
    dialog(
        &["--title", title, "--getsavefilename", &suggested, &format!("FreePaper export (*.{ext})")],
        &["--file-selection", "--save", "--confirm-overwrite", &format!("--title={title}"), &format!("--filename={suggested}")],
    )
}

/// Ask for a file to import. `None` = cancelled.
pub fn ask_open() -> Result<Option<PathBuf>> {
    let title = "Import a FreePaper file";
    dialog(
        &["--title", title, "--getopenfilename", &start_dir().display().to_string(), "FreePaper files (*.json *.tar)"],
        &["--file-selection", &format!("--title={title}")],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("freepaper-transfer-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn places(root: &Path) -> Places {
        let p = Places {
            wallpapers: root.join("wallpapers"),
            thumbs: root.join("thumbs"),
            scratch: root.join("scratch"),
            setups: root.join("setups"),
        };
        for d in [&p.wallpapers, &p.thumbs, &p.scratch, &p.setups] {
            std::fs::create_dir_all(d).unwrap();
        }
        p
    }

    fn remote(id: &str) -> Item {
        Item { id: id.into(), source: "test".into(), full_url: format!("https://x.test/{id}.png"), ..Item::default() }
    }

    fn png(path: &Path) {
        image::RgbImage::from_pixel(4, 2, image::Rgb([9, 9, 9])).save(path).unwrap();
    }

    #[test]
    fn sources_travel_without_keys_unless_asked() {
        let mine = vec![
            CustomSource { name: "A".into(), url: "https://a.test/?k={key}".into(), key: "secret".into(), api: true },
            CustomSource { name: "B".into(), url: "https://b.test/walls".into(), ..CustomSource::default() },
        ];
        let plain = sources_json(&mine, false).unwrap();
        assert!(!plain.contains("secret"));
        assert!(sources_json(&mine, true).unwrap().contains("secret"));

        let root = tmp("sources");
        let file = root.join("s.json");
        std::fs::write(&file, plain).unwrap();
        let Imported::Sources(theirs) = read(&file, &places(&root)).unwrap() else { panic!("not sources") };
        let mut here = vec![mine[1].clone()];
        assert_eq!(merge_sources(&mut here, theirs), (1, 1)); // B was already here
        assert_eq!((here.len(), here[1].name.as_str(), here[1].key.as_str()), (2, "A", ""));
        // not web addresses, or nameless: refused / named after the site
        let odd = vec![
            CustomSource { url: "file:///etc/passwd".into(), ..CustomSource::default() },
            CustomSource { url: " https://www.c.test/x ".into(), ..CustomSource::default() },
        ];
        assert_eq!(merge_sources(&mut here, odd), (1, 1));
        assert_eq!(here[2].name, "c.test");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_list_keeps_order_and_drops_what_cannot_work_here() {
        let root = tmp("list");
        let p = places(&root);
        let gone = Item { id: "file-1".into(), full_url: "file:///nowhere/mine.png".into(), ..Item::default() };
        let bad = Item { id: "../x".into(), full_url: "https://x.test/a.png".into(), ..Item::default() };
        let odd = Item { id: "y".into(), full_url: "javascript:1".into(), ..Item::default() };
        let out = root.join("lib.json");
        let lib = LibraryOut {
            favorites: vec![remote("a"), gone, bad, odd, remote("b")],
            collections: vec![
                CollectionFile { name: " Work ".into(), items: vec![remote("b"), remote("c")] },
                CollectionFile { name: "  ".into(), items: vec![remote("d")] },
            ],
            files: None,
        };
        assert_eq!(write_library(&out, lib, &p.scratch).unwrap(), (7, 0));
        let Imported::Library(got) = read(&out, &p).unwrap() else { panic!("not a library") };
        assert_eq!(got.favorites.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(got.skipped, 3);
        assert_eq!(got.collections.len(), 1);
        assert_eq!((got.collections[0].name.as_str(), got.collections[0].items.len()), ("Work", 2));
        assert!(got.saved.is_empty());
        assert!(read(&root.join("missing.json"), &p).is_err());
        std::fs::write(&out, r#"{"hello":1}"#).unwrap();
        assert!(read(&out, &p).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_archive_carries_the_files() {
        let root = tmp("archive");
        let from = places(&root.join("from"));
        let to = places(&root.join("to"));
        // a downloaded wallpaper and a file of the person's own
        let saved = from.wallpapers.join("a.png");
        png(&saved);
        let own_path = root.join("from").join("holiday.png");
        png(&own_path);
        let own = item_from_file(&own_path, &from.thumbs).unwrap();
        let out = root.join("lib.freepaper.tar");
        let lib = LibraryOut {
            favorites: vec![remote("a"), own.clone(), remote("nofile")],
            collections: vec![CollectionFile { name: "Trip".into(), items: vec![own.clone(), remote("a")] }],
            files: Some(vec![("a".into(), saved.clone()), (own.id.clone(), own_path.clone()), ("ghost".into(), saved.clone())]),
        };
        assert_eq!(write_library(&out, lib, &from.scratch).unwrap(), (3, 2));
        assert_eq!(std::fs::read_dir(&from.scratch).unwrap().count(), 0); // staging cleaned up

        let Imported::Library(got) = read(&out, &to).unwrap() else { panic!("not a library") };
        assert_eq!(got.skipped, 0);
        assert_eq!(got.saved.len(), 1);
        assert_eq!(got.saved[0].1, to.wallpapers.join("a.png"));
        let new_own = &got.favorites[1];
        assert_eq!(new_own.local_path(), Some(to.wallpapers.join("holiday.png").as_path()));
        assert_ne!(new_own.id, own.id); // it is a file of this computer now
        assert_eq!(got.collections[0].items[0].id, new_own.id);
        assert_eq!(got.favorites[2].id, "nofile"); // listed only: fetched later
        let mut left: Vec<_> = std::fs::read_dir(&to.wallpapers).unwrap().flatten().map(|e| e.file_name()).collect();
        left.sort();
        assert_eq!(left, ["a.png", "holiday.png"]); // and the unpacking folder is gone

        // importing again changes nothing
        let Imported::Library(again) = read(&out, &to).unwrap() else { panic!("not a library") };
        assert_eq!(again.favorites[1].id, new_own.id);
        assert_eq!(std::fs::read_dir(&to.wallpapers).unwrap().count(), 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Exports this computer's real Favorites and Collections (with files) into a
    /// temporary folder and imports them into another; the Library is only read.
    #[test]
    #[ignore = "reads the real Library and copies its files to a temporary folder"]
    fn live_roundtrip() {
        let paths = crate::paths::Paths::new().unwrap();
        let store = crate::store::Store::open(&paths.db).unwrap();
        let favorites = store.favorites().unwrap();
        let collections: Vec<CollectionFile> = store
            .collections()
            .unwrap()
            .iter()
            .map(|c| CollectionFile { name: c.name.clone(), items: store.collection_items(c.id).unwrap() })
            .collect();
        let files: Vec<(String, PathBuf)> = favorites
            .iter()
            .chain(collections.iter().flat_map(|c| &c.items))
            .filter_map(|i| {
                let path = match i.local_path() {
                    Some(p) => Some(p.to_path_buf()),
                    None => store.download_path(&i.id),
                };
                path.filter(|p| p.is_file()).map(|p| (i.id.clone(), p))
            })
            .collect();
        println!("favorites {}, collections {}, files found {}", favorites.len(), collections.len(), files.len());
        let root = tmp("live");
        let to = places(&root);
        let out = root.join("all.freepaper.tar");
        let counts = write_library(&out, LibraryOut { favorites, collections, files: Some(files) }, &to.scratch).unwrap();
        println!("exported {counts:?}, archive {} MB", std::fs::metadata(&out).unwrap().len() / (1024 * 1024));
        let Imported::Library(got) = read(&out, &to).unwrap() else { panic!("not a library") };
        println!(
            "imported: favorites {}, collections {:?}, files saved {}, skipped {}, in folder {}",
            got.favorites.len(),
            got.collections.iter().map(|c| (c.name.as_str(), c.items.len())).collect::<Vec<_>>(),
            got.saved.len(),
            got.skipped,
            std::fs::read_dir(&to.wallpapers).unwrap().count()
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn names_and_places() {
        assert!(plain_name("a-1.png") && !plain_name("../a") && !plain_name(".hidden") && !plain_name(""));
        assert_eq!(file_stem(" My/Work: set "), "My_Work_ set");
        assert_eq!(file_stem("///"), "___");
        let root = tmp("places");
        std::fs::write(root.join("a.png"), b"12345").unwrap();
        assert_eq!(free_place(&root, "a.png", 5), root.join("a.png")); // the same file
        assert_eq!(free_place(&root, "a.png", 9), root.join("2-a.png"));
        assert_eq!(free_place(&root, "b.png", 9), root.join("b.png"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
