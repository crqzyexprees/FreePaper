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
