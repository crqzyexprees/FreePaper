//! "On this computer": wallpapers the system already has — the distribution's
//! own (Fedora's defaults, KDE's set) and ones the person installed. No network.
//!
//! Installed wallpapers are folders (`<name>/metadata.json`,
//! `contents/images/<W>x<H>.<ext>`, optionally `contents/images_dark/`); loose
//! pictures in the same places count too. Many are 5K PNGs or JPEG XL, which
//! are too heavy or impossible to draw directly, so small stills are made once
//! with ffmpeg and kept in the thumbnail cache.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::Result;

use super::{Page, Query};
use crate::model::Item;

const PICTURE_EXTS: [&str; 7] = ["jpg", "jpeg", "png", "webp", "jxl", "avif", "bmp"];

/// One wallpaper found on disk, before its stills exist.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub name: String,
    pub credit: String,
    pub file: PathBuf,
    pub width: u32,
    pub height: u32,
}

fn ext_of(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase()
}

fn is_picture(path: &Path) -> bool {
    PICTURE_EXTS.contains(&ext_of(path).as_str())
}

/// "5120x2880.png" → (5120, 2880)
fn size_in_name(path: &Path) -> (u32, u32) {
    path.file_stem()
        .and_then(|s| s.to_str())
        .and_then(super::parse_resolution)
        .unwrap_or((0, 0))
}

/// The biggest landscape picture in a wallpaper's images folder.
fn best_image(dir: &Path) -> Option<(PathBuf, u32, u32)> {
    let mut files: Vec<(PathBuf, u32, u32)> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| is_picture(p))
        .map(|p| {
            let (w, h) = size_in_name(&p);
            (p, w, h)
        })
        .collect();
    files.sort();
    files.into_iter().max_by_key(|(_, w, h)| (w >= h, *w as u64 * *h as u64))
}

fn package(dir: &Path) -> Vec<Found> {
    let meta: serde_json::Value = std::fs::read_to_string(dir.join("metadata.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let plugin = &meta["KPlugin"];
    let folder = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let name = plugin["Name"].as_str().filter(|n| !n.is_empty()).unwrap_or(folder).to_string();
    let author = plugin["Authors"][0]["Name"].as_str().unwrap_or_default();
    let license = plugin["License"].as_str().unwrap_or_default();
    let credit = match (author.is_empty(), license.is_empty()) {
        (false, false) => format!("by {author} · {license}"),
        (false, true) => format!("by {author}"),
        (true, false) => license.to_string(),
        (true, true) => String::new(),
    };
    let mut out = Vec::new();
    for (sub, suffix) in [("contents/images", ""), ("contents/images_dark", " — dark")] {
        if let Some((file, width, height)) = best_image(&dir.join(sub)) {
            out.push(Found { name: format!("{name}{suffix}"), credit: credit.clone(), file, width, height });
        }
    }
    out
}

/// Every wallpaper under the given folders, each real file once.
pub fn scan(roots: &[PathBuf]) -> Vec<Found> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else { continue };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            let found = if path.is_dir() {
                package(&path)
            } else if is_picture(&path) {
                let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default().replace(['-', '_'], " ");
                vec![Found { name, credit: String::new(), file: path.clone(), width: 0, height: 0 }]
            } else {
                Vec::new()
            };
            for mut f in found {
                // distributions link several names to one picture (Default → F45)
                let real = f.file.canonicalize().unwrap_or_else(|_| f.file.clone());
                if seen.insert(real.clone()) {
                    f.file = real;
                    out.push(f);
                }
            }
        }
    }
    out
}

fn roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    roots.extend(dirs::data_dir().map(|d| d.join("wallpapers")));
    for base in ["/usr/local/share", "/usr/share"] {
        roots.push(Path::new(base).join("wallpapers"));
        roots.push(Path::new(base).join("backgrounds"));
    }
    roots
}

fn id_for(path: &Path) -> String {
    // FNV-1a: the id must be the same every run
    let mut h: u64 = 0xcbf29ce484222325;
    for b in path.to_string_lossy().bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100000001b3);
    }
    format!("local-{h:016x}")
}

/// Make the small (grid) and medium (peek / preview) stills, once.
fn stills(file: &Path, thumbs: &Path, id: &str) -> Result<(PathBuf, PathBuf)> {
    let (small, medium) = (thumbs.join(format!("{id}.jpg")), thumbs.join(format!("{id}-peek.jpg")));
    if small.exists() && medium.exists() {
        return Ok((small, medium));
    }
    let out = std::process::Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-i"])
        .arg(file)
        .args(["-frames:v", "1", "-vf", "scale=640:-2"])
        .arg(&small)
        .args(["-frames:v", "1", "-vf", "scale='min(1920,iw)':-2"])
        .arg(&medium)
        .output()?;
    if !out.status.success() {
        anyhow::bail!("ffmpeg couldn't read {}", file.display());
    }
    Ok((small, medium))
}

fn item(found: &Found, small: &Path, medium: &Path) -> Item {
    Item {
        id: id_for(&found.file),
        source: "this computer".into(),
        page_url: found.file.parent().map(|p| format!("file://{}", p.display())).unwrap_or_default(),
        full_url: format!("file://{}", found.file.display()),
        thumb_url: format!("file://{}", small.display()),
        preview_url: format!("file://{}", medium.display()),
        width: found.width,
        height: found.height,
        file_size: std::fs::metadata(&found.file).map(|m| m.len()).unwrap_or(0),
        category: found.name.clone(),
        credit: found.credit.clone(),
        ..Item::default()
    }
}

pub async fn search(q: &Query) -> Result<Page> {
    if q.videos || q.page > 1 {
        return Ok(Page::empty());
    }
    let wanted = q.text.trim().to_lowercase();
    let thumbs = dirs::cache_dir().map(|c| c.join(crate::paths::APP_DIR).join("thumbs")).unwrap_or_default();
    let found: Vec<Found> = tokio::task::spawn_blocking(move || {
        scan(&roots()).into_iter().filter(|f| wanted.is_empty() || f.name.to_lowercase().contains(&wanted)).collect()
    })
    .await?;

    // the first visit makes the stills; a few at a time keeps the laptop responsive
    let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(4));
    let mut jobs = Vec::new();
    for f in found {
        let (slots, thumbs) = (slots.clone(), thumbs.clone());
        jobs.push(tokio::spawn(async move {
            let _slot = slots.acquire_owned().await.ok()?;
            tokio::task::spawn_blocking(move || {
                let (small, medium) = stills(&f.file, &thumbs, &id_for(&f.file)).ok()?;
                Some(item(&f, &small, &medium))
            })
            .await
            .ok()?
        }));
    }
    let mut items = Vec::new();
    for job in jobs {
        items.extend(job.await.ok().flatten());
    }
    let total = Some(items.len() as u64);
    Ok(Page { items, has_more: false, total, cursor: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_packages_dark_variants_and_loose_files_once() {
        let root = std::env::temp_dir().join(format!("freepaper-local-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let kay = root.join("Kay");
        std::fs::create_dir_all(kay.join("contents/images_dark")).unwrap();
        std::fs::create_dir_all(kay.join("contents/images")).unwrap();
        std::fs::write(
            kay.join("metadata.json"),
            r#"{"KPlugin":{"Name":"Kay","License":"CC-BY-SA-4.0","Authors":[{"Name":"ruvkr"}]}}"#,
        )
        .unwrap();
        for f in ["contents/images/1080x1920.png", "contents/images/5120x2880.png", "contents/images_dark/5120x2880.png", "contents/images/notes.txt"] {
            std::fs::write(kay.join(f), "x").unwrap();
        }
        // a second name for the same wallpaper, as distributions do
        std::os::unix::fs::symlink(&kay, root.join("Default")).unwrap();
        std::fs::write(root.join("my_own-picture.jpg"), "x").unwrap();
        std::fs::write(root.join("default.xml"), "x").unwrap();

        let found = scan(&[root.clone(), root.join("missing")]);
        let names: Vec<&str> = found.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["Kay", "Kay — dark", "my own picture"]);
        assert!(found[0].file.ends_with("contents/images/5120x2880.png"), "{:?}", found[0].file);
        assert_eq!((found[0].width, found[0].height), (5120, 2880));
        assert_eq!(found[0].credit, "by ruvkr · CC-BY-SA-4.0");

        let it = item(&found[0], Path::new("/c/a.jpg"), Path::new("/c/a-peek.jpg"));
        assert!(it.id.starts_with("local-") && it.local_path() == Some(found[0].file.as_path()));
        assert_eq!(it.thumb_url, "file:///c/a.jpg");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    #[ignore = "reads this computer's installed wallpapers and runs ffmpeg"]
    async fn live_local() {
        let page = search(&Query::default()).await.unwrap();
        println!("{} wallpapers; first: {} ({})", page.items.len(), page.items[0].category, page.items[0].credit);
        assert!(!page.items.is_empty());
        let fedora = search(&Query { text: "fedora".into(), ..Query::default() }).await.unwrap();
        println!("fedora: {:?}", fedora.items.iter().map(|i| (&i.category, &i.full_url)).collect::<Vec<_>>());
    }
}
