// SPDX-License-Identifier: GPL-3.0-or-later
//! Ask the destination volume for its free space and its abilities without
//! resolving another path.

use std::{
    io,
    os::windows::io::{AsHandle, AsRawHandle},
    ptr::null_mut,
};
use windows_sys::{
    Wdk::{
        Storage::FileSystem::{FileFsFullSizeInformation, NtQueryVolumeInformationFile},
        System::SystemServices::FILE_FS_FULL_SIZE_INFORMATION,
    },
    Win32::{
        Foundation::{RtlNtStatusToDosError, STATUS_SUCCESS},
        Storage::FileSystem::GetVolumeInformationByHandleW,
        System::{IO::IO_STATUS_BLOCK, SystemServices::FILE_NAMED_STREAMS},
    },
};

/// Return bytes available to this caller after applying any disk quota.
/// Pass the directory handle from the local drive and reparse point checks.
/// The [volume query] reports both the caller's allowance and physical free
/// space. A later write or sync can still run out of space.
///
/// [volume query]: https://learn.microsoft.com/windows-hardware/drivers/ddi/ntddk/ns-ntddk-_file_fs_full_size_information
///
/// # Errors
///
/// Reject failed or incomplete queries and invalid allocation unit sizes.
pub fn available_space(dir: &impl AsHandle) -> io::Result<u64> {
    let handle = dir.as_handle();
    let mut outcome = IO_STATUS_BLOCK::default();
    let mut info = FILE_FS_FULL_SIZE_INFORMATION::default();
    let size = size_of::<FILE_FS_FULL_SIZE_INFORMATION>();
    // SAFETY: the borrowed handle and both writable, correctly aligned
    // buffers remain live throughout this synchronous volume query. The
    // information class and buffer size match the fixed-layout WDK type.
    let status = unsafe {
        NtQueryVolumeInformationFile(
            handle.as_raw_handle(),
            &raw mut outcome,
            (&raw mut info).cast(),
            size as u32,
            FileFsFullSizeInformation,
        )
    };
    if status != STATUS_SUCCESS {
        // SAFETY: the status converter takes an NT status code by value.
        let code = unsafe { RtlNtStatusToDosError(status) };
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    if outcome.Information != size {
        return Err(io::ErrorKind::InvalidData.into());
    }
    available_bytes(&info)
}

/// Whether a file on this volume can have a second stream. Linux folders of
/// WSL make an ordinary file of its name instead. Yes if there is no answer.
pub fn has_streams(file: &impl AsHandle) -> bool {
    let (file, mut flags) = (file.as_handle().as_raw_handle(), 0);
    let none = null_mut();
    // SAFETY: borrow a live handle, requesting only the volume flags.
    let ok = unsafe {
        GetVolumeInformationByHandleW(file, none, 0, none.cast(), none.cast(), &mut flags, none, 0)
    };
    ok == 0 || flags & FILE_NAMED_STREAMS != 0
}

fn available_bytes(info: &FILE_FS_FULL_SIZE_INFORMATION) -> io::Result<u64> {
    let invalid = io::ErrorKind::InvalidData;
    let unit = u64::from(info.SectorsPerAllocationUnit) * u64::from(info.BytesPerSector);
    if unit == 0 {
        return Err(invalid.into());
    }
    let units = info
        .CallerAvailableAllocationUnits
        .min(info.ActualAvailableAllocationUnits);
    u64::try_from(units)
        .map_err(|_| invalid)?
        .checked_mul(unit)
        .ok_or_else(|| invalid.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume() -> FILE_FS_FULL_SIZE_INFORMATION {
        FILE_FS_FULL_SIZE_INFORMATION {
            TotalAllocationUnits: 10_000_000,
            CallerAvailableAllocationUnits: 2_000_000,
            ActualAvailableAllocationUnits: 6_000_000,
            SectorsPerAllocationUnit: 8,
            BytesPerSector: 512,
        }
    }

    #[test]
    fn respects_quota_and_volume_limits_in_bytes() {
        let mut info = volume();
        assert_eq!(available_bytes(&info).unwrap(), 8_192_000_000);
        info.ActualAvailableAllocationUnits = 1;
        assert_eq!(available_bytes(&info).unwrap(), 4096);
        info.CallerAvailableAllocationUnits = 0;
        assert_eq!(available_bytes(&info).unwrap(), 0);
    }

    #[test]
    fn invalid_or_overflowing_counts_never_grant_space() {
        let mut info = volume();
        info.CallerAvailableAllocationUnits = -1;
        assert!(available_bytes(&info).is_err());
        info.CallerAvailableAllocationUnits = i64::MAX;
        info.ActualAvailableAllocationUnits = i64::MAX;
        assert!(available_bytes(&info).is_err());
        info = volume();
        info.BytesPerSector = 0;
        assert!(available_bytes(&info).is_err());
    }

    #[test]
    fn failed_volume_query_never_falls_back_to_a_default_drive() {
        // A live thread handle cannot describe a filesystem volume.
        let thread = std::thread::spawn(|| ());
        let result = available_space(&thread);
        // Better one try too many than a file without a mark.
        assert!(has_streams(&thread));
        thread.join().unwrap();
        assert!(result.is_err());
    }
}
