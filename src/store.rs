//! Favorites and history in SQLite. Queries are sub-millisecond, so this lives
//! on the UI thread; move it behind a worker if it ever grows heavier.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use rusqlite::{Connection, params};

use crate::model::Item;

pub struct Store {
    conn: Connection,
}

/// A named, hand-picked group of wallpapers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collection {
    pub id: i64,
    pub name: String,
    pub count: u32,
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    #[cfg(test)]
    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS favorites (
                 id TEXT PRIMARY KEY,
                 item TEXT NOT NULL,
                 added_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS history (
                 id TEXT NOT NULL,
                 item TEXT NOT NULL,
                 applied_at INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS history_id ON history(id);
             CREATE TABLE IF NOT EXISTS downloads (
                 id TEXT PRIMARY KEY,
                 item TEXT NOT NULL,
                 path TEXT NOT NULL,
                 downloaded_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS collections (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 name TEXT NOT NULL UNIQUE,
                 created_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS collection_items (
                 collection_id INTEGER NOT NULL,
                 id TEXT NOT NULL,
                 item TEXT NOT NULL,
                 position INTEGER NOT NULL,
                 PRIMARY KEY (collection_id, id)
             );
             CREATE TABLE IF NOT EXISTS state (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );",
        )?;
        // The GUI and the auto-change timer (`--next`) may write at the same time.
        conn.busy_timeout(std::time::Duration::from_secs(3))?;
        Ok(Store { conn })
    }

    pub fn favorite_ids(&self) -> Result<HashSet<String>> {
        let mut stmt = self.conn.prepare("SELECT id FROM favorites")?;
        let ids = stmt.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
        Ok(ids)
    }

    pub fn set_favorite(&self, item: &Item, on: bool) -> Result<()> {
        if on {
            self.conn.execute(
                "INSERT OR REPLACE INTO favorites (id, item, added_at) VALUES (?1, ?2, ?3)",
                params![item.id, serde_json::to_string(item)?, now()],
            )?;
        } else {
            self.conn.execute("DELETE FROM favorites WHERE id = ?1", params![item.id])?;
        }
        Ok(())
    }

    pub fn favorites(&self) -> Result<Vec<Item>> {
        self.items("SELECT item FROM favorites ORDER BY added_at DESC, rowid DESC")
    }

    pub fn add_history(&self, item: &Item) -> Result<()> {
        self.conn.execute(
            "INSERT INTO history (id, item, applied_at) VALUES (?1, ?2, ?3)",
            params![item.id, serde_json::to_string(item)?, now()],
        )?;
        Ok(())
    }

    /// Most recently applied first, one entry per wallpaper.
    pub fn history(&self) -> Result<Vec<Item>> {
        // SQLite returns the bare `item` column from the row holding MAX(rowid).
        self.items(
            "SELECT item, MAX(rowid) AS last FROM history GROUP BY id ORDER BY last DESC LIMIT 500",
        )
    }

    pub fn add_download(&self, item: &Item, path: &Path) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO downloads (id, item, path, downloaded_at) VALUES (?1, ?2, ?3, ?4)",
            params![item.id, serde_json::to_string(item)?, path.to_string_lossy(), now()],
        )?;
        Ok(())
    }

    /// Forget a download; returns where its file was.
    pub fn remove_download(&self, id: &str) -> Result<Option<std::path::PathBuf>> {
        let path: Option<String> =
            self.conn.query_row("SELECT path FROM downloads WHERE id = ?1", params![id], |r| r.get(0)).ok();
        self.conn.execute("DELETE FROM downloads WHERE id = ?1", params![id])?;
        Ok(path.map(Into::into))
    }

    /// Where a downloaded wallpaper's file is.
    pub fn download_path(&self, id: &str) -> Option<std::path::PathBuf> {
        let path: Option<String> =
            self.conn.query_row("SELECT path FROM downloads WHERE id = ?1", params![id], |r| r.get(0)).ok();
        path.map(Into::into)
    }

    /// Whether a wallpaper has ever been applied or sits in a Collection.
    pub fn in_use(&self, id: &str) -> bool {
        let found = |sql: &str| self.conn.query_row(sql, params![id], |_| Ok(())).is_ok();
        found("SELECT 1 FROM history WHERE id = ?1 LIMIT 1") || found("SELECT 1 FROM collection_items WHERE id = ?1 LIMIT 1")
    }

    /// Every file path the Downloads list already knows.
    pub fn download_paths(&self) -> Result<std::collections::HashSet<String>> {
        let mut stmt = self.conn.prepare("SELECT path FROM downloads")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.filter_map(|r| r.ok()).collect())
    }

    /// Newest first; skips files that were deleted from disk since.
    pub fn downloads(&self) -> Result<Vec<Item>> {
        let mut stmt = self.conn.prepare("SELECT item, path FROM downloads ORDER BY downloaded_at DESC, rowid DESC")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            let (json, path) = row?;
            if Path::new(&path).exists()
                && let Ok(item) = serde_json::from_str(&json)
            {
                out.push(item);
            }
        }
        Ok(out)
    }

    /// How many times each wallpaper has been applied.
    pub fn apply_counts(&self) -> Result<HashMap<String, u32>> {
        let mut stmt = self.conn.prepare("SELECT id, COUNT(*) FROM history GROUP BY id")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    // ---- collections ----

    pub fn collections(&self) -> Result<Vec<Collection>> {
        let mut stmt = self.conn.prepare(
            "SELECT c.id, c.name, (SELECT COUNT(*) FROM collection_items i WHERE i.collection_id = c.id)
             FROM collections c ORDER BY c.name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |r| Ok(Collection { id: r.get(0)?, name: r.get(1)?, count: r.get(2)? }))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Creates the collection, or returns the existing one with that name.
    pub fn create_collection(&self, name: &str) -> Result<i64> {
        let name = name.trim();
        anyhow::ensure!(!name.is_empty(), "a collection needs a name");
        self.conn.execute("INSERT OR IGNORE INTO collections (name, created_at) VALUES (?1, ?2)", params![name, now()])?;
        Ok(self.conn.query_row("SELECT id FROM collections WHERE name = ?1", params![name], |r| r.get(0))?)
    }

    pub fn rename_collection(&self, id: i64, name: &str) -> Result<()> {
        let name = name.trim();
        anyhow::ensure!(!name.is_empty(), "a collection needs a name");
        self.conn.execute("UPDATE collections SET name = ?2 WHERE id = ?1", params![id, name])?;
        Ok(())
    }

    pub fn delete_collection(&self, id: i64) -> Result<()> {
        self.conn.execute("DELETE FROM collection_items WHERE collection_id = ?1", params![id])?;
        self.conn.execute("DELETE FROM collections WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Appends at the end; adding a wallpaper twice keeps its place.
    pub fn add_to_collection(&self, id: i64, item: &Item) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO collection_items (collection_id, id, item, position)
             VALUES (?1, ?2, ?3, (SELECT COALESCE(MAX(position), 0) + 1 FROM collection_items WHERE collection_id = ?1))",
            params![id, item.id, serde_json::to_string(item)?],
        )?;
        Ok(())
    }

    pub fn remove_from_collection(&self, id: i64, item_id: &str) -> Result<()> {
        self.conn.execute("DELETE FROM collection_items WHERE collection_id = ?1 AND id = ?2", params![id, item_id])?;
        Ok(())
    }

    /// In the order the person arranged.
    pub fn collection_items(&self, id: i64) -> Result<Vec<Item>> {
        let mut stmt = self
            .conn
            .prepare("SELECT item FROM collection_items WHERE collection_id = ?1 ORDER BY position, rowid")?;
        let rows = stmt.query_map(params![id], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for json in rows {
            if let Ok(item) = serde_json::from_str(&json?) {
                out.push(item);
            }
        }
        Ok(out)
    }

    /// Move one wallpaper earlier (`-1`) or later (`+1`) in its collection.
    pub fn move_in_collection(&self, id: i64, item_id: &str, delta: i32) -> Result<()> {
        let mut ids: Vec<String> = self.collection_items(id)?.into_iter().map(|i| i.id).collect();
        let Some(from) = ids.iter().position(|i| i == item_id) else { return Ok(()) };
        let to = (from as i64 + delta as i64).clamp(0, ids.len() as i64 - 1) as usize;
        let moved = ids.remove(from);
        ids.insert(to, moved);
        for (pos, item_id) in ids.iter().enumerate() {
            self.conn.execute(
                "UPDATE collection_items SET position = ?3 WHERE collection_id = ?1 AND id = ?2",
                params![id, item_id, pos as i64 + 1],
            )?;
        }
        Ok(())
    }

    // ---- small persistent state (where the Rotation is up to) ----

    pub fn state(&self, key: &str) -> Option<String> {
        self.conn.query_row("SELECT value FROM state WHERE key = ?1", params![key], |r| r.get(0)).ok()
    }

    pub fn set_state(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute("INSERT OR REPLACE INTO state (key, value) VALUES (?1, ?2)", params![key, value])?;
        Ok(())
    }

    fn items(&self, sql: &str) -> Result<Vec<Item>> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for json in rows {
            // Skip rows that no longer parse rather than failing the whole list.
            if let Ok(item) = serde_json::from_str(&json?) {
                out.push(item);
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str) -> Item {
        Item {
            id: id.into(),
            source: "test".into(),
            page_url: String::new(),
            full_url: format!("https://x/{id}.jpg"),
            thumb_url: String::new(),
            width: 1920,
            height: 1080,
            file_size: 1,
            ..Item::default()
        }
    }

    #[test]
    fn downloads_can_be_forgotten_and_use_is_known() {
        let s = Store::in_memory().unwrap();
        let it = Item { id: "a".into(), ..Item::default() };
        s.add_download(&it, Path::new("/tmp/a.jpg")).unwrap();
        assert!(!s.in_use("a"));
        assert_eq!(s.download_path("a"), Some("/tmp/a.jpg".into()));
        assert_eq!(s.download_path("b"), None);
        s.add_history(&it).unwrap();
        assert!(s.in_use("a"));
        assert_eq!(s.remove_download("a").unwrap(), Some("/tmp/a.jpg".into()));
        assert_eq!(s.remove_download("a").unwrap(), None);
        assert!(s.download_paths().unwrap().is_empty());
    }

    #[test]
    fn favorites_roundtrip() {
        let s = Store::in_memory().unwrap();
        s.set_favorite(&item("a"), true).unwrap();
        s.set_favorite(&item("b"), true).unwrap();
        s.set_favorite(&item("a"), false).unwrap();
        assert_eq!(s.favorite_ids().unwrap(), HashSet::from(["b".to_string()]));
        assert_eq!(s.favorites().unwrap()[0].id, "b");
    }

    #[test]
    fn downloads_hide_deleted_files() {
        let s = Store::in_memory().unwrap();
        let exists = std::env::current_exe().unwrap();
        s.add_download(&item("a"), &exists).unwrap();
        s.add_download(&item("b"), Path::new("/nonexistent/b.jpg")).unwrap();
        s.add_download(&item("a"), &exists).unwrap(); // re-download doesn't duplicate
        let ids: Vec<_> = s.downloads().unwrap().into_iter().map(|i| i.id).collect();
        assert_eq!(ids, ["a"]);
    }

    #[test]
    fn collections_keep_order_and_move() {
        let s = Store::in_memory().unwrap();
        let work = s.create_collection(" Work ").unwrap();
        assert_eq!(s.create_collection("Work").unwrap(), work); // same name → same collection
        let weekend = s.create_collection("Weekend").unwrap();
        for id in ["a", "b", "c", "a"] {
            s.add_to_collection(work, &item(id)).unwrap();
        }
        s.add_to_collection(weekend, &item("a")).unwrap(); // one wallpaper, two collections
        let ids = |c| s.collection_items(c).unwrap().into_iter().map(|i| i.id).collect::<Vec<_>>();
        assert_eq!(ids(work), ["a", "b", "c"]);
        s.move_in_collection(work, "c", -1).unwrap();
        s.move_in_collection(work, "a", -1).unwrap(); // already first
        assert_eq!(ids(work), ["a", "c", "b"]);
        s.remove_from_collection(work, "c").unwrap();
        assert_eq!(ids(work), ["a", "b"]);
        let all = s.collections().unwrap();
        assert_eq!(all.iter().map(|c| (c.name.as_str(), c.count)).collect::<Vec<_>>(), [("Weekend", 1), ("Work", 2)]);
        s.rename_collection(work, "Office").unwrap();
        s.delete_collection(weekend).unwrap();
        assert_eq!(s.collections().unwrap().len(), 1);
        assert!(s.create_collection("  ").is_err());
    }

    #[test]
    fn state_roundtrip() {
        let s = Store::in_memory().unwrap();
        assert_eq!(s.state("k"), None);
        s.set_state("k", "1").unwrap();
        s.set_state("k", "2").unwrap();
        assert_eq!(s.state("k").as_deref(), Some("2"));
    }

    #[test]
    fn counts_applies() {
        let s = Store::in_memory().unwrap();
        for id in ["a", "b", "a"] {
            s.add_history(&item(id)).unwrap();
        }
        let c = s.apply_counts().unwrap();
        assert_eq!((c["a"], c["b"]), (2, 1));
    }

    #[test]
    fn history_dedupes_and_orders_by_latest() {
        let s = Store::in_memory().unwrap();
        for id in ["a", "b", "a", "c"] {
            s.add_history(&item(id)).unwrap();
        }
        let ids: Vec<_> = s.history().unwrap().into_iter().map(|i| i.id).collect();
        assert_eq!(ids, ["c", "a", "b"]);
    }
}
