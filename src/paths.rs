use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Paths {
    pub root: PathBuf,
    pub config: PathBuf,
    pub db: PathBuf,
    pub images: PathBuf,
    pub thumbs: PathBuf,
    pub queue: PathBuf,
    pub log: PathBuf,
}

impl Paths {
    pub fn discover() -> Self {
        let root = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("AppData").join("Roaming")))
            .unwrap_or_else(|| std::env::temp_dir().join("rustyclip"))
            .join("rustyclip");
        Self::from_root(root)
    }

    pub fn from_root(root: PathBuf) -> Self {
        let images = root.join("images");
        let thumbs = root.join("thumbs");
        let queue = root.join("capture_queue");
        let config = root.join("config.toml");
        let db = root.join("history.db");
        let log = root.join("rustyclip.log");
        Self {
            root,
            config,
            db,
            images,
            thumbs,
            queue,
            log,
        }
    }

    pub fn ensure(&self) -> io::Result<()> {
        fs::create_dir_all(&self.root)?;
        fs::create_dir_all(&self.images)?;
        fs::create_dir_all(&self.thumbs)?;
        fs::create_dir_all(&self.queue)?;
        Ok(())
    }

    pub fn clear_spool(&self) -> io::Result<()> {
        match fs::remove_dir_all(&self.queue) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        fs::create_dir_all(&self.queue)
    }

    pub fn image_path(&self, name: &str) -> PathBuf {
        self.images.join(name)
    }

    pub fn thumb_path(&self, name: &str) -> PathBuf {
        self.thumbs.join(name)
    }

    pub fn image_path_checked(&self, name: &str) -> Option<PathBuf> {
        checked_media_path(&self.images, name)
    }

    pub fn thumb_path_checked(&self, name: &str) -> Option<PathBuf> {
        checked_media_path(&self.thumbs, name)
    }
}

/// Media files are stored as `<sha256>.png`. Names loaded from SQLite must
/// never be able to escape the images/thumbs directories.
pub fn is_safe_media_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".png") else {
        return false;
    };
    stem.len() == 64 && stem.bytes().all(|b| b.is_ascii_hexdigit())
}

fn checked_media_path(dir: &Path, name: &str) -> Option<PathBuf> {
    if !is_safe_media_name(name) {
        return None;
    }
    let path = dir.join(name);
    if path.parent() == Some(dir) && path.file_name().and_then(|n| n.to_str()) == Some(name) {
        Some(path)
    } else {
        None
    }
}

pub fn remove_if_exists(path: &Path) {
    let _ = fs::remove_file(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_names_must_be_sha256_png() {
        let valid = format!("{}.png", "a".repeat(64));
        assert!(is_safe_media_name(&valid));
        assert!(is_safe_media_name(&format!("{}.png", "0123456789abcdef".repeat(4))));

        for bad in [
            "../evil.png",
            "..\\evil.png",
            "sub/evil.png",
            "sub\\evil.png",
            "evil.png",
            "a.png",
            "",
            ".png",
            &format!("{}.jpg", "a".repeat(64)),
            &format!("{}/../x.png", "a".repeat(64)),
            &format!("{}\\x.png", "a".repeat(64)),
        ] {
            assert!(!is_safe_media_name(bad), "must reject: {bad:?}");
        }
    }

    #[test]
    fn checked_paths_stay_inside_media_dirs() {
        let root = std::env::temp_dir().join(format!("rustyclip_paths_{}", crate::history::now_ms()));
        let paths = Paths::from_root(root);
        let valid = format!("{}.png", "b".repeat(64));
        let img = paths.image_path_checked(&valid).expect("valid image path");
        let thumb = paths.thumb_path_checked(&valid).expect("valid thumb path");
        assert_eq!(img.parent(), Some(paths.images.as_path()));
        assert_eq!(thumb.parent(), Some(paths.thumbs.as_path()));
        assert!(paths.image_path_checked("../outside.png").is_none());
        assert!(paths.thumb_path_checked("..\\outside.png").is_none());
    }
}
