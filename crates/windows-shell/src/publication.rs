// SPDX-License-Identifier: GPL-3.0-or-later
//! Publish one new file in its current directory, preserving any existing
//! destination. A two-step link/unlink can strand a multiply linked profile.

use std::{ffi::OsStr, fs::File, io, mem::offset_of, os::windows::io::AsRawHandle, ptr::null_mut};
use windows_sys::{
    Wdk::Storage::FileSystem::{
        FILE_RENAME_INFORMATION, FileRenameInformation, NtSetInformationFile,
    },
    Win32::{
        Foundation::{HANDLE, RtlNtStatusToDosError, STATUS_SUCCESS},
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
            GetFileInformationByHandle,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};

// FILE_RENAME_INFORMATION ends in a variable-length array. Keep a bounded,
// aligned buffer for a single NTFS component, including any UTF-16 pairs.
#[repr(C)]
struct Rename {
    flags: u32,
    root: HANDLE,
    bytes: u32,
    name: [u16; 256],
}

const _: () = {
    assert!(offset_of!(Rename, flags) == offset_of!(FILE_RENAME_INFORMATION, Anonymous));
    assert!(offset_of!(Rename, root) == offset_of!(FILE_RENAME_INFORMATION, RootDirectory));
    assert!(offset_of!(Rename, bytes) == offset_of!(FILE_RENAME_INFORMATION, FileNameLength));
    assert!(offset_of!(Rename, name) == offset_of!(FILE_RENAME_INFORMATION, FileName));
};

impl Rename {
    fn new(target: &OsStr) -> io::Result<Self> {
        let invalid = io::ErrorKind::InvalidInput;
        let target = target.to_str().ok_or(invalid)?;
        if target.is_empty()
            || target.contains(['/', '\\', ':'])
            || target.ends_with([' ', '.'])
            || target.chars().any(char::is_control)
        {
            return Err(invalid.into());
        }
        let mut request = Self {
            // ReplaceIfExists = FALSE. A simple name and NULL root mean
            // rename inside the source handle's directory in the NT API.
            flags: 0,
            root: null_mut(),
            bytes: 0,
            name: [0; 256],
        };
        for (index, unit) in target.encode_utf16().enumerate() {
            if index >= 255 {
                return Err(invalid.into());
            }
            request.name[index] = unit;
            request.bytes += 2;
        }
        Ok(request)
    }
}

/// Rename a newly created, synced, private stage without opening another
/// path. Callers request DELETE access only on their CREATE_NEW stage.
///
/// # Errors
///
/// Reject non-component names, unsafe permissions and OS failures including
/// an existing target. The destination is never replaced.
pub fn publish_stage(file: &File, target: &OsStr) -> io::Result<()> {
    let request = Rename::new(target)?;
    crate::require_private(file)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the borrowed file is live and info receives the fixed-size result.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &raw mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.nNumberOfLinks != 1
        || info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut outcome = IO_STATUS_BLOCK::default();
    let size = (offset_of!(Rename, name) + request.bytes as usize)
        .max(size_of::<FILE_RENAME_INFORMATION>());
    // SAFETY: FileRenameInformation is a synchronous metadata operation.
    // The live handle, writable status block and C-layout input (including
    // exactly the specified number of name bytes) outlive the call.
    let status = unsafe {
        NtSetInformationFile(
            file.as_raw_handle(),
            &raw mut outcome,
            (&raw const request).cast(),
            size as u32,
            FileRenameInformation,
        )
    };
    if status != STATUS_SUCCESS {
        // SAFETY: this function accepts any NT status code by value.
        let code = unsafe { RtlNtStatusToDosError(status) };
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_one_bounded_utf16_component() {
        for name in [
            "",
            ".",
            "..",
            "..\\name",
            "a/b",
            "name:stream",
            "file.",
            "file ",
            "a\0b",
        ] {
            assert!(Rename::new(OsStr::new(name)).is_err());
        }
        assert!(Rename::new(OsStr::new(&"🟡".repeat(128))).is_err());
        let request = Rename::new(OsStr::new(&format!("{}x", "🟡".repeat(127)))).unwrap();
        assert_eq!(request.bytes, 510);
        assert_eq!(request.name[255], 0);
        assert_eq!(request.flags, 0);
        assert!(request.root.is_null());
    }
}
