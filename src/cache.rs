//! Keeps the cache folders (thumbnails and previews) under a size limit by
//! deleting the files that were used longest ago.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// What the cache may hold when the person hasn't chosen a size.
pub const DEFAULT_LIMIT_MB: u64 = 500;
/// The sizes offered in Settings.
pub const LIMITS_MB: [u64; 4] = [250, 500, 1024, 2048];
/// Trimming goes this far under the limit, so it isn't needed again at once.
const TRIM_TO: f64 = 0.8;

/// Stills made from the person's own files and installed wallpapers. They are
/// small, slow to make again (ffmpeg on a 5K picture), and some lists expect
/// them to be there, so they are never deleted.
fn kept(name: &str) -> bool {
    name.starts_with("local-") || name.starts_with("file-")
}

/// Mark a cached file as just used, so it is among the last to be deleted.
pub fn touch(path: &Path) {
    if let Ok(file) = std::fs::File::options().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

/// Delete the least recently used files in `dirs` until they hold no more than
/// `limit` bytes together. Returns (files deleted, bytes freed).
pub fn trim(dirs: &[&Path], limit: u64) -> (usize, u64) {
    let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    let mut total = 0;
    for dir in dirs {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            total += meta.len();
            if !kept(&entry.file_name().to_string_lossy()) {
                files.push((meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len(), entry.path()));
            }
        }
    }
    if total <= limit {
        return (0, 0);
    }
    let target = (limit as f64 * TRIM_TO) as u64;
    files.sort();
    let (mut deleted, mut freed) = (0, 0);
    for (_, size, path) in files {
        if total - freed <= target {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            deleted += 1;
            freed += size;
        }
    }
    (deleted, freed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn oldest_files_go_first_and_own_stills_stay() {
        let dir = std::env::temp_dir().join(format!("freepaper-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let old = SystemTime::now() - Duration::from_secs(3600);
        for (name, age) in [("a.jpg", 30), ("b.jpg", 20), ("c.jpg", 10), ("local-1.jpg", 40), ("file-2.jpg", 50)] {
            let path = dir.join(name);
            std::fs::write(&path, vec![0u8; 1000]).unwrap();
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(old - Duration::from_secs(age)).unwrap();
        }
        // under the limit: nothing happens
        assert_eq!(trim(&[&dir], 5000), (0, 0));
        // "a" was used again just now, so "b" is the oldest
        touch(&dir.join("a.jpg"));
        // 5000 held, limit 4500 → down to 3600: two files go, oldest first
        assert_eq!(trim(&[&dir], 4500), (2, 2000));
        let mut left: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["a.jpg", "file-2.jpg", "local-1.jpg"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
