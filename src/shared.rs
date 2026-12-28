use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};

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

pub struct PasteDone {
    pub generation: u64,
    pub row_id: i64,
    pub copy_only: bool,
    pub target_raw: isize,
    pub result: Result<(), String>,
}

const CAPTURE_QUEUE_CAPACITY: usize = 8;
const CAPTURE_QUEUE_MAX_BYTES: usize = 128 * 1024 * 1024;

struct QueuedCapture {
    job: CaptureJob,
    bytes: usize,
}

struct QueueState {
    jobs: VecDeque<QueuedCapture>,
    bytes: usize,
}

pub struct CaptureQueue {
    state: Mutex<QueueState>,
    ready: Condvar,
    max_jobs: usize,
    max_bytes: usize,
}

impl CaptureQueue {
    fn new(max_jobs: usize, max_bytes: usize) -> Self {
        Self {
            state: Mutex::new(QueueState {
                jobs: VecDeque::new(),
                bytes: 0,
            }),
            ready: Condvar::new(),
            max_jobs: max_jobs.max(1),
            max_bytes,
        }
    }

    pub fn push_latest(&self, job: CaptureJob) {
        let weight = capture_payload_bytes(&job.raw);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        // Keep the newest captures: when the worker falls behind, older pending
        // snapshots are dropped instead of growing memory without bound.
        while !state.jobs.is_empty()
            && (state.jobs.len() >= self.max_jobs
                || state.bytes.saturating_add(weight) > self.max_bytes)
        {
            if let Some(old) = state.jobs.pop_front() {
                state.bytes = state.bytes.saturating_sub(old.bytes);
            }
        }
        state.bytes = state.bytes.saturating_add(weight);
        state.jobs.push_back(QueuedCapture { job, bytes: weight });
        self.ready.notify_one();
    }

    pub fn pop_blocking(&self) -> CaptureJob {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(queued) = state.jobs.pop_front() {
                state.bytes = state.bytes.saturating_sub(queued.bytes);
                return queued.job;
            }
            state = self.ready.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }
}

impl Default for CaptureQueue {
    fn default() -> Self {
        Self::new(CAPTURE_QUEUE_CAPACITY, CAPTURE_QUEUE_MAX_BYTES)
    }
}

fn capture_payload_bytes(raw: &RawCapture) -> usize {
    match raw {
        RawCapture::Text(text) => text.len(),
        RawCapture::Files(files) => files
            .iter()
            .fold(0usize, |total, path| total.saturating_add(path.len()).saturating_add(16)),
        RawCapture::Image(candidates) => candidates
            .iter()
            .fold(0usize, |total, bytes| total.saturating_add(bytes.len())),
    }
}

pub struct AppShared {
    pub paths: Paths,
    pub core: Mutex<Core>,
    pub events_tx: Sender<UiEvent>,
    pub capture_queue: CaptureQueue,
    pub paste_tx: Sender<PasteDone>,
    pub paste_generation: AtomicU64,
    pub ctx: Mutex<Option<egui::Context>>,
    pub ui_visible: AtomicBool,
    pub paused: AtomicBool,
    pub target_hwnd: AtomicIsize,
    pub listener_hwnd: AtomicIsize,
    pub ui_hwnd: AtomicIsize,
}

impl AppShared {
    pub fn new(paths: Paths, core: Core, paused: bool) -> (Arc<Self>, Receiver<UiEvent>, Receiver<PasteDone>) {
        let (events_tx, events_rx) = mpsc::channel();
        let (paste_tx, paste_rx) = mpsc::channel();
        let shared = Arc::new(Self {
            paths,
            core: Mutex::new(core),
            events_tx,
            capture_queue: CaptureQueue::default(),
            paste_tx,
            paste_generation: AtomicU64::new(0),
            ctx: Mutex::new(None),
            ui_visible: AtomicBool::new(false),
            paused: AtomicBool::new(paused),
            target_hwnd: AtomicIsize::new(0),
            listener_hwnd: AtomicIsize::new(0),
            ui_hwnd: AtomicIsize::new(0),
        });
        (shared, events_rx, paste_rx)
    }

    pub fn next_paste_generation(&self) -> u64 {
        self.paste_generation.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn cancel_pending_paste(&self) {
        self.paste_generation.fetch_add(1, Ordering::Relaxed);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn text_job(text: &str) -> CaptureJob {
        CaptureJob {
            raw: RawCapture::Text(text.to_string()),
            source_app: None,
        }
    }

    #[test]
    fn capture_queue_drops_oldest_when_full() {
        let queue = CaptureQueue::new(2, usize::MAX);
        queue.push_latest(text_job("a"));
        queue.push_latest(text_job("b"));
        queue.push_latest(text_job("c"));
        let first = queue.pop_blocking();
        let second = queue.pop_blocking();
        assert!(matches!(first.raw, RawCapture::Text(ref s) if s == "b"));
        assert!(matches!(second.raw, RawCapture::Text(ref s) if s == "c"));
    }

    #[test]
    fn capture_queue_respects_byte_limit() {
        let queue = CaptureQueue::new(8, 8);
        queue.push_latest(text_job("12345"));
        queue.push_latest(text_job("abcde"));
        let job = queue.pop_blocking();
        assert!(matches!(job.raw, RawCapture::Text(ref s) if s == "abcde"));
    }
}
