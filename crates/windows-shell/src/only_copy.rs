// SPDX-License-Identifier: GPL-3.0-or-later
//! One running copy for each profile. A second start brings the first window
//! up instead of failing at the locked storage.
use crate::desktop::{CLASS, COME};
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::Path;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, LPARAM, WPARAM};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId, SMTO_ABORTIFHUNG,
    SendMessageTimeoutW,
};
use windows::core::HSTRING;

pub enum Start {
    /// Keep it until the profile is closed.
    First(OnlyCopy),
    /// The running copy comes to the front.
    Shown,
    /// It neither ends nor answers.
    Silent,
}

pub struct OnlyCopy {
    /// Absent if Windows refused it. That is no reason not to start.
    _mutex: Option<OwnedHandle>,
}

/// The same for every spelling Windows treats as one path. It names objects
/// which other programs can see, so it does not contain the path.
pub fn copy_name(root: &Path) -> String {
    let path = root.to_string_lossy().to_lowercase().replace('/', "\\");
    // FNV-1a. A collision would only join two profiles of one person.
    let hash = path
        .trim_end_matches('\\')
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    format!("Oblique-{hash:016x}")
}

/// A copy which is just closing needs time, so ask again for that long.
pub fn only_copy(name: &str, patience: Duration) -> Start {
    let until = Instant::now() + patience;
    loop {
        if let Some(first) = claim(name) {
            return Start::First(first);
        }
        if ask(name) {
            return Start::Shown;
        }
        if Instant::now() >= until {
            return Start::Silent;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn claim(name: &str) -> Option<OnlyCopy> {
    let name = HSTRING::from(format!("Local\\{name}"));
    // SAFETY: the string lives through the call, and no attributes are given.
    // The new handle is ours alone. Nothing in between changes the last error,
    // which tells a new object from an existing one.
    let (mutex, exists) = unsafe {
        let mutex = CreateMutexW(None, false, &name);
        let exists = GetLastError() == ERROR_ALREADY_EXISTS;
        (
            mutex.ok().map(|m| OwnedHandle::from_raw_handle(m.0)),
            exists,
        )
    };
    (mutex.is_none() || !exists).then_some(OnlyCopy { _mutex: mutex })
}

fn ask(name: &str) -> bool {
    // SAFETY: the strings and both results live through the calls. The window
    // can vanish or hang at any time: then the calls fail, the last one after
    // two seconds. Its message carries no pointer.
    unsafe {
        let Ok(window) = FindWindowW(CLASS, &HSTRING::from(name)) else {
            return false;
        };
        let mut process = 0;
        GetWindowThreadProcessId(window, Some(&mut process));
        // Only the program which the person has just started may pass this on.
        let _ = AllowSetForegroundWindow(process);
        let mut answer = 0;
        let nothing = (WPARAM(0), LPARAM(0));
        SendMessageTimeoutW(
            window,
            COME,
            nothing.0,
            nothing.1,
            SMTO_ABORTIFHUNG,
            2000,
            Some(&mut answer),
        );
        answer == 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_has_one_name_however_it_is_written() {
        let name = copy_name(Path::new(r"C:\Users\Synthetic\Oblique"));
        for same in [r"c:\users\synthetic\oblique\", "C:/Users/Synthetic/Oblique"] {
            assert_eq!(copy_name(Path::new(same)), name);
        }
        assert_ne!(copy_name(Path::new(r"C:\Users\Synthetic\Other")), name);
        assert!(!name.contains("Synthetic"));
    }

    #[test]
    fn a_second_copy_waits_for_the_first_to_end() {
        let name = format!("Oblique-test-{}", std::process::id());
        let soon = Duration::from_millis(50);
        let Start::First(first) = only_copy(&name, soon) else {
            panic!("the name is new");
        };
        // The first has no window to answer with.
        assert!(matches!(only_copy(&name, soon), Start::Silent));
        let end = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(first);
        });
        let patient = only_copy(&name, Duration::from_secs(20));
        assert!(matches!(patient, Start::First(_)));
        end.join().unwrap();
    }
}
