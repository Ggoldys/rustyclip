use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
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

const CAPTURE_QUEUE_MEMORY_LIMIT: usize = 128 * 1024 * 1024;
const CAPTURE_QUEUE_MAX_MEMORY_JOBS: usize = 4096;
const SPILL_MAGIC: &[u8; 8] = b"RYCLQ001";
const MAX_SOURCE_APP_BYTES: usize = 4096;
const MAX_SPOOL_FILES: usize = 1_000_000;
const MAX_SPOOL_IMAGES: usize = 8;

enum QueuedEntry {
    Memory { job: CaptureJob, bytes: usize },
    Disk { path: PathBuf },
}

struct QueueState {
    entries: VecDeque<QueuedEntry>,
    memory_bytes: usize,
    memory_jobs: usize,
    next_spill_id: u64,
}

pub struct CaptureQueue {
    state: Mutex<QueueState>,
    ready: Condvar,
    spool_dir: PathBuf,
    max_bytes: usize,
    max_memory_jobs: usize,
}

impl CaptureQueue {
    pub fn new(spool_dir: PathBuf) -> Self {
        Self::with_limits(spool_dir, CAPTURE_QUEUE_MEMORY_LIMIT, CAPTURE_QUEUE_MAX_MEMORY_JOBS)
    }

    fn with_limits(spool_dir: PathBuf, max_bytes: usize, max_memory_jobs: usize) -> Self {
        let _ = fs::create_dir_all(&spool_dir);
        Self {
            state: Mutex::new(QueueState {
                entries: VecDeque::new(),
                memory_bytes: 0,
                memory_jobs: 0,
                next_spill_id: 0,
            }),
            ready: Condvar::new(),
            spool_dir,
            max_bytes: max_bytes.max(1),
            max_memory_jobs: max_memory_jobs.max(1),
        }
    }

    pub fn push(&self, job: CaptureJob) -> bool {
        let weight = raw_capture_bytes(&job.raw);
        if weight > self.max_bytes {
            crate::platform::log_line(&format!(
                "capture snapshot skipped: {weight} bytes exceeds {}-byte limit",
                self.max_bytes
            ));
            return false;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while !state.entries.is_empty()
            && (state.memory_bytes.saturating_add(weight) > self.max_bytes
                || state.memory_jobs >= self.max_memory_jobs)
        {
            let Some(idx) = state
                .entries
                .iter()
                .position(|entry| matches!(entry, QueuedEntry::Memory { .. }))
            else {
                break;
            };
            let Some(QueuedEntry::Memory { job: old_job, bytes }) = state.entries.remove(idx) else {
                break;
            };
            let spill_id = state.next_spill_id;
            state.next_spill_id = state.next_spill_id.wrapping_add(1);
            let path = self.spool_dir.join(format!("{}-{spill_id}.job", std::process::id()));
            match spool_write(&path, &old_job) {
                Ok(()) => {
                    state.memory_bytes = state.memory_bytes.saturating_sub(bytes);
                    state.memory_jobs = state.memory_jobs.saturating_sub(1);
                    state.entries.insert(idx, QueuedEntry::Disk { path });
                }
                Err(e) => {
                    let _ = fs::remove_file(&path);
                    state.entries.insert(idx, QueuedEntry::Memory { job: old_job, bytes });
                    crate::platform::log_line(&format!("capture spill to disk failed: {e}"));
                    break;
                }
            }
        }
        state.memory_bytes = state.memory_bytes.saturating_add(weight);
        state.memory_jobs += 1;
        state.entries.push_back(QueuedEntry::Memory { job, bytes: weight });
        self.ready.notify_one();
        true
    }

    pub fn pop_blocking(&self) -> CaptureJob {
        loop {
            let entry = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if let Some(entry) = state.entries.pop_front() {
                        if let QueuedEntry::Memory { bytes, .. } = &entry {
                            let bytes = *bytes;
                            state.memory_bytes = state.memory_bytes.saturating_sub(bytes);
                            state.memory_jobs = state.memory_jobs.saturating_sub(1);
                        }
                        break entry;
                    }
                    state = self.ready.wait(state).unwrap_or_else(|e| e.into_inner());
                }
            };
            match entry {
                QueuedEntry::Memory { job, .. } => return job,
                QueuedEntry::Disk { path } => {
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

fn invalid_data(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn write_bytes(writer: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    writer.write_all(&(bytes.len() as u64).to_le_bytes())?;
    writer.write_all(bytes)
}

fn read_bytes(reader: &mut impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut len_buf = [0u8; 8];
    reader.read_exact(&mut len_buf)?;
    let len = usize::try_from(u64::from_le_bytes(len_buf))
        .map_err(|_| invalid_data("spool length overflow"))?;
    if len > limit {
        return Err(invalid_data("spool entry exceeds size limit"));
    }
    let mut bytes = vec![0u8; len];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn read_u8(reader: &mut impl Read) -> io::Result<u8> {
    let mut buf = [0u8; 1];
    reader.read_exact(&mut buf)?;
    Ok(buf[0])
}

fn read_count(reader: &mut impl Read, limit: usize) -> io::Result<usize> {
    let mut buf = [0u8; 8];
    reader.read_exact(&mut buf)?;
    let count = usize::try_from(u64::from_le_bytes(buf))
        .map_err(|_| invalid_data("spool count overflow"))?;
    if count > limit {
        return Err(invalid_data("spool count exceeds limit"));
    }
    Ok(count)
}

fn spool_write(path: &Path, job: &CaptureJob) -> io::Result<()> {
    let mut writer = BufWriter::new(File::create(path)?);
    writer.write_all(SPILL_MAGIC)?;
    match job.source_app.as_deref() {
        Some(source) => {
            writer.write_all(&[1])?;
            write_bytes(&mut writer, source.as_bytes())?;
        }
        None => writer.write_all(&[0])?,
    }
    match &job.raw {
        RawCapture::Text(text) => {
            writer.write_all(&[0])?;
            write_bytes(&mut writer, text.as_bytes())?;
        }
        RawCapture::Files(files) => {
            writer.write_all(&[1])?;
            writer.write_all(&(files.len() as u64).to_le_bytes())?;
            for file in files {
                write_bytes(&mut writer, file.as_bytes())?;
            }
        }
        RawCapture::Image(candidates) => {
            writer.write_all(&[2])?;
            writer.write_all(&(candidates.len() as u64).to_le_bytes())?;
            for bytes in candidates {
                write_bytes(&mut writer, bytes)?;
            }
        }
    }
    writer.flush()
}

fn spool_read(path: &Path) -> io::Result<CaptureJob> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut magic = [0u8; 8];
    reader.read_exact(&mut magic)?;
    if &magic != SPILL_MAGIC {
        return Err(invalid_data("bad capture spool magic"));
    }
    let source_app = match read_u8(&mut reader)? {
        0 => None,
        1 => Some(
            String::from_utf8(read_bytes(&mut reader, MAX_SOURCE_APP_BYTES)?)
                .map_err(|_| invalid_data("invalid source app encoding"))?,
        ),
        _ => return Err(invalid_data("bad source app marker")),
    };
    let mut remaining = MAX_RAW_CAPTURE_BYTES;
    let raw = match read_u8(&mut reader)? {
        0 => {
            let bytes = read_bytes(&mut reader, remaining)?;
            RawCapture::Text(
                String::from_utf8(bytes).map_err(|_| invalid_data("invalid text encoding"))?,
            )
        }
        1 => {
            let count = read_count(&mut reader, MAX_SPOOL_FILES)?;
            let mut files = Vec::with_capacity(count.min(1024));
            for _ in 0..count {
                let bytes = read_bytes(&mut reader, remaining)?;
                remaining = remaining.saturating_sub(bytes.len());
                files.push(
                    String::from_utf8(bytes)
                        .map_err(|_| invalid_data("invalid file path encoding"))?,
                );
            }
            RawCapture::Files(files)
        }
        2 => {
            let count = read_count(&mut reader, MAX_SPOOL_IMAGES)?;
            let mut images = Vec::with_capacity(count);
            for _ in 0..count {
                let bytes = read_bytes(&mut reader, remaining)?;
                remaining = remaining.saturating_sub(bytes.len());
                images.push(bytes);
            }
            RawCapture::Image(images)
        }
        _ => return Err(invalid_data("bad capture kind marker")),
    };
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

    #[test]
    fn capture_queue_spills_without_losing_order() {
        let dir = temp_spool("order");
        let queue = CaptureQueue::with_limits(dir.clone(), 8, 2);
        assert!(queue.push(text_job("aaaa")));
        assert!(queue.push(text_job("bbbb")));
        assert!(queue.push(text_job("cccc")));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        for expected in ["aaaa", "bbbb", "cccc"] {
            let job = queue.pop_blocking();
            assert!(matches!(job.raw, RawCapture::Text(ref s) if s == expected));
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        assert!(queue.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn capture_queue_rejects_oversized_single_job() {
        let dir = temp_spool("oversized");
        let queue = CaptureQueue::with_limits(dir.clone(), 3, 8);
        assert!(!queue.push(text_job("abcd")));
        assert!(queue.is_empty());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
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
}
