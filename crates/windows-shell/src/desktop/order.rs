// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether a window lies in front of all others. A press on the tray icon has
//! taken the focus away by then, and with the icon behind the arrow of the
//! taskbar that was a press ago. The order of the windows is still the same.
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::UI::WindowsAndMessaging as wm;

/// More windows than anybody has. The order can change during the walk.
const LIMIT: usize = 10_000;

pub(super) fn in_front(main: HWND) -> bool {
    if !on_screen(main) {
        return false;
    }
    // SAFETY: both functions take and return only handles. One of a window
    // which has gone in the meantime is an error.
    let mut next = unsafe { wm::GetTopWindow(None) };
    for _ in 0..LIMIT {
        let Ok(window) = next else {
            return false;
        };
        if window == main {
            return true;
        }
        if covers(window) {
            return false;
        }
        next = unsafe { wm::GetWindow(window, wm::GW_HWNDNEXT) };
    }
    false
}

/// An ordinary window of another program. The taskbar and its arrow always
/// stay on top, like the small windows of other tools.
fn covers(window: HWND) -> bool {
    let aside = wm::WS_EX_TOPMOST | wm::WS_EX_TOOLWINDOW | wm::WS_EX_NOACTIVATE;
    let mut process = 0;
    // SAFETY: the number of the process is written during the call.
    let style = unsafe {
        wm::GetWindowThreadProcessId(window, Some(&mut process));
        wm::GetWindowLongPtrW(window, wm::GWL_EXSTYLE)
    };
    style as u32 & aside.0 == 0 && process != std::process::id() && on_screen(window)
}

fn on_screen(window: HWND) -> bool {
    // On another virtual desktop, or an app which Windows has put to sleep.
    let mut cloaked = 0_u32;
    // SAFETY: the pointer and the size are those of the number, which lives
    // through the call. The other two take only a handle.
    unsafe {
        let size = size_of_val(&cloaked) as u32;
        let _ = DwmGetWindowAttribute(window, DWMWA_CLOAKED, (&raw mut cloaked).cast(), size);
        cloaked == 0 && wm::IsWindowVisible(window).as_bool() && !wm::IsIconic(window).as_bool()
    }
}
