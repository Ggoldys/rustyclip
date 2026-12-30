use std::ffi::c_void;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::System::DataExchange::GetClipboardOwner;
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetClassNameW, GetCursorPos, GetForegroundWindow, GetWindowRect,
    GetWindowThreadProcessId, IsWindow, IsWindowVisible, MessageBoxW, PostMessageW,
    SetForegroundWindow, SetWindowPos, ShowWindow, ShowWindowAsync, HWND_TOPMOST, MB_ICONERROR, MB_OK,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW,
    WM_PAINT,
};

pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn hwnd_from_raw(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

pub fn hwnd_raw(hwnd: HWND) -> isize {
    hwnd.0 as isize
}

pub fn foreground_hwnd() -> HWND {
    unsafe { GetForegroundWindow() }
}

pub fn is_shell_or_desktop(hwnd: HWND) -> bool {
    unsafe {
        let mut buf = [0u16; 256];
        let len = GetClassNameW(hwnd, &mut buf) as usize;
        if len == 0 {
            return false;
        }
        matches!(
            String::from_utf16_lossy(&buf[..len]).as_str(),
            "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "Progman" | "WorkerW"
        )
    }
}

pub fn process_name_from_hwnd(hwnd: HWND) -> Option<String> {
    unsafe {
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let res = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        res.ok()?;
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        full.rsplit(['\\', '/']).next().map(|s| s.to_string())
    }
}

pub fn foreground_process_name() -> Option<String> {
    process_name_from_hwnd(unsafe { GetForegroundWindow() })
}

pub fn clipboard_source_process_name() -> Option<String> {
    let owner = unsafe { GetClipboardOwner().ok()? };
    process_name_from_hwnd(owner)
}

pub fn cursor_point() -> (i32, i32) {
    unsafe {
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        (p.x, p.y)
    }
}

pub fn work_area_at(x: i32, y: i32) -> (i32, i32, i32, i32) {
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            rcMonitor: RECT::default(),
            rcWork: RECT::default(),
            dwFlags: 0,
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let r = info.rcWork;
            (r.left, r.top, r.right, r.bottom)
        } else {
            (0, 0, 1920, 1080)
        }
    }
}

pub fn force_foreground(hwnd: HWND) -> bool {
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return false;
        }
        if SetForegroundWindow(hwnd).as_bool() {
            return true;
        }
        let fg = GetForegroundWindow();
        let fg_tid = GetWindowThreadProcessId(fg, None);
        let our_tid = GetCurrentThreadId();
        let _ = AttachThreadInput(our_tid, fg_tid, true);
        let ok = SetForegroundWindow(hwnd).as_bool();
        let _ = AttachThreadInput(our_tid, fg_tid, false);
        ok
    }
}

pub fn find_window_by_title(title: &str) -> Option<HWND> {
    let wide = to_wide(title);
    unsafe { FindWindowW(PCWSTR::null(), PCWSTR(wide.as_ptr())).ok() }
}

pub fn is_window_visible(hwnd: HWND) -> bool {
    unsafe { IsWindowVisible(hwnd).as_bool() }
}

pub fn hide_ui_window(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
}

pub fn message_box_error(title: &str, message: &str) {
    let title_w = to_wide(title);
    let message_w = to_wide(message);
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(message_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

pub fn nudge_paint_later(hwnd: HWND) {
    let raw = hwnd_raw(hwnd);
    if raw == 0 {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("rustyclip-paint-nudge".to_string())
        .spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(150));
            unsafe {
                // A hidden window never receives the redraw that eframe schedules for
                // pending repaint timers, which leaves its event loop spinning at 100%
                // CPU. One paint message delivers that redraw and lets the loop sleep.
                let _ = PostMessageW(Some(hwnd_from_raw(raw)), WM_PAINT, WPARAM(0), LPARAM(0));
            }
        });
    if let Err(e) = spawned {
        crate::platform::log_line(&format!("failed to start paint nudge thread: {e}"));
    }
}

pub fn park_ui_window(hwnd: HWND, x: i32, y: i32) {
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

pub fn show_parked_window(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW | SWP_NOACTIVATE,
        );
    }
}

pub fn show_ui_window(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_ok() {
            let width = (rect.right - rect.left).max(1);
            let height = (rect.bottom - rect.top).max(1);
            let (cx, cy) = cursor_point();
            let (left, top, right, bottom) = work_area_at(cx, cy);
            let gap = 14;
            let margin = 8;
            let max_x = (right - width - margin).max(left + margin);
            let max_y = (bottom - height - margin).max(top + margin);
            let mut x = cx + gap;
            if x > max_x {
                x = cx - width - gap;
            }
            let mut y = cy + gap;
            if y > max_y {
                y = cy - height - gap;
            }
            let x = x.clamp(left + margin, max_x);
            let y = y.clamp(top + margin, max_y);
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_SHOWWINDOW,
            );
        } else {
            let _ = ShowWindowAsync(hwnd, SW_SHOW);
        }
        force_foreground(hwnd);
    }
}
