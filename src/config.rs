use serde::{Deserialize, Serialize};
use std::path::Path;
use windows::Win32::UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub hotkey: String,
    pub max_items: usize,
    pub max_age_days: u64,
    pub max_text_kb: usize,
    pub max_image_mb: usize,
    pub max_files: usize,
    pub excluded_processes: Vec<String>,
    pub start_paused: bool,
    pub language: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hotkey: "Ctrl+Shift+V".to_string(),
            max_items: 500,
            max_age_days: 30,
            max_text_kb: 1024,
            max_image_mb: 20,
            max_files: 200,
            excluded_processes: vec![
                "keepass.exe".to_string(),
                "keepassxc.exe".to_string(),
                "1password.exe".to_string(),
                "bitwarden.exe".to_string(),
                "dashlane.exe".to_string(),
            ],
            start_paused: false,
            language: "ru".to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub modifiers: u32,
    pub vk: u32,
}

impl Config {
    pub fn load_or_create(path: &Path) -> Self {
        if let Ok(raw) = std::fs::read_to_string(path) {
            match toml::from_str::<Config>(&raw) {
                Ok(cfg) => return cfg.sanitized(),
                Err(e) => {
                    eprintln!("rustyclip: bad config, using defaults: {e}");
                }
            }
        }
        let cfg = Config::default();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(text) = toml::to_string_pretty(&cfg) {
            let _ = std::fs::write(path, text);
        }
        cfg
    }

    pub fn hotkey(&self) -> Hotkey {
        parse_hotkey(&self.hotkey).unwrap_or_else(default_hotkey)
    }

    /// Clamp user-edited values to safe ranges so arithmetic elsewhere cannot
    /// overflow and absurd limits cannot exhaust memory.
    pub fn sanitized(mut self) -> Self {
        self.max_items = self.max_items.clamp(1, 100_000);
        self.max_age_days = self.max_age_days.min(36_500);
        self.max_text_kb = self.max_text_kb.clamp(1, 65_536);
        self.max_image_mb = self.max_image_mb.clamp(1, 128);
        self.max_files = self.max_files.clamp(1, 100_000);
        if parse_hotkey(&self.hotkey).is_none() {
            self.hotkey = Config::default().hotkey;
        }
        self.language = if self.language.eq_ignore_ascii_case("en") {
            "en".to_string()
        } else {
            "ru".to_string()
        };
        self
    }

    pub fn lang(&self) -> crate::i18n::Lang {
        crate::i18n::Lang::from_code(&self.language)
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Ok(text) = toml::to_string_pretty(self) {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::write(path, text)?;
        }
        Ok(())
    }
}

pub fn default_hotkey() -> Hotkey {
    Hotkey {
        modifiers: MOD_CONTROL.0 | MOD_SHIFT.0,
        vk: 'V' as u32,
    }
}

pub fn parse_hotkey(input: &str) -> Option<Hotkey> {
    let mut modifiers = 0u32;
    let mut vk = None;
    for raw in input.split('+') {
        let token = raw.trim();
        if token.is_empty() {
            continue;
        }
        match token.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => modifiers |= MOD_CONTROL.0,
            "shift" => modifiers |= MOD_SHIFT.0,
            "alt" => modifiers |= MOD_ALT.0,
            "win" | "super" | "meta" => modifiers |= MOD_WIN.0,
            other => {
                if vk.is_some() {
                    return None;
                }
                vk = Some(vk_from_name(other)?);
            }
        }
    }
    let vk = vk?;
    if modifiers == 0 {
        return None;
    }
    Some(Hotkey {
        modifiers: modifiers | MOD_NOREPEAT.0,
        vk,
    })
}

fn vk_from_name(name: &str) -> Option<u32> {
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "space" => return Some(0x20),
        "tab" => return Some(0x09),
        "enter" | "return" => return Some(0x0D),
        "insert" | "ins" => return Some(0x2D),
        "delete" | "del" => return Some(0x2E),
        "home" => return Some(0x24),
        "end" => return Some(0x23),
        "pageup" | "pgup" => return Some(0x21),
        "pagedown" | "pgdn" => return Some(0x22),
        "left" => return Some(0x25),
        "up" => return Some(0x26),
        "right" => return Some(0x27),
        "down" => return Some(0x28),
        _ => {}
    }
    let chars: Vec<char> = lower.chars().collect();
    if chars.len() == 1 {
        let c = chars[0];
        if c.is_ascii_alphabetic() {
            return Some(c.to_ascii_uppercase() as u32);
        }
        if c.is_ascii_digit() {
            return Some(c as u32);
        }
    }
    if let Some(rest) = lower.strip_prefix('f') {
        if let Ok(n) = rest.parse::<u32>() {
            if (1..=24).contains(&n) {
                return Some(0x70 + (n - 1));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default_hotkey() {
        let hk = parse_hotkey("Ctrl+Shift+V").unwrap();
        assert_eq!(hk.vk, 'V' as u32);
        assert_eq!(hk.modifiers & MOD_CONTROL.0, MOD_CONTROL.0);
        assert_eq!(hk.modifiers & MOD_SHIFT.0, MOD_SHIFT.0);
        assert_eq!(hk.modifiers & MOD_NOREPEAT.0, MOD_NOREPEAT.0);
    }

    #[test]
    fn rejects_hotkey_without_modifier() {
        assert!(parse_hotkey("V").is_none());
        assert!(parse_hotkey("Ctrl+Shift").is_none());
        assert!(parse_hotkey("Ctrl+Shift+??").is_none());
    }

    #[test]
    fn parses_function_keys() {
        let hk = parse_hotkey("Alt+F12").unwrap();
        assert_eq!(hk.vk, 0x7B);
        assert_eq!(hk.modifiers & MOD_ALT.0, MOD_ALT.0);
    }

    #[test]
    fn sanitizes_out_of_range_values() {
        let cfg = Config {
            hotkey: "Definitely+Not+A+Hotkey".to_string(),
            max_items: 0,
            max_age_days: u64::MAX,
            max_text_kb: usize::MAX,
            max_image_mb: 0,
            max_files: 0,
            language: "EN".to_string(),
            ..Config::default()
        }
        .sanitized();
        assert_eq!(cfg.max_items, 1);
        assert_eq!(cfg.max_age_days, 36_500);
        assert_eq!(cfg.max_text_kb, 65_536);
        assert_eq!(cfg.max_image_mb, 1);
        let big_image = Config {
            max_image_mb: usize::MAX,
            ..Config::default()
        }
        .sanitized();
        assert_eq!(big_image.max_image_mb, 128);
        assert_eq!(cfg.max_files, 1);
        assert_eq!(cfg.hotkey, "Ctrl+Shift+V");
        assert_eq!(cfg.language, "en");

        let unknown_lang = Config {
            language: "de".to_string(),
            ..Config::default()
        }
        .sanitized();
        assert_eq!(unknown_lang.language, "ru");
    }
}
