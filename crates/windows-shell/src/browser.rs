// SPDX-License-Identifier: GPL-3.0-or-later
//! Hand an address to the program which the person has chosen for it.
use std::{io, ptr};
use windows_sys::{
    Win32::{
        System::Com::{
            COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
        },
        UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    },
    core::w,
};

/// Open a page or a new e-mail. Call it on a thread of its own, which has no
/// other work: the shell can load extensions and wait for them.
///
/// # Errors
///
/// Refuse anything but an encoded `http:`, `https:` or `mailto:` address. The
/// shell would start a program or a document with the same call. Also return
/// the code of a failed call.
pub fn open_address(address: &str) -> io::Result<()> {
    if !allowed(address) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let file: Vec<u16> = address.encode_utf16().chain([0]).collect();
    // SAFETY: no reserved argument. The matching CoUninitialize is below.
    let com = unsafe {
        CoInitializeEx(
            ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    // SAFETY: the static verb and the live address are NUL-terminated UTF-16.
    // There is no owner window, argument or folder. The call keeps no pointer.
    let result = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            w!("open"),
            file.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    if com >= 0 {
        // SAFETY: this thread has made the successful call above.
        unsafe { CoUninitialize() };
    }
    // Only a value above 32 is a success. The others are old error codes.
    if result > 32 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(result as i32))
    }
}

fn allowed(address: &str) -> bool {
    let scheme = ["http://", "https://", "mailto:"]
        .iter()
        .any(|scheme| address.starts_with(scheme));
    scheme
        && address
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_encoded_address_reaches_the_shell() {
        for good in [
            "https://example.org/%D0%BF?a=b&c=%22#d",
            "http://example.org/",
            "mailto:a@example.org",
        ] {
            assert!(allowed(good), "{good}");
        }
        for bad in [
            "",
            "calc.exe",
            "C:\\Windows\\System32\\calc.exe",
            "\\\\server\\share\\run.exe",
            "file:///C:/Windows/System32/calc.exe",
            "HTTPS://example.org/",
            "https://example.org/a b",
            "https://example.org/\"--x",
            "https://example.org/\\x",
            "https://example.org/\0",
            "https://example.org/путь",
            "javascript:alert(1)",
        ] {
            assert!(!allowed(bad), "{bad}");
            assert!(open_address(bad).is_err());
        }
    }
}
