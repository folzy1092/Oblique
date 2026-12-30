// SPDX-License-Identifier: GPL-3.0-or-later
use std::{
    fs::File,
    mem::{offset_of, size_of},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{GENERIC_READ, HANDLE, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{
        FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO, FILE_ID_INFO,
        FILE_INFO_BY_HANDLE_CLASS, FILE_NAME_OPENED, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_STANDARD_INFO, FileBasicInfo, FileIdInfo, FileStandardInfo, GetDriveTypeW,
        GetFileInformationByHandleEx, GetFinalPathNameByHandleW, GetVolumeInformationByHandleW,
        ReOpenFile, VOLUME_NAME_GUID,
    },
    System::{
        IO::DeviceIoControl,
        Ioctl::{FSCTL_READ_FILE_USN_DATA, READ_FILE_USN_DATA, USN_RECORD_V2},
        WindowsProgramming::DRIVE_FIXED,
    },
};

/// Session-local comparison of an ordinary fixed NTFS file while writes
/// are excluded. This is not a content hash: privileged journal resets,
/// raw-volume changes and unobservable remounts are outside the contract.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct MediaFileVersion {
    volume: u64,
    file_id: [u8; 16],
    size: u64,
    last_write: i64,
    change_time: i64,
    usn: i64,
}

/// A short-lived version snapshot on the same filesystem object as the
/// caller's already validated handle.
pub struct MediaFileRead {
    guard: OwnedHandle,
    version: MediaFileVersion,
}

// These fixed stage names and OS error numbers are diagnostic-only; never
// expose an identity, timestamp, USN, path, or contents of a selected file.
type CapabilityError = (&'static str, Option<i32>);
type CapabilityResult<T> = Result<T, CapabilityError>;

fn system_error(stage: &'static str) -> CapabilityError {
    (stage, std::io::Error::last_os_error().raw_os_error())
}

impl MediaFileRead {
    /// Return no version if the filesystem or sharing mode cannot establish
    /// one. In particular, timestamps alone miss writable mapped updates.
    pub fn open(file: &File, size: u64) -> Option<Self> {
        Self::try_open(file, size).ok()
    }

    fn try_open(file: &File, size: u64) -> CapabilityResult<Self> {
        // SAFETY: the borrowed input is open. Reopen asks for read access to
        // that very object and does not resolve its name again.
        let handle = unsafe {
            ReOpenFile(
                file.as_raw_handle(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_DELETE,
                0,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(system_error("reopen"));
        }
        // SAFETY: success returned a newly owned handle.
        let guard = unsafe { OwnedHandle::from_raw_handle(handle) };
        let version = snapshot(handle, size)?;
        Ok(Self { guard, version })
    }

    pub fn version(&self) -> MediaFileVersion {
        self.version
    }

    /// Recheck the exact, still-open deny-write handle, never reacquire it.
    pub fn stable(&self) -> bool {
        self.stable_result().is_ok()
    }

    fn stable_result(&self) -> CapabilityResult<()> {
        let version = snapshot(self.guard.as_raw_handle(), self.version.size)?;
        if version != self.version {
            return Err(("post_changed", None));
        }
        Ok(())
    }
}

fn fixed_volume(handle: HANDLE) -> CapabilityResult<()> {
    // Resolve only the volume root from this already open file; no user path,
    // sibling file, volume handle, raw device access or elevation is needed.
    let mut name = [0u16; 4224];
    // SAFETY: handle is live and name is the entire bounded output buffer.
    let len = unsafe {
        GetFinalPathNameByHandleW(
            handle,
            name.as_mut_ptr(),
            name.len() as u32,
            VOLUME_NAME_GUID | FILE_NAME_OPENED,
        )
    } as usize;
    if len == 0 {
        return Err(system_error("guid_query"));
    }
    if len >= name.len() {
        return Err(("guid_shape", None));
    }
    let prefix = br"\\?\Volume{".map(u16::from);
    let Some(guid) = name[..len].strip_prefix(&prefix) else {
        return Err(("guid_shape", None));
    };
    if guid.len() < 38
        || guid[36] != u16::from(b'}')
        || guid[37] != u16::from(b'\\')
        || !guid[..36].iter().enumerate().all(|(i, &c)| {
            let Ok(c) = u8::try_from(c) else { return false };
            if matches!(i, 8 | 13 | 18 | 23) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
    {
        return Err(("guid_shape", None));
    }
    let root_end = prefix.len() + 38;
    name[root_end] = 0;
    // SAFETY: the volume GUID root ends at a NUL in the stack allocation.
    if unsafe { GetDriveTypeW(name.as_ptr()) } != DRIVE_FIXED {
        return Err(("drive", None));
    }
    Ok(())
}

fn snapshot(handle: HANDLE, size: u64) -> CapabilityResult<MediaFileVersion> {
    let mut fs = [0u16; 16];
    // SAFETY: handle is live and fs is the entire bounded output buffer.
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            handle,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            fs.as_mut_ptr(),
            fs.len() as u32,
        )
    };
    if ok == 0 {
        return Err(system_error("volume_query"));
    }
    if fs[..5] != b"NTFS\0".map(u16::from) {
        return Err(("non_ntfs", None));
    }
    fixed_volume(handle)?;
    let mut id = FILE_ID_INFO::default();
    let mut basic = FILE_BASIC_INFO::default();
    let mut standard = FILE_STANDARD_INFO::default();
    // SAFETY: each information class matches its C-layout output type.
    unsafe {
        query(handle, FileIdInfo, &mut id, "id_query")?;
        query(handle, FileBasicInfo, &mut basic, "basic_query")?;
        query(handle, FileStandardInfo, &mut standard, "standard_query")?;
    }
    if standard.Directory
        || standard.DeletePending
        || standard.NumberOfLinks != 1
        || basic.FileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_OFFLINE) != 0
    {
        return Err(("attrs", None));
    }
    if u64::try_from(standard.EndOfFile).ok() != Some(size) {
        return Err(("size", None));
    }
    if basic.LastWriteTime <= 0 || basic.ChangeTime <= 0 {
        return Err(("stamps", None));
    }
    if id.VolumeSerialNumber == 0 || id.FileId.Identifier == [0; 16] {
        return Err(("id_shape", None));
    }
    Ok(MediaFileVersion {
        volume: id.VolumeSerialNumber,
        file_id: id.FileId.Identifier,
        size,
        last_write: basic.LastWriteTime,
        change_time: basic.ChangeTime,
        usn: file_usn(handle, &id.FileId.Identifier)?,
    })
}

// SAFETY: the caller holds handle open and supplies the class for output's C ABI type.
unsafe fn query<T>(
    handle: HANDLE,
    class: FILE_INFO_BY_HANDLE_CLASS,
    output: &mut T,
    stage: &'static str,
) -> CapabilityResult<()> {
    if unsafe {
        GetFileInformationByHandleEx(
            handle,
            class,
            (output as *mut T).cast(),
            size_of::<T>() as u32,
        )
    } == 0
    {
        return Err(system_error(stage));
    }
    Ok(())
}

fn file_usn(handle: HANDLE, file_id: &[u8; 16]) -> CapabilityResult<i64> {
    #[repr(C)]
    struct UsnBuffer {
        record: USN_RECORD_V2,
        name_tail: [u16; 255],
    }
    let request = READ_FILE_USN_DATA {
        MinMajorVersion: 2,
        MaxMajorVersion: 2,
    };
    let mut output = UsnBuffer {
        record: USN_RECORD_V2::default(),
        name_tail: [0; 255],
    };
    let mut bytes = 0;
    // SAFETY: the caller owns the live file handle. The request, aligned
    // output and byte count live through the synchronous query.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_READ_FILE_USN_DATA,
            (&raw const request).cast(),
            size_of::<READ_FILE_USN_DATA>() as u32,
            (&raw mut output).cast(),
            size_of::<UsnBuffer>() as u32,
            &mut bytes,
            null_mut(),
        )
    };
    if ok == 0 {
        return Err(system_error("usn_ioctl"));
    }
    let record = output.record;
    let fixed = offset_of!(USN_RECORD_V2, FileName);
    let offset = usize::from(record.FileNameOffset);
    let length = usize::from(record.FileNameLength);
    if bytes as usize > size_of::<UsnBuffer>()
        || record.MajorVersion != 2
        || record.MinorVersion != 0
        || record.RecordLength > bytes
        || (record.RecordLength as usize) < fixed
        || offset < fixed
        || !offset.is_multiple_of(2)
        || !length.is_multiple_of(2)
        || offset + length > record.RecordLength as usize
    {
        return Err(("usn_record", None));
    }
    if record.FileReferenceNumber == 0
        || file_id[..8] != record.FileReferenceNumber.to_le_bytes()
        || file_id[8..] != [0; 8]
    {
        return Err(("usn_frn", None));
    }
    if record.Usn <= 0 {
        return Err(("usn_nonpositive", None));
    }
    Ok(record.Usn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        io::Write,
        path::PathBuf,
        ptr::null,
        time::{SystemTime, UNIX_EPOCH},
    };
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_WRITE, FlushViewOfFile, MEMORY_MAPPED_VIEW_ADDRESS,
        MapViewOfFile, PAGE_READWRITE, UnmapViewOfFile,
    };

    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
    struct View(MEMORY_MAPPED_VIEW_ADDRESS);
    impl Drop for View {
        fn drop(&mut self) {
            // SAFETY: this live view is unmapped exactly once by its owner.
            unsafe { UnmapViewOfFile(self.0) };
        }
    }

    #[test]
    fn native_media_cache_capability() {
        let name = format!(
            "oblique-media-capability-{}-{}.tmp",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let path = std::env::temp_dir().join(name);
        let mut writer = File::options()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        let _cleanup = Temp(path.clone());
        writer.write_all(&[1; 4096]).unwrap();
        writer.sync_all().unwrap();
        drop(writer);
        let read = File::open(&path).unwrap();
        match MediaFileRead::try_open(&read, 4096).and_then(|guard| guard.stable_result()) {
            Ok(()) => eprintln!("MEDIA_CACHE_CAPABILITY stage=ok os_error=none"),
            Err((stage, error)) => {
                let error = error.map_or_else(|| "none".into(), |code| code.to_string());
                eprintln!("MEDIA_CACHE_CAPABILITY stage={stage} os_error={error}");
            }
        }
        // This is a diagnostic only. The separate paired Release proof still
        // requires a real hit and fails when the capability is unavailable.
    }

    #[test]
    fn live_guard_blocks_writers_and_writable_mappings_invalidate_version() {
        let name = format!(
            "oblique-media-version-{}-{}.tmp",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let path = std::env::temp_dir().join(name);
        let mut writer = File::options()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        let _cleanup = Temp(path.clone());
        writer.write_all(&[1; 4096]).unwrap();
        writer.sync_all().unwrap();
        drop(writer);
        let mtime = fs::metadata(&path).unwrap().modified().unwrap();
        let read = File::open(&path).unwrap();
        let Some(guard) = MediaFileRead::open(&read, 4096) else {
            eprintln!(
                "media cache unsupported: fixed NTFS/USN capability unavailable; fallback only"
            );
            return;
        };
        assert!(guard.stable());
        let previous = guard.version();
        assert!(
            File::options().write(true).open(&path).is_err(),
            "guard failed to deny new writer"
        );
        drop(guard);
        let writer = File::options().read(true).write(true).open(&path).unwrap();
        assert!(
            MediaFileRead::open(&read, 4096).is_none(),
            "live writer accepted"
        );
        // SAFETY: writer is live, 4096-byte nonempty test file; the mapping
        // is private to this test and closed by its newly owned handle.
        let mapping = unsafe {
            CreateFileMappingW(writer.as_raw_handle(), null(), PAGE_READWRITE, 0, 0, null())
        };
        assert!(!mapping.is_null());
        // SAFETY: non-null mapping handle returned by CreateFileMappingW.
        let mapping = unsafe { OwnedHandle::from_raw_handle(mapping) };
        // SAFETY: live writable mapping, view length within the file.
        let view = unsafe { MapViewOfFile(mapping.as_raw_handle(), FILE_MAP_WRITE, 0, 0, 4096) };
        assert!(!view.Value.is_null());
        let view = View(view);
        // Keep only the writable mapped view alive, not the original writer.
        drop(mapping);
        drop(writer);
        assert!(
            MediaFileRead::open(&read, 4096).is_none(),
            "active writable mapping accepted"
        );
        // SAFETY: the test owns this one writable 4096-byte mapped view.
        unsafe {
            view.0.Value.cast::<u8>().write(2);
            assert_ne!(FlushViewOfFile(view.0.Value, 4096), 0);
        }
        drop(view);
        let writer = File::options().write(true).open(&path).unwrap();
        writer.set_modified(mtime).unwrap();
        drop(writer);
        let after = MediaFileRead::open(&read, 4096);
        if let Some(after) = after {
            assert!(
                after.version() != previous,
                "same-size mapped edit and restored mtime reused stale version"
            );
        }
    }
}
