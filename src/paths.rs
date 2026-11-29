use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

pub const APP_DIR: &str = "FreePaper";
/// Folder name used by early builds; migrated on startup.
const LEGACY_DIR: &str = "freepaper";
const LEGACY_PICTURES_DIR: &str = "Freepaper";

/// Where FreePaper keeps things on disk.
pub struct Paths {
    /// Thumbnail cache (safe to delete).
    pub thumbs: PathBuf,
    /// Full-res downloads made for previewing (safe to delete).
    pub previews: PathBuf,
    /// Downloaded/applied wallpapers. Plasma reads these, so they must persist.
    pub wallpapers: PathBuf,
    pub db: PathBuf,
    pub config: PathBuf,
}

/// Move `parent/old` to `parent/new` if only the old one exists.
fn migrate(parent: &Path, old: &str, new: &str) {
    let (from, to) = (parent.join(old), parent.join(new));
    if from.is_dir() && !to.exists()
        && let Err(e) = std::fs::rename(&from, &to)
    {
        eprintln!("couldn't move {} to {}: {e}", from.display(), to.display());
    }
}

impl Paths {
    pub fn new() -> Result<Self> {
        let cache_root = dirs::cache_dir().context("no XDG cache dir")?;
        let data_root = dirs::data_dir().context("no XDG data dir")?;
        let config_root = dirs::config_dir().context("no XDG config dir")?;
        let pictures_root = dirs::picture_dir();

        for root in [&cache_root, &data_root, &config_root] {
            migrate(root, LEGACY_DIR, APP_DIR);
        }
        if let Some(pictures) = &pictures_root {
            migrate(pictures, LEGACY_PICTURES_DIR, APP_DIR);
        }

        let cache = cache_root.join(APP_DIR);
        let data = data_root.join(APP_DIR);
        let config_dir = config_root.join(APP_DIR);
        let wallpapers = pictures_root.map(|p| p.join(APP_DIR)).unwrap_or_else(|| data.join("wallpapers"));

        // Database file was also renamed (with its WAL side files).
        for suffix in ["", "-wal", "-shm"] {
            let old = data.join(format!("{LEGACY_DIR}.db{suffix}"));
            let new = data.join(format!("{APP_DIR}.db{suffix}"));
            if old.exists() && !new.exists() {
                let _ = std::fs::rename(old, new);
            }
        }

        let paths = Paths {
            thumbs: cache.join("thumbs"),
            previews: cache.join("previews"),
            wallpapers,
            db: data.join(format!("{APP_DIR}.db")),
            config: config_dir.join("config.json"),
        };
        for dir in [&paths.thumbs, &paths.previews, &paths.wallpapers, &data, &config_dir] {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        Ok(paths)
    }
}
