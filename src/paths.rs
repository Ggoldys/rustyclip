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
        let config = root.join("config.toml");
        let db = root.join("history.db");
        let log = root.join("rustyclip.log");
        Self {
            root,
            config,
            db,
            images,
            thumbs,
            log,
        }
    }

    pub fn ensure(&self) -> io::Result<()> {
        fs::create_dir_all(&self.root)?;
        fs::create_dir_all(&self.images)?;
        fs::create_dir_all(&self.thumbs)?;
        Ok(())
    }

    pub fn image_path(&self, name: &str) -> PathBuf {
        self.images.join(name)
    }

    pub fn thumb_path(&self, name: &str) -> PathBuf {
        self.thumbs.join(name)
    }
}

pub fn remove_if_exists(path: &Path) {
    let _ = fs::remove_file(path);
}
