use std::collections::VecDeque;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};

use eframe::egui;
use windows::Win32::Foundation::HWND;

use crate::clipboard::win::{
    clipboard_sequence_number, raw_capture_bytes, RawCapture, MAX_RAW_CAPTURE_BYTES,
};
use crate::config::Config;
use crate::paths::Paths;
use crate::store::{clear_media_storage, ClearHistoryOutcome, Core};
use crate::winutil::hwnd_from_raw;

pub enum UiEvent {
    Show,
    Hide,
    Quit,
}

pub struct CaptureJob {
    pub raw: RawCapture,
    pub source_app: Option<String>,
    pub epoch: u64,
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
    Stale,
}

const CAPTURE_QUEUE_MEMORY_LIMIT: usize = 128 * 1024 * 1024;
const CAPTURE_QUEUE_MAX_MEMORY_JOBS: usize = 4096;
const CAPTURE_QUEUE_SPOOL_LIMIT: usize = 256 * 1024 * 1024;
const CAPTURE_QUEUE_MAX_SPOOL_FILES: usize = 4096;
const SPILL_MAGIC: &[u8; 8] = b"RYCLQ002";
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
    Spilling { id: u64, epoch: u64 },
    Disk { path: PathBuf, bytes: usize, epoch: u64 },
}

struct QueueState {
    entries: VecDeque<QueuedEntry>,
    memory_bytes: usize,
    memory_jobs: usize,
    spool_bytes: usize,
    spool_files: usize,
    min_epoch: u64,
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
    Disk { path: PathBuf, epoch: u64 },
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
                min_epoch: 0,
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

    pub fn push(&self, job: CaptureJob) -> CapturePushOutcome {
        let weight = raw_capture_bytes(&job.raw);
        loop {
            let spill = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if job.epoch < state.min_epoch {
                    return CapturePushOutcome::Stale;
                }
                if weight > self.limits.memory_bytes {
                    state.dropped_jobs = state.dropped_jobs.saturating_add(1);
                    state.dropped_bytes = state.dropped_bytes.saturating_add(weight);
                    drop(state);
                    crate::platform::log_line(&format!(
                        "capture dropped: snapshot of {weight} bytes exceeds {}-byte memory limit",
                        self.limits.memory_bytes
                    ));
                    return CapturePushOutcome::Dropped;
                }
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

                let old_epoch = match &state.entries[idx] {
                    QueuedEntry::Memory { job, .. } => job.epoch,
                    _ => unreachable!(),
                };
                let slot_id = state.next_slot_id;
                state.next_slot_id = state.next_slot_id.wrapping_add(1);
                let path = self
                    .spool_dir
                    .join(format!("{}-{slot_id}.job", std::process::id()));
                let old = std::mem::replace(
                    &mut state.entries[idx],
                    QueuedEntry::Spilling {
                        id: slot_id,
                        epoch: old_epoch,
                    },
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
            let old_epoch = old_job.epoch;
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let marker_pos = state
                .entries
                .iter()
                .position(|entry| matches!(entry, QueuedEntry::Spilling { id, .. } if *id == slot_id));
            #[cfg(test)]
            {
                state.spool_write_ns = state.spool_write_ns.saturating_add(write_ns);
            }
            if old_epoch < state.min_epoch {
                // The history was cleared while this job was being spilled.
                let _ = fs::remove_file(&path);
                if let Some(pos) = marker_pos {
                    state.entries.remove(pos);
                }
                state.spool_bytes = state.spool_bytes.saturating_sub(disk_bytes);
                state.spool_files = state.spool_files.saturating_sub(1);
                state.memory_bytes = state.memory_bytes.saturating_sub(old_bytes);
                state.memory_jobs = state.memory_jobs.saturating_sub(1);
                drop(state);
                drop(old_job);
                self.ready.notify_all();
                continue;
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
                        epoch: old_epoch,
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
            let (popped, stale_files) = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let mut stale_files = Vec::new();
                let popped = loop {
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
                            if job.epoch < state.min_epoch {
                                continue;
                            }
                            break Some(PoppedEntry::Memory(job));
                        }
                        Some(QueuedEntry::Disk {
                            path,
                            bytes,
                            epoch,
                        }) => {
                            state.spool_bytes = state.spool_bytes.saturating_sub(bytes);
                            state.spool_files = state.spool_files.saturating_sub(1);
                            if epoch < state.min_epoch {
                                stale_files.push(path);
                                break None;
                            }
                            break Some(PoppedEntry::Disk { path, epoch });
                        }
                        Some(QueuedEntry::Spilling { .. }) => unreachable!(),
                    }
                };
                (popped, stale_files)
            };
            for path in stale_files {
                if let Err(e) = fs::remove_file(&path) {
                    if e.kind() != io::ErrorKind::NotFound {
                        crate::platform::log_line(&format!(
                            "failed to remove stale capture spill {}: {e}",
                            path.display()
                        ));
                    }
                }
            }
            let Some(popped) = popped else {
                continue;
            };
            match popped {
                PoppedEntry::Memory(job) => return job,
                PoppedEntry::Disk { path, epoch } => {
                    let result = spool_read(&path);
                    let _ = fs::remove_file(&path);
                    match result {
                        Ok(job) => {
                            let min_epoch = self
                                .state
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .min_epoch;
                            if job.epoch != epoch || job.epoch < min_epoch {
                                crate::platform::log_line(&format!(
                                    "discarding outdated capture spill {} (job epoch {}, entry epoch {}, min epoch {})",
                                    path.display(),
                                    job.epoch,
                                    epoch,
                                    min_epoch
                                ));
                                continue;
                            }
                            return job;
                        }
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

    pub fn discard_before_epoch(&self, min_epoch: u64) {
        let mut files = Vec::new();
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.min_epoch = state.min_epoch.max(min_epoch);
            let threshold = state.min_epoch;
            let mut retained = VecDeque::with_capacity(state.entries.len());
            while let Some(entry) = state.entries.pop_front() {
                match entry {
                    QueuedEntry::Memory { job, bytes } => {
                        if job.epoch < threshold {
                            state.memory_bytes = state.memory_bytes.saturating_sub(bytes);
                            state.memory_jobs = state.memory_jobs.saturating_sub(1);
                        } else {
                            retained.push_back(QueuedEntry::Memory { job, bytes });
                        }
                    }
                    QueuedEntry::Disk {
                        path,
                        bytes,
                        epoch,
                    } => {
                        if epoch < threshold {
                            state.spool_bytes = state.spool_bytes.saturating_sub(bytes);
                            state.spool_files = state.spool_files.saturating_sub(1);
                            files.push(path);
                        } else {
                            retained.push_back(QueuedEntry::Disk {
                                path,
                                bytes,
                                epoch,
                            });
                        }
                    }
                    QueuedEntry::Spilling { id, epoch } => {
                        // The producer checks min_epoch when its spool write
                        // completes and removes the marker itself.
                        retained.push_back(QueuedEntry::Spilling { id, epoch });
                    }
                }
            }
            state.entries = retained;
            self.ready.notify_all();
        }
        for path in files {
            if let Err(e) = fs::remove_file(&path) {
                if e.kind() != io::ErrorKind::NotFound {
                    crate::platform::log_line(&format!(
                        "failed to remove discarded capture spill {}: {e}",
                        path.display()
                    ));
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
    let mut total = SPILL_MAGIC.len().saturating_add(10);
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
    buffer.extend_from_slice(&job.epoch.to_le_bytes());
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
    let epoch = take_u64(&data, &mut pos)?;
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
    Ok(CaptureJob {
        raw,
        source_app,
        epoch,
    })
}

pub struct AppShared {
    pub paths: Paths,
    pub core: Mutex<Core>,
    pub capture_config: Config,
    pub events_tx: Sender<UiEvent>,
    pub capture_queue: CaptureQueue,
    pub paste_tx: Sender<PasteDone>,
    pub paste_generation: AtomicU64,
    pub history_epoch: AtomicU64,
    pub cleared_clipboard_seq: AtomicU64,
    pub media_lock: Mutex<()>,
    pub ctx: Mutex<Option<egui::Context>>,
    pub ui_visible: AtomicBool,
    pub pending_show: AtomicBool,
    pub paused: AtomicBool,
    pub shutting_down: AtomicBool,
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
            history_epoch: AtomicU64::new(0),
            cleared_clipboard_seq: AtomicU64::new(0),
            media_lock: Mutex::new(()),
            ctx: Mutex::new(None),
            ui_visible: AtomicBool::new(false),
            pending_show: AtomicBool::new(false),
            paused: AtomicBool::new(paused),
            shutting_down: AtomicBool::new(false),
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

    pub fn current_epoch(&self) -> u64 {
        self.history_epoch.load(Ordering::Acquire)
    }

    pub fn clipboard_seq_is_after_clear(&self, seq: u32) -> bool {
        let stored = self.cleared_clipboard_seq.load(Ordering::Acquire);
        if stored == 0 {
            return true;
        }
        let floor = (stored - 1) as u32;
        let diff = seq.wrapping_sub(floor);
        diff != 0 && diff < 0x8000_0000
    }

    pub fn clear_history(&self) -> Result<ClearHistoryOutcome, String> {
        let _media_guard = self.media_lock.lock().unwrap_or_else(|e| e.into_inner());
        let (removed, new_epoch) = {
            let mut core = self.core.lock().unwrap_or_else(|e| e.into_inner());
            core.store.clear_all()?;
            let seq = clipboard_sequence_number();
            self.cleared_clipboard_seq
                .store(u64::from(seq) + 1, Ordering::Release);
            let new_epoch = self
                .history_epoch
                .fetch_add(1, Ordering::SeqCst)
                .wrapping_add(1);
            let removed = core.items.len();
            core.items.clear();
            core.revision += 1;
            (removed, new_epoch)
        };
        let file_errors = clear_media_storage(&self.paths);
        for err in &file_errors {
            crate::platform::log_line(&format!("clear history: {err}"));
        }
        drop(_media_guard);
        self.capture_queue.discard_before_epoch(new_epoch);
        crate::platform::invalidate_capture_retry();
        Ok(ClearHistoryOutcome {
            removed,
            file_errors,
        })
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
        crate::winutil::wake_ui_window(self.ui_window());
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
    use std::sync::Barrier;

    use crate::history::{Captured, ClipItem, ClipKind};
    use crate::store::Store;

    fn temp_spool(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rustyclip_spool_{tag}_{}_{}",
            std::process::id(),
            crate::history::now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn test_paths(tag: &str) -> Paths {
        let root = std::env::temp_dir().join(format!(
            "rustyclip_shared_{tag}_{}_{}",
            std::process::id(),
            crate::history::now_ms()
        ));
        let paths = Paths::from_root(root);
        paths.ensure().unwrap();
        paths
    }

    fn text_capture(text: &str) -> Captured {
        Captured {
            kind: ClipKind::Text,
            text: Some(text.to_string()),
            png: None,
            thumb_png: None,
            files: Vec::new(),
        }
    }

    fn image_capture(png: &[u8], thumb: &[u8]) -> Captured {
        Captured {
            kind: ClipKind::Image,
            text: None,
            png: Some(png.to_vec()),
            thumb_png: Some(thumb.to_vec()),
            files: Vec::new(),
        }
    }

    fn text_job(text: &str) -> CaptureJob {
        text_job_with_epoch(text, 0)
    }

    fn text_job_with_epoch(text: &str, epoch: u64) -> CaptureJob {
        CaptureJob {
            raw: RawCapture::Text(text.to_string()),
            source_app: None,
            epoch,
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
                epoch: 7,
            },
            CaptureJob {
                raw: RawCapture::Files(vec!["C:\\a\nb.txt".to_string(), "D:\\c.txt".to_string()]),
                source_app: None,
                epoch: 0,
            },
            CaptureJob {
                raw: RawCapture::Image(vec![vec![1, 2, 3], vec![4, 5, 6, 7]]),
                source_app: Some("paint.exe".to_string()),
                epoch: 42,
            },
        ];
        for (i, job) in jobs.iter().enumerate() {
            let path = dir.join(format!("{i}.job"));
            spool_write(&path, job).unwrap();
            assert_eq!(fs::metadata(&path).unwrap().len(), spool_size(job) as u64);
            let loaded = spool_read(&path).unwrap();
            assert_eq!(loaded.source_app, job.source_app);
            assert_eq!(loaded.epoch, job.epoch);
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
                epoch: 0,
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

    #[test]
    fn discard_before_epoch_removes_old_memory_and_spool_and_preserves_new() {
        let dir = temp_spool("discard_epoch");
        let queue = CaptureQueue::with_limits(dir.clone(), limits(8, 2, 1 << 20, 16));
        assert_queued(queue.push(text_job_with_epoch("aaaa", 0)));
        assert_queued(queue.push(text_job_with_epoch("bbbb", 0)));
        assert_queued(queue.push(text_job_with_epoch("cccc", 1)));
        assert_eq!(queue.stats().spool_files, 1);
        queue.discard_before_epoch(1);
        let stats = queue.stats();
        assert_eq!(stats.memory_jobs, 1);
        assert_eq!(stats.memory_bytes, 4);
        assert_eq!(stats.spool_files, 0);
        assert_eq!(stats.spool_bytes, 0);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);

        let job = queue.pop_blocking();
        assert_eq!(job.epoch, 1);
        assert!(matches!(job.raw, RawCapture::Text(ref s) if s == "cccc"));
        assert!(queue.is_empty());
        assert_eq!(
            queue.push(text_job_with_epoch("old", 0)),
            CapturePushOutcome::Stale
        );
        assert_queued(queue.push(text_job_with_epoch("fresh", 1)));
        let job = queue.pop_blocking();
        assert_eq!(job.epoch, 1);
        assert!(matches!(job.raw, RawCapture::Text(ref s) if s == "fresh"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn discard_before_epoch_handles_corrupted_spool_file() {
        let dir = temp_spool("corrupt_spool");
        let queue = CaptureQueue::with_limits(dir.clone(), limits(4, 1, 1 << 20, 16));
        assert_queued(queue.push(text_job_with_epoch("aaaa", 0)));
        assert_queued(queue.push(text_job_with_epoch("bbbb", 0)));
        let spilled = fs::read_dir(&dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        fs::write(&spilled, b"corrupted spool contents").unwrap();
        queue.discard_before_epoch(1);
        assert!(queue.is_empty());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        let stats = queue.stats();
        assert_eq!(stats.memory_bytes, 0);
        assert_eq!(stats.spool_bytes, 0);
        assert_eq!(stats.spool_files, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn push_and_discard_race_preserves_new_and_rejects_old() {
        let dir = temp_spool("push_discard_race");
        let queue = Arc::new(CaptureQueue::with_limits(
            dir.clone(),
            limits(1 << 20, 64, 1 << 20, 16),
        ));
        assert_queued(queue.push(text_job_with_epoch("old", 0)));
        let barrier = Arc::new(Barrier::new(2));
        let pusher_queue = queue.clone();
        let pusher_barrier = barrier.clone();
        let pusher = std::thread::spawn(move || {
            pusher_barrier.wait();
            assert_queued(pusher_queue.push(text_job_with_epoch("new", 1)));
        });
        barrier.wait();
        queue.discard_before_epoch(1);
        pusher.join().unwrap();

        let job = queue.pop_blocking();
        assert_eq!(job.epoch, 1);
        assert!(matches!(job.raw, RawCapture::Text(ref s) if s == "new"));
        assert!(queue.is_empty());
        assert_eq!(
            queue.push(text_job_with_epoch("late-old", 0)),
            CapturePushOutcome::Stale
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_history_removes_items_files_and_orphans_but_not_unrelated() {
        let paths = test_paths("clear_all");
        let store = Store::open(&paths.db).unwrap();
        let core = Core::new(store, Config::default(), Vec::new());
        let (shared, _events_rx, _paste_rx) = AppShared::new(paths.clone(), core, false);
        let image_files = {
            let mut core = shared.core.lock().unwrap();
            core.add_capture(text_capture("pinned text"), &paths, None)
                .unwrap();
            let pinned_id = core.items[0].id;
            core.toggle_pin(pinned_id);
            core.add_capture(image_capture(b"png-bytes", b"thumb-bytes"), &paths, None)
                .unwrap();
            let image = core.items.iter().find(|i| i.kind == ClipKind::Image).unwrap();
            (
                image.image_file.clone().unwrap(),
                image.thumb_file.clone().unwrap(),
            )
        };
        let image_path = paths.image_path_checked(&image_files.0).unwrap();
        let thumb_path = paths.thumb_path_checked(&image_files.1).unwrap();
        assert!(image_path.exists());
        assert!(thumb_path.exists());

        let orphan_name = format!("{}.png", "a".repeat(64));
        let orphan_image = paths.images.join(&orphan_name);
        let orphan_thumb = paths.thumbs.join(&orphan_name);
        fs::write(&orphan_image, b"orphan image").unwrap();
        fs::write(&orphan_thumb, b"orphan thumb").unwrap();
        let keep_image = paths.images.join("notes.txt");
        let keep_thumb = paths.thumbs.join("readme.txt");
        fs::write(&keep_image, b"keep").unwrap();
        fs::write(&keep_thumb, b"keep").unwrap();

        assert_queued(shared.capture_queue.push(text_job_with_epoch(
            "pending",
            shared.current_epoch(),
        )));
        let outcome = shared.clear_history().unwrap();
        assert_eq!(outcome.removed, 2);
        assert!(outcome.file_errors.is_empty(), "{:?}", outcome.file_errors);
        assert!(shared.core.lock().unwrap().items.is_empty());
        assert_eq!(shared.current_epoch(), 1);
        assert!(shared.capture_queue.is_empty());
        let reloaded = Store::open(&paths.db).unwrap().load_items().unwrap();
        assert!(reloaded.is_empty());
        assert!(!image_path.exists());
        assert!(!thumb_path.exists());
        assert!(!orphan_image.exists());
        assert!(!orphan_thumb.exists());
        assert!(keep_image.exists());
        assert!(keep_thumb.exists());
        assert_eq!(
            shared.capture_queue.push(text_job_with_epoch("old", 0)),
            CapturePushOutcome::Stale
        );

        // Clearing an already empty history still runs orphan cleanup and
        // invalidates the queue/epochs.
        let orphan_again = paths.images.join(format!("{}.png", "b".repeat(64)));
        fs::write(&orphan_again, b"orphan").unwrap();
        let outcome = shared.clear_history().unwrap();
        assert_eq!(outcome.removed, 0);
        assert!(outcome.file_errors.is_empty());
        assert!(!orphan_again.exists());
        assert!(keep_image.exists());
        assert_eq!(shared.current_epoch(), 2);
        assert_queued(shared.capture_queue.push(text_job_with_epoch(
            "fresh",
            shared.current_epoch(),
        )));
        let job = shared.capture_queue.pop_blocking();
        assert_eq!(job.epoch, 2);
        let _ = fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn clear_history_continues_after_file_delete_error() {
        let paths = test_paths("clear_file_error");
        let bad_name = format!("{}.png", "c".repeat(64));
        let good_name = format!("{}.png", "d".repeat(64));
        fs::create_dir_all(paths.images.join(&bad_name)).unwrap();
        fs::write(paths.images.join(&good_name), b"good").unwrap();
        fs::write(paths.images.join("keep.txt"), b"keep").unwrap();

        let store = Store::open(&paths.db).unwrap();
        let id = store
            .insert_item(&ClipItem {
                id: 0,
                kind: ClipKind::Image,
                hash: "hash".to_string(),
                created_at: 1,
                last_used_at: 1,
                pinned: true,
                source_app: None,
                text: None,
                image_file: Some(bad_name.clone()),
                thumb_file: Some(good_name.clone()),
                files: Vec::new(),
            })
            .unwrap();
        assert!(id > 0);
        let items = Store::open(&paths.db).unwrap().load_items().unwrap();
        let core = Core::new(Store::open(&paths.db).unwrap(), Config::default(), items);
        let (shared, _events_rx, _paste_rx) = AppShared::new(paths.clone(), core, false);
        let revision_before = shared.core.lock().unwrap().revision;

        let outcome = shared.clear_history().unwrap();
        assert_eq!(outcome.removed, 1);
        assert!(
            !outcome.file_errors.is_empty(),
            "expected an error for the directory named like a PNG"
        );
        let core = shared.core.lock().unwrap();
        assert!(core.items.is_empty());
        assert!(core.revision > revision_before);
        drop(core);
        let reloaded = Store::open(&paths.db).unwrap().load_items().unwrap();
        assert!(reloaded.is_empty());
        assert!(paths.images.join(&bad_name).is_dir());
        assert!(!paths.images.join(&good_name).exists());
        assert!(paths.images.join("keep.txt").exists());
        let _ = fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn clear_history_db_failure_leaves_state_files_and_queue_untouched() {
        let paths = test_paths("clear_db_failure");
        let store = Store::open(&paths.db).unwrap();
        let core = Core::new(store, Config::default(), Vec::new());
        let (shared, _events_rx, _paste_rx) = AppShared::new(paths.clone(), core, false);
        let image_path = {
            let mut core = shared.core.lock().unwrap();
            core.add_capture(text_capture("keep"), &paths, None).unwrap();
            core.add_capture(image_capture(b"png", b"thumb"), &paths, None)
                .unwrap();
            let image = core.items.iter().find(|i| i.kind == ClipKind::Image).unwrap();
            paths
                .image_path_checked(image.image_file.as_deref().unwrap())
                .unwrap()
        };
        assert_queued(shared.capture_queue.push(text_job_with_epoch(
            "pending",
            shared.current_epoch(),
        )));
        let conn = rusqlite::Connection::open(&paths.db).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER block_clear BEFORE DELETE ON items
             BEGIN SELECT RAISE(ABORT, 'blocked'); END;",
        )
        .unwrap();
        drop(conn);

        let epoch_before = shared.current_epoch();
        let revision_before = shared.core.lock().unwrap().revision;
        assert!(shared.clear_history().is_err());
        assert_eq!(shared.current_epoch(), epoch_before);
        assert_eq!(shared.core.lock().unwrap().revision, revision_before);
        assert_eq!(shared.core.lock().unwrap().items.len(), 2);
        assert!(image_path.exists());
        let job = shared.capture_queue.pop_blocking();
        assert!(matches!(job.raw, RawCapture::Text(ref s) if s == "pending"));
        let _ = fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn pop_blocking_skips_stale_memory_and_disk_entries() {
        let dir = temp_spool("pop_stale");
        let queue = CaptureQueue::with_limits(dir.clone(), limits(1 << 20, 64, 1 << 20, 16));
        let stale_mem = text_job_with_epoch("stale-mem", 4);
        let stale_mem_bytes = raw_capture_bytes(&stale_mem.raw);
        let stale_after_read_path = dir.join("stale-after-read.job");
        let stale_after_read_job = text_job_with_epoch("stale-after-read", 4);
        spool_write(&stale_after_read_path, &stale_after_read_job).unwrap();
        let stale_after_read_bytes = spool_size(&stale_after_read_job);
        let stale_entry_path = dir.join("stale-entry.job");
        let stale_entry_job = text_job_with_epoch("stale-entry", 4);
        spool_write(&stale_entry_path, &stale_entry_job).unwrap();
        let stale_entry_bytes = spool_size(&stale_entry_job);
        {
            let mut state = queue.state.lock().unwrap();
            state.min_epoch = 5;
            state.entries.push_back(QueuedEntry::Memory {
                job: stale_mem,
                bytes: stale_mem_bytes,
            });
            state.memory_bytes = stale_mem_bytes;
            state.memory_jobs = 1;
            // Entry claims epoch 5, but its spool file contains epoch 4: the
            // watermark must be re-checked after reading the file.
            state.entries.push_back(QueuedEntry::Disk {
                path: stale_after_read_path.clone(),
                bytes: stale_after_read_bytes,
                epoch: 5,
            });
            state.entries.push_back(QueuedEntry::Disk {
                path: stale_entry_path.clone(),
                bytes: stale_entry_bytes,
                epoch: 4,
            });
            state.spool_bytes = stale_after_read_bytes + stale_entry_bytes;
            state.spool_files = 2;
        }
        assert_queued(queue.push(text_job_with_epoch("fresh", 5)));
        let job = queue.pop_blocking();
        assert_eq!(job.epoch, 5);
        assert!(matches!(job.raw, RawCapture::Text(ref s) if s == "fresh"));
        assert!(!stale_after_read_path.exists());
        assert!(!stale_entry_path.exists());
        assert!(queue.is_empty());
        let stats = queue.stats();
        assert_eq!(stats.memory_bytes, 0);
        assert_eq!(stats.spool_bytes, 0);
        assert_eq!(stats.spool_files, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clipboard_sequence_floor_rejects_old_clipboard() {
        let paths = test_paths("sequence_floor");
        let store = Store::open(&paths.db).unwrap();
        let core = Core::new(store, Config::default(), Vec::new());
        let (shared, _events_rx, _paste_rx) = AppShared::new(paths.clone(), core, false);
        assert!(shared.clipboard_seq_is_after_clear(0));
        shared.cleared_clipboard_seq.store(101, Ordering::Release);
        assert!(!shared.clipboard_seq_is_after_clear(100));
        assert!(!shared.clipboard_seq_is_after_clear(99));
        assert!(shared.clipboard_seq_is_after_clear(101));
        shared
            .cleared_clipboard_seq
            .store(u64::from(u32::MAX) + 1, Ordering::Release);
        assert!(shared.clipboard_seq_is_after_clear(0));
        let _ = fs::remove_dir_all(&paths.root);
    }
}
