// SPDX-License-Identifier: GPL-3.0-or-later
//! A computer without a taskbar or a notification service must pass these
//! too: they start and end everything, but do not expect to see anything.
use super::*;
use crate::only_copy::{OnlyCopy, Start, only_copy};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, IsWindowVisible};

const PATIENCE: Duration = Duration::from_secs(20);

fn logo() -> Picture {
    Picture {
        size: 128,
        rgba: [10, 20, 30, 255].repeat(128 * 128),
    }
}

fn window(name: &str) -> Option<HWND> {
    // SAFETY: both strings live through the call.
    unsafe { FindWindowW(CLASS, &HSTRING::from(name)) }.ok()
}

/// A slow notification service may outlast the wait of the program.
fn gone(name: &str) -> bool {
    let start = Instant::now();
    while window(name).is_some() {
        if start.elapsed() > PATIENCE {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

fn first(name: &str) -> OnlyCopy {
    match only_copy(name, Duration::ZERO) {
        Start::First(copy) => copy,
        _ => panic!("{name} is new"),
    }
}

#[test]
fn a_second_start_calls_the_hidden_window_and_the_end_removes_it() {
    let name = format!("Oblique-desktop-{}", std::process::id());
    let copy = first(&name);
    let (woken, wakes) = mpsc::channel();
    let wake = move || {
        let _ = woken.send(());
    };
    let desktop = Desktop::start(&name, None, logo(), wake).unwrap();
    let hidden = window(&name).unwrap();
    // SAFETY: takes a handle and returns a number.
    assert!(!unsafe { IsWindowVisible(hidden) }.as_bool());
    assert!(matches!(only_copy(&name, Duration::ZERO), Start::Shown));
    wakes.recv_timeout(PATIENCE).unwrap();
    assert_eq!(desktop.events().collect::<Vec<_>>(), [Event::Come]);
    // While the program ends, the second start has to wait for that.
    desktop.ending(true);
    assert!(matches!(only_copy(&name, Duration::ZERO), Start::Silent));
    desktop.ending(false);
    assert!(matches!(only_copy(&name, Duration::ZERO), Start::Shown));
    wakes.recv_timeout(PATIENCE).unwrap();
    assert_eq!(desktop.events().collect::<Vec<_>>(), [Event::Come]);
    // Another program cannot take the icon away, only ask to end.
    post(hidden, wm::WM_CLOSE);
    wakes.recv_timeout(PATIENCE).unwrap();
    assert_eq!(desktop.events().collect::<Vec<_>>(), [Event::Close]);
    assert!(window(&name).is_some());
    drop(desktop);
    assert!(gone(&name));
    drop(copy);
    first(&name);
}

#[test]
fn every_order_is_accepted_without_a_shell() {
    let name = format!("Oblique-orders-{}", std::process::id());
    // The number needs a window. This one has no button in the taskbar.
    let other = Desktop::start(&format!("{name}-main"), None, logo(), || ()).unwrap();
    let desktop = Desktop::start(&name, Some(other.window), logo(), || ()).unwrap();
    for (unread, popup) in [(1, true), (120, false), (0, true)] {
        desktop.show(Toast {
            key: 1,
            turn: 1,
            title: "Анна & <Борис>".into(),
            text: "Синтетическое сообщение".into(),
            more: Some("Новых сообщений: 2".into()),
            popup,
            sound: false,
            expires: popup.then_some(60),
            sent: Some("2026-12-31T10:00:00Z".into()),
        });
        desktop.look(Look {
            tip: "Oblique".into(),
            menu: vec![],
            unread,
            muted: false,
            cut: !popup,
        });
    }
    desktop.balloon("Oblique", "Проверка");
    desktop.remove(1);
    desktop.clear();
    // Whatever this computer has, asking for it works.
    let _ = (desktop.tray(), desktop.toasts());
    drop(desktop);
    assert!(gone(&name));
}

#[test]
fn icons_of_every_scale_can_be_made() {
    for size in [16, 17, 20, 24, 32, 40, 48, 64] {
        Icon::new(&logo().tray(size, true, false, true)).unwrap();
        Icon::new(&Picture::number(size, 99, true)).unwrap();
    }
    assert!((16..=256).contains(&small()));
}

#[test]
fn a_long_text_is_cut_between_letters() {
    let mut field = [7; 8];
    fill(&mut field, "Привет");
    assert_eq!(String::from_utf16_lossy(&field), "Привет\0\0");
    fill(&mut field, "abcdef😀");
    assert_eq!(String::from_utf16_lossy(&field), "abcdef\0\0");
    fill(&mut field, "abcdefghij");
    assert_eq!(String::from_utf16_lossy(&field), "abcdefg\0");
}

#[test]
fn a_window_which_nobody_can_see_is_not_in_front() {
    let name = format!("Oblique-order-{}", std::process::id());
    let desktop = Desktop::start(&name, None, logo(), || ()).unwrap();
    assert!(!order::in_front(window(&name).unwrap()));
    assert!(!order::in_front(HWND::default()));
    drop(desktop);
}

#[test]
fn the_lock_of_windows_is_told() {
    let name = format!("Oblique-lock-{}", std::process::id());
    let (woken, wakes) = mpsc::channel();
    let wake = move || {
        let _ = woken.send(());
    };
    let desktop = Desktop::start(&name, None, logo(), wake).unwrap();
    let hidden = window(&name).unwrap();
    for (code, on) in [
        (wm::WTS_SESSION_LOCK, true),
        (wm::WTS_SESSION_UNLOCK, false),
    ] {
        let code = WPARAM(code as usize);
        // SAFETY: a message without pointers to our own window.
        unsafe { wm::PostMessageW(Some(hidden), wm::WM_WTSSESSION_CHANGE, code, LPARAM(0)) }
            .unwrap();
        wakes.recv_timeout(PATIENCE).unwrap();
        assert_eq!(desktop.events().collect::<Vec<_>>(), [Event::Locked(on)]);
    }
}
