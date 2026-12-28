use std::fs;
use std::path::Path;
use std::sync::Arc;

use rusqlite::{params, Connection, OptionalExtension};

use crate::config::Config;
use crate::history::{
    hash_parts, now_ms, ClipItem, ClipKind, Captured,
};
use crate::paths::Paths;

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, String> {
        let conn = Connection::open(path).map_err(|e| format!("open db: {e}"))?;
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        let _ = conn.pragma_update(None, "synchronous", "NORMAL");
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS items (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL,
                hash TEXT NOT NULL UNIQUE,
                created_at INTEGER NOT NULL,
                last_used_at INTEGER NOT NULL,
                pinned INTEGER NOT NULL DEFAULT 0,
                source_app TEXT,
                text TEXT,
                image_file TEXT,
                thumb_file TEXT,
                files TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_items_last_used ON items(last_used_at DESC);",
        )
        .map_err(|e| format!("init db: {e}"))?;
        Ok(Self { conn })
    }

    pub fn load_items(&self) -> Result<Vec<ClipItem>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, kind, hash, created_at, last_used_at, pinned, source_app,
                        text, image_file, thumb_file, files
                 FROM items ORDER BY pinned DESC, last_used_at DESC, id DESC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                let kind: String = row.get(1)?;
                let files: Option<String> = row.get(10)?;
                Ok((
                    row.get::<_, i64>(0)?,
                    kind,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)? != 0,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<String>>(7)?,
                    row.get::<_, Option<String>>(8)?,
                    row.get::<_, Option<String>>(9)?,
                    files,
                ))
            })
            .map_err(|e| e.to_string())?;

        let mut items = Vec::new();
        for row in rows {
            let (id, kind, hash, created_at, last_used_at, pinned, source_app, text, image_file, thumb_file, files) =
                row.map_err(|e| e.to_string())?;
            let Some(kind) = ClipKind::from_str(&kind) else {
                continue;
            };
            let files = files
                .map(|s| s.split('\n').filter(|p| !p.is_empty()).map(str::to_string).collect())
                .unwrap_or_default();
            items.push(ClipItem {
                id,
                kind,
                hash,
                created_at,
                last_used_at,
                pinned,
                source_app,
                text: text.map(Arc::from),
                image_file,
                thumb_file,
                files,
            });
        }
        Ok(items)
    }

    pub fn insert_item(&self, item: &ClipItem) -> Result<i64, String> {
        self.conn
            .execute(
                "INSERT INTO items (kind, hash, created_at, last_used_at, pinned, source_app, text, image_file, thumb_file, files)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    item.kind.as_str(),
                    item.hash,
                    item.created_at,
                    item.last_used_at,
                    if item.pinned { 1 } else { 0 },
                    item.source_app,
                    item.text.as_deref(),
                    item.image_file,
                    item.thumb_file,
                    if item.files.is_empty() { None } else { Some(item.files.join("\n")) },
                ],
            )
            .map_err(|e| format!("insert item: {e}"))?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn update_last_used(&self, id: i64, ts: i64) -> Result<(), String> {
        self.conn
            .execute("UPDATE items SET last_used_at = ?1 WHERE id = ?2", params![ts, id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn update_pinned(&self, id: i64, pinned: bool) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE items SET pinned = ?1 WHERE id = ?2",
                params![if pinned { 1 } else { 0 }, id],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn delete_item(&self, id: i64) -> Result<(), String> {
        self.conn
            .execute("DELETE FROM items WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    #[allow(dead_code)]
    pub fn get_by_hash(&self, hash: &str) -> Result<Option<i64>, String> {
        self.conn
            .query_row("SELECT id FROM items WHERE hash = ?1", params![hash], |r| r.get(0))
            .optional()
            .map_err(|e| e.to_string())
    }
}

pub struct Core {
    pub store: Store,
    pub config: Config,
    pub items: Vec<ClipItem>,
    pub revision: u64,
}

impl Core {
    pub fn new(store: Store, config: Config, mut items: Vec<ClipItem>) -> Self {
        items.sort_by(sort_order);
        Self {
            store,
            config,
            items,
            revision: 1,
        }
    }

    fn sort_items(&mut self) {
        self.items.sort_by(sort_order);
    }

    pub fn add_capture(
        &mut self,
        cap: Captured,
        paths: &Paths,
        source_app: Option<String>,
    ) -> Result<(), String> {
        let hash = match cap.kind {
            ClipKind::Text => {
                let text = cap.text.as_deref().unwrap_or("");
                if text.is_empty() {
                    return Ok(());
                }
                hash_parts(&[b"text", text.as_bytes()])
            }
            ClipKind::Image => {
                let Some(png) = cap.png.as_deref() else {
                    return Ok(());
                };
                hash_parts(&[b"image", png])
            }
            ClipKind::Files => {
                if cap.files.is_empty() {
                    return Ok(());
                }
                hash_parts(&[b"files", cap.files.join("\n").as_bytes()])
            }
        };

        let now = now_ms();
        if let Some(existing) = self.items.iter_mut().find(|i| i.hash == hash) {
            existing.last_used_at = now;
            if source_app.is_some() {
                existing.source_app = source_app;
            }
            self.store.update_last_used(existing.id, now)?;
            self.sort_items();
            self.revision += 1;
            return Ok(());
        }

        let mut image_file = None;
        let mut thumb_file = None;
        if cap.kind == ClipKind::Image {
            let name = format!("{hash}.png");
            if let Some(png) = cap.png.as_deref() {
                fs::write(paths.image_path(&name), png)
                    .map_err(|e| format!("write image: {e}"))?;
            }
            if let Some(thumb) = cap.thumb_png.as_deref() {
                fs::write(paths.thumb_path(&name), thumb)
                    .map_err(|e| format!("write thumb: {e}"))?;
            }
            image_file = Some(name.clone());
            thumb_file = Some(name);
        }

        let mut item = ClipItem {
            id: 0,
            kind: cap.kind,
            hash,
            created_at: now,
            last_used_at: now,
            pinned: false,
            source_app,
            text: cap.text.map(Arc::from),
            image_file,
            thumb_file,
            files: cap.files,
        };
        item.id = self.store.insert_item(&item)?;
        self.items.push(item);
        self.prune(paths)?;
        self.sort_items();
        self.revision += 1;
        Ok(())
    }

    pub fn touch(&mut self, id: i64) {
        let now = now_ms();
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
            item.last_used_at = now;
            let _ = self.store.update_last_used(id, now);
            self.sort_items();
            self.revision += 1;
        }
    }

    pub fn toggle_pin(&mut self, id: i64) {
        if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
            item.pinned = !item.pinned;
            let pinned = item.pinned;
            let _ = self.store.update_pinned(id, pinned);
            self.sort_items();
            self.revision += 1;
        }
    }

    pub fn delete(&mut self, id: i64, paths: &Paths) {
        if let Err(e) = self.remove_item(id, paths) {
            eprintln!("rustyclip: delete failed: {e}");
        }
    }

    fn remove_item(&mut self, id: i64, paths: &Paths) -> Result<(), String> {
        if let Some(pos) = self.items.iter().position(|i| i.id == id) {
            let item = self.items.remove(pos);
            if item.kind == ClipKind::Image {
                if let Some(name) = item.image_file.as_deref() {
                    crate::paths::remove_if_exists(&paths.image_path(name));
                }
                if let Some(name) = item.thumb_file.as_deref() {
                    crate::paths::remove_if_exists(&paths.thumb_path(name));
                }
            }
            self.store.delete_item(id)?;
            self.revision += 1;
        }
        Ok(())
    }

    fn prune(&mut self, paths: &Paths) -> Result<(), String> {
        let now = now_ms();
        let max_items = self.config.max_items.max(1);
        let mut remove_ids: Vec<i64> = Vec::new();

        if self.config.max_age_days > 0 {
            let cutoff = now - (self.config.max_age_days as i64) * 86_400_000;
            for item in &self.items {
                if !item.pinned && item.last_used_at < cutoff {
                    remove_ids.push(item.id);
                }
            }
        }

        let mut unpinned: Vec<i64> = self
            .items
            .iter()
            .filter(|i| !i.pinned && !remove_ids.contains(&i.id))
            .map(|i| i.id)
            .collect();
        if unpinned.len() > max_items {
            for id in unpinned.drain(max_items..) {
                remove_ids.push(id);
            }
        }

        for id in remove_ids {
            self.remove_item(id, paths)?;
        }
        Ok(())
    }
}

fn sort_order(a: &ClipItem, b: &ClipItem) -> std::cmp::Ordering {
    b.pinned
        .cmp(&a.pinned)
        .then(b.last_used_at.cmp(&a.last_used_at))
        .then(b.id.cmp(&a.id))
}
