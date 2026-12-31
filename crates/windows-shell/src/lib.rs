// SPDX-License-Identifier: GPL-3.0-or-later
//! Windows process identity, profile storage and the desktop.
#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]

mod autostart;
mod browser;
mod desktop;
mod media_file_version;
mod only_copy;
mod permissions;
mod publication;
mod registration;
mod space;
pub use autostart::{Autostart, autostart, set_autostart};
pub use browser::open_address;
pub use desktop::{Desktop, Event, Item, Look, Picture, Toast, Toasts};
pub use media_file_version::{MediaFileRead, MediaFileVersion};
pub use only_copy::{OnlyCopy, Start, copy_name, only_copy};
#[cfg(feature = "lab")]
pub use permissions::check_private as lab_require_private;
pub use permissions::{require_local_drive, require_private};
pub use publication::{file_index, move_new, publish_new, publish_stage};
pub use registration::register_notifications;
pub use space::{available_space, has_streams};

use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;

/// Keep it in sync with the Start menu shortcut, which gives notifications
/// the name and the icon of the program. `registration` does without it.
const IDENTITY: &str = "io.github.folzy1092.Oblique";

/// The number of a window for `Desktop::start`.
pub fn window_number(window: &impl raw_window_handle::HasWindowHandle) -> Option<isize> {
    match window.window_handle().ok()?.as_raw() {
        raw_window_handle::RawWindowHandle::Win32(window) => Some(window.hwnd.get()),
        _ => None,
    }
}

/// Set the taskbar identity once before creating any window.
///
/// # Errors
///
/// Returns the unmodified failing HRESULT from Shell32.
pub fn set_identity() -> Result<(), i32> {
    let identity = windows::core::HSTRING::from(IDENTITY);
    // SAFETY: the string is NUL-terminated UTF-16 and lives through the call.
    // The process-local setter only reads it.
    let result = unsafe { SetCurrentProcessExplicitAppUserModelID(identity.as_ptr()) };
    if result < 0 { Err(result) } else { Ok(()) }
}

/// Remove a newly created empty file through the original handle if a
/// permission check rejected it. Do not follow or re-resolve its pathname.
/// The caller opens a fresh file using CREATE_NEW and DELETE access.
pub fn discard_empty_stage(file: std::fs::File) -> std::io::Result<()> {
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() != 0 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    discard_handle(file)
}

/// Identify a private profile stage opened without sharing. Retain the full
/// file ID (including on ReFS), volume and creation time across restarts.
pub fn private_stage_id(file: &std::fs::File) -> std::io::Result<[u8; 32]> {
    use std::os::windows::{fs::MetadataExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
    };
    require_private(file)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let mut id = FILE_ID_INFO::default();
    // SAFETY: both calls borrow the live handle and write to the matching
    // fixed-size output structure. Neither retains a pointer.
    unsafe {
        if GetFileInformationByHandle(file.as_raw_handle(), &raw mut info) == 0
            || GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                (&raw mut id).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            ) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
    }
    let created = file.metadata()?.creation_time();
    if info.nNumberOfLinks != 1
        || info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0
        || id.FileId.Identifier == [0; 16]
        || created == 0
    {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut result = [0; 32];
    result[..8].copy_from_slice(&id.VolumeSerialNumber.to_le_bytes());
    result[8..24].copy_from_slice(&id.FileId.Identifier);
    result[24..].copy_from_slice(&created.to_le_bytes());
    Ok(result)
}

/// The caller holds the exclusive creation marker and supplies the identity
/// recorded before the stage received data. Never reopen the checked name.
pub fn discard_private_stage(file: std::fs::File, expected: [u8; 32]) -> std::io::Result<()> {
    if private_stage_id(&file)? != expected {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    discard_handle(file)
}

/// Delete exactly the file which the caller has open with DELETE access.
pub fn discard_handle(file: std::fs::File) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
    };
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
