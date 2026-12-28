use std::thread::sleep;
use std::time::Duration;

use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VIRTUAL_KEY,
    VK_CONTROL, VK_V,
};

use crate::winutil::hwnd_from_raw;

pub fn restore_focus_soon(target_raw: isize) {
    if target_raw == 0 {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("rustyclip-restore-focus".to_string())
        .spawn(move || {
            sleep(Duration::from_millis(25));
            crate::winutil::force_foreground(hwnd_from_raw(target_raw));
        });
    if let Err(e) = spawned {
        crate::platform::log_line(&format!("failed to start focus restore thread: {e}"));
    }
}

pub fn paste_into(target_raw: isize) {
    let spawned = std::thread::Builder::new()
        .name("rustyclip-paste".to_string())
        .spawn(move || {
            // Let the egui window process the off-screen move first, then hand the
            // foreground back to the app the user was working in.
            sleep(Duration::from_millis(25));
            if target_raw != 0 {
                let target = hwnd_from_raw(target_raw);
                crate::winutil::force_foreground(target);
                // SetForegroundWindow completes asynchronously; wait until the target
                // really is the foreground window before typing into it.
                for _ in 0..40 {
                    if crate::winutil::hwnd_raw(crate::winutil::foreground_hwnd()) == target_raw {
                        break;
                    }
                    sleep(Duration::from_millis(10));
                }
                sleep(Duration::from_millis(15));
            }
            send_ctrl_v();
        });
    if let Err(e) = spawned {
        crate::platform::log_line(&format!("failed to start paste thread: {e}"));
    }
}

fn key_input(vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send_ctrl_v() {
    let inputs = [
        key_input(VK_CONTROL, KEYBD_EVENT_FLAGS(0)),
        key_input(VK_V, KEYBD_EVENT_FLAGS(0)),
        key_input(VK_V, KEYEVENTF_KEYUP),
        key_input(VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}
