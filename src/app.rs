use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use egui::{Align2, Color32, FontId, Margin, Rect, RichText, Rounding, Stroke};

use crate::history::{cleaned_app_name, single_line_preview, ClipItem, ClipKind};
use crate::i18n::{Lang, Strings};
use crate::paths::Paths;
use crate::shared::{AppShared, PasteDone, UiEvent};

pub const WINDOW_W: f32 = 420.0;
pub const WINDOW_H: f32 = 500.0;
pub const PARK_X: f32 = -10000.0;
pub const PARK_Y: f32 = -10000.0;
const ROW_H: f32 = 58.0;
const ACCENT: Color32 = Color32::from_rgb(76, 132, 255);
const TEXT_BRIGHT: Color32 = Color32::from_rgb(246, 247, 252);
const TEXT_MUTED: Color32 = Color32::from_rgb(160, 163, 180);
const TEXT_NORMAL: Color32 = Color32::from_rgb(236, 237, 242);
const THUMB_MAX_W: f32 = 112.0;
const THUMB_H: f32 = 44.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Text,
    Image,
    Files,
    Pinned,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    History,
    Settings,
}

#[derive(Clone, Copy)]
enum Detail {
    Text { chars: usize, lines: usize },
    Image,
    Files { count: usize },
}

struct Row {
    item: ClipItem,
    search: String,
    detail: Detail,
}

impl Row {
    fn new(item: ClipItem) -> Self {
        let mut search = String::new();
        let detail;
        match item.kind {
            ClipKind::Text => {
                let text = item.text.as_deref().unwrap_or("");
                let lines = text.lines().count().max(1);
                let chars = text.chars().count();
                detail = Detail::Text { chars, lines };
                let capped: String = text.chars().take(50_000).collect();
                search.push_str(&capped.to_lowercase());
            }
            ClipKind::Image => {
                detail = Detail::Image;
            }
            ClipKind::Files => {
                detail = Detail::Files {
                    count: item.files.len(),
                };
                for file in &item.files {
                    search.push_str(&file.to_lowercase());
                    search.push(' ');
                }
            }
        }
        if let Some(app) = &item.source_app {
            search.push(' ');
            search.push_str(&app.to_lowercase());
        }
        Self { item, search, detail }
    }

    fn title(&self, lang: Lang) -> String {
        match self.item.kind {
            ClipKind::Text => single_line_preview(self.item.text.as_deref().unwrap_or(""), 200),
            ClipKind::Image => lang.strings().kind_image_title.to_string(),
            ClipKind::Files => {
                let first = self
                    .item
                    .files
                    .first()
                    .map(|p| {
                        std::path::Path::new(p)
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| p.clone())
                    })
                    .unwrap_or_default();
                if self.item.files.len() > 1 {
                    format!("{first}  {}", lang.more_files(self.item.files.len() - 1))
                } else {
                    first
                }
            }
        }
    }

    fn detail_text(&self, lang: Lang) -> String {
        match self.detail {
            Detail::Text { chars, lines } => lang.text_detail(chars, lines),
            Detail::Image => String::new(),
            Detail::Files { count } => lang.files_detail(count),
        }
    }
}

enum Action {
    Paste { row: usize, copy_only: bool },
    TogglePin(usize),
    Delete(usize),
    ClearHistory,
}

pub struct RustyClipApp {
    shared: Arc<AppShared>,
    events_rx: Receiver<UiEvent>,
    paste_rx: Receiver<PasteDone>,
    pending_paste: Option<u64>,
    rows: Vec<Row>,
    rows_rev: u64,
    query: String,
    filter: Filter,
    view: View,
    selected: usize,
    textures: HashMap<String, egui::TextureHandle>,
    focus_search: bool,
    scroll_to_selected: bool,
    status: Option<String>,
    status_ok: bool,
    status_shown_at: Option<Instant>,
    status_until: Option<Instant>,
    confirm_clear: bool,
    autostart: bool,
    armed: bool,
    focus_since: Option<Instant>,
    show_frames: u32,
}

impl RustyClipApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        shared: Arc<AppShared>,
        events_rx: Receiver<UiEvent>,
        paste_rx: Receiver<PasteDone>,
    ) -> Self {
        setup_fonts(&cc.egui_ctx);
        setup_style(&cc.egui_ctx);
        if let Ok(mut guard) = shared.ctx.lock() {
            *guard = Some(cc.egui_ctx.clone());
        }
        if let Some(hwnd) = crate::winutil::find_window_by_title("rustyclip") {
            shared
                .ui_hwnd
                .store(crate::winutil::hwnd_raw(hwnd), Ordering::Relaxed);
        }
        let mut app = Self {
            shared,
            events_rx,
            paste_rx,
            pending_paste: None,
            rows: Vec::new(),
            rows_rev: 0,
            query: String::new(),
            filter: Filter::All,
            view: View::History,
            selected: 0,
            textures: HashMap::new(),
            focus_search: false,
            scroll_to_selected: false,
            status: None,
            status_ok: false,
            status_shown_at: None,
            status_until: None,
            confirm_clear: false,
            autostart: crate::platform::autostart_enabled(),
            armed: false,
            focus_since: None,
            show_frames: 0,
        };
        app.ensure_rows();
        app
    }

    fn ensure_rows(&mut self) {
        let (rev, items) = {
            let core = self.shared.core.lock().unwrap();
            (core.revision, core.items.clone())
        };
        if rev != self.rows_rev {
            self.rows_rev = rev;
            self.rows = items.into_iter().map(Row::new).collect();
        }
    }

    fn set_status(&mut self, ctx: &egui::Context, text: String, ok: bool) {
        let duration = if ok {
            Duration::from_millis(2200)
        } else {
            Duration::from_millis(3800)
        };
        let now = Instant::now();
        self.status = Some(text);
        self.status_ok = ok;
        self.status_shown_at = Some(now);
        self.status_until = Some(now + duration);
        ctx.request_repaint();
    }

    fn expire_overlays(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if let Some(until) = self.status_until {
            if now >= until {
                self.status = None;
                self.status_ok = false;
                self.status_shown_at = None;
                self.status_until = None;
            } else {
                let elapsed = now.saturating_duration_since(
                    self.status_shown_at.unwrap_or(now),
                );
                let remaining = until.saturating_duration_since(now);
                const FADE_IN: Duration = Duration::from_millis(180);
                const FADE_OUT: Duration = Duration::from_millis(260);
                if elapsed < FADE_IN || remaining < FADE_OUT {
                    ctx.request_repaint_after(Duration::from_millis(16));
                } else {
                    ctx.request_repaint_after(remaining - FADE_OUT);
                }
            }
        }
    }

    fn filter_indices(rows: &[Row], query: &str, filter: Filter) -> Vec<usize> {
        let terms: Vec<String> = query.split_whitespace().map(|t| t.to_lowercase()).collect();
        rows.iter()
            .enumerate()
            .filter(|(_, row)| {
                let kind_ok = match filter {
                    Filter::All => true,
                    Filter::Text => row.item.kind == ClipKind::Text,
                    Filter::Image => row.item.kind == ClipKind::Image,
                    Filter::Files => row.item.kind == ClipKind::Files,
                    Filter::Pinned => row.item.pinned,
                };
                kind_ok && terms.iter().all(|t| row.search.contains(t.as_str()))
            })
            .map(|(i, _)| i)
            .collect()
    }

    fn apply_language(&mut self, lang: Lang) {
        let mut core = self.shared.core.lock().unwrap();
        core.config.language = lang.code().to_string();
        if let Err(e) = core.config.save(&self.shared.paths.config) {
            eprintln!("rustyclip: cannot save config: {e}");
        }
    }

    fn handle_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.events_rx.try_recv() {
            match ev {
                UiEvent::Show => self.on_show(ctx),
                UiEvent::Hide => self.hide(ctx, true),
                UiEvent::Quit => {
                    self.shared.shutting_down.store(true, Ordering::Relaxed);
                    let hwnd = self.shared.ui_window();
                    if !crate::winutil::is_window_visible(hwnd) {
                        // Close is processed on the next frame; a hidden window
                        // would never receive the redraw that drives it.
                        crate::winutil::show_parked_window(hwnd);
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    ctx.request_repaint();
                }
            }
        }
    }

    fn on_show(&mut self, ctx: &egui::Context) {
        self.rows_rev = 0;
        self.ensure_rows();
        self.query.clear();
        self.filter = Filter::All;
        self.view = View::History;
        self.selected = 0;
        self.status = None;
        self.status_ok = false;
        self.status_shown_at = None;
        self.status_until = None;
        self.confirm_clear = false;
        self.autostart = crate::platform::autostart_enabled();
        self.focus_search = true;
        self.scroll_to_selected = true;
        self.armed = false;
        self.focus_since = None;
        self.show_frames = 0;
        self.shared.pending_show.store(false, Ordering::Release);
        self.shared.ui_visible.store(true, Ordering::Relaxed);
        crate::winutil::show_ui_window(self.shared.ui_window());
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    fn hide(&mut self, ctx: &egui::Context, restore_focus: bool) {
        if !self.shared.ui_visible.swap(false, Ordering::Relaxed) {
            return;
        }
        if self.pending_paste.take().is_some() {
            self.shared.cancel_pending_paste();
        }
        self.confirm_clear = false;
        self.status = None;
        self.status_ok = false;
        self.status_shown_at = None;
        self.status_until = None;
        // Park synchronously (not via a queued viewport command) so a quick
        // Show event cannot be overridden by a delayed OuterPosition(PARK) after
        // on_show() has already repositioned the window.
        crate::winutil::park_ui_window(self.shared.ui_window(), PARK_X as i32, PARK_Y as i32);
        ctx.memory_mut(|m| m.stop_text_input());
        if restore_focus {
            crate::paste::restore_focus_soon(self.shared.target_hwnd.load(Ordering::Relaxed));
        }
        ctx.request_repaint();
    }

    fn do_action(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::Paste { row, copy_only } => self.paste_row(ctx, row, copy_only),
            Action::TogglePin(row) => {
                if let Some(r) = self.rows.get(row) {
                    let id = r.item.id;
                    {
                        let mut core = self.shared.core.lock().unwrap();
                        core.toggle_pin(id);
                    }
                    self.rows_rev = 0;
                    self.ensure_rows();
                    ctx.request_repaint();
                }
            }
            Action::Delete(row) => {
                if let Some(r) = self.rows.get(row) {
                    let id = r.item.id;
                    if let Some(t) = r.item.thumb_file.as_deref() {
                        self.textures.remove(t);
                    }
                    {
                        let _media_guard = self
                            .shared
                            .media_lock
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        let mut core = self.shared.core.lock().unwrap();
                        core.delete(id, &self.shared.paths);
                    }
                    self.rows_rev = 0;
                    self.ensure_rows();
                    let count = Self::filter_indices(&self.rows, &self.query, self.filter).len();
                    if self.selected >= count {
                        self.selected = count.saturating_sub(1);
                    }
                    self.scroll_to_selected = true;
                    ctx.request_repaint();
                }
            }
            Action::ClearHistory => {
                let lang = {
                    let core = self.shared.core.lock().unwrap();
                    core.config.lang()
                };
                self.confirm_clear = false;
                match self.shared.clear_history() {
                    Ok(_) => {
                        self.rows.clear();
                        self.rows_rev = 0;
                        self.textures.clear();
                        self.query.clear();
                        self.filter = Filter::All;
                        self.selected = 0;
                        self.scroll_to_selected = false;
                        self.ensure_rows();
                        self.set_status(
                            ctx,
                            lang.strings().history_cleared.to_string(),
                            true,
                        );
                    }
                    Err(e) => {
                        self.set_status(
                            ctx,
                            format!("{}: {e}", lang.strings().err_clear_history),
                            false,
                        );
                    }
                }
                ctx.request_repaint();
            }
        }
    }

    fn paste_row(&mut self, ctx: &egui::Context, row_idx: usize, copy_only: bool) {
        let Some(row) = self.rows.get(row_idx) else { return };
        let item = row.item.clone();
        let row_id = item.id;
        let target_raw = self.shared.target_hwnd.load(Ordering::Relaxed);
        let lang = {
            let core = self.shared.core.lock().unwrap();
            core.config.lang()
        };
        let generation = self.shared.next_paste_generation();
        self.pending_paste = Some(generation);
        self.status = None;
        self.status_ok = false;
        self.status_shown_at = None;
        self.status_until = None;
        if let Err(e) = crate::platform::spawn_paste_prepare(
            self.shared.clone(),
            generation,
            row_id,
            copy_only,
            target_raw,
            item,
            lang,
        ) {
            self.pending_paste = None;
            self.shared.cancel_pending_paste();
            self.set_status(
                ctx,
                format!("{}: {e}", lang.strings().err_spawn_paste),
                false,
            );
            ctx.request_repaint();
        }
    }

    fn handle_paste_results(&mut self, ctx: &egui::Context) {
        while let Ok(done) = self.paste_rx.try_recv() {
            if self.pending_paste != Some(done.generation) {
                continue;
            }
            self.pending_paste = None;
            if done.generation != self.shared.paste_generation.load(Ordering::Relaxed) {
                continue;
            }
            match done.result {
                Ok(()) => {
                    {
                        let mut core = self.shared.core.lock().unwrap();
                        core.touch(done.row_id);
                    }
                    self.rows_rev = 0;
                    self.hide(ctx, false);
                    if done.copy_only {
                        crate::paste::restore_focus_soon(done.target_raw);
                    } else {
                        crate::paste::paste_into(done.target_raw);
                    }
                }
                Err(e) => {
                    self.set_status(ctx, e, false);
                    ctx.request_repaint();
                }
            }
        }
    }

    fn handle_keyboard(&mut self, ctx: &egui::Context, visible: &[usize]) -> Option<Action> {
        let (escape, enter, up, down) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::Escape),
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::ArrowDown),
            )
        });
        let pin = command_key_pressed(ctx, egui::Key::P);
        let del = command_key_pressed(ctx, egui::Key::Delete);
        if escape && self.confirm_clear {
            self.confirm_clear = false;
            ctx.request_repaint();
            return None;
        }
        if escape {
            if self.view == View::Settings {
                self.view = View::History;
                self.focus_search = true;
            } else {
                self.hide(ctx, true);
            }
            return None;
        }
        if self.view != View::History || visible.is_empty() {
            return None;
        }
        if up {
            if self.selected == 0 {
                self.selected = visible.len() - 1;
            } else {
                self.selected -= 1;
            }
            self.scroll_to_selected = true;
        }
        if down {
            self.selected = (self.selected + 1) % visible.len();
            self.scroll_to_selected = true;
        }
        if pin {
            return Some(Action::TogglePin(visible[self.selected.min(visible.len() - 1)]));
        }
        if del {
            return Some(Action::Delete(visible[self.selected.min(visible.len() - 1)]));
        }
        if enter {
            let row = visible[self.selected.min(visible.len() - 1)];
            return Some(Action::Paste { row, copy_only: false });
        }
        None
    }
}

impl eframe::App for RustyClipApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.shared.ui_hwnd.load(Ordering::Relaxed) == 0 {
            if let Some(hwnd) = crate::winutil::find_window_by_title("rustyclip") {
                self.shared
                    .ui_hwnd
                    .store(crate::winutil::hwnd_raw(hwnd), Ordering::Relaxed);
            }
        }
        self.handle_events(ctx);
        if self.shared.shutting_down.load(Ordering::Relaxed) {
            ctx.request_repaint();
            return;
        }
        self.handle_paste_results(ctx);
        self.expire_overlays(ctx);
        if !self.shared.ui_visible.load(Ordering::Relaxed) {
            // The listener shows the native window before the UI consumes Show.
            // Never hide it while that Show is still pending, or the window
            // flickers and can stay hidden if the redraw is delayed.
            if self.shared.pending_show.load(Ordering::Acquire) {
                ctx.request_repaint();
                return;
            }
            // Only hide the native window on a "settled" pass: if this pass began
            // with an outstanding repaint, egui has already queued one follow-up
            // repaint. Hiding earlier would leave eframe's loop spinning on
            // ControlFlow::Poll because a hidden window never receives WM_PAINT.
            if !ctx.has_requested_repaint() {
                let hwnd = self.shared.ui_window();
                if crate::winutil::is_window_visible(hwnd) {
                    crate::winutil::hide_ui_window(hwnd);
                    crate::winutil::nudge_paint_later(hwnd);
                }
            }
            return;
        }
        self.ensure_rows();
        self.show_frames = self.show_frames.saturating_add(1);

        let focused = ctx.input(|i| i.viewport().focused);
        if focused == Some(true) {
            if !self.armed {
                self.armed = true;
                self.focus_since = Some(Instant::now());
            }
        } else if focused == Some(false) && self.armed {
            let focused_for = self
                .focus_since
                .take()
                .map(|at| at.elapsed())
                .unwrap_or_default();
            if focused_for < Duration::from_millis(250) {
                self.armed = false;
            } else {
                self.hide(ctx, false);
                return;
            }
        }

        let visible_before = Self::filter_indices(&self.rows, &self.query, self.filter);
        if self.selected >= visible_before.len() && !visible_before.is_empty() {
            self.selected = visible_before.len() - 1;
        }
        let mut action = self.handle_keyboard(ctx, &visible_before);
        if !self.shared.ui_visible.load(Ordering::Relaxed) {
            return;
        }

        let now = crate::history::now_ms();
        let lang = {
            let core = self.shared.core.lock().unwrap();
            core.config.lang()
        };
        let t = lang.strings();
        let mut new_lang: Option<Lang> = None;

        {
            let Self {
                shared,
                rows,
                query,
                filter,
                view,
                selected,
                textures,
                focus_search,
                scroll_to_selected,
                status,
                status_ok,
                status_shown_at,
                status_until,
                confirm_clear,
                autostart,
                ..
            } = self;

            let frame = egui::Frame::none()
                .fill(Color32::from_rgba_unmultiplied(22, 22, 27, 250))
                .rounding(Rounding::same(12.0))
                .inner_margin(Margin::same(14.0))
                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(52, 52, 64)));

            egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
                egui::Frame::none()
                    .fill(Color32::from_rgb(31, 32, 41))
                    .rounding(Rounding::same(8.0))
                    .inner_margin(Margin::symmetric(10.0, 7.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (bar, _) = ui.allocate_exact_size(
                                egui::vec2(4.0, 15.0),
                                egui::Sense::hover(),
                            );
                            ui.painter().rect_filled(bar, 2.0, ACCENT);
                            let heading = if *view == View::Settings {
                                t.settings_title
                            } else {
                                "rustyclip"
                            };
                            ui.label(
                                RichText::new(heading)
                                    .strong()
                                    .size(15.0)
                                    .color(TEXT_BRIGHT),
                            );
                            if *view == View::History && shared.paused.load(Ordering::Relaxed) {
                                ui.label(
                                    RichText::new(t.paused)
                                        .color(Color32::from_rgb(240, 180, 60))
                                        .size(12.0),
                                );
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let gear = icon_button(ui, "⚙", *view == View::Settings);
                                    if gear.clicked() {
                                        *view = if *view == View::Settings {
                                            View::History
                                        } else {
                                            View::Settings
                                        };
                                        *confirm_clear = false;
                                        if *view == View::History {
                                            *focus_search = true;
                                        }
                                    }
                                    ui.add_space(2.0);
                                    let trash = trash_icon_button(ui, *confirm_clear, t.clear_history);
                                    if trash.clicked() {
                                        *confirm_clear = !*confirm_clear;
                                        ctx.request_repaint();
                                    }
                                    if *view == View::History {
                                        ui.add_space(2.0);
                                        ui.label(
                                            RichText::new(lang.records(rows.len()))
                                                .color(Color32::from_rgb(120, 122, 140))
                                                .size(11.0),
                                        );
                                    }
                                },
                            );
                        });
                    });
                ui.add_space(6.0);

                if *view == View::Settings {
                    ui.add_space(8.0);
                    if autostart_checkbox(ui, autostart, t.autostart_label) {
                        crate::platform::set_autostart(*autostart);
                    }
                    ui.add_space(16.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(t.language_label)
                                .size(12.5)
                                .color(TEXT_MUTED),
                        );
                        ui.add_space(8.0);
                        if let Some(l) = lang_switch(ui, lang) {
                            new_lang = Some(l);
                        }
                    });
                } else {
                let search_frame = egui::Frame::none()
                    .fill(Color32::from_rgb(37, 38, 49))
                    .rounding(Rounding::same(8.0))
                    .inner_margin(Margin::symmetric(10.0, 8.0));
                let inner = search_frame.show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::singleline(query)
                            .hint_text(
                                RichText::new(t.search_hint)
                                    .color(Color32::from_rgb(160, 164, 184)),
                            )
                            .text_color(TEXT_NORMAL)
                            .desired_width(f32::INFINITY)
                            .frame(false),
                    )
                });
                if inner.inner.changed() {
                    *selected = 0;
                    *scroll_to_selected = true;
                }
                if *focus_search {
                    inner.inner.request_focus();
                    *focus_search = false;
                }

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    let chips: [(Filter, &str); 5] = [
                        (Filter::All, t.filter_all),
                        (Filter::Text, t.filter_text),
                        (Filter::Image, t.filter_image),
                        (Filter::Files, t.filter_files),
                        (Filter::Pinned, t.filter_pinned),
                    ];
                    for (f, label) in chips {
                        if filter_chip(ui, label, *filter == f).clicked() {
                            *filter = f;
                            *selected = 0;
                            *scroll_to_selected = true;
                        }
                    }
                });

                let visible = Self::filter_indices(rows, query, *filter);
                if !visible.is_empty() && *selected >= visible.len() {
                    *selected = visible.len() - 1;
                }

                let list_h = ui.available_height().max(80.0);

                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), list_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        if visible.is_empty() {
                            ui.add_space(36.0);
                            ui.vertical_centered(|ui| {
                                ui.label(RichText::new(t.nothing_found).weak());
                            });
                        } else {
                            let scroll_rect = ui.available_rect_before_wrap();
                            let spacing_y = ui.spacing().item_spacing.y;
                            let content_height =
                                (ROW_H + spacing_y) * visible.len() as f32 - spacing_y;
                            if content_height > scroll_rect.height() {
                                let track = Rect::from_min_max(
                                    egui::pos2(scroll_rect.right() - 4.25, scroll_rect.top() + 2.0),
                                    egui::pos2(
                                        scroll_rect.right() - 1.75,
                                        scroll_rect.bottom() - 2.0,
                                    ),
                                );
                                ui.painter()
                                    .rect_filled(track, 1.25, Color32::from_rgb(70, 126, 190));
                            }
                            ui.scope(|ui| {
                                {
                                    let visuals = ui.visuals_mut();
                                    visuals.extreme_bg_color = Color32::TRANSPARENT;
                                    visuals.widgets.inactive.bg_fill =
                                        Color32::from_rgb(88, 166, 255);
                                    visuals.widgets.hovered.bg_fill =
                                        Color32::from_rgb(120, 190, 255);
                                    visuals.widgets.active.bg_fill =
                                        Color32::from_rgb(72, 148, 240);
                                }
                                egui::ScrollArea::vertical()
                                    .id_salt("history_list")
                                    .auto_shrink([false, false])
                                    .show_rows(ui, ROW_H, visible.len(), |ui, range| {
                                    for vi in range {
                                        let ri = visible[vi];
                                        let row = &rows[ri];
                                        let item_key = row.item.id;
                                        let _ = ui.push_id(item_key, |ui| {
                                            let row_w = ui.available_width();
                                            let (rect, resp) = ui.allocate_exact_size(
                                                egui::vec2(row_w, ROW_H),
                                                egui::Sense::click(),
                                            );
                                            if resp.clicked() {
                                                *selected = vi;
                                                action = Some(Action::Paste {
                                                    row: ri,
                                                    copy_only: false,
                                                });
                                            }
                                            if resp.secondary_clicked() {
                                                *selected = vi;
                                            }
                                            if vi == *selected && *scroll_to_selected {
                                                ui.scroll_to_rect(rect, Some(egui::Align::Center));
                                                *scroll_to_selected = false;
                                            }

                                            let is_selected = vi == *selected;
                                            let bg = if is_selected {
                                                Color32::from_rgb(44, 66, 112)
                                            } else if resp.hovered() {
                                                Color32::from_rgb(33, 34, 42)
                                            } else {
                                                Color32::TRANSPARENT
                                            };
                                            let painter = ui.painter().with_clip_rect(rect);
                                            if bg != Color32::TRANSPARENT {
                                                painter.rect_filled(
                                                    rect.shrink2(egui::vec2(0.0, 2.0)),
                                                    7.0,
                                                    bg,
                                                );
                                            }

                                            let meta_font = FontId::proportional(11.0);
                                            let reserve_right = if row.item.pinned { 56.0 } else { 40.0 };

                                            let mut thumb_drawn = false;
                                            if row.item.kind == ClipKind::Image {
                                                if let Some(file) = row.item.thumb_file.as_deref() {
                                                    if let Some((tex_id, tex_size)) = ensure_thumb(
                                                        ctx,
                                                        textures,
                                                        &shared.paths,
                                                        file,
                                                    ) {
                                                        let scale = (THUMB_MAX_W / tex_size.x)
                                                            .min(THUMB_H / tex_size.y)
                                                            .min(4.0);
                                                        let draw_size = tex_size * scale;
                                                        let img_rect = Rect::from_min_size(
                                                            egui::pos2(
                                                                rect.left() + 8.0,
                                                                rect.center().y
                                                                    - draw_size.y / 2.0,
                                                            ),
                                                            draw_size,
                                                        );
                                                        painter.rect_filled(
                                                            img_rect.expand(1.0),
                                                            5.0,
                                                            Color32::from_rgb(46, 48, 60),
                                                        );
                                                        painter.image(
                                                            tex_id,
                                                            img_rect,
                                                            Rect::from_min_max(
                                                                egui::pos2(0.0, 0.0),
                                                                egui::pos2(1.0, 1.0),
                                                            ),
                                                            Color32::WHITE,
                                                        );

                                                        let meta_left = img_rect.right() + 10.0;
                                                        let max_w = (rect.right()
                                                            - reserve_right
                                                            - meta_left)
                                                            .max(30.0);
                                                        let mut meta = lang.relative_time(
                                                            row.item.last_used_at,
                                                            now,
                                                        );
                                                        if let Some(app) = &row.item.source_app {
                                                            meta.push_str(" · ");
                                                            meta.push_str(&cleaned_app_name(app));
                                                        }
                                                        let meta = ellipsize(
                                                            &painter,
                                                            &meta,
                                                            meta_font.clone(),
                                                            max_w,
                                                        );
                                                        painter.text(
                                                            egui::pos2(
                                                                meta_left,
                                                                rect.center().y,
                                                            ),
                                                            Align2::LEFT_CENTER,
                                                            meta,
                                                            meta_font.clone(),
                                                            TEXT_MUTED,
                                                        );
                                                        thumb_drawn = true;
                                                    }
                                                }
                                            }

                                            if !thumb_drawn {
                                                let badge_rect = Rect::from_min_size(
                                                    rect.min + egui::vec2(8.0, 15.0),
                                                    egui::vec2(46.0, 28.0),
                                                );
                                                let (badge_text, badge_color) =
                                                    kind_badge(row.item.kind, lang);
                                                painter.rect_filled(badge_rect, 6.0, badge_color);
                                                painter.text(
                                                    badge_rect.center(),
                                                    Align2::CENTER_CENTER,
                                                    badge_text,
                                                    FontId::proportional(10.0),
                                                    Color32::WHITE,
                                                );

                                                let text_left = badge_rect.right() + 10.0;
                                                let max_w = (rect.right()
                                                    - reserve_right
                                                    - text_left)
                                                    .max(30.0);

                                                let title_font = FontId::proportional(13.5);
                                                let title = ellipsize(
                                                    &painter,
                                                    &row.title(lang),
                                                    title_font.clone(),
                                                    max_w,
                                                );
                                                painter.text(
                                                    egui::pos2(text_left, rect.top() + 9.0),
                                                    Align2::LEFT_TOP,
                                                    title,
                                                    title_font,
                                                    TEXT_NORMAL,
                                                );

                                                let mut meta = format!(
                                                    "{} · {}",
                                                    row.detail_text(lang),
                                                    lang.relative_time(row.item.last_used_at, now)
                                                );
                                                if let Some(app) = &row.item.source_app {
                                                    meta.push_str(" · ");
                                                    meta.push_str(&cleaned_app_name(app));
                                                }
                                                let meta = ellipsize(
                                                    &painter,
                                                    &meta,
                                                    meta_font.clone(),
                                                    max_w,
                                                );
                                                painter.text(
                                                    egui::pos2(text_left, rect.top() + 32.0),
                                                    Align2::LEFT_TOP,
                                                    meta,
                                                    meta_font.clone(),
                                                    TEXT_MUTED,
                                                );
                                            }

                                            if row.item.pinned {
                                                painter.text(
                                                    egui::pos2(rect.right() - 38.0, rect.top() + 16.0),
                                                    Align2::RIGHT_CENTER,
                                                    "★",
                                                    FontId::proportional(12.0),
                                                    Color32::from_rgb(240, 190, 70),
                                                );
                                            }

                                            let menu_rect = Rect::from_min_size(
                                                egui::pos2(rect.right() - 32.0, rect.top() + 5.0),
                                                egui::vec2(26.0, 22.0),
                                            );
                                            let mut child = ui.new_child(
                                                egui::UiBuilder::new()
                                                    .max_rect(menu_rect)
                                                    .id_salt("dots")
                                                    .layout(egui::Layout::centered_and_justified(
                                                        egui::Direction::TopDown,
                                                    )),
                                            );
                                            {
                                                let style = child.style_mut();
                                                style.visuals.widgets.inactive.weak_bg_fill =
                                                    Color32::TRANSPARENT;
                                                style.visuals.widgets.inactive.bg_stroke =
                                                    Stroke::NONE;
                                                style.visuals.widgets.hovered.weak_bg_fill =
                                                    Color32::from_rgb(48, 50, 62);
                                                style.visuals.widgets.active.weak_bg_fill =
                                                    Color32::from_rgb(54, 58, 74);
                                                style.visuals.widgets.inactive.fg_stroke.color =
                                                    Color32::from_rgb(140, 142, 158);
                                                style.visuals.widgets.hovered.fg_stroke.color =
                                                    Color32::from_rgb(225, 227, 236);
                                            }
                                            child.menu_button(
                                                RichText::new("•••")
                                                    .size(10.0)
                                                    .color(Color32::from_rgb(140, 142, 158)),
                                                |ui| {
                                                    row_menu_items(
                                                        ui,
                                                        ri,
                                                        row.item.pinned,
                                                        &mut action,
                                                        t,
                                                    );
                                                },
                                            );

                                            resp.context_menu(|ui| {
                                                row_menu_items(
                                                    ui,
                                                    ri,
                                                    row.item.pinned,
                                                    &mut action,
                                                    t,
                                                );
                                            });
                                        });
                                    }
                                });
                            });
                        }
                    },
                );

                }
            });
            if *confirm_clear {
                draw_clear_confirm(ctx, t, confirm_clear, &mut action);
            }
            if let Some(text) = status.as_ref() {
                let now = Instant::now();
                let (alpha, slide_y) = match (*status_shown_at, *status_until) {
                    (Some(start), Some(until)) => {
                        let elapsed = now.saturating_duration_since(start).as_secs_f32();
                        let remaining = until.saturating_duration_since(now).as_secs_f32();
                        let fade_in = (elapsed / 0.18).clamp(0.0, 1.0);
                        let fade_out = (remaining / 0.26).clamp(0.0, 1.0);
                        let alpha = fade_in.min(fade_out);
                        (alpha, (1.0 - alpha) * 8.0)
                    }
                    _ => (1.0, 0.0),
                };
                draw_toast(ctx, text, *status_ok, alpha, slide_y);
            }
        }

        if let Some(l) = new_lang {
            self.apply_language(l);
            ctx.request_repaint();
        }
        if let Some(act) = action {
            self.do_action(ctx, act);
        }
    }
}

fn command_key_pressed(ctx: &egui::Context, key: egui::Key) -> bool {
    ctx.input(|i| {
        i.events.iter().any(|event| match event {
            egui::Event::Key {
                key: logical_key,
                physical_key,
                pressed: true,
                modifiers,
                ..
            } => modifiers.command && (*logical_key == key || *physical_key == Some(key)),
            _ => false,
        })
    })
}

fn autostart_checkbox(ui: &mut egui::Ui, checked: &mut bool, label: &str) -> bool {
    let font = FontId::proportional(11.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font, Color32::WHITE);
    let box_size = 16.0;
    let gap = 8.0;
    let height: f32 = 20.0;
    let desired = egui::vec2(
        box_size + gap + galley.size().x,
        height.max(galley.size().y),
    );
    let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::click());
    let changed = resp.clicked();
    if changed {
        *checked = !*checked;
    }
    let painter = ui.painter();
    let box_rect = Rect::from_min_size(
        egui::pos2(rect.left(), rect.center().y - box_size / 2.0),
        egui::vec2(box_size, box_size),
    );
    let (fill, border) = if *checked {
        (ACCENT, ACCENT)
    } else if resp.hovered() {
        (
            Color32::from_rgb(44, 46, 60),
            Color32::from_rgb(140, 145, 168),
        )
    } else {
        (
            Color32::from_rgb(24, 25, 33),
            Color32::from_rgb(92, 96, 114),
        )
    };
    painter.rect(box_rect, 4.0, fill, Stroke::new(1.2_f32, border));
    if *checked {
        painter.add(egui::Shape::line(
            vec![
                egui::pos2(box_rect.left() + 3.5, box_rect.center().y),
                egui::pos2(box_rect.center().x - 0.5, box_rect.bottom() - 4.0),
                egui::pos2(box_rect.right() - 3.0, box_rect.top() + 4.0),
            ],
            Stroke::new(1.8_f32, Color32::WHITE),
        ));
    }
    let text_color = if resp.hovered() {
        Color32::from_rgb(240, 242, 248)
    } else {
        Color32::from_rgb(180, 183, 200)
    };
    painter.galley(
        egui::pos2(
            box_rect.right() + gap,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        text_color,
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    changed
}

fn filter_chip(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
    let font = FontId::proportional(12.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font, Color32::WHITE);
    let text_size = galley.size();
    let desired = egui::vec2(text_size.x + 16.0, text_size.y + 8.0);
    let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::click());
    let (bg, fg) = if selected {
        (Color32::from_rgb(52, 88, 160), Color32::WHITE)
    } else if resp.hovered() {
        (
            Color32::from_rgb(52, 56, 72),
            Color32::from_rgb(244, 246, 252),
        )
    } else {
        (Color32::TRANSPARENT, Color32::from_rgb(198, 202, 216))
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, 6.0, bg);
    }
    ui.painter()
        .galley(rect.center() - text_size / 2.0, galley, fg);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

fn ensure_thumb(
    ctx: &egui::Context,
    textures: &mut HashMap<String, egui::TextureHandle>,
    paths: &Paths,
    file: &str,
) -> Option<(egui::TextureId, egui::Vec2)> {
    if let Some(tex) = textures.get(file) {
        return Some((tex.id(), tex.size_vec2()));
    }
    if textures.len() > 200 {
        textures.clear();
    }
    let thumb_path = paths.thumb_path_checked(file)?;
    let img = image::open(thumb_path).ok()?.to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    let color = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
    let tex = ctx.load_texture(format!("thumb-{file}"), color, egui::TextureOptions::LINEAR);
    let result = (tex.id(), tex.size_vec2());
    textures.insert(file.to_string(), tex);
    Some(result)
}

fn mix_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 {
        (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

fn icon_button(ui: &mut egui::Ui, glyph: &str, active: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::click());
    let hovered = resp.hovered();
    let progress = ui.ctx().animate_bool_with_time(
        ui.make_persistent_id(("header_icon", glyph)),
        hovered || active,
        0.16,
    );
    if progress > 0.0 && progress < 1.0 {
        ui.ctx().request_repaint();
    }
    let color = mix_color(
        Color32::from_rgb(140, 143, 160),
        Color32::from_rgb(240, 242, 250),
        progress,
    );
    let galley = ui
        .painter()
        .layout_no_wrap(glyph.to_string(), FontId::proportional(16.0), color);
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, color);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

fn trash_icon_button(ui: &mut egui::Ui, active: bool, tooltip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::click());
    let hovered = resp.hovered();
    let progress = ui.ctx().animate_bool_with_time(
        ui.make_persistent_id("header_trash_icon"),
        hovered || active,
        0.16,
    );
    if progress > 0.0 && progress < 1.0 {
        ui.ctx().request_repaint();
    }
    let color = mix_color(
        Color32::from_rgb(140, 143, 160),
        Color32::from_rgb(240, 242, 250),
        progress,
    );
    let painter = ui.painter();
    let center = rect.center();
    let point = |dx: f32, dy: f32| egui::pos2(center.x + dx, center.y + dy);
    let lid_y = center.y - 5.5;
    let stroke = Stroke::new(1.5_f32, color);
    painter.line_segment(
        [
            egui::pos2(center.x - 6.5, lid_y),
            egui::pos2(center.x + 6.5, lid_y),
        ],
        stroke,
    );
    painter.line_segment([point(-2.4, -5.5), point(-2.4, -8.1)], stroke);
    painter.line_segment([point(2.4, -5.5), point(2.4, -8.1)], stroke);
    painter.line_segment([point(-2.4, -8.1), point(2.4, -8.1)], stroke);
    let body = Rect::from_min_max(point(-4.6, -3.5), point(4.6, 7.6));
    painter.rect(
        body,
        1.6,
        Color32::TRANSPARENT,
        Stroke::new(1.35_f32, color),
    );
    let slat = Stroke::new(1.2_f32, color);
    painter.line_segment([point(-1.6, -1.1), point(-1.6, 5.2)], slat);
    painter.line_segment([point(1.6, -1.1), point(1.6, 5.2)], slat);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text(tooltip)
}

fn draw_clear_confirm(
    ctx: &egui::Context,
    t: &Strings,
    confirm: &mut bool,
    action: &mut Option<Action>,
) {
    let mut close = false;
    let mut execute = false;
    egui::Area::new(egui::Id::new("clear_history_confirm"))
        .order(egui::Order::Foreground)
        .anchor(Align2::RIGHT_TOP, egui::vec2(-14.0, 58.0))
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(Color32::from_rgb(30, 31, 41))
                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(94, 78, 98)))
                .rounding(Rounding::same(10.0))
                .inner_margin(Margin::symmetric(12.0, 11.0))
                .show(ui, |ui| {
                    ui.set_width(252.0);
                    ui.label(
                        RichText::new(t.clear_history)
                            .strong()
                            .size(12.5)
                            .color(TEXT_BRIGHT),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(t.clear_history_warning)
                            .size(11.0)
                            .color(TEXT_MUTED),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let button_width = ((ui.available_width() - 8.0) / 2.0).max(60.0);
                        let cancel_button = egui::Button::new(
                            RichText::new(t.cancel).size(11.5).color(TEXT_NORMAL),
                        )
                        .fill(Color32::from_rgb(46, 48, 62))
                        .min_size(egui::vec2(button_width, 28.0));
                        if ui.add(cancel_button).clicked() {
                            close = true;
                        }
                        let clear_button = egui::Button::new(
                            RichText::new(t.clear_history_action)
                                .size(11.5)
                                .color(Color32::WHITE),
                        )
                        .fill(Color32::from_rgb(168, 52, 58))
                        .min_size(egui::vec2(button_width, 28.0));
                        if ui.add(clear_button).clicked() {
                            execute = true;
                        }
                    });
                });
        });
    if close {
        *confirm = false;
    }
    if execute {
        *confirm = false;
        *action = Some(Action::ClearHistory);
    }
}

fn fade_color(color: Color32, alpha: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        color.r(),
        color.g(),
        color.b(),
        (color.a() as f32 * alpha.clamp(0.0, 1.0)).round() as u8,
    )
}

fn draw_toast(ctx: &egui::Context, text: &str, ok: bool, alpha: f32, slide_y: f32) {
    let accent = if ok {
        ACCENT
    } else {
        Color32::from_rgb(235, 110, 110)
    };
    let background = Color32::from_rgb(31, 32, 41);
    let border = Color32::from_rgb(52, 52, 64);
    egui::Area::new(egui::Id::new("status_toast"))
        .order(egui::Order::Foreground)
        .anchor(Align2::RIGHT_BOTTOM, egui::vec2(-14.0, -14.0 + slide_y))
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(fade_color(background, alpha))
                .stroke(Stroke::new(1.0_f32, fade_color(border, alpha)))
                .rounding(Rounding::same(8.0))
                .inner_margin(Margin::symmetric(12.0, 8.0))
                .show(ui, |ui| {
                    ui.set_max_width(300.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 7.0;
                        let (bar, _) = ui.allocate_exact_size(
                            egui::vec2(3.0, 14.0),
                            egui::Sense::hover(),
                        );
                        ui.painter()
                            .rect_filled(bar, 1.5, fade_color(accent, alpha));
                        ui.label(
                            RichText::new(text)
                                .size(11.5)
                                .color(fade_color(TEXT_NORMAL, alpha)),
                        );
                    });
                });
        });
}

fn lang_switch(ui: &mut egui::Ui, current: Lang) -> Option<Lang> {
    let font = FontId::proportional(11.5);
    let galley_ru = ui
        .painter()
        .layout_no_wrap("RU".to_string(), font.clone(), Color32::WHITE);
    let galley_en = ui
        .painter()
        .layout_no_wrap("EN".to_string(), font, Color32::WHITE);
    let pad_x = 9.0;
    let gap = 3.0;
    let seg_w = galley_ru.size().x.max(galley_en.size().x) + pad_x * 2.0;
    let height = 24.0;
    let total_w = seg_w * 2.0 + gap + 4.0;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(total_w, height), egui::Sense::click());
    let painter = ui.painter();
    painter.rect(
        rect,
        6.0,
        Color32::from_rgb(28, 29, 38),
        Stroke::new(1.0_f32, Color32::from_rgb(62, 65, 82)),
    );
    let inner = rect.shrink(2.0);
    let half = (inner.width() - gap) / 2.0;
    let ru_rect = Rect::from_min_size(inner.min, egui::vec2(half, inner.height()));
    let en_rect = Rect::from_min_size(
        egui::pos2(ru_rect.right() + gap, inner.top()),
        egui::vec2(half, inner.height()),
    );
    let hover = resp.hover_pos();
    for (lang, r, g) in [
        (Lang::Ru, ru_rect, galley_ru),
        (Lang::En, en_rect, galley_en),
    ] {
        let selected = lang == current;
        let hovered = hover.map(|p| r.contains(p)).unwrap_or(false);
        if selected {
            painter.rect_filled(r, 4.0, ACCENT);
        } else if hovered {
            painter.rect_filled(r, 4.0, Color32::from_rgb(45, 47, 61));
        }
        let color = if selected {
            Color32::WHITE
        } else if hovered {
            Color32::from_rgb(238, 240, 246)
        } else {
            Color32::from_rgb(190, 194, 212)
        };
        painter.galley(r.center() - g.size() / 2.0, g, color);
    }
    if resp.clicked() {
        if let Some(p) = resp.interact_pointer_pos() {
            let picked = if p.x < ru_rect.right() + gap / 2.0 {
                Lang::Ru
            } else {
                Lang::En
            };
            if picked != current {
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                return Some(picked);
            }
        }
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    None
}

fn row_menu_items(
    ui: &mut egui::Ui,
    row: usize,
    pinned: bool,
    action: &mut Option<Action>,
    t: &'static Strings,
) {
    {
        let widgets = &mut ui.visuals_mut().widgets;
        widgets.inactive.bg_fill = Color32::from_rgb(34, 34, 42);
        widgets.hovered.bg_fill = Color32::from_rgb(40, 40, 48);
        widgets.active.bg_fill = Color32::from_rgb(52, 88, 160);
    }
    if ui.button(t.menu_paste).clicked() {
        *action = Some(Action::Paste {
            row,
            copy_only: false,
        });
        ui.close_menu();
    }
    if ui.button(t.menu_copy).clicked() {
        *action = Some(Action::Paste {
            row,
            copy_only: true,
        });
        ui.close_menu();
    }
    let pin_label = if pinned { t.menu_unpin } else { t.menu_pin };
    if ui.button(pin_label).clicked() {
        *action = Some(Action::TogglePin(row));
        ui.close_menu();
    }
    if ui.button(t.menu_delete).clicked() {
        *action = Some(Action::Delete(row));
        ui.close_menu();
    }
}

fn kind_badge(kind: ClipKind, lang: Lang) -> (&'static str, Color32) {
    let t = lang.strings();
    match kind {
        ClipKind::Text => (t.badge_text, Color32::from_rgb(64, 110, 210)),
        ClipKind::Image => (t.badge_image, Color32::from_rgb(54, 150, 106)),
        ClipKind::Files => (t.badge_files, Color32::from_rgb(184, 134, 44)),
    }
}

fn ellipsize(painter: &egui::Painter, text: &str, font: FontId, max_width: f32) -> String {
    if max_width <= 0.0 || text.is_empty() {
        return String::new();
    }
    let full = painter
        .layout_no_wrap(text.to_string(), font.clone(), Color32::WHITE)
        .size()
        .x;
    if full <= max_width {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        let mut candidate: String = chars[..mid].iter().collect();
        candidate.push('…');
        let width = painter
            .layout_no_wrap(candidate, font.clone(), Color32::WHITE)
            .size()
            .x;
        if width <= max_width {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut out: String = chars[..lo].iter().collect();
    out.push('…');
    out
}

fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    if let Ok(bytes) = std::fs::read("C:\\Windows\\Fonts\\segoeui.ttf") {
        fonts
            .font_data
            .insert("segoe".to_string(), egui::FontData::from_owned(bytes));
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe".to_string());
    }
    if let Ok(bytes) = std::fs::read("C:\\Windows\\Fonts\\seguisym.ttf") {
        fonts
            .font_data
            .insert("seguisym".to_string(), egui::FontData::from_owned(bytes));
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .push("seguisym".to_string());
    }
    if let Ok(bytes) = std::fs::read("C:\\Windows\\Fonts\\consola.ttf") {
        fonts
            .font_data
            .insert("consolas".to_string(), egui::FontData::from_owned(bytes));
        fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .insert(0, "consolas".to_string());
    }
    ctx.set_fonts(fonts);
}

fn setup_style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = Color32::from_rgb(22, 22, 27);
    visuals.window_fill = Color32::from_rgb(22, 22, 27);
    visuals.override_text_color = Some(TEXT_NORMAL);
    visuals.text_cursor.blink = false;
    visuals.selection.bg_fill = Color32::from_rgb(52, 88, 160);
    visuals.selection.stroke = Stroke::new(1.0_f32, Color32::from_rgb(245, 247, 255));
    visuals.widgets.noninteractive.fg_stroke.color = Color32::from_rgb(165, 168, 185);
    visuals.widgets.inactive.fg_stroke.color = Color32::from_rgb(205, 208, 220);
    visuals.widgets.hovered.fg_stroke.color = Color32::from_rgb(242, 243, 248);
    visuals.widgets.active.fg_stroke.color = Color32::WHITE;
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(40, 40, 48);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(34, 34, 42);
    visuals.widgets.active.bg_fill = Color32::from_rgb(52, 88, 160);
    visuals.extreme_bg_color = Color32::from_rgb(27, 28, 34);
    visuals.widgets.inactive.rounding = Rounding::same(6.0);
    visuals.widgets.hovered.rounding = Rounding::same(6.0);
    visuals.widgets.active.rounding = Rounding::same(6.0);
    let mut scroll = egui::style::ScrollStyle::thin();
    scroll.bar_width = 7.0;
    scroll.floating_width = 6.0;
    scroll.floating_allocated_width = 8.0;
    scroll.dormant_background_opacity = 0.0;
    scroll.active_background_opacity = 0.0;
    scroll.interact_background_opacity = 0.0;
    scroll.dormant_handle_opacity = 1.0;
    scroll.active_handle_opacity = 1.0;
    scroll.interact_handle_opacity = 1.0;
    ctx.all_styles_mut(move |style| {
        style.visuals = visuals.clone();
        style.spacing.scroll = scroll;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn scrollbar_scope_uses_blue_without_changing_global_theme() {
        let ctx = egui::Context::default();
        setup_style(&ctx);
        let global = ctx.style().visuals.clone();
        assert_eq!(global.widgets.inactive.bg_fill, Color32::from_rgb(34, 34, 42));
        assert_eq!(global.widgets.hovered.bg_fill, Color32::from_rgb(40, 40, 48));
        assert_ne!(global.extreme_bg_color, Color32::TRANSPARENT);

        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(400.0, 200.0),
            )),
            ..Default::default()
        };
        let mut build = |ctx: &egui::Context| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.scope(|ui| {
                    {
                        let visuals = ui.visuals_mut();
                        visuals.extreme_bg_color = Color32::TRANSPARENT;
                        visuals.widgets.inactive.bg_fill = Color32::from_rgb(88, 166, 255);
                        visuals.widgets.hovered.bg_fill = Color32::from_rgb(120, 190, 255);
                        visuals.widgets.active.bg_fill = Color32::from_rgb(72, 148, 240);
                    }
                    egui::ScrollArea::vertical()
                        .id_salt("test_scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for i in 0..100 {
                                ui.label(format!("row {i}"));
                            }
                        });
                });
            });
        };
        let _ = ctx.run(input.clone(), &mut build);
        let output = ctx.run(input, &mut build);
        let blue = [
            Color32::from_rgb(88, 166, 255),
            Color32::from_rgb(120, 190, 255),
            Color32::from_rgb(72, 148, 240),
        ];
        let found = output.shapes.iter().any(|clipped| match &clipped.shape {
            egui::epaint::Shape::Rect(rect) => blue.contains(&rect.fill),
            _ => false,
        });
        assert!(found, "scrollbar handle did not use local blue color");
    }

    #[test]
    #[ignore = "stress test for large histories"]
    fn large_history_row_rebuild_and_search_stress() {
        let total = 20_000usize;
        let now = crate::history::now_ms();
        let items: Vec<ClipItem> = (0..total)
            .map(|i| {
                let mut text = format!("entry {i:05} {}", "lorem ipsum dolor sit amet ".repeat(8));
                if i % 100 == 0 {
                    text.push_str("needle");
                }
                let hash = crate::history::hash_parts(&[b"text", text.as_bytes()]);
                ClipItem {
                    id: i as i64 + 1,
                    kind: ClipKind::Text,
                    hash,
                    created_at: now,
                    last_used_at: now,
                    pinned: i % 500 == 0,
                    source_app: Some("stress.exe".to_string()),
                    text: Some(Arc::from(text)),
                    image_file: None,
                    thumb_file: None,
                    files: Vec::new(),
                }
            })
            .collect();

        let rebuild_started = Instant::now();
        let rows: Vec<Row> = items.into_iter().map(Row::new).collect();
        let rebuild_time = rebuild_started.elapsed();
        assert_eq!(rows.len(), total);

        let search_started = Instant::now();
        let found = RustyClipApp::filter_indices(&rows, "needle", Filter::All);
        let search_time = search_started.elapsed();
        assert_eq!(found.len(), total / 100);

        let typed_started = Instant::now();
        let found = RustyClipApp::filter_indices(&rows, "needle entry 001", Filter::All);
        let typed_time = typed_started.elapsed();
        assert_eq!(found.len(), 1);

        eprintln!(
            "large UI history ({total} rows): rebuild {rebuild_time:?}, search {search_time:?}, two-term search {typed_time:?}"
        );
        let total_time = rebuild_time + search_time + typed_time;
        assert!(
            total_time < Duration::from_secs(10),
            "large UI stress test took too long: {total_time:?}"
        );
    }
}
