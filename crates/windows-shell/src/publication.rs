// SPDX-License-Identifier: GPL-3.0-or-later
//! Publish one new file in its current directory, preserving any existing
//! destination. A two-step link/unlink can strand a multiply linked profile.

use std::{
    ffi::OsStr,
    fs::File,
    io,
    mem::offset_of,
    os::windows::{ffi::OsStrExt, io::AsRawHandle},
    path::Path,
    ptr::null_mut,
};
use windows_sys::{
    Wdk::Storage::FileSystem::{
        FILE_RENAME_INFORMATION, FileRenameInformation, NtSetInformationFile,
    },
    Win32::{
        Foundation::{HANDLE, RtlNtStatusToDosError, STATUS_SUCCESS},
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
            GetFileInformationByHandle, MOVEFILE_WRITE_THROUGH, MoveFileExW,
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
    single(
        file,
        FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT,
    )?;
    rename(file, &request)
}

/// The same for a folder which the person has chosen. It can be shared, on a
/// network drive or in a cloud, whose files are reparse points.
///
/// # Errors
///
/// As above, without the check of permissions.
pub fn publish_new(file: &File, target: &OsStr) -> io::Result<()> {
    let request = Rename::new(target)?;
    single(file, FILE_ATTRIBUTE_DIRECTORY)?;
    rename(file, &request)
}

/// The second choice for a drive which cannot rename by a handle. The file has
/// to be closed, so somebody could exchange it before.
///
/// # Errors
///
/// The code of the failed call, including for an existing target.
pub fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    if [from, to]
        .iter()
        .any(|path| path.as_os_str().as_encoded_bytes().contains(&0))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let wide = |path: &Path| -> Vec<u16> { path.as_os_str().encode_wide().chain([0]).collect() };
    let (from, to) = (wide(from), wide(to));
    // SAFETY: both NUL-terminated paths outlive the call. With this flag alone
    // it neither replaces a file nor copies one to another volume.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Volume and index of an open file with a single name.
///
/// # Errors
///
/// Refuse a folder and a file with several names.
pub fn file_index(file: &File) -> io::Result<(u64, u64)> {
    let info = single(file, FILE_ATTRIBUTE_DIRECTORY)?;
    let index = u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow);
    Ok((info.dwVolumeSerialNumber.into(), index))
}

fn single(file: &File, refused: u32) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the borrowed file is live and info receives the fixed-size result.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &raw mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.nNumberOfLinks != 1 || info.dwFileAttributes & refused != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(info)
}

fn rename(file: &File, request: &Rename) -> io::Result<()> {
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
            (&raw const *request).cast(),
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

    #[test]
    fn a_new_name_replaces_nothing_and_a_linked_file_gets_none() {
        use std::os::windows::fs::OpenOptionsExt;
        let folder = std::env::temp_dir().join(format!("oblique-new-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
        let [part, taken, other] = ["part", "taken", "other"].map(|name| folder.join(name));
        std::fs::write(&taken, "mine").unwrap();
        let mut options = File::options();
        // GENERIC_READ | DELETE
        let options = options
            .write(true)
            .create_new(true)
            .access_mode(0x8001_0000);
        let file = options.open(&part).unwrap();
        let index = file_index(&file).unwrap();
        assert_ne!(index.1, 0);
        let error = publish_new(&file, OsStr::new("taken")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert!(publish_new(&file, OsStr::new("..\\up")).is_err());
        std::fs::hard_link(&part, &other).unwrap();
        for error in [
            file_index(&file).unwrap_err(),
            publish_new(&file, OsStr::new("free")).unwrap_err(),
        ] {
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
        std::fs::remove_file(&other).unwrap();
        publish_new(&file, OsStr::new("free")).unwrap();
        assert_eq!(file_index(&file).unwrap(), index);
        drop(file);
        let free = folder.join("free");
        let error = move_new(&free, &taken).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        move_new(&free, &part).unwrap();
        assert!(part.exists() && !free.exists());
        assert_eq!(std::fs::read(&taken).unwrap(), b"mine");
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
