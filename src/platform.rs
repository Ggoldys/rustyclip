use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::sleep;
use std::time::Duration;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    GetLastError, ERROR_ALREADY_EXISTS, ERROR_CLASS_ALREADY_EXISTS, ERROR_MORE_DATA, ERROR_SUCCESS,
    HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
};
use windows::Win32::Graphics::Gdi::HBRUSH;
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, GetClipboardOwner, RemoveClipboardFormatListener,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT,
};
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW, NOTIFY_ICON_DATA_FLAGS,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::clipboard::win::ClipboardRead;
use crate::history::{ClipItem, ClipKind};
use crate::i18n::Lang;
use crate::shared::{AppShared, CaptureJob, CapturePushOutcome, PasteDone, UiEvent};
use crate::winutil;

const CLASS_NAME: &str = "RustyClipListenerWindow";
const WINDOW_TITLE: &str = "rustyclip-listener";
const CAPTURE_CLASS_NAME: &str = "RustyClipCaptureWindow";
const CAPTURE_WINDOW_TITLE: &str = "rustyclip-capture";
const UI_WINDOW_TITLE: &str = "rustyclip";
const HOTKEY_ID: i32 = 1;
const WM_TRAY: u32 = WM_APP + 1;
const WM_SHOW_REQUEST: u32 = WM_APP + 2;
const MENU_OPEN: usize = 1001;
const MENU_PAUSE: usize = 1002;
const MENU_AUTOSTART: usize = 1003;
const MENU_CONFIG: usize = 1004;
const MENU_EXIT: usize = 1005;
const CAPTURE_RETRY_TIMER: usize = 1;
const CAPTURE_RETRY_DELAY_MS: u32 = 5;
const CAPTURE_MAX_RETRY_ATTEMPTS: u32 = 40;
static STATE: OnceLock<Arc<ListenerState>> = OnceLock::new();
static CAPTURE_STATE: OnceLock<Arc<CaptureState>> = OnceLock::new();
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
static TRAY_ADDED: AtomicBool = AtomicBool::new(false);

struct ListenerState {
    shared: Arc<AppShared>,
    hotkey_label: String,
}

struct CaptureState {
    shared: Arc<AppShared>,
    state: Mutex<CaptureLoopState>,
    hwnd_raw: isize,
}

#[cfg(test)]
pub mod probe {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    static NOTIFICATIONS: AtomicU64 = AtomicU64::new(0);
    static ATTEMPTS: AtomicU64 = AtomicU64::new(0);
    static CAPTURED: AtomicU64 = AtomicU64::new(0);
    static DUPLICATES: AtomicU64 = AtomicU64::new(0);
    static BUSY: AtomicU64 = AtomicU64::new(0);
    static CHANGED: AtomicU64 = AtomicU64::new(0);
    static SKIPPED: AtomicU64 = AtomicU64::new(0);
    static EXCLUDED: AtomicU64 = AtomicU64::new(0);
    static SNAPSHOT_TOTAL_NS: AtomicU64 = AtomicU64::new(0);
    static SNAPSHOT_MAX_NS: AtomicU64 = AtomicU64::new(0);
    static PUSH_TOTAL_NS: AtomicU64 = AtomicU64::new(0);
    static PUSH_MAX_NS: AtomicU64 = AtomicU64::new(0);
    static WORKER_JOBS: AtomicU64 = AtomicU64::new(0);
    static WORKER_TOTAL_NS: AtomicU64 = AtomicU64::new(0);
    static WORKER_MAX_NS: AtomicU64 = AtomicU64::new(0);
    static READY: AtomicBool = AtomicBool::new(false);
    static CAPTURED_TEXT_TIMES: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();

    fn captured_text_times_map() -> &'static Mutex<HashMap<String, Instant>> {
        CAPTURED_TEXT_TIMES.get_or_init(|| Mutex::new(HashMap::new()))
    }

    pub fn record_captured_text(text: &str, captured_at: Instant) {
        let mut map = captured_text_times_map()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        map.insert(text.to_string(), captured_at);
    }

    pub fn captured_text_times() -> HashMap<String, Instant> {
        captured_text_times_map()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    #[derive(Debug, Clone, Copy, Default)]
    pub struct ProbeSnapshot {
        pub notifications: u64,
        pub attempts: u64,
        pub captured: u64,
        pub duplicates: u64,
        pub busy: u64,
        pub changed: u64,
        pub skipped: u64,
        pub excluded: u64,
        pub snapshot_total_ns: u64,
        pub snapshot_max_ns: u64,
        pub push_total_ns: u64,
        pub push_max_ns: u64,
        pub worker_jobs: u64,
        pub worker_total_ns: u64,
        pub worker_max_ns: u64,
    }

    fn add_timing(total: &AtomicU64, max: &AtomicU64, ns: u64) {
        total.fetch_add(ns, Ordering::Relaxed);
        max.fetch_max(ns, Ordering::Relaxed);
    }

    pub fn reset() {
        for counter in [
            &NOTIFICATIONS,
            &ATTEMPTS,
            &CAPTURED,
            &DUPLICATES,
            &BUSY,
            &CHANGED,
            &SKIPPED,
            &EXCLUDED,
            &SNAPSHOT_TOTAL_NS,
            &SNAPSHOT_MAX_NS,
            &PUSH_TOTAL_NS,
            &PUSH_MAX_NS,
            &WORKER_JOBS,
            &WORKER_TOTAL_NS,
            &WORKER_MAX_NS,
        ] {
            counter.store(0, Ordering::Relaxed);
        }
        captured_text_times_map()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    pub fn mark_ready() {
        READY.store(true, Ordering::Release);
    }

    pub fn is_ready() -> bool {
        READY.load(Ordering::Acquire)
    }

    pub fn notification() {
        NOTIFICATIONS.fetch_add(1, Ordering::Relaxed);
    }

    pub fn attempt() {
        ATTEMPTS.fetch_add(1, Ordering::Relaxed);
    }

    pub fn captured() {
        CAPTURED.fetch_add(1, Ordering::Relaxed);
    }

    pub fn duplicate() {
        DUPLICATES.fetch_add(1, Ordering::Relaxed);
    }

    pub fn busy() {
        BUSY.fetch_add(1, Ordering::Relaxed);
    }

    pub fn changed() {
        CHANGED.fetch_add(1, Ordering::Relaxed);
    }

    pub fn skipped() {
        SKIPPED.fetch_add(1, Ordering::Relaxed);
    }

    pub fn excluded() {
        EXCLUDED.fetch_add(1, Ordering::Relaxed);
    }

    pub fn snapshot_elapsed(duration: Duration) {
        add_timing(
            &SNAPSHOT_TOTAL_NS,
            &SNAPSHOT_MAX_NS,
            duration.as_nanos() as u64,
        );
    }

    pub fn push_elapsed(duration: Duration) {
        add_timing(&PUSH_TOTAL_NS, &PUSH_MAX_NS, duration.as_nanos() as u64);
    }

    pub fn worker_elapsed(duration: Duration) {
        WORKER_JOBS.fetch_add(1, Ordering::Relaxed);
        add_timing(
            &WORKER_TOTAL_NS,
            &WORKER_MAX_NS,
            duration.as_nanos() as u64,
        );
    }

    pub fn snapshot() -> ProbeSnapshot {
        ProbeSnapshot {
            notifications: NOTIFICATIONS.load(Ordering::Relaxed),
            attempts: ATTEMPTS.load(Ordering::Relaxed),
            captured: CAPTURED.load(Ordering::Relaxed),
            duplicates: DUPLICATES.load(Ordering::Relaxed),
            busy: BUSY.load(Ordering::Relaxed),
            changed: CHANGED.load(Ordering::Relaxed),
            skipped: SKIPPED.load(Ordering::Relaxed),
            excluded: EXCLUDED.load(Ordering::Relaxed),
            snapshot_total_ns: SNAPSHOT_TOTAL_NS.load(Ordering::Relaxed),
            snapshot_max_ns: SNAPSHOT_MAX_NS.load(Ordering::Relaxed),
            push_total_ns: PUSH_TOTAL_NS.load(Ordering::Relaxed),
            push_max_ns: PUSH_MAX_NS.load(Ordering::Relaxed),
            worker_jobs: WORKER_JOBS.load(Ordering::Relaxed),
            worker_total_ns: WORKER_TOTAL_NS.load(Ordering::Relaxed),
            worker_max_ns: WORKER_MAX_NS.load(Ordering::Relaxed),
        }
    }
}

#[derive(Default)]
struct CaptureLoopState {
    last_handled_seq: Option<u32>,
    retry_attempts: u32,
    retry_timer_active: bool,
    retry_generation: u64,
    retry_epoch: u64,
}

impl CaptureLoopState {
    fn retry_valid(&self, epoch: u64) -> bool {
        self.retry_timer_active && self.retry_epoch == epoch
    }

    fn retry_ticket_valid(&self, epoch: u64, generation: u64) -> bool {
        self.retry_valid(epoch) && self.retry_generation == generation
    }
}

pub fn log_line(msg: &str) {
    use std::io::Write;
    let paths = crate::paths::Paths::discover();
    let line = format!("[{}] {msg}\n", crate::history::now_ms());
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&paths.log) {
        let _ = file.write_all(line.as_bytes());
    }
    eprintln!("rustyclip: {msg}");
}

pub fn acquire_single_instance() -> Result<bool, String> {
    unsafe {
        let name = winutil::to_wide("Local\\rustyclip-singleton");
        match CreateMutexW(None, false, PCWSTR(name.as_ptr())) {
            Ok(_handle) => Ok(GetLastError() != ERROR_ALREADY_EXISTS),
            Err(e) => Err(format!("CreateMutexW: {e}")),
        }
    }
}

pub fn signal_existing_show() -> bool {
    for _ in 0..60 {
        unsafe {
            if let Ok(hwnd) = FindWindowW(w!("RustyClipListenerWindow"), w!("rustyclip-listener")) {
                if PostMessageW(Some(hwnd), WM_SHOW_REQUEST, WPARAM(0), LPARAM(0)).is_ok() {
                    return true;
                }
            }
        }
        sleep(Duration::from_millis(50));
    }
    false
}

fn report_spawn_failure(message: &str, error: &std::io::Error) {
    let text = format!("{message}: {error}");
    log_line(&text);
    winutil::message_box_error("rustyclip", &text);
}

fn process_capture_job(shared: &AppShared, job: CaptureJob) -> bool {
    if shared.paused.load(Ordering::Relaxed) {
        return false;
    }
    let job_epoch = job.epoch;
    if job_epoch != shared.current_epoch() {
        return false;
    }
    let source_app = job.source_app;
    #[cfg(test)]
    let worker_started = std::time::Instant::now();
    let mut processed = false;
    if let Some(cap) = crate::clipboard::win::finish_capture(job.raw, &shared.capture_config) {
        let kind = cap.kind;
        let res = {
            let _media_guard = shared
                .media_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut core = shared.core.lock().unwrap_or_else(|e| e.into_inner());
            if job_epoch != shared.current_epoch() {
                None
            } else {
                Some(core.add_capture(cap, &shared.paths, source_app))
            }
        };
        if let Some(res) = res {
            processed = true;
            if let Err(e) = res {
                log_line(&format!("capture ({kind:?}): {e}"));
            }
            if shared.ui_visible.load(Ordering::Relaxed) {
                shared.request_repaint();
            }
        }
    }
    #[cfg(test)]
    probe::worker_elapsed(worker_started.elapsed());
    processed
}

pub fn spawn_capture_worker(shared: Arc<AppShared>) {
    let shared_for_msg = shared.clone();
    let spawned = std::thread::Builder::new()
        .name("rustyclip-capture".to_string())
        .spawn(move || {
            loop {
                let job = shared.capture_queue.pop_blocking();
                let _ = process_capture_job(&shared, job);
            }
        });
    if let Err(e) = spawned {
        let msg = {
            let lang = shared_for_msg
                .core
                .lock()
                .map(|core| core.config.lang())
                .unwrap_or(Lang::Ru);
            lang.strings().err_spawn_capture
        };
        report_spawn_failure(msg, &e);
    }
}

fn load_paste_image(shared: &AppShared, item: &ClipItem, lang: Lang) -> Result<Option<Vec<u8>>, String> {
    if item.kind != ClipKind::Image {
        return Ok(None);
    }
    let _media_guard = shared
        .media_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let t = lang.strings();
    let path = item
        .image_file
        .as_deref()
        .and_then(|f| shared.paths.image_path_checked(f))
        .ok_or_else(|| t.err_image_missing.to_string())?;
    let meta = std::fs::metadata(&path).map_err(|_| t.err_image_missing.to_string())?;
    if meta.len() > crate::clipboard::win::MAX_IMAGE_FILE_BYTES as u64 {
        return Err(t.err_image_too_large.to_string());
    }
    let png = std::fs::read(&path).map_err(|_| t.err_image_missing.to_string())?;
    Ok(Some(png))
}

pub fn spawn_paste_prepare(
    shared: Arc<AppShared>,
    generation: u64,
    row_id: i64,
    copy_only: bool,
    target_raw: isize,
    item: ClipItem,
    lang: Lang,
) -> Result<(), String> {
    std::thread::Builder::new()
        .name("rustyclip-paste-prepare".to_string())
        .spawn(move || {
            let image = load_paste_image(&shared, &item, lang);
            if shared.paste_generation.load(Ordering::Relaxed) != generation {
                return;
            }
            let result = match image {
                Ok(image_png) => crate::clipboard::win::set_clipboard(
                    shared.listener_hwnd(),
                    &item,
                    image_png.as_deref(),
                    lang,
                ),
                Err(e) => Err(e),
            };
            if shared.paste_generation.load(Ordering::Relaxed) != generation {
                return;
            }
            let _ = shared.paste_tx.send(PasteDone {
                generation,
                row_id,
                copy_only,
                target_raw,
                result,
            });
            shared.request_repaint();
        })
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub fn spawn_capture_listener(shared: Arc<AppShared>) {
    let shared_for_msg = shared.clone();
    let spawned = std::thread::Builder::new()
        .name("rustyclip-clipboard".to_string())
        .spawn(move || {
            if let Err(e) = run_capture_listener(shared) {
                log_line(&format!("clipboard capture listener failed: {e}"));
            }
        });
    if let Err(e) = spawned {
        let msg = {
            let lang = shared_for_msg
                .core
                .lock()
                .map(|core| core.config.lang())
                .unwrap_or(Lang::Ru);
            lang.strings().err_spawn_capture
        };
        report_spawn_failure(msg, &e);
    }
}

fn run_capture_listener(shared: Arc<AppShared>) -> Result<(), String> {
    unsafe {
        let hmodule = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let hinstance = HINSTANCE(hmodule.0);
        let class_w = winutil::to_wide(CAPTURE_CLASS_NAME);
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: WNDCLASS_STYLES(0),
            lpfnWndProc: Some(capture_wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: HICON::default(),
            hCursor: HCURSOR::default(),
            hbrBackground: HBRUSH::default(),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: PCWSTR(class_w.as_ptr()),
            hIconSm: HICON::default(),
        };
        let atom = RegisterClassExW(&wc);
        if atom == 0 {
            return Err(format!("RegisterClassExW failed: {:?}", GetLastError()));
        }

        let title_w = winutil::to_wide(CAPTURE_WINDOW_TITLE);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinstance),
            None,
        )
        .map_err(|e| format!("CreateWindowExW: {e}"))?;

        let state = Arc::new(CaptureState {
            shared,
            state: Mutex::new(CaptureLoopState::default()),
            hwnd_raw: winutil::hwnd_raw(hwnd),
        });
        let _ = CAPTURE_STATE.set(state);
        if let Err(e) = AddClipboardFormatListener(hwnd) {
            let _ = DestroyWindow(hwnd);
            return Err(format!("AddClipboardFormatListener: {e}"));
        }
        #[cfg(test)]
        probe::mark_ready();

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

unsafe fn reset_capture_retry(hwnd: HWND, state: &mut CaptureLoopState) {
    state.retry_attempts = 0;
    state.retry_epoch = 0;
    state.retry_generation = state.retry_generation.wrapping_add(1);
    if state.retry_timer_active {
        let _ = KillTimer(Some(hwnd), CAPTURE_RETRY_TIMER);
        state.retry_timer_active = false;
    }
}

pub fn invalidate_capture_retry() {
    let Some(st) = CAPTURE_STATE.get() else {
        return;
    };
    unsafe {
        let hwnd = winutil::hwnd_from_raw(st.hwnd_raw);
        let mut state = st.state.lock().unwrap_or_else(|e| e.into_inner());
        reset_capture_retry(hwnd, &mut state);
    }
}

unsafe fn schedule_capture_retry(hwnd: HWND, st: &CaptureState, reason: &str, epoch: u64) {
    let mut state = st.state.lock().unwrap_or_else(|e| e.into_inner());
    if epoch != st.shared.current_epoch() {
        // History was cleared after this attempt had already started. Do not
        // arm a retry timer for the old epoch.
        reset_capture_retry(hwnd, &mut state);
        return;
    }
    if state.retry_attempts >= CAPTURE_MAX_RETRY_ATTEMPTS {
        log_line(&format!(
            "{reason} after {} retries; capture skipped",
            state.retry_attempts
        ));
        reset_capture_retry(hwnd, &mut state);
    } else {
        state.retry_attempts += 1;
        state.retry_epoch = epoch;
        if !state.retry_timer_active
            && SetTimer(Some(hwnd), CAPTURE_RETRY_TIMER, CAPTURE_RETRY_DELAY_MS, None) != 0
        {
            state.retry_timer_active = true;
        }
    }
}

unsafe fn capture_attempt(hwnd: HWND, retry_ticket: Option<(u64, u64)>) {
    #[cfg(test)]
    probe::attempt();
    let Some(st) = CAPTURE_STATE.get() else {
        return;
    };

    let attempt_epoch = st.shared.current_epoch();
    if let Some((ticket_generation, ticket_epoch)) = retry_ticket {
        let mut state = st.state.lock().unwrap_or_else(|e| e.into_inner());
        let still_valid = state.retry_ticket_valid(ticket_epoch, ticket_generation)
            && ticket_epoch == attempt_epoch;
        if !still_valid {
            if state.retry_timer_active || state.retry_attempts > 0 {
                reset_capture_retry(hwnd, &mut state);
            }
            return;
        }
    }

    let owner_is_ours = GetClipboardOwner()
        .map(|owner| {
            let raw = winutil::hwnd_raw(owner);
            raw != 0
                && (raw == st.shared.listener_hwnd.load(Ordering::Relaxed) || owner == hwnd)
        })
        .unwrap_or(false);

    if owner_is_ours || st.shared.paused.load(Ordering::Relaxed) {
        #[cfg(test)]
        probe::skipped();
        let mut state = st.state.lock().unwrap_or_else(|e| e.into_inner());
        reset_capture_retry(hwnd, &mut state);
        return;
    }

    let cfg = &st.shared.capture_config;
    let fg = winutil::foreground_process_name().filter(|n| !n.eq_ignore_ascii_case("rustyclip.exe"));
    let source = winutil::clipboard_source_process_name()
        .filter(|n| !n.eq_ignore_ascii_case("rustyclip.exe"))
        .or(fg);
    let excluded = source.as_deref().is_some_and(|name| {
        cfg.excluded_processes
            .iter()
            .any(|e| e.eq_ignore_ascii_case(name))
    });
    if excluded {
        #[cfg(test)]
        probe::excluded();
        let mut state = st.state.lock().unwrap_or_else(|e| e.into_inner());
        reset_capture_retry(hwnd, &mut state);
        return;
    }

    let skip_seq = {
        let state = st.state.lock().unwrap_or_else(|e| e.into_inner());
        state.last_handled_seq
    };
    let read_result = {
        #[cfg(test)]
        let started = std::time::Instant::now();
        let result = crate::clipboard::win::try_read_clipboard_raw(cfg, skip_seq);
        #[cfg(test)]
        probe::snapshot_elapsed(started.elapsed());
        result
    };

    let retry_invalidated = retry_ticket.is_some_and(|(generation, epoch)| {
        let state = st.state.lock().unwrap_or_else(|e| e.into_inner());
        !state.retry_ticket_valid(epoch, generation)
    });
    let epoch_changed = attempt_epoch != st.shared.current_epoch();
    if epoch_changed || retry_invalidated {
        let mut state = st.state.lock().unwrap_or_else(|e| e.into_inner());
        reset_capture_retry(hwnd, &mut state);
        return;
    }

    match read_result {
        ClipboardRead::Captured { raw, seq } => {
            if !st.shared.clipboard_seq_is_after_clear(seq) {
                let mut state = st.state.lock().unwrap_or_else(|e| e.into_inner());
                state.last_handled_seq = Some(seq);
                reset_capture_retry(hwnd, &mut state);
                return;
            }
            {
                let mut state = st.state.lock().unwrap_or_else(|e| e.into_inner());
                if state.last_handled_seq == Some(seq) {
                    #[cfg(test)]
                    probe::duplicate();
                    reset_capture_retry(hwnd, &mut state);
                    return;
                }
            }
            #[cfg(test)]
            probe::captured();
            #[cfg(test)]
            let captured_at = std::time::Instant::now();
            #[cfg(test)]
            let captured_text = match &raw {
                crate::clipboard::win::RawCapture::Text(text) => Some(text.clone()),
                _ => None,
            };
            let push_result = {
                #[cfg(test)]
                let started = std::time::Instant::now();
                let result = st.shared.capture_queue.push(CaptureJob {
                    raw,
                    source_app: source,
                    epoch: attempt_epoch,
                });
                #[cfg(test)]
                probe::push_elapsed(started.elapsed());
                result
            };
            match push_result {
                CapturePushOutcome::Queued => {
                    #[cfg(test)]
                    if let Some(text) = captured_text {
                        probe::record_captured_text(&text, captured_at);
                    }
                    let mut state = st.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.last_handled_seq = Some(seq);
                    reset_capture_retry(hwnd, &mut state);
                }
                CapturePushOutcome::Dropped => {
                    // The queue already logged the explicit data loss. Do not
                    // retry a permanently oversized/overflowing capture.
                    let mut state = st.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.last_handled_seq = Some(seq);
                    reset_capture_retry(hwnd, &mut state);
                }
                CapturePushOutcome::Retryable(error) => {
                    // Keep the sequence unhandled so the retry can read the same
                    // clipboard contents again after a transient spool failure.
                    schedule_capture_retry(
                        hwnd,
                        st,
                        &format!("capture spool write failed ({error})"),
                        attempt_epoch,
                    );
                }
                CapturePushOutcome::Stale => {
                    let mut state = st.state.lock().unwrap_or_else(|e| e.into_inner());
                    reset_capture_retry(hwnd, &mut state);
                }
            }
        }
        ClipboardRead::Nothing { seq } => {
            let mut state = st.state.lock().unwrap_or_else(|e| e.into_inner());
            state.last_handled_seq = Some(seq);
            reset_capture_retry(hwnd, &mut state);
        }
        ClipboardRead::Unchanged => {
            #[cfg(test)]
            probe::duplicate();
            let mut state = st.state.lock().unwrap_or_else(|e| e.into_inner());
            reset_capture_retry(hwnd, &mut state);
        }
        ClipboardRead::Busy => {
            #[cfg(test)]
            probe::busy();
            schedule_capture_retry(hwnd, st, "clipboard unavailable or changing", attempt_epoch);
        }
        ClipboardRead::Changed => {
            #[cfg(test)]
            probe::changed();
            schedule_capture_retry(hwnd, st, "clipboard unavailable or changing", attempt_epoch);
        }
    }
}

unsafe extern "system" fn capture_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLIPBOARDUPDATE => {
            #[cfg(test)]
            probe::notification();
            if let Some(st) = CAPTURE_STATE.get() {
                let mut state = st.state.lock().unwrap_or_else(|e| e.into_inner());
                reset_capture_retry(hwnd, &mut state);
            }
            capture_attempt(hwnd, None);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == CAPTURE_RETRY_TIMER => {
            if let Some(st) = CAPTURE_STATE.get() {
                let ticket = {
                    let state = st.state.lock().unwrap_or_else(|e| e.into_inner());
                    if state.retry_valid(st.shared.current_epoch()) {
                        Some((state.retry_generation, state.retry_epoch))
                    } else {
                        None
                    }
                };
                if let Some(ticket) = ticket {
                    capture_attempt(hwnd, Some(ticket));
                } else {
                    let mut state = st.state.lock().unwrap_or_else(|e| e.into_inner());
                    if state.retry_timer_active || state.retry_attempts > 0 {
                        reset_capture_retry(hwnd, &mut state);
                    }
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            if let Some(st) = CAPTURE_STATE.get() {
                let mut state = st.state.lock().unwrap_or_else(|e| e.into_inner());
                reset_capture_retry(hwnd, &mut state);
            }
            let _ = RemoveClipboardFormatListener(hwnd);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn spawn_listener(shared: Arc<AppShared>) {
    let shared_for_msg = shared.clone();
    // ListenerState lives for the whole process; only the window/message loop is
    // recreated by the supervisor below.
    let state = Arc::new(ListenerState {
        hotkey_label: shared.capture_config.hotkey.clone(),
        shared,
    });
    let _ = STATE.set(state.clone());
    let spawned = std::thread::Builder::new()
        .name("rustyclip-listener".to_string())
        .spawn(move || loop {
            if state.shared.shutting_down.load(Ordering::Relaxed) {
                break;
            }
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_listener(state.clone())
            }));
            if state.shared.shutting_down.load(Ordering::Relaxed) {
                break;
            }
            match result {
                Ok(Ok(())) => log_line("listener loop exited unexpectedly"),
                Ok(Err(e)) => log_line(&format!("listener failed: {e}")),
                Err(_) => log_line("listener panicked"),
            }
            sleep(Duration::from_millis(500));
        });
    if let Err(e) = spawned {
        let msg = shared_for_msg.capture_config.lang().strings().err_spawn_listener;
        report_spawn_failure(msg, &e);
    }
}

fn run_listener(state: Arc<ListenerState>) -> Result<(), String> {
    let shared = state.shared.clone();
    let cfg = shared.capture_config.clone();

    unsafe {
        let hmodule = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let hinstance = HINSTANCE(hmodule.0);
        let class_w = winutil::to_wide(CLASS_NAME);
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: WNDCLASS_STYLES(0),
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: HICON::default(),
            hCursor: HCURSOR::default(),
            hbrBackground: HBRUSH::default(),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: PCWSTR(class_w.as_ptr()),
            hIconSm: HICON::default(),
        };
        let atom = RegisterClassExW(&wc);
        if atom == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(format!("RegisterClassExW failed: {:?}", GetLastError()));
        }

        let title_w = winutil::to_wide(WINDOW_TITLE);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinstance),
            None,
        )
        .map_err(|e| format!("CreateWindowExW: {e}"))?;

        let taskbar_msg = RegisterWindowMessageW(w!("TaskbarCreated"));
        TASKBAR_CREATED.store(taskbar_msg, Ordering::Relaxed);
        shared.listener_hwnd.store(winutil::hwnd_raw(hwnd), Ordering::Relaxed);

        add_tray_icon(hwnd);

        let hk = cfg.hotkey();
        if let Err(e) = RegisterHotKey(
            Some(hwnd),
            HOTKEY_ID,
            HOT_KEY_MODIFIERS(hk.modifiers | MOD_NOREPEAT.0),
            hk.vk,
        ) {
            let t = cfg.lang().strings();
            let text = format!(
                "{} ({}): {e}\n\n{}",
                t.err_hotkey_register, cfg.hotkey, t.err_hotkey_hint
            );
            log_line(&text);
            // Keep the listener message loop responsive even if the user does
            // not dismiss the warning immediately.
            if let Err(spawn_error) = std::thread::Builder::new()
                .name("rustyclip-hotkey-warning".to_string())
                .spawn(move || winutil::message_box_error("rustyclip", &text))
            {
                log_line(&format!("hotkey warning spawn failed: {spawn_error}"));
            }
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        remove_tray_icon(hwnd);
    }
    Ok(())
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let taskbar = TASKBAR_CREATED.load(Ordering::Relaxed);
    if taskbar != 0 && msg == taskbar {
        add_tray_icon(hwnd);
        return LRESULT(0);
    }
    match msg {
        WM_HOTKEY => {
            if wparam.0 as i32 == HOTKEY_ID {
                toggle_show();
            }
            LRESULT(0)
        }
        WM_SHOW_REQUEST => {
            show_request();
            LRESULT(0)
        }
        WM_TRAY => {
            let event = (lparam.0 & 0xFFFF) as u32;
            if event == WM_LBUTTONUP || event == WM_LBUTTONDBLCLK {
                toggle_show();
            } else if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
                show_tray_menu(hwnd);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            on_menu_command(hwnd, id);
            LRESULT(0)
        }
        WM_CLOSE => {
            if let Some(st) = STATE.get() {
                request_quit(hwnd, st);
            }
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_QUERYENDSESSION => LRESULT(1),
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                if let Some(st) = STATE.get() {
                    request_quit(hwnd, st);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = UnregisterHotKey(Some(hwnd), HOTKEY_ID);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn show_window_before_event(st: &ListenerState) {
    let mut raw = st.shared.ui_hwnd.load(Ordering::Relaxed);
    if raw == 0 {
        if let Some(hwnd) = winutil::find_window_by_title(UI_WINDOW_TITLE) {
            raw = winutil::hwnd_raw(hwnd);
            st.shared.ui_hwnd.store(raw, Ordering::Relaxed);
        }
    }
    if raw != 0 {
        winutil::show_ui_window(winutil::hwnd_from_raw(raw));
    }
}

fn remember_target(st: &ListenerState) {
    let fg = winutil::foreground_hwnd();
    if fg.0.is_null() || winutil::is_shell_or_desktop(fg) {
        return;
    }
    let raw = winutil::hwnd_raw(fg);
    if raw == st.shared.listener_hwnd.load(Ordering::Relaxed) {
        return;
    }
    if winutil::process_name_from_hwnd(fg)
        .map(|n| n.eq_ignore_ascii_case("rustyclip.exe"))
        .unwrap_or(false)
    {
        return;
    }
    st.shared.target_hwnd.store(raw, Ordering::Relaxed);
}

fn toggle_show() {
    let Some(st) = STATE.get() else { return };
    let visible = st.shared.ui_visible.load(Ordering::Relaxed);
    if visible {
        st.shared.send_event(UiEvent::Hide);
    } else {
        remember_target(st);
        st.shared.pending_show.store(true, Ordering::Release);
        show_window_before_event(st);
        st.shared.send_event(UiEvent::Show);
    }
}

fn show_request() {
    let Some(st) = STATE.get() else { return };
    if !st.shared.ui_visible.load(Ordering::Relaxed) {
        remember_target(st);
    }
    st.shared.pending_show.store(true, Ordering::Release);
    show_window_before_event(st);
    st.shared.send_event(UiEvent::Show);
}

unsafe fn app_icon() -> Option<HICON> {
    if let Ok(hmodule) = GetModuleHandleW(None) {
        let hinstance = HINSTANCE(hmodule.0);
        if let Ok(icon) = LoadIconW(Some(hinstance), PCWSTR(std::ptr::without_provenance(1))) {
            return Some(icon);
        }
    }
    LoadIconW(None, IDI_APPLICATION).ok()
}

unsafe fn make_nid(hwnd: HWND, flags: NOTIFY_ICON_DATA_FLAGS, tip: &str) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: flags,
        uCallbackMessage: WM_TRAY,
        ..Default::default()
    };
    if flags.contains(NIF_ICON) {
        if let Some(icon) = app_icon() {
            nid.hIcon = icon;
        }
    }
    // NOTIFYICONDATAW is packed (1-byte alignment on x86), so writing the
    // szTip field through a slice reference would be UB; use unaligned writes.
    let wide: Vec<u16> = tip.encode_utf16().take(127).collect();
    let dst = std::ptr::addr_of_mut!(nid.szTip) as *mut u16;
    for (i, unit) in wide.into_iter().enumerate() {
        std::ptr::write_unaligned(dst.add(i), unit);
    }
    nid
}

unsafe fn add_tray_icon(hwnd: HWND) {
    let tip = tray_tip();
    let nid = make_nid(hwnd, NIF_MESSAGE | NIF_ICON | NIF_TIP, &tip);
    if Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
        TRAY_ADDED.store(true, Ordering::Relaxed);
    }
}

unsafe fn remove_tray_icon(hwnd: HWND) {
    if TRAY_ADDED.swap(false, Ordering::Relaxed) {
        let nid = make_nid(hwnd, NIF_MESSAGE, "");
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

fn current_lang() -> Lang {
    STATE
        .get()
        .map(|st| {
            st.shared
                .core
                .lock()
                .map(|core| core.config.lang())
                .unwrap_or(Lang::Ru)
        })
        .unwrap_or(Lang::Ru)
}

fn tray_tip() -> String {
    let paused = STATE
        .get()
        .map(|st| st.shared.paused.load(Ordering::Relaxed))
        .unwrap_or(false);
    let t = current_lang().strings();
    if paused {
        t.tray_tip_paused.to_string()
    } else {
        t.tray_tip.to_string()
    }
}

unsafe fn update_tray_tip(hwnd: HWND) {
    if !TRAY_ADDED.load(Ordering::Relaxed) {
        return;
    }
    let tip = tray_tip();
    let nid = make_nid(hwnd, NIF_TIP, &tip);
    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
}

unsafe fn show_tray_menu(hwnd: HWND) {
    let Some(st) = STATE.get() else { return };
    let Ok(menu) = CreatePopupMenu() else { return };
    let paused = st.shared.paused.load(Ordering::Relaxed);
    let t = current_lang().strings();

    let open_label = format!("{}  ({})", t.tray_open_history, st.hotkey_label);
    let open_w = winutil::to_wide(&open_label);
    let _ = AppendMenuW(menu, MF_STRING, MENU_OPEN, PCWSTR(open_w.as_ptr()));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);

    let pause_flags = MF_STRING | if paused { MF_CHECKED } else { MF_UNCHECKED };
    let pause_w = winutil::to_wide(if paused { t.tray_resume } else { t.tray_pause });
    let _ = AppendMenuW(menu, pause_flags, MENU_PAUSE, PCWSTR(pause_w.as_ptr()));

    let auto_flags = MF_STRING | if autostart_enabled() { MF_CHECKED } else { MF_UNCHECKED };
    let auto_w = winutil::to_wide(t.tray_autostart);
    let _ = AppendMenuW(menu, auto_flags, MENU_AUTOSTART, PCWSTR(auto_w.as_ptr()));
    let cfg_w = winutil::to_wide(t.tray_open_config);
    let _ = AppendMenuW(menu, MF_STRING, MENU_CONFIG, PCWSTR(cfg_w.as_ptr()));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
    let quit_w = winutil::to_wide(t.tray_quit);
    let _ = AppendMenuW(menu, MF_STRING, MENU_EXIT, PCWSTR(quit_w.as_ptr()));

    let (mx, my) = winutil::cursor_point();
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
        mx,
        my,
        None,
        hwnd,
        None,
    );
    let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(menu);
}

fn on_menu_command(hwnd: HWND, id: usize) {
    let Some(st) = STATE.get() else { return };
    match id {
        MENU_OPEN => toggle_show(),
        MENU_PAUSE => {
            let now = !st.shared.paused.load(Ordering::Relaxed);
            st.shared.paused.store(now, Ordering::Relaxed);
            unsafe { update_tray_tip(hwnd) };
        }
        MENU_AUTOSTART => {
            set_autostart(!autostart_enabled());
        }
        MENU_CONFIG => {
            open_path(&st.shared.paths.config);
        }
        MENU_EXIT => {
            request_quit(hwnd, st);
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        _ => {}
    }
}

fn begin_quit(shared: &AppShared) -> bool {
    if shared.shutting_down.swap(true, Ordering::SeqCst) {
        return false;
    }
    shared.send_event(UiEvent::Quit);
    true
}

fn spawn_quit_watchdog() {
    if let Err(e) = std::thread::Builder::new()
        .name("rustyclip-quit-watchdog".to_string())
        .spawn(|| {
            sleep(Duration::from_secs(2));
            log_line("quit watchdog: UI did not exit in time, terminating process");
            std::process::exit(0);
        })
    {
        log_line(&format!("failed to start quit watchdog: {e}"));
    }
}

fn request_quit(hwnd: HWND, st: &ListenerState) {
    if st.shared.shutting_down.load(Ordering::SeqCst) {
        return;
    }
    unsafe {
        remove_tray_icon(hwnd);
    }
    if begin_quit(&st.shared) {
        spawn_quit_watchdog();
    }
}

fn open_path(path: &std::path::Path) {
    let wide = winutil::to_wide(&path.to_string_lossy());
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn autostart_enabled() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            None,
            KEY_QUERY_VALUE,
            &mut hkey,
        ) != ERROR_SUCCESS
        {
            return false;
        }
        let mut size = 0u32;
        let err = RegQueryValueExW(hkey, w!("rustyclip"), None, None, None, Some(&mut size));
        let _ = RegCloseKey(hkey);
        err == ERROR_SUCCESS || err == ERROR_MORE_DATA
    }
}

pub fn set_autostart(enabled: bool) {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            None,
            KEY_SET_VALUE,
            &mut hkey,
        ) != ERROR_SUCCESS
        {
            log_line("autostart: cannot open Run key");
            return;
        }
        if enabled {
            let exe = std::env::current_exe()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            let quoted = format!("\"{exe}\"");
            let wide = winutil::to_wide(&quoted);
            let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            let err = RegSetValueExW(hkey, w!("rustyclip"), None, REG_SZ, Some(bytes));
            if err != ERROR_SUCCESS {
                log_line(&format!("autostart: RegSetValueExW failed: {err:?}"));
            }
        } else {
            let err = RegDeleteValueW(hkey, w!("rustyclip"));
            if err != ERROR_SUCCESS && err != windows::Win32::Foundation::ERROR_FILE_NOT_FOUND {
                log_line(&format!("autostart: RegDeleteValueW failed: {err:?}"));
            }
        }
        let _ = RegCloseKey(hkey);
    }
}

#[cfg(test)]
mod capture_tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::HWND;

    use crate::config::Config;
    use crate::history::{ClipItem, ClipKind};
    use crate::i18n::Lang;
    use crate::paths::Paths;
    use crate::shared::AppShared;
    use crate::store::{Core, Store};

    fn temp_paths(tag: &str) -> Paths {
        let root = std::env::temp_dir().join(format!(
            "rustyclip_probe_{tag}_{}_{}",
            std::process::id(),
            crate::history::now_ms()
        ));
        let paths = Paths::from_root(root);
        paths.ensure().unwrap();
        paths
    }

    fn write_clipboard_text(text: &str) {
        let item = ClipItem {
            id: 0,
            kind: ClipKind::Text,
            hash: String::new(),
            created_at: 0,
            last_used_at: 0,
            pinned: false,
            source_app: None,
            text: Some(Arc::from(text)),
            image_file: None,
            thumb_file: None,
            files: Vec::new(),
        };
        crate::clipboard::win::set_clipboard(HWND::default(), &item, None, Lang::En)
            .expect("write test clipboard text");
    }

    fn wait_ready(timeout: Duration) -> bool {
        let started = Instant::now();
        while started.elapsed() < timeout {
            if probe::is_ready() {
                return true;
            }
            sleep(Duration::from_millis(5));
        }
        false
    }

    fn shutdown_capture_listener() {
        unsafe {
            if let Ok(hwnd) = FindWindowW(w!("RustyClipCaptureWindow"), w!("rustyclip-capture")) {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        sleep(Duration::from_millis(50));
    }

    #[test]
    #[ignore = "writes the real Windows clipboard; run with RustyClip stopped and the clipboard saved"]
    fn rapid_clipboard_copy_probe() {
        let paths = temp_paths("rapid");
        let config = Config {
            max_items: 5000,
            max_age_days: 0,
            max_text_kb: 1024,
            excluded_processes: Vec::new(),
            ..Config::default()
        };
        let store = Store::open(&paths.db).unwrap();
        let core = Core::new(store, config, Vec::new());
        let (shared, _events_rx, _paste_rx) = AppShared::new(paths.clone(), core, false);
        spawn_capture_worker(shared.clone());
        spawn_capture_listener(shared.clone());
        assert!(wait_ready(Duration::from_secs(3)), "capture listener did not start");

        for (name, count, period) in [
            ("15ms", 100usize, Duration::from_millis(15)),
            ("5ms", 500usize, Duration::from_millis(5)),
            ("1ms", 1000usize, Duration::from_millis(1)),
        ] {
            probe::reset();
            let prefix = format!("rapid-{name}-");
            let mut write_times: HashMap<String, Instant> = HashMap::new();
            let mut write_instants = Vec::with_capacity(count);
            let scenario_started = Instant::now();
            let mut last_value = String::new();
            for i in 0..count {
                let target = scenario_started + period * i as u32;
                let now = Instant::now();
                if target > now {
                    sleep(target - now);
                }
                let value = format!("{prefix}{i}");
                write_clipboard_text(&value);
                let written_at = Instant::now();
                write_instants.push(written_at);
                write_times.insert(value.clone(), written_at);
                last_value = value;
            }

            let wait_started = Instant::now();
            loop {
                let found = {
                    let core = shared.core.lock().unwrap();
                    core.items
                        .iter()
                        .any(|item| item.text.as_deref() == Some(last_value.as_str()))
                };
                if found || wait_started.elapsed() > Duration::from_secs(5) {
                    break;
                }
                sleep(Duration::from_millis(5));
            }
            sleep(Duration::from_millis(20));

            let snapshot = probe::snapshot();
            let captured_text_times = probe::captured_text_times();
            let captured_items: Vec<String> = {
                let core = shared.core.lock().unwrap();
                core.items
                    .iter()
                    .filter_map(|item| {
                        item.text
                            .as_deref()
                            .filter(|text| text.starts_with(&prefix))
                            .map(str::to_string)
                    })
                    .collect()
            };
            let captured = captured_items.len();
            let mut latencies: Vec<Duration> = Vec::new();
            for text in &captured_items {
                if let (Some(written_at), Some(captured_at)) = (
                    write_times.get(text),
                    captured_text_times.get(text),
                ) {
                    latencies.push(captured_at.saturating_duration_since(*written_at));
                }
            }
            latencies.sort_unstable();
            let avg_latency = if latencies.is_empty() {
                0.0
            } else {
                latencies.iter().map(Duration::as_secs_f64).sum::<f64>() * 1000.0
                    / latencies.len() as f64
            };
            let p95_latency = latencies
                .get((latencies.len() * 95 / 100).min(latencies.len().saturating_sub(1)))
                .map(|d| d.as_secs_f64() * 1000.0)
                .unwrap_or(0.0);
            let max_latency = latencies
                .last()
                .map(|d| d.as_secs_f64() * 1000.0)
                .unwrap_or(0.0);
            let actual_gap_ms = if write_instants.len() < 2 {
                0.0
            } else {
                write_instants[write_instants.len() - 1].duration_since(write_instants[0])
                    .as_secs_f64()
                    * 1000.0
                    / (write_instants.len() - 1) as f64
            };
            let snap_avg_us = if snapshot.attempts == 0 {
                0.0
            } else {
                snapshot.snapshot_total_ns as f64 / snapshot.attempts as f64 / 1000.0
            };
            let push_avg_us = if snapshot.captured == 0 {
                0.0
            } else {
                snapshot.push_total_ns as f64 / snapshot.captured as f64 / 1000.0
            };
            let worker_avg_ms = if snapshot.worker_jobs == 0 {
                0.0
            } else {
                snapshot.worker_total_ns as f64 / snapshot.worker_jobs as f64 / 1_000_000.0
            };
            let qstats = shared.capture_queue.stats();
            eprintln!(
                "rapid {name}: sent={count} captured={captured} lost={} actual_gap_ms={actual_gap_ms:.3} copy_to_snapshot_ms avg={avg_latency:.3} p95={p95_latency:.3} max={max_latency:.3} | events notif={} attempts={} captured={} dup={} busy={} changed={} skipped={} excluded={} | snapshot avg_us={snap_avg_us:.1} max_ms={:.3} push avg_us={push_avg_us:.1} max_us={:.1} worker avg_ms={worker_avg_ms:.3} max_ms={:.3} | queue mem={}B peak_mem={}B spool_files={} spool={}B spilled={} dropped={}",
                count - captured,
                snapshot.notifications,
                snapshot.attempts,
                snapshot.captured,
                snapshot.duplicates,
                snapshot.busy,
                snapshot.changed,
                snapshot.skipped,
                snapshot.excluded,
                snapshot.snapshot_max_ns as f64 / 1_000_000.0,
                snapshot.push_max_ns as f64 / 1000.0,
                snapshot.worker_max_ns as f64 / 1_000_000.0,
                qstats.memory_bytes,
                qstats.peak_memory_bytes,
                qstats.spool_files,
                qstats.spool_bytes,
                qstats.spilled_jobs,
                qstats.dropped_jobs
            );
            assert!(captured > 0, "scenario {name}: captured nothing");
        }

        shutdown_capture_listener();
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn retry_ticket_is_invalidated_by_clear_generation() {
        let mut state = CaptureLoopState {
            retry_timer_active: true,
            retry_epoch: 7,
            retry_generation: 3,
            ..Default::default()
        };
        assert!(state.retry_ticket_valid(7, 3));

        // invalidate_capture_retry() / reset_capture_retry()
        state.retry_generation = 4;
        state.retry_epoch = 0;
        state.retry_timer_active = false;
        assert!(!state.retry_ticket_valid(7, 3));

        state.retry_timer_active = true;
        state.retry_epoch = 8;
        state.retry_generation = 5;
        assert!(!state.retry_ticket_valid(7, 3));
        assert!(state.retry_ticket_valid(8, 5));
        assert!(!state.retry_ticket_valid(8, 4));
    }

    #[test]
    fn quit_signal_is_emitted_once() {
        let paths = temp_paths("quit_signal");
        let store = Store::open(&paths.db).unwrap();
        let core = Core::new(store, Config::default(), Vec::new());
        let (shared, events_rx, _paste_rx) = AppShared::new(paths.clone(), core, false);

        assert!(begin_quit(&shared));
        assert!(shared.shutting_down.load(Ordering::SeqCst));
        assert!(matches!(events_rx.try_recv(), Ok(UiEvent::Quit)));

        assert!(!begin_quit(&shared));
        assert!(events_rx.try_recv().is_err());

        let _ = std::fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn old_job_after_clear_is_dropped_and_new_job_is_kept() {
        let paths = temp_paths("epoch_clear");
        let config = Config {
            max_items: 100,
            max_age_days: 0,
            ..Config::default()
        };
        let store = Store::open(&paths.db).unwrap();
        let core = Core::new(store, config, Vec::new());
        let (shared, _events_rx, _paste_rx) = AppShared::new(paths.clone(), core, false);
        let job = |text: &str, epoch: u64| CaptureJob {
            raw: crate::clipboard::win::RawCapture::Text(text.to_string()),
            source_app: None,
            epoch,
        };

        let old_epoch = shared.current_epoch();
        assert!(process_capture_job(&shared, job("before clear", old_epoch)));
        shared.clear_history().unwrap();
        assert_eq!(shared.current_epoch(), old_epoch + 1);
        assert!(shared.core.lock().unwrap().items.is_empty());

        // An old job (or a retry from the old epoch) finishing after clear is dropped.
        assert!(!process_capture_job(&shared, job("old retry", old_epoch)));
        assert!(shared.core.lock().unwrap().items.is_empty());

        // A new capture stamped with the new epoch is kept.
        assert!(process_capture_job(
            &shared,
            job("fresh after clear", shared.current_epoch())
        ));
        let items = &shared.core.lock().unwrap().items;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].text.as_deref(), Some("fresh after clear"));
        let _ = std::fs::remove_dir_all(&paths.root);
    }
}
