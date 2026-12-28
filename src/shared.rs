use std::collections::VecDeque;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};

use eframe::egui;
use windows::Win32::Foundation::HWND;

use crate::clipboard::win::{raw_capture_bytes, RawCapture, MAX_RAW_CAPTURE_BYTES};
use crate::config::Config;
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

#[derive(Debug, PartialEq, Eq)]
pub enum CapturePushOutcome {
    Queued,
    Dropped,
    Retryable(String),
}

const CAPTURE_QUEUE_MEMORY_LIMIT: usize = 128 * 1024 * 1024;
const CAPTURE_QUEUE_MAX_MEMORY_JOBS: usize = 4096;
const CAPTURE_QUEUE_SPOOL_LIMIT: usize = 256 * 1024 * 1024;
const CAPTURE_QUEUE_MAX_SPOOL_FILES: usize = 4096;
const SPILL_MAGIC: &[u8; 8] = b"RYCLQ001";
const MAX_SOURCE_APP_BYTES: usize = 4096;
const MAX_SPOOL_FILES: usize = 1_000_000;
const MAX_SPOOL_IMAGES: usize = 8;

#[derive(Clone, Copy)]
struct QueueLimits {
    memory_bytes: usize,
    memory_jobs: usize,
    spool_bytes: usize,
    spool_files: usize,
}

impl Default for QueueLimits {
    fn default() -> Self {
        Self {
            memory_bytes: CAPTURE_QUEUE_MEMORY_LIMIT,
            memory_jobs: CAPTURE_QUEUE_MAX_MEMORY_JOBS,
            spool_bytes: CAPTURE_QUEUE_SPOOL_LIMIT,
            spool_files: CAPTURE_QUEUE_MAX_SPOOL_FILES,
        }
    }
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CaptureQueueStats {
    pub memory_jobs: usize,
    pub memory_bytes: usize,
    pub spool_files: usize,
    pub spool_bytes: usize,
    pub spilled_jobs: u64,
    pub dropped_jobs: u64,
    pub dropped_bytes: usize,
    pub peak_memory_bytes: usize,
    pub peak_spool_bytes: usize,
    pub spool_write_ns: u64,
}

enum QueuedEntry {
    Memory { job: CaptureJob, bytes: usize },
    Spilling { id: u64 },
    Disk { path: PathBuf, bytes: usize },
}

struct QueueState {
    entries: VecDeque<QueuedEntry>,
    memory_bytes: usize,
    memory_jobs: usize,
    spool_bytes: usize,
    spool_files: usize,
    next_slot_id: u64,
    spilled_jobs: u64,
    dropped_jobs: u64,
    dropped_bytes: usize,
    peak_memory_bytes: usize,
    peak_spool_bytes: usize,
    #[cfg(test)]
    spool_write_ns: u64,
}

enum PoppedEntry {
    Memory(CaptureJob),
    Disk(PathBuf),
}

struct SpillTask {
    slot_id: u64,
    path: PathBuf,
    job: CaptureJob,
    old_bytes: usize,
    disk_bytes: usize,
}

pub struct CaptureQueue {
    state: Mutex<QueueState>,
    ready: Condvar,
    spool_dir: PathBuf,
    limits: QueueLimits,
}

impl CaptureQueue {
    pub fn new(spool_dir: PathBuf) -> Self {
        Self::with_limits(spool_dir, QueueLimits::default())
    }

    fn with_limits(spool_dir: PathBuf, limits: QueueLimits) -> Self {
        let _ = fs::create_dir_all(&spool_dir);
        Self {
            state: Mutex::new(QueueState {
                entries: VecDeque::new(),
                memory_bytes: 0,
                memory_jobs: 0,
                spool_bytes: 0,
                spool_files: 0,
                next_slot_id: 0,
                spilled_jobs: 0,
                dropped_jobs: 0,
                dropped_bytes: 0,
                peak_memory_bytes: 0,
                peak_spool_bytes: 0,
                #[cfg(test)]
                spool_write_ns: 0,
            }),
            ready: Condvar::new(),
            spool_dir,
            limits: QueueLimits {
                memory_bytes: limits.memory_bytes.max(1),
                memory_jobs: limits.memory_jobs.max(1),
                spool_bytes: limits.spool_bytes.max(1),
                spool_files: limits.spool_files.max(1),
            },
        }
    }

    #[cfg(test)]
    pub fn stats(&self) -> CaptureQueueStats {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        CaptureQueueStats {
            memory_jobs: state.memory_jobs,
            memory_bytes: state.memory_bytes,
            spool_files: state.spool_files,
            spool_bytes: state.spool_bytes,
            spilled_jobs: state.spilled_jobs,
            dropped_jobs: state.dropped_jobs,
            dropped_bytes: state.dropped_bytes,
            peak_memory_bytes: state.peak_memory_bytes,
            peak_spool_bytes: state.peak_spool_bytes,
            spool_write_ns: state.spool_write_ns,
        }
    }

    fn record_drop(&self, bytes: usize) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.dropped_jobs = state.dropped_jobs.saturating_add(1);
        state.dropped_bytes = state.dropped_bytes.saturating_add(bytes);
    }

    pub fn push(&self, job: CaptureJob) -> CapturePushOutcome {
        let weight = raw_capture_bytes(&job.raw);
        if weight > self.limits.memory_bytes {
            self.record_drop(weight);
            crate::platform::log_line(&format!(
                "capture dropped: snapshot of {weight} bytes exceeds {}-byte memory limit",
                self.limits.memory_bytes
            ));
            return CapturePushOutcome::Dropped;
        }

        loop {
            let spill = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let fits_memory = state.memory_bytes.saturating_add(weight)
                    <= self.limits.memory_bytes
                    && state.memory_jobs < self.limits.memory_jobs;
                if fits_memory {
                    state.memory_bytes = state.memory_bytes.saturating_add(weight);
                    state.memory_jobs += 1;
                    state.peak_memory_bytes = state.peak_memory_bytes.max(state.memory_bytes);
                    state.entries.push_back(QueuedEntry::Memory { job, bytes: weight });
                    drop(state);
                    self.ready.notify_one();
                    return CapturePushOutcome::Queued;
                }

                let Some(idx) = state
                    .entries
                    .iter()
                    .position(|entry| matches!(entry, QueuedEntry::Memory { .. }))
                else {
                    state.dropped_jobs = state.dropped_jobs.saturating_add(1);
                    state.dropped_bytes = state.dropped_bytes.saturating_add(weight);
                    drop(state);
                    crate::platform::log_line(
                        "capture dropped: memory queue is full and has no spillable jobs",
                    );
                    return CapturePushOutcome::Dropped;
                };
                let disk_bytes = match &state.entries[idx] {
                    QueuedEntry::Memory { job, .. } => spool_size(job),
                    _ => unreachable!(),
                };
                if state.spool_bytes.saturating_add(disk_bytes) > self.limits.spool_bytes
                    || state.spool_files >= self.limits.spool_files
                {
                    state.dropped_jobs = state.dropped_jobs.saturating_add(1);
                    state.dropped_bytes = state.dropped_bytes.saturating_add(weight);
                    let spool_bytes = state.spool_bytes;
                    let spool_files = state.spool_files;
                    drop(state);
                    crate::platform::log_line(&format!(
                        "capture dropped: disk spool limit reached ({} / {} bytes, {} / {} files)",
                        spool_bytes,
                        self.limits.spool_bytes,
                        spool_files,
                        self.limits.spool_files
                    ));
                    return CapturePushOutcome::Dropped;
                }

                let slot_id = state.next_slot_id;
                state.next_slot_id = state.next_slot_id.wrapping_add(1);
                let path = self
                    .spool_dir
                    .join(format!("{}-{slot_id}.job", std::process::id()));
                let old = std::mem::replace(
                    &mut state.entries[idx],
                    QueuedEntry::Spilling { id: slot_id },
                );
                let QueuedEntry::Memory {
                    job: old_job,
                    bytes: old_bytes,
                } = old
                else {
                    unreachable!();
                };
                state.spool_bytes = state.spool_bytes.saturating_add(disk_bytes);
                state.spool_files += 1;
                state.peak_spool_bytes = state.peak_spool_bytes.max(state.spool_bytes);
                SpillTask {
                    slot_id,
                    path,
                    job: old_job,
                    old_bytes,
                    disk_bytes,
                }
            };

            // Disk I/O must never run under the queue mutex. The Spilling marker
            // keeps FIFO order and makes the worker wait only if it reaches it.
            #[cfg(test)]
            let write_started = std::time::Instant::now();
            let write_result = spool_write(&spill.path, &spill.job);
            #[cfg(test)]
            let write_ns = write_started.elapsed().as_nanos() as u64;
            let SpillTask {
                slot_id,
                path,
                job: old_job,
                old_bytes,
                disk_bytes,
            } = spill;
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let marker_pos = state
                .entries
                .iter()
                .position(|entry| matches!(entry, QueuedEntry::Spilling { id } if *id == slot_id));
            #[cfg(test)]
            {
                state.spool_write_ns = state.spool_write_ns.saturating_add(write_ns);
            }
            match write_result {
                Ok(()) => {
                    let Some(pos) = marker_pos else {
                        let _ = fs::remove_file(&path);
                        state.spool_bytes = state.spool_bytes.saturating_sub(disk_bytes);
                        state.spool_files = state.spool_files.saturating_sub(1);
                        state.memory_bytes = state.memory_bytes.saturating_sub(old_bytes);
                        state.memory_jobs = state.memory_jobs.saturating_sub(1);
                        state.dropped_jobs = state.dropped_jobs.saturating_add(2);
                        state.dropped_bytes = state
                            .dropped_bytes
                            .saturating_add(weight)
                            .saturating_add(old_bytes);
                        drop(state);
                        drop(old_job);
                        self.ready.notify_all();
                        crate::platform::log_line(
                            "capture lost: spool reservation marker disappeared",
                        );
                        return CapturePushOutcome::Dropped;
                    };
                    state.entries[pos] = QueuedEntry::Disk {
                        path,
                        bytes: disk_bytes,
                    };
                    state.memory_bytes = state.memory_bytes.saturating_sub(old_bytes);
                    state.memory_jobs = state.memory_jobs.saturating_sub(1);
                    state.spilled_jobs = state.spilled_jobs.saturating_add(1);
                    drop(state);
                    drop(old_job);
                    self.ready.notify_all();
                }
                Err(e) => {
                    let _ = fs::remove_file(&path);
                    if let Some(pos) = marker_pos {
                        state.entries[pos] = QueuedEntry::Memory {
                            job: old_job,
                            bytes: old_bytes,
                        };
                    }
                    state.spool_bytes = state.spool_bytes.saturating_sub(disk_bytes);
                    state.spool_files = state.spool_files.saturating_sub(1);
                    drop(state);
                    self.ready.notify_all();
                    return CapturePushOutcome::Retryable(e.to_string());
                }
            }
        }
    }

    pub fn pop_blocking(&self) -> CaptureJob {
        loop {
            let popped = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if matches!(state.entries.front(), Some(QueuedEntry::Spilling { .. })) {
                        state = self.ready.wait(state).unwrap_or_else(|e| e.into_inner());
                        continue;
                    }
                    match state.entries.pop_front() {
                        None => {
                            state = self.ready.wait(state).unwrap_or_else(|e| e.into_inner());
                        }
                        Some(QueuedEntry::Memory { job, bytes }) => {
                            state.memory_bytes = state.memory_bytes.saturating_sub(bytes);
                            state.memory_jobs = state.memory_jobs.saturating_sub(1);
                            break PoppedEntry::Memory(job);
                        }
                        Some(QueuedEntry::Disk { path, bytes }) => {
                            state.spool_bytes = state.spool_bytes.saturating_sub(bytes);
                            state.spool_files = state.spool_files.saturating_sub(1);
                            break PoppedEntry::Disk(path);
                        }
                        Some(QueuedEntry::Spilling { .. }) => unreachable!(),
                    }
                }
            };
            match popped {
                PoppedEntry::Memory(job) => return job,
                PoppedEntry::Disk(path) => {
                    let result = spool_read(&path);
                    let _ = fs::remove_file(&path);
                    match result {
                        Ok(job) => return job,
                        Err(e) => {
                            crate::platform::log_line(&format!(
                                "failed to read capture spill {}: {e}",
                                path.display()
                            ));
                        }
                    }
                }
            }
        }
    }

    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .is_empty()
    }
}

fn spool_size(job: &CaptureJob) -> usize {
    let mut total = SPILL_MAGIC.len().saturating_add(2);
    if let Some(source) = job.source_app.as_deref() {
        total = total.saturating_add(8).saturating_add(source.len());
    }
    match &job.raw {
        RawCapture::Text(text) => total.saturating_add(8).saturating_add(text.len()),
        RawCapture::Files(files) => {
            let mut total = total.saturating_add(8);
            for file in files {
                total = total.saturating_add(8).saturating_add(file.len());
            }
            total
        }
        RawCapture::Image(candidates) => {
            let mut total = total.saturating_add(8);
            for bytes in candidates {
                total = total.saturating_add(8).saturating_add(bytes.len());
            }
            total
        }
    }
}

fn invalid_data(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn push_bytes(buffer: &mut Vec<u8>, bytes: &[u8]) {
    buffer.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
    buffer.extend_from_slice(bytes);
}

fn take_u8(data: &[u8], pos: &mut usize) -> io::Result<u8> {
    let byte = *data
        .get(*pos)
        .ok_or_else(|| invalid_data("truncated spool file"))?;
    *pos += 1;
    Ok(byte)
}

fn take_u64(data: &[u8], pos: &mut usize) -> io::Result<u64> {
    let end = pos
        .checked_add(8)
        .ok_or_else(|| invalid_data("spool position overflow"))?;
    let raw = data
        .get(*pos..end)
        .ok_or_else(|| invalid_data("truncated spool file"))?;
    *pos = end;
    Ok(u64::from_le_bytes([
        raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
    ]))
}

fn take_bytes(data: &[u8], pos: &mut usize, limit: usize) -> io::Result<Vec<u8>> {
    let len = usize::try_from(take_u64(data, pos)?)
        .map_err(|_| invalid_data("spool length overflow"))?;
    if len > limit {
        return Err(invalid_data("spool entry exceeds size limit"));
    }
    let end = pos
        .checked_add(len)
        .ok_or_else(|| invalid_data("spool position overflow"))?;
    let bytes = data
        .get(*pos..end)
        .ok_or_else(|| invalid_data("truncated spool file"))?;
    *pos = end;
    Ok(bytes.to_vec())
}

fn take_count(data: &[u8], pos: &mut usize, limit: usize) -> io::Result<usize> {
    let count = usize::try_from(take_u64(data, pos)?)
        .map_err(|_| invalid_data("spool count overflow"))?;
    if count > limit {
        return Err(invalid_data("spool count exceeds limit"));
    }
    Ok(count)
}

fn spool_write(path: &Path, job: &CaptureJob) -> io::Result<()> {
    let mut buffer = Vec::with_capacity(spool_size(job));
    buffer.extend_from_slice(SPILL_MAGIC);
    match job.source_app.as_deref() {
        Some(source) => {
            buffer.push(1);
            push_bytes(&mut buffer, source.as_bytes());
        }
        None => buffer.push(0),
    }
    match &job.raw {
        RawCapture::Text(text) => {
            buffer.push(0);
            push_bytes(&mut buffer, text.as_bytes());
        }
        RawCapture::Files(files) => {
            buffer.push(1);
            buffer.extend_from_slice(&(files.len() as u64).to_le_bytes());
            for file in files {
                push_bytes(&mut buffer, file.as_bytes());
            }
        }
        RawCapture::Image(candidates) => {
            buffer.push(2);
            buffer.extend_from_slice(&(candidates.len() as u64).to_le_bytes());
            for bytes in candidates {
                push_bytes(&mut buffer, bytes);
            }
        }
    }
    fs::write(path, &buffer)
}

fn spool_read(path: &Path) -> io::Result<CaptureJob> {
    let data = fs::read(path)?;
    let mut pos = 0usize;
    let magic = data
        .get(..SPILL_MAGIC.len())
        .ok_or_else(|| invalid_data("truncated spool file"))?;
    if magic != SPILL_MAGIC {
        return Err(invalid_data("bad capture spool magic"));
    }
    pos += SPILL_MAGIC.len();
    let source_app = match take_u8(&data, &mut pos)? {
        0 => None,
        1 => Some(
            String::from_utf8(take_bytes(&data, &mut pos, MAX_SOURCE_APP_BYTES)?)
                .map_err(|_| invalid_data("invalid source app encoding"))?,
        ),
        _ => return Err(invalid_data("bad source app marker")),
    };
    let mut remaining = MAX_RAW_CAPTURE_BYTES;
    let raw = match take_u8(&data, &mut pos)? {
        0 => RawCapture::Text(
            String::from_utf8(take_bytes(&data, &mut pos, remaining)?)
                .map_err(|_| invalid_data("invalid text encoding"))?,
        ),
        1 => {
            let count = take_count(&data, &mut pos, MAX_SPOOL_FILES)?;
            let mut files = Vec::with_capacity(count.min(1024));
            for _ in 0..count {
                let bytes = take_bytes(&data, &mut pos, remaining)?;
                remaining = remaining.saturating_sub(bytes.len());
                files.push(
                    String::from_utf8(bytes)
                        .map_err(|_| invalid_data("invalid file path encoding"))?,
                );
            }
            RawCapture::Files(files)
        }
        2 => {
            let count = take_count(&data, &mut pos, MAX_SPOOL_IMAGES)?;
            let mut images = Vec::with_capacity(count);
            for _ in 0..count {
                let bytes = take_bytes(&data, &mut pos, remaining)?;
                remaining = remaining.saturating_sub(bytes.len());
                images.push(bytes);
            }
            RawCapture::Image(images)
        }
        _ => return Err(invalid_data("bad capture kind marker")),
    };
    if pos != data.len() {
        return Err(invalid_data("trailing bytes in capture spool"));
    }
    if raw_capture_bytes(&raw) > MAX_RAW_CAPTURE_BYTES {
        return Err(invalid_data("spooled capture exceeds size limit"));
    }
    Ok(CaptureJob { raw, source_app })
}

pub struct AppShared {
    pub paths: Paths,
    pub core: Mutex<Core>,
    pub capture_config: Config,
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
        let capture_config = core.config.clone();
        let capture_queue = CaptureQueue::new(paths.queue.clone());
        let shared = Arc::new(Self {
            paths,
            core: Mutex::new(core),
            capture_config,
            events_tx,
            capture_queue,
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

    fn temp_spool(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rustyclip_spool_{tag}_{}_{}",
            std::process::id(),
            crate::history::now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn text_job(text: &str) -> CaptureJob {
        CaptureJob {
            raw: RawCapture::Text(text.to_string()),
            source_app: None,
        }
    }

    fn limits(memory_bytes: usize, memory_jobs: usize, spool_bytes: usize, spool_files: usize) -> QueueLimits {
        QueueLimits {
            memory_bytes,
            memory_jobs,
            spool_bytes,
            spool_files,
        }
    }

    fn assert_queued(outcome: CapturePushOutcome) {
        assert_eq!(outcome, CapturePushOutcome::Queued);
    }

    #[test]
    fn capture_queue_spills_without_losing_order() {
        let dir = temp_spool("order");
        let queue = CaptureQueue::with_limits(dir.clone(), limits(8, 2, 1 << 20, 16));
        assert_queued(queue.push(text_job("aaaa")));
        assert_queued(queue.push(text_job("bbbb")));
        assert_queued(queue.push(text_job("cccc")));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        let stats = queue.stats();
        assert_eq!(stats.memory_jobs, 2);
        assert_eq!(stats.memory_bytes, 8);
        assert_eq!(stats.spool_files, 1);
        assert_eq!(stats.spilled_jobs, 1);
        assert!(stats.peak_memory_bytes <= 8);
        assert_eq!(stats.dropped_jobs, 0);
        for expected in ["aaaa", "bbbb", "cccc"] {
            let job = queue.pop_blocking();
            assert!(matches!(job.raw, RawCapture::Text(ref s) if s == expected));
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        assert!(queue.is_empty());
        let stats = queue.stats();
        assert_eq!(stats.memory_bytes, 0);
        assert_eq!(stats.spool_bytes, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn capture_queue_rejects_oversized_single_job() {
        let dir = temp_spool("oversized");
        let queue = CaptureQueue::with_limits(dir.clone(), limits(3, 8, 1 << 20, 16));
        assert_eq!(queue.push(text_job("abcd")), CapturePushOutcome::Dropped);
        assert!(queue.is_empty());
        assert_eq!(queue.stats().dropped_jobs, 1);
        assert_eq!(queue.stats().dropped_bytes, 4);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn capture_queue_respects_disk_spool_limits() {
        let dir = temp_spool("disk_limit");
        let queue = CaptureQueue::with_limits(dir.clone(), limits(8, 1, 1 << 20, 1));
        assert_queued(queue.push(text_job("aaaa")));
        assert_queued(queue.push(text_job("bbbb")));
        assert_eq!(queue.stats().spool_files, 1);
        // Spool file budget is full; the new job must be rejected, not added over
        // the memory limit and not silently spilled over the disk limit.
        assert_eq!(queue.push(text_job("cccc")), CapturePushOutcome::Dropped);
        let stats = queue.stats();
        assert_eq!(stats.dropped_jobs, 1);
        assert!(stats.memory_bytes <= 8);
        assert_eq!(stats.memory_jobs, 1);
        assert_eq!(stats.spool_files, 1);
        for expected in ["aaaa", "bbbb"] {
            let job = queue.pop_blocking();
            assert!(matches!(job.raw, RawCapture::Text(ref s) if s == expected));
        }
        assert!(queue.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn capture_queue_spool_write_failure_keeps_memory_limit() {
        let dir = temp_spool("spool_fail");
        let queue = CaptureQueue::with_limits(dir.clone(), limits(8, 1, 1 << 20, 16));
        assert_queued(queue.push(text_job("aaaa")));
        // Block spill path by replacing the spool directory with a regular file.
        fs::remove_dir_all(&dir).unwrap();
        fs::write(&dir, b"not a directory").unwrap();
        let outcome = queue.push(text_job("bbbb"));
        assert!(matches!(outcome, CapturePushOutcome::Retryable(_)), "{outcome:?}");
        let stats = queue.stats();
        assert_eq!(stats.memory_jobs, 1);
        assert_eq!(stats.memory_bytes, 4);
        assert_eq!(stats.spool_files, 0);
        assert_eq!(stats.dropped_jobs, 0);
        assert_eq!(stats.dropped_bytes, 0);

        // Once the spool path recovers, retrying the same capture succeeds.
        fs::remove_file(&dir).unwrap();
        fs::create_dir_all(&dir).unwrap();
        assert_queued(queue.push(text_job("bbbb")));
        for expected in ["aaaa", "bbbb"] {
            let job = queue.pop_blocking();
            assert!(matches!(job.raw, RawCapture::Text(ref s) if s == expected));
        }
        assert!(queue.is_empty());
        assert_eq!(queue.stats().dropped_jobs, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn spill_roundtrip_preserves_all_capture_kinds() {
        let dir = temp_spool("roundtrip");
        fs::create_dir_all(&dir).unwrap();
        let jobs = [
            CaptureJob {
                raw: RawCapture::Text("line1\nline2".to_string()),
                source_app: Some("app.exe".to_string()),
            },
            CaptureJob {
                raw: RawCapture::Files(vec!["C:\\a\nb.txt".to_string(), "D:\\c.txt".to_string()]),
                source_app: None,
            },
            CaptureJob {
                raw: RawCapture::Image(vec![vec![1, 2, 3], vec![4, 5, 6, 7]]),
                source_app: Some("paint.exe".to_string()),
            },
        ];
        for (i, job) in jobs.iter().enumerate() {
            let path = dir.join(format!("{i}.job"));
            spool_write(&path, job).unwrap();
            assert_eq!(fs::metadata(&path).unwrap().len(), spool_size(job) as u64);
            let loaded = spool_read(&path).unwrap();
            assert_eq!(loaded.source_app, job.source_app);
            match (&loaded.raw, &job.raw) {
                (RawCapture::Text(a), RawCapture::Text(b)) => assert_eq!(a, b),
                (RawCapture::Files(a), RawCapture::Files(b)) => assert_eq!(a, b),
                (RawCapture::Image(a), RawCapture::Image(b)) => assert_eq!(a, b),
                _ => panic!("capture kind changed after spill roundtrip"),
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "queue throughput profiling"]
    fn capture_queue_profile() {
        use std::time::Instant;

        let dir = temp_spool("profile");
        let queue = CaptureQueue::new(dir.clone());
        let total_jobs = 2300usize;
        let payload = "x".repeat(64 * 1024);
        let push_started = Instant::now();
        for i in 0..total_jobs {
            let mut text = payload.clone();
            text.push_str(&i.to_string());
            assert_queued(queue.push(CaptureJob {
                raw: RawCapture::Text(text),
                source_app: None,
            }));
        }
        let push_elapsed = push_started.elapsed();
        let stats = queue.stats();
        assert!(stats.peak_memory_bytes <= CAPTURE_QUEUE_MEMORY_LIMIT);
        assert!(stats.peak_spool_bytes <= CAPTURE_QUEUE_SPOOL_LIMIT);
        assert_eq!(stats.dropped_jobs, 0);
        assert!(stats.spool_files > 0, "expected disk spill at default limits");

        let pop_started = Instant::now();
        for _ in 0..total_jobs {
            let job = queue.pop_blocking();
            assert!(matches!(job.raw, RawCapture::Text(ref text) if text.len() >= 64 * 1024));
        }
        let pop_elapsed = pop_started.elapsed();
        let final_stats = queue.stats();
        assert_eq!(final_stats.memory_bytes, 0);
        assert_eq!(final_stats.memory_jobs, 0);
        assert_eq!(final_stats.spool_bytes, 0);
        assert_eq!(final_stats.spool_files, 0);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        eprintln!(
            "queue profile: jobs={total_jobs} payload={}B push_total={push_elapsed:?} push_avg_us={:.1} spool_write_total={:.3}ms pop_total={pop_elapsed:?} pop_avg_us={:.1} peak_memory={}B peak_spool={}B spilled_jobs={} dropped={} final_spool_files={}",
            payload.len(),
            push_elapsed.as_secs_f64() * 1_000_000.0 / total_jobs as f64,
            stats.spool_write_ns as f64 / 1_000_000.0,
            pop_elapsed.as_secs_f64() * 1_000_000.0 / total_jobs as f64,
            stats.peak_memory_bytes,
            stats.peak_spool_bytes,
            stats.spilled_jobs,
            stats.dropped_jobs,
            final_stats.spool_files
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
