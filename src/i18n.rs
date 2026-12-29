#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Ru,
    En,
}

pub struct Strings {
    pub search_hint: &'static str,
    pub filter_all: &'static str,
    pub filter_text: &'static str,
    pub filter_image: &'static str,
    pub filter_files: &'static str,
    pub filter_pinned: &'static str,
    pub paused: &'static str,
    pub nothing_found: &'static str,
    pub menu_paste: &'static str,
    pub menu_copy: &'static str,
    pub menu_pin: &'static str,
    pub menu_unpin: &'static str,
    pub menu_delete: &'static str,
    pub settings_title: &'static str,
    pub autostart_label: &'static str,
    pub language_label: &'static str,
    pub clear_history: &'static str,
    pub clear_history_warning: &'static str,
    pub clear_history_action: &'static str,
    pub cancel: &'static str,
    pub history_cleared: &'static str,
    pub err_clear_history: &'static str,
    pub kind_image_title: &'static str,
    pub err_image_missing: &'static str,
    pub badge_text: &'static str,
    pub badge_image: &'static str,
    pub badge_files: &'static str,
    pub tray_open_history: &'static str,
    pub tray_pause: &'static str,
    pub tray_resume: &'static str,
    pub tray_autostart: &'static str,
    pub tray_open_config: &'static str,
    pub tray_quit: &'static str,
    pub tray_tip: &'static str,
    pub tray_tip_paused: &'static str,
    pub err_clipboard_busy: &'static str,
    pub err_empty_text: &'static str,
    pub err_empty_files: &'static str,
    pub err_image_unavailable: &'static str,
    pub err_image_write: &'static str,
    pub err_image_too_large: &'static str,
    pub err_clipboard_prefix: &'static str,
    pub err_spawn_capture: &'static str,
    pub err_spawn_listener: &'static str,
    pub err_spawn_paste: &'static str,
    pub err_hotkey_register: &'static str,
    pub err_hotkey_hint: &'static str,
    pub err_clipboard_write: &'static str,
}

static RU: Strings = Strings {
    search_hint: "Поиск по истории…",
    filter_all: "Все",
    filter_text: "Текст",
    filter_image: "Картинки",
    filter_files: "Файлы",
    filter_pinned: "Закреплённые",
    paused: "· запись на паузе",
    nothing_found: "Ничего не найдено",
    menu_paste: "Вставить",
    menu_copy: "Скопировать в буфер",
    menu_pin: "Закрепить",
    menu_unpin: "Открепить",
    menu_delete: "Удалить",
    settings_title: "Настройки",
    autostart_label: "Автозапуск с Windows",
    language_label: "Язык интерфейса",
    clear_history: "Очистить историю",
    clear_history_warning: "Удалить всю историю, включая закреплённые записи? Это действие нельзя отменить.",
    clear_history_action: "Очистить",
    cancel: "Отмена",
    history_cleared: "История очищена",
    err_clear_history: "Не удалось очистить историю",
    kind_image_title: "Изображение",
    err_image_missing: "Файл изображения не найден",
    badge_text: "TEXT",
    badge_image: "IMG",
    badge_files: "FILE",
    tray_open_history: "Открыть историю",
    tray_pause: "Пауза записи",
    tray_resume: "Продолжить запись",
    tray_autostart: "Запускать при входе в Windows",
    tray_open_config: "Открыть config.toml",
    tray_quit: "Выход",
    tray_tip: "rustyclip — история буфера обмена",
    tray_tip_paused: "rustyclip — запись на паузе",
    err_clipboard_busy: "Не удалось открыть буфер обмена (занят другим приложением)",
    err_empty_text: "Пустой текст",
    err_empty_files: "Список файлов пуст",
    err_image_unavailable: "Файл изображения недоступен",
    err_image_write: "не удалось записать картинку",
    err_image_too_large: "Изображение слишком большое",
    err_clipboard_prefix: "Ошибка буфера обмена",
    err_spawn_capture: "Не удалось запустить поток захвата буфера обмена — история не будет сохраняться",
    err_spawn_listener: "Не удалось запустить поток обработки буфера и горячей клавиши",
    err_spawn_paste: "Не удалось запустить подготовку данных для вставки",
    err_hotkey_register: "Не удалось зарегистрировать горячую клавишу",
    err_hotkey_hint: "Возможно, она уже занята другой программой. Измените hotkey в config.toml и перезапустите rustyclip или открывайте историю через меню трея.",
    err_clipboard_write: "Не удалось записать данные в буфер обмена",
};

static EN: Strings = Strings {
    search_hint: "Search history…",
    filter_all: "All",
    filter_text: "Text",
    filter_image: "Images",
    filter_files: "Files",
    filter_pinned: "Pinned",
    paused: "· capture paused",
    nothing_found: "Nothing found",
    menu_paste: "Paste",
    menu_copy: "Copy to clipboard",
    menu_pin: "Pin",
    menu_unpin: "Unpin",
    menu_delete: "Delete",
    settings_title: "Settings",
    autostart_label: "Start with Windows",
    language_label: "Interface language",
    clear_history: "Clear history",
    clear_history_warning: "Delete all history, including pinned items? This cannot be undone.",
    clear_history_action: "Clear",
    cancel: "Cancel",
    history_cleared: "History cleared",
    err_clear_history: "Failed to clear history",
    kind_image_title: "Image",
    err_image_missing: "Image file not found",
    badge_text: "TEXT",
    badge_image: "IMG",
    badge_files: "FILE",
    tray_open_history: "Open history",
    tray_pause: "Pause capture",
    tray_resume: "Resume capture",
    tray_autostart: "Start with Windows",
    tray_open_config: "Open config.toml",
    tray_quit: "Quit",
    tray_tip: "rustyclip — clipboard history",
    tray_tip_paused: "rustyclip — capture paused",
    err_clipboard_busy: "Could not open the clipboard (busy with another app)",
    err_empty_text: "Empty text",
    err_empty_files: "File list is empty",
    err_image_unavailable: "Image file is unavailable",
    err_image_write: "failed to write the image",
    err_image_too_large: "Image is too large",
    err_clipboard_prefix: "Clipboard error",
    err_spawn_capture: "Failed to start the clipboard capture worker - history will not be saved",
    err_spawn_listener: "Failed to start the clipboard and hotkey listener thread",
    err_spawn_paste: "Failed to start paste preparation",
    err_hotkey_register: "Failed to register the global hotkey",
    err_hotkey_hint: "It may already be used by another app. Change hotkey in config.toml and restart rustyclip, or open the history from the tray menu.",
    err_clipboard_write: "Failed to write data to the clipboard",
};

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Lang::Ru => "ru",
            Lang::En => "en",
        }
    }

    pub fn from_code(code: &str) -> Self {
        if code.trim().eq_ignore_ascii_case("en") {
            Lang::En
        } else {
            Lang::Ru
        }
    }

    pub fn strings(self) -> &'static Strings {
        match self {
            Lang::Ru => &RU,
            Lang::En => &EN,
        }
    }

    pub fn records(self, n: usize) -> String {
        match self {
            Lang::Ru => {
                let last = n % 10;
                let last_two = n % 100;
                let word = if last == 1 && last_two != 11 {
                    "запись"
                } else if (2..=4).contains(&last) && !(12..=14).contains(&last_two) {
                    "записи"
                } else {
                    "записей"
                };
                format!("{n} {word}")
            }
            Lang::En => {
                if n == 1 {
                    "1 record".to_string()
                } else {
                    format!("{n} records")
                }
            }
        }
    }

    pub fn text_detail(self, chars: usize, lines: usize) -> String {
        match self {
            Lang::Ru => format!("Текст · {chars} симв. · {lines} стр."),
            Lang::En => {
                let chars_word = if chars == 1 { "char" } else { "chars" };
                let lines_word = if lines == 1 { "line" } else { "lines" };
                format!("Text · {chars} {chars_word} · {lines} {lines_word}")
            }
        }
    }

    pub fn files_detail(self, n: usize) -> String {
        match self {
            Lang::Ru => format!("Файлы · {n} шт."),
            Lang::En => format!("Files · {n}"),
        }
    }

    pub fn more_files(self, n: usize) -> String {
        match self {
            Lang::Ru => format!("и ещё {n}"),
            Lang::En => format!("and {n} more"),
        }
    }

    pub fn relative_time(self, ts_ms: i64, now_ms: i64) -> String {
        let secs = ((now_ms - ts_ms) / 1000).max(0);
        match self {
            Lang::Ru => {
                if secs < 5 {
                    "только что".to_string()
                } else if secs < 60 {
                    format!("{secs} сек назад")
                } else if secs < 3600 {
                    format!("{} мин назад", secs / 60)
                } else if secs < 86_400 {
                    format!("{} ч назад", secs / 3600)
                } else {
                    let days = secs / 86_400;
                    if days < 365 {
                        format!("{days} дн назад")
                    } else {
                        format!("{} г назад", days / 365)
                    }
                }
            }
            Lang::En => {
                if secs < 5 {
                    "just now".to_string()
                } else if secs < 60 {
                    format!("{secs} sec ago")
                } else if secs < 3600 {
                    format!("{} min ago", secs / 60)
                } else if secs < 86_400 {
                    format!("{} h ago", secs / 3600)
                } else {
                    let days = secs / 86_400;
                    if days < 365 {
                        format!("{days} d ago")
                    } else {
                        format!("{} y ago", days / 365)
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_time_buckets_ru() {
        let now = 1_000_000_000;
        assert_eq!(Lang::Ru.relative_time(now, now), "только что");
        assert_eq!(Lang::Ru.relative_time(now - 5_000, now), "5 сек назад");
        assert_eq!(Lang::Ru.relative_time(now - 120_000, now), "2 мин назад");
        assert_eq!(Lang::Ru.relative_time(now - 7_200_000, now), "2 ч назад");
        assert_eq!(Lang::Ru.relative_time(now - 3 * 86_400_000, now), "3 дн назад");
    }

    #[test]
    fn relative_time_buckets_en() {
        let now = 1_000_000_000;
        assert_eq!(Lang::En.relative_time(now, now), "just now");
        assert_eq!(Lang::En.relative_time(now - 5_000, now), "5 sec ago");
        assert_eq!(Lang::En.relative_time(now - 120_000, now), "2 min ago");
        assert_eq!(Lang::En.relative_time(now - 7_200_000, now), "2 h ago");
        assert_eq!(Lang::En.relative_time(now - 3 * 86_400_000, now), "3 d ago");
    }

    #[test]
    fn records_plural_ru_en() {
        assert_eq!(Lang::Ru.records(1), "1 запись");
        assert_eq!(Lang::Ru.records(2), "2 записи");
        assert_eq!(Lang::Ru.records(5), "5 записей");
        assert_eq!(Lang::Ru.records(11), "11 записей");
        assert_eq!(Lang::Ru.records(21), "21 запись");
        assert_eq!(Lang::En.records(1), "1 record");
        assert_eq!(Lang::En.records(2), "2 records");
    }

    #[test]
    fn spawn_error_messages_are_localized() {
        for lang in [Lang::Ru, Lang::En] {
            let t = lang.strings();
            assert!(!t.err_spawn_capture.is_empty());
            assert!(!t.err_spawn_listener.is_empty());
            assert!(!t.err_hotkey_register.is_empty());
            assert!(!t.err_hotkey_hint.is_empty());
        }
    }

    #[test]
    fn language_codes_roundtrip() {
        assert_eq!(Lang::from_code("en").code(), "en");
        assert_eq!(Lang::from_code("EN").code(), "en");
        assert_eq!(Lang::from_code("ru").code(), "ru");
        assert_eq!(Lang::from_code("de").code(), "ru");
    }
}
