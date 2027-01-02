#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod clipboard;
mod config;
mod history;
mod i18n;
mod paste;
mod paths;
mod platform;
mod shared;
mod store;
mod winutil;

fn dump_history(paths: &paths::Paths) {
    let Ok(store) = store::Store::open(&paths.db) else {
        println!("cannot open {}", paths.db.display());
        return;
    };
    match store.load_items() {
        Ok(items) => {
            for item in items {
                let body = match item.kind {
                    history::ClipKind::Text => history::single_line_preview(
                        item.text.as_deref().unwrap_or(""),
                        60,
                    ),
                    history::ClipKind::Image => item
                        .image_file
                        .clone()
                        .unwrap_or_else(|| "<no file>".to_string()),
                    history::ClipKind::Files => item.files.join(" | "),
                };
                println!(
                    "{}\t{}\tpinned={}\tapp={}\t{}",
                    item.id,
                    item.kind.as_str(),
                    item.pinned,
                    item.source_app.as_deref().unwrap_or("-"),
                    body
                );
            }
        }
        Err(e) => println!("load failed: {e}"),
    }
}

fn load_icon() -> Option<eframe::egui::IconData> {
    let img = image::load_from_memory(include_bytes!("../assets/icon.png"))
        .ok()?
        .to_rgba8();
    Some(eframe::egui::IconData {
        rgba: img.as_raw().clone(),
        width: img.width(),
        height: img.height(),
    })
}

fn main() {
    let paths = paths::Paths::discover();

    if std::env::args().any(|a| a == "--dump") {
        dump_history(&paths);
        return;
    }

    if let Err(e) = paths.ensure() {
        eprintln!("rustyclip: cannot create data directory: {e}");
    }

    match platform::acquire_single_instance() {
        Ok(true) => {}
        Ok(false) => {
            if !platform::signal_existing_show() {
                let msg = "rustyclip is already running, but its listener window did not respond";
                platform::log_line(msg);
                winutil::message_box_error("rustyclip", msg);
            }
            return;
        }
        Err(e) => {
            let msg = format!("cannot initialize single-instance guard: {e}");
            platform::log_line(&msg);
            winutil::message_box_error("rustyclip", &msg);
            return;
        }
    }
    if let Err(e) = paths.clear_spool() {
        platform::log_line(&format!("cannot clear capture spool: {e}"));
    }

    let config = config::Config::load_or_create(&paths.config);
    let paused = config.start_paused;

    let store = match store::Store::open(&paths.db) {
        Ok(s) => s,
        Err(e) => {
            platform::log_line(&format!("store open failed: {e}"));
            return;
        }
    };
    let items = match store.load_items() {
        Ok(items) => items,
        Err(e) => {
            platform::log_line(&format!("load items failed: {e}"));
            Vec::new()
        }
    };
    let mut core = store::Core::new(store, config, items);
    core.prune_on_startup(&paths);
    let (shared, events_rx, paste_rx) = shared::AppShared::new(paths, core, paused);
    platform::spawn_capture_worker(shared.clone());
    platform::spawn_capture_listener(shared.clone());

    let shared_for_app = shared.clone();
    let creator = move |cc: &eframe::CreationContext<'_>| -> Result<
        Box<dyn eframe::App>,
        Box<dyn std::error::Error + Send + Sync>,
    > {
        let app = app::RustyClipApp::new(cc, shared_for_app.clone(), events_rx, paste_rx);
        platform::spawn_listener(shared_for_app.clone());
        Ok(Box::new(app))
    };

    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("rustyclip")
        .with_inner_size([app::WINDOW_W, app::WINDOW_H])
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(false)
        .with_active(false)
        .with_position([app::PARK_X, app::PARK_Y])
        .with_taskbar(false)
        .with_always_on_top();
    if let Some(icon) = load_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        centered: false,
        ..Default::default()
    };

    if let Err(e) = eframe::run_native("rustyclip", options, Box::new(creator)) {
        platform::log_line(&format!("eframe failed: {e}"));
    }
}
