use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use eframe::egui;
use windows::Win32::Foundation::HWND;

use crate::clipboard::win::RawCapture;
use crate::paths::Paths;
use crate::store::Core;
use crate::winutil::hwnd_from_raw;

pub enum UiEvent {
    Show,
    Hide,
    Quit,
}

pub struct CaptureJob {
    pub raw: RawCapture,
    pub source_app: Option<String>,
}

pub struct AppShared {
    pub paths: Paths,
    pub core: Mutex<Core>,
    pub events_tx: Sender<UiEvent>,
    pub capture_tx: Sender<CaptureJob>,
    pub ctx: Mutex<Option<egui::Context>>,
    pub ui_visible: AtomicBool,
    pub paused: AtomicBool,
    pub target_hwnd: AtomicIsize,
    pub listener_hwnd: AtomicIsize,
    pub ui_hwnd: AtomicIsize,
}

impl AppShared {
    pub fn new(paths: Paths, core: Core, paused: bool) -> (Arc<Self>, Receiver<UiEvent>, Receiver<CaptureJob>) {
        let (events_tx, events_rx) = mpsc::channel();
        let (capture_tx, capture_rx) = mpsc::channel();
        let shared = Arc::new(Self {
            paths,
            core: Mutex::new(core),
            events_tx,
            capture_tx,
            ctx: Mutex::new(None),
            ui_visible: AtomicBool::new(false),
            paused: AtomicBool::new(paused),
            target_hwnd: AtomicIsize::new(0),
            listener_hwnd: AtomicIsize::new(0),
            ui_hwnd: AtomicIsize::new(0),
        });
        (shared, events_rx, capture_rx)
    }

    pub fn send_event(&self, ev: UiEvent) {
        let _ = self.events_tx.send(ev);
        self.request_repaint();
    }

    pub fn request_repaint(&self) {
        if let Ok(guard) = self.ctx.lock() {
            if let Some(ctx) = guard.as_ref() {
                ctx.request_repaint();
            }
        }
    }

    pub fn listener_hwnd(&self) -> HWND {
        hwnd_from_raw(self.listener_hwnd.load(Ordering::Relaxed))
    }

    pub fn ui_window(&self) -> HWND {
        hwnd_from_raw(self.ui_hwnd.load(Ordering::Relaxed))
    }
}
