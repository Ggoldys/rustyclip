use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipKind {
    Text,
    Image,
    Files,
}

impl ClipKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ClipKind::Text => "text",
            ClipKind::Image => "image",
            ClipKind::Files => "files",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "text" => Some(ClipKind::Text),
            "image" => Some(ClipKind::Image),
            "files" => Some(ClipKind::Files),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ClipItem {
    pub id: i64,
    pub kind: ClipKind,
    pub hash: String,
    pub created_at: i64,
    pub last_used_at: i64,
    pub pinned: bool,
    pub source_app: Option<String>,
    pub text: Option<Arc<str>>,
    pub image_file: Option<String>,
    pub thumb_file: Option<String>,
    pub files: Vec<String>,
}

#[derive(Debug)]
pub struct Captured {
    pub kind: ClipKind,
    pub text: Option<String>,
    pub png: Option<Vec<u8>>,
    pub thumb_png: Option<Vec<u8>>,
    pub files: Vec<String>,
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn hash_parts(parts: &[&[u8]]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part);
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn cleaned_app_name(raw: &str) -> String {
    raw.trim().trim_end_matches(".exe").to_string()
}

pub fn single_line_preview(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut prev_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() && !prev_space {
                out.push(' ');
                prev_space = true;
                count += 1;
            }
        } else {
            out.push(ch);
            prev_space = false;
            count += 1;
        }
        if count >= max_chars {
            out.push('…');
            break;
        }
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_stable_and_distinct() {
        let a = hash_parts(&[b"text", b"hello"]);
        let b = hash_parts(&[b"text", b"hello"]);
        let c = hash_parts(&[b"text", b"hello!"]);
        let d = hash_parts(&[b"files", b"hello"]);
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, d);
        assert_eq!(a.len(), 64);
    }

    #[test]
    fn preview_collapses_whitespace() {
        assert_eq!(single_line_preview("hello\n\tworld  again", 50), "hello world again");
        assert_eq!(single_line_preview("abcdef", 3), "abc…");
    }

}
