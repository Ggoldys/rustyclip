use std::collections::HashSet;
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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClearHistoryOutcome {
    pub removed: usize,
    pub file_errors: Vec<String>,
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
                .map(|s| {
                    // New rows are NUL-separated (NUL is illegal in Windows paths);
                    // legacy rows used newline separation.
                    let sep = if s.contains('\0') { '\0' } else { '\n' };
                    s.split(sep)
                        .filter(|p| !p.is_empty())
                        .map(str::to_string)
                        .collect()
                })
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
                    if item.files.is_empty() { None } else { Some(item.files.join("\0")) },
                ],
            )
            .map_err(|e| format!("insert item: {e}"))?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn update_last_used(
        &self,
        id: i64,
        ts: i64,
        source_app: Option<&str>,
    ) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE items SET last_used_at = ?1, source_app = COALESCE(?2, source_app) WHERE id = ?3",
                params![ts, source_app, id],
            )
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

    pub fn delete_items(&self, ids: &[i64]) -> Result<(), String> {
        if ids.is_empty() {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction().map_err(|e| e.to_string())?;
        {
            let mut stmt = tx
                .prepare("DELETE FROM items WHERE id = ?1")
                .map_err(|e| e.to_string())?;
            for id in ids {
                stmt.execute(params![id]).map_err(|e| e.to_string())?;
            }
        }
        tx.commit().map_err(|e| e.to_string())
    }

    pub fn clear_all(&self) -> Result<(), String> {
        let tx = self.conn.unchecked_transaction().map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM items", [])
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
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
                let mut parts: Vec<&[u8]> = Vec::with_capacity(cap.files.len() + 1);
                parts.push(b"files");
                for file in &cap.files {
                    parts.push(file.as_bytes());
                }
                hash_parts(&parts)
            }
        };

        let now = now_ms();
        let existing_pos = self.items.iter().position(|i| i.hash == hash).or_else(|| {
            if cap.kind == ClipKind::Files {
                self.items
                    .iter()
                    .position(|i| i.kind == ClipKind::Files && i.files == cap.files)
            } else {
                None
            }
        });
        if let Some(pos) = existing_pos {
            let id = self.items[pos].id;
            // Persist first: if SQLite fails, the in-memory item stays untouched.
            self.store.update_last_used(id, now, source_app.as_deref())?;
            let item = &mut self.items[pos];
            item.last_used_at = now;
            if source_app.is_some() {
                item.source_app = source_app;
            }
            self.sort_items();
            self.revision += 1;
            return Ok(());
        }

        let mut image_file = None;
        let mut thumb_file = None;
        let mut created_files: Vec<std::path::PathBuf> = Vec::new();
        if cap.kind == ClipKind::Image {
            let name = format!("{hash}.png");
            if let Some(png) = cap.png.as_deref() {
                let path = paths.image_path(&name);
                if let Err(e) = fs::write(&path, png) {
                    return Err(format!("write image: {e}"));
                }
                created_files.push(path);
            }
            if let Some(thumb) = cap.thumb_png.as_deref() {
                let path = paths.thumb_path(&name);
                if let Err(e) = fs::write(&path, thumb) {
                    for file in &created_files {
                        crate::paths::remove_if_exists(file);
                    }
                    return Err(format!("write thumb: {e}"));
                }
                created_files.push(path);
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
        match self.store.insert_item(&item) {
            Ok(id) => item.id = id,
            Err(e) => {
                for file in &created_files {
                    crate::paths::remove_if_exists(file);
                }
                return Err(e);
            }
        }
        self.items.push(item);
        self.sort_items();
        // The new capture is already persisted: a pruning failure must not hide it.
        if let Err(e) = self.prune(paths) {
            crate::platform::log_line(&format!("prune after capture failed: {e}"));
        }
        self.revision += 1;
        Ok(())
    }

    pub fn touch(&mut self, id: i64) {
        let Some(pos) = self.items.iter().position(|i| i.id == id) else {
            return;
        };
        let now = now_ms();
        match self.store.update_last_used(id, now, None) {
            Ok(()) => {
                self.items[pos].last_used_at = now;
                self.sort_items();
                self.revision += 1;
            }
            Err(e) => {
                crate::platform::log_line(&format!(
                    "failed to update last_used_at for item {id}: {e}"
                ));
            }
        }
    }

    pub fn toggle_pin(&mut self, id: i64) {
        let Some(pos) = self.items.iter().position(|i| i.id == id) else {
            return;
        };
        let pinned = !self.items[pos].pinned;
        match self.store.update_pinned(id, pinned) {
            Ok(()) => {
                self.items[pos].pinned = pinned;
                self.sort_items();
                self.revision += 1;
            }
            Err(e) => {
                crate::platform::log_line(&format!(
                    "failed to update pin state for item {id}: {e}"
                ));
            }
        }
    }

    pub fn delete(&mut self, id: i64, paths: &Paths) {
        if let Err(e) = self.remove_item(id, paths) {
            eprintln!("rustyclip: delete failed: {e}");
        }
    }

    fn remove_item(&mut self, id: i64, paths: &Paths) -> Result<(), String> {
        let Some(pos) = self.items.iter().position(|i| i.id == id) else {
            return Ok(());
        };
        // Delete the DB row first: if it fails, the in-memory list and the image
        // files stay consistent with the database (no orphaned cleanup).
        self.store.delete_item(id)?;
        let item = self.items.remove(pos);
        remove_item_files(&item, paths);
        self.revision += 1;
        Ok(())
    }

    pub fn prune_on_startup(&mut self, paths: &Paths) {
        if let Err(e) = self.prune(paths) {
            crate::platform::log_line(&format!("startup prune failed: {e}"));
        }
    }

    fn prune(&mut self, paths: &Paths) -> Result<(), String> {
        let now = now_ms();
        let max_items = self.config.max_items.max(1);
        let mut remove_ids: Vec<i64> = Vec::new();
        let mut remove_set: HashSet<i64> = HashSet::new();

        if self.config.max_age_days > 0 {
            let days = i64::try_from(self.config.max_age_days).unwrap_or(i64::MAX);
            let cutoff = now.saturating_sub(days.saturating_mul(86_400_000));
            for item in &self.items {
                if !item.pinned && item.last_used_at < cutoff {
                    remove_ids.push(item.id);
                    remove_set.insert(item.id);
                }
            }
        }

        let mut unpinned: Vec<i64> = self
            .items
            .iter()
            .filter(|i| !i.pinned && !remove_set.contains(&i.id))
            .map(|i| i.id)
            .collect();
        if unpinned.len() > max_items {
            for id in unpinned.drain(max_items..) {
                remove_set.insert(id);
                remove_ids.push(id);
            }
        }
        if remove_ids.is_empty() {
            return Ok(());
        }
        // Delete the whole batch in one transaction and only then touch memory and
        // image files, so a failed prune leaves the history consistent.
        self.store.delete_items(&remove_ids)?;
        for item in std::mem::take(&mut self.items) {
            if remove_set.contains(&item.id) {
                remove_item_files(&item, paths);
            } else {
                self.items.push(item);
            }
        }
        self.revision += 1;
        Ok(())
    }
}

fn remove_item_files(item: &ClipItem, paths: &Paths) {
    if item.kind != ClipKind::Image {
        return;
    }
    if let Some(name) = item.image_file.as_deref() {
        if let Some(path) = paths.image_path_checked(name) {
            crate::paths::remove_if_exists(&path);
        } else {
            crate::platform::log_line(&format!(
                "refusing to remove image with unexpected file name: {name}"
            ));
        }
    }
    if let Some(name) = item.thumb_file.as_deref() {
        if let Some(path) = paths.thumb_path_checked(name) {
            crate::paths::remove_if_exists(&path);
        } else {
            crate::platform::log_line(&format!(
                "refusing to remove thumb with unexpected file name: {name}"
            ));
        }
    }
}

pub fn clear_media_storage(paths: &Paths) -> Vec<String> {
    let mut errors = Vec::new();
    for dir in [&paths.images, &paths.thumbs] {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) => {
                errors.push(format!("read_dir {}: {e}", dir.display()));
                continue;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    errors.push(format!("read_dir {}: {e}", dir.display()));
                    continue;
                }
            };
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if !crate::paths::is_safe_media_name(name) {
                continue;
            }
            let path = entry.path();
            if let Err(e) = fs::remove_file(&path) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    errors.push(format!("remove {}: {e}", path.display()));
                }
            }
        }
    }
    errors
}

fn sort_order(a: &ClipItem, b: &ClipItem) -> std::cmp::Ordering {
    b.pinned
        .cmp(&a.pinned)
        .then(b.last_used_at.cmp(&a.last_used_at))
        .then(b.id.cmp(&a.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_paths(tag: &str) -> Paths {
        let root = std::env::temp_dir().join(format!("rustyclip_test_{}_{}", tag, now_ms()));
        let paths = Paths::from_root(root);
        paths.ensure().unwrap();
        paths
    }

    fn text_capture(text: &str) -> Captured {
        Captured {
            kind: ClipKind::Text,
            text: Some(text.to_string()),
            png: None,
            thumb_png: None,
            files: Vec::new(),
        }
    }

    #[test]
    fn new_capture_survives_prune_at_limit() {
        let paths = temp_paths("prune");
        let config = Config {
            max_items: 3,
            max_age_days: 0,
            ..Config::default()
        };
        let store = Store::open(&paths.db).unwrap();
        let mut core = Core::new(store, config, Vec::new());
        for text in ["one", "two", "three", "four"] {
            core.add_capture(text_capture(text), &paths, Some("test.exe".to_string()))
                .unwrap();
        }
        assert_eq!(core.items.len(), 3);
        let texts: Vec<&str> = core
            .items
            .iter()
            .map(|i| i.text.as_deref().unwrap_or(""))
            .collect();
        assert!(texts.contains(&"four"), "newest capture was pruned: {texts:?}");
        assert!(texts.contains(&"two"), "wrong survivors: {texts:?}");
        assert!(!texts.contains(&"one"), "oldest item should be pruned: {texts:?}");

        let reloaded = Store::open(&paths.db).unwrap().load_items().unwrap();
        assert_eq!(reloaded.len(), 3);
        assert!(reloaded.iter().any(|i| i.text.as_deref() == Some("four")));
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn dedup_capture_persists_source_app() {
        let paths = temp_paths("source");
        let store = Store::open(&paths.db).unwrap();
        let mut core = Core::new(store, Config::default(), Vec::new());
        core.add_capture(text_capture("same"), &paths, Some("first.exe".to_string()))
            .unwrap();
        core.add_capture(text_capture("same"), &paths, Some("second.exe".to_string()))
            .unwrap();
        assert_eq!(core.items.len(), 1);
        assert_eq!(core.items[0].source_app.as_deref(), Some("second.exe"));

        let reloaded = Store::open(&paths.db).unwrap().load_items().unwrap();
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded[0].source_app.as_deref(), Some("second.exe"));
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn files_with_newline_survive_roundtrip() {
        let paths = temp_paths("files_newline");
        let store = Store::open(&paths.db).unwrap();
        let mut core = Core::new(store, Config::default(), Vec::new());
        let files = vec![
            "C:\\temp\\line1\nline2.txt".to_string(),
            "D:\\обычный\\файл.txt".to_string(),
        ];
        let cap = Captured {
            kind: ClipKind::Files,
            text: None,
            png: None,
            thumb_png: None,
            files: files.clone(),
        };
        core.add_capture(cap, &paths, None).unwrap();
        let reloaded = Store::open(&paths.db).unwrap().load_items().unwrap();
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded[0].files, files);
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn file_lists_differing_by_newline_do_not_collide() {
        let paths = temp_paths("files_hash_collision");
        let store = Store::open(&paths.db).unwrap();
        let mut core = Core::new(store, Config::default(), Vec::new());
        let newline_path = Captured {
            kind: ClipKind::Files,
            text: None,
            png: None,
            thumb_png: None,
            files: vec!["C:\\a\nb.txt".to_string()],
        };
        let two_paths = Captured {
            kind: ClipKind::Files,
            text: None,
            png: None,
            thumb_png: None,
            files: vec!["C:\\a".to_string(), "b.txt".to_string()],
        };
        core.add_capture(newline_path, &paths, None).unwrap();
        core.add_capture(two_paths, &paths, None).unwrap();
        assert_eq!(core.items.len(), 2);
        let reloaded = Store::open(&paths.db).unwrap().load_items().unwrap();
        assert_eq!(reloaded.len(), 2);
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn legacy_file_hash_still_dedups_by_contents() {
        let paths = temp_paths("files_legacy_hash");
        let files = vec!["C:\\one.txt".to_string(), "C:\\two.txt".to_string()];
        let legacy_hash = hash_parts(&[b"files", files.join("\n").as_bytes()]);
        let store = Store::open(&paths.db).unwrap();
        let id = store
            .insert_item(&ClipItem {
                id: 0,
                kind: ClipKind::Files,
                hash: legacy_hash,
                created_at: 1,
                last_used_at: 1,
                pinned: false,
                source_app: Some("old.exe".to_string()),
                text: None,
                image_file: None,
                thumb_file: None,
                files: files.clone(),
            })
            .unwrap();
        assert!(id > 0);
        let items = Store::open(&paths.db).unwrap().load_items().unwrap();
        let mut core = Core::new(Store::open(&paths.db).unwrap(), Config::default(), items);
        core.add_capture(
            Captured {
                kind: ClipKind::Files,
                text: None,
                png: None,
                thumb_png: None,
                files,
            },
            &paths,
            Some("new.exe".to_string()),
        )
        .unwrap();
        assert_eq!(core.items.len(), 1);
        assert_eq!(core.items[0].source_app.as_deref(), Some("new.exe"));
        assert!(core.items[0].last_used_at > 1);
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    #[test]
    #[ignore = "stress test for large histories"]
    fn large_history_load_prune_and_capture_stress() {
        use std::time::{Duration, Instant};

        let paths = temp_paths("large_history_stress");
        let total = 20_000usize;
        let started = Instant::now();
        {
            let store = Store::open(&paths.db).unwrap();
            store.conn.execute_batch("BEGIN IMMEDIATE").unwrap();
            for i in 0..total {
                let text = format!("item {i:05} {}", "x".repeat(200));
                let hash = hash_parts(&[b"text", text.as_bytes()]);
                let ts = now_ms() - (total - i) as i64;
                store
                    .conn
                    .execute(
                        "INSERT INTO items (kind, hash, created_at, last_used_at, pinned, source_app, text, image_file, thumb_file, files)
                         VALUES ('text', ?1, ?2, ?3, 0, NULL, ?4, NULL, NULL, NULL)",
                        rusqlite::params![hash, ts, ts, text],
                    )
                    .unwrap();
            }
            store.conn.execute_batch("COMMIT").unwrap();
        }
        let insert_time = started.elapsed();

        let load_started = Instant::now();
        let store = Store::open(&paths.db).unwrap();
        let items = store.load_items().unwrap();
        let load_time = load_started.elapsed();
        assert_eq!(items.len(), total);

        let config = Config {
            max_items: 1000,
            max_age_days: 36_500,
            ..Config::default()
        };
        let mut core = Core::new(store, config, items);
        let prune_started = Instant::now();
        core.prune_on_startup(&paths);
        let prune_time = prune_started.elapsed();
        assert_eq!(core.items.len(), 1000);
        let reloaded = Store::open(&paths.db).unwrap().load_items().unwrap();
        assert_eq!(reloaded.len(), 1000);

        let capture_started = Instant::now();
        for i in 0..200 {
            let text = format!("new item {i:03} {}", "y".repeat(200));
            core.add_capture(text_capture(&text), &paths, None).unwrap();
        }
        let capture_time = capture_started.elapsed();
        assert_eq!(core.items.len(), 1000);

        eprintln!(
            "large history ({total} items): insert {insert_time:?}, load {load_time:?}, prune_to_1000 {prune_time:?}, 200 captures {capture_time:?}"
        );
        let total_time = started.elapsed();
        assert!(
            total_time < Duration::from_secs(30),
            "large history stress test took too long: {total_time:?}"
        );
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn corrupted_image_name_does_not_delete_outside_file() {
        let paths = temp_paths("malicious_name");
        let outside = paths.root.join("outside.png");
        fs::write(&outside, b"important").unwrap();
        let store = Store::open(&paths.db).unwrap();
        let item = ClipItem {
            id: 0,
            kind: ClipKind::Image,
            hash: "hash".to_string(),
            created_at: 1,
            last_used_at: 1,
            pinned: false,
            source_app: None,
            text: None,
            image_file: Some("../outside.png".to_string()),
            thumb_file: Some("..\\outside.png".to_string()),
            files: Vec::new(),
        };
        let id = store.insert_item(&item).unwrap();
        let mut item = item;
        item.id = id;
        let store = Store::open(&paths.db).unwrap();
        let mut core = Core::new(store, Config::default(), vec![item]);
        core.delete(id, &paths);
        assert!(core.items.is_empty());
        assert!(outside.exists(), "file outside images dir must not be deleted");
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn startup_prune_applies_limits() {
        let paths = temp_paths("startup_prune");
        let store = Store::open(&paths.db).unwrap();
        let mut writer = Core::new(store, Config::default(), Vec::new());
        for text in ["a", "b", "c", "d"] {
            writer.add_capture(text_capture(text), &paths, None).unwrap();
        }
        assert_eq!(writer.items.len(), 4);

        let store = Store::open(&paths.db).unwrap();
        let items = store.load_items().unwrap();
        let config = Config {
            max_items: 2,
            max_age_days: 0,
            ..Config::default()
        };
        let mut core = Core::new(store, config, items);
        assert_eq!(core.items.len(), 4);
        core.prune_on_startup(&paths);
        assert_eq!(core.items.len(), 2);
        let texts: Vec<&str> = core
            .items
            .iter()
            .map(|i| i.text.as_deref().unwrap_or(""))
            .collect();
        assert!(texts.contains(&"d") && texts.contains(&"c"), "{texts:?}");
        let reloaded = Store::open(&paths.db).unwrap().load_items().unwrap();
        assert_eq!(reloaded.len(), 2);
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn prune_failure_does_not_hide_new_capture() {
        let paths = temp_paths("prune_fail");
        let store = Store::open(&paths.db).unwrap();
        let config = Config {
            max_items: 1,
            max_age_days: 0,
            ..Config::default()
        };
        let mut core = Core::new(store, config, Vec::new());
        core.store
            .conn
            .execute_batch(
                "CREATE TRIGGER block_delete BEFORE DELETE ON items \
                 BEGIN SELECT RAISE(FAIL, 'delete blocked'); END;",
            )
            .unwrap();
        core.add_capture(text_capture("one"), &paths, None).unwrap();
        let rev_before = core.revision;
        let res = core.add_capture(text_capture("two"), &paths, None);
        assert!(res.is_ok(), "capture must be saved even if prune fails: {res:?}");
        assert!(core.revision > rev_before);
        assert!(core
            .items
            .iter()
            .any(|i| i.text.as_deref() == Some("two")));
        let reloaded = Store::open(&paths.db).unwrap().load_items().unwrap();
        assert!(reloaded.iter().any(|i| i.text.as_deref() == Some("two")));
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn huge_max_age_days_does_not_overflow() {
        let paths = temp_paths("age_overflow");
        let store = Store::open(&paths.db).unwrap();
        let config = Config {
            max_age_days: u64::MAX,
            ..Config::default()
        };
        let mut core = Core::new(store, config, Vec::new());
        core.add_capture(text_capture("keep me"), &paths, None)
            .unwrap();
        assert_eq!(core.items.len(), 1);
        assert_eq!(core.items[0].text.as_deref(), Some("keep me"));
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn dedup_db_failure_keeps_in_memory_item_unchanged() {
        let paths = temp_paths("dedup_fail");
        let store = Store::open(&paths.db).unwrap();
        let mut core = Core::new(store, Config::default(), Vec::new());
        core.add_capture(text_capture("same"), &paths, Some("first.exe".to_string()))
            .unwrap();
        let id = core.items[0].id;
        core.store.update_last_used(id, 1, None).unwrap();
        core.items[0].last_used_at = 1;
        let rev = core.revision;

        core.store.conn.execute_batch("DROP TABLE items").unwrap();
        let res = core.add_capture(
            text_capture("same"),
            &paths,
            Some("second.exe".to_string()),
        );
        assert!(res.is_err());
        assert_eq!(core.items.len(), 1);
        assert_eq!(core.items[0].last_used_at, 1);
        assert_eq!(core.items[0].source_app.as_deref(), Some("first.exe"));
        assert_eq!(core.revision, rev);
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn failed_touch_and_pin_updates_keep_in_memory_state() {
        let paths = temp_paths("update_fail");
        let store = Store::open(&paths.db).unwrap();
        let mut core = Core::new(store, Config::default(), Vec::new());
        core.add_capture(text_capture("item"), &paths, Some("a.exe".to_string()))
            .unwrap();
        let id = core.items[0].id;
        core.store.update_last_used(id, 1, None).unwrap();
        core.items[0].last_used_at = 1;
        let rev = core.revision;

        core.store.conn.execute_batch("DROP TABLE items").unwrap();
        core.toggle_pin(id);
        core.touch(id);

        assert!(!core.items[0].pinned);
        assert_eq!(core.items[0].last_used_at, 1);
        assert_eq!(core.revision, rev);
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn image_files_removed_when_db_insert_fails() {
        let paths = temp_paths("image_cleanup");
        let store = Store::open(&paths.db).unwrap();
        store.conn.execute_batch("DROP TABLE items").unwrap();
        let mut core = Core::new(store, Config::default(), Vec::new());
        let cap = Captured {
            kind: ClipKind::Image,
            text: None,
            png: Some(vec![1, 2, 3]),
            thumb_png: Some(vec![4, 5]),
            files: Vec::new(),
        };
        let res = core.add_capture(cap, &paths, None);
        assert!(res.is_err());
        assert!(core.items.is_empty());
        assert_eq!(std::fs::read_dir(&paths.images).unwrap().count(), 0);
        assert_eq!(std::fs::read_dir(&paths.thumbs).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn delete_db_failure_keeps_item_and_files() {
        let paths = temp_paths("delete_fail");
        let store = Store::open(&paths.db).unwrap();
        let mut core = Core::new(store, Config::default(), Vec::new());
        let cap = Captured {
            kind: ClipKind::Image,
            text: None,
            png: Some(vec![1, 2, 3]),
            thumb_png: Some(vec![4, 5]),
            files: Vec::new(),
        };
        core.add_capture(cap, &paths, Some("app.exe".to_string())).unwrap();
        let item = core.items[0].clone();
        let image_path = paths.image_path(item.image_file.as_deref().unwrap());
        let thumb_path = paths.thumb_path(item.thumb_file.as_deref().unwrap());

        // Break the database to simulate a failed DELETE.
        core.store.conn.execute_batch("DROP TABLE items").unwrap();
        let res = core.remove_item(item.id, &paths);
        assert!(res.is_err());
        assert_eq!(core.items.len(), 1);
        assert!(image_path.exists());
        assert!(thumb_path.exists());
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn delete_removes_db_row_and_image_files() {
        let paths = temp_paths("delete");
        let store = Store::open(&paths.db).unwrap();
        let mut core = Core::new(store, Config::default(), Vec::new());
        let cap = Captured {
            kind: ClipKind::Image,
            text: None,
            png: Some(vec![1, 2, 3]),
            thumb_png: Some(vec![4, 5]),
            files: Vec::new(),
        };
        core.add_capture(cap, &paths, Some("app.exe".to_string())).unwrap();
        assert_eq!(core.items.len(), 1);
        let item = core.items[0].clone();
        let image_path = paths.image_path(item.image_file.as_deref().unwrap());
        let thumb_path = paths.thumb_path(item.thumb_file.as_deref().unwrap());
        assert!(image_path.exists());
        assert!(thumb_path.exists());

        core.delete(item.id, &paths);
        assert!(core.items.is_empty());
        assert!(!image_path.exists());
        assert!(!thumb_path.exists());
        let reloaded = Store::open(&paths.db).unwrap().load_items().unwrap();
        assert!(reloaded.is_empty());
        let _ = std::fs::remove_dir_all(&paths.root);
    }
}
