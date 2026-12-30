// SPDX-License-Identifier: GPL-3.0-or-later
//! Windows process identity and profile storage.
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]

mod permissions;
mod publication;
mod space;
#[cfg(feature = "lab")]
pub use permissions::check_private as lab_require_private;
pub use permissions::{require_local_drive, require_private};
pub use publication::publish_stage;
pub use space::available_space;

use windows_sys::{Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID, core::w};

/// Set the taskbar identity once before creating any window. Keep the value
/// in sync with the Start menu shortcut.
///
/// # Errors
///
/// Returns the unmodified failing HRESULT from Shell32.
pub fn set_identity() -> Result<(), i32> {
    // SAFETY: w! supplies static, NUL-terminated UTF-16. The process-local
    // setter takes a read-only string, with no user input or mutable alias.
    let result =
        unsafe { SetCurrentProcessExplicitAppUserModelID(w!("io.github.folzy1092.Oblique")) };
    if result < 0 { Err(result) } else { Ok(()) }
}

/// Remove a newly created empty file through the original handle if a
/// permission check rejected it. Do not follow or re-resolve its pathname.
/// The caller opens a fresh file using CREATE_NEW and DELETE access.
pub fn discard_empty_stage(file: std::fs::File) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
    };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() != 0 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: the owned file and fixed-layout input remain live for this
    // synchronous call. Disposition affects only the supplied file handle.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&raw const info).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::{
        System::Com::CoTaskMemFree, UI::Shell::GetCurrentProcessExplicitAppUserModelID,
    };

    #[test]
    fn shell_reports_oblique_for_this_test_process() {
        set_identity().expect("set process identity");
        let mut id = std::ptr::null_mut();
        // SAFETY: id is a writable out-pointer. On success the Shell returns
        // a task-allocated, NUL-terminated wide string owned by this caller.
        let status = unsafe { GetCurrentProcessExplicitAppUserModelID(&mut id) };
        assert!(status >= 0 && !id.is_null());
        let mut matches = true;
        for (i, expected) in "io.github.folzy1092.Oblique\0".encode_utf16().enumerate() {
            // SAFETY: stop at the first mismatch, including an early NUL.
            if unsafe { *id.add(i) } != expected {
                matches = false;
                break;
            }
        }
        // SAFETY: release the allocation returned above exactly once.
        unsafe { CoTaskMemFree(id.cast()) };
        assert!(matches);
    }
}
