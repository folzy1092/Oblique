//! redb cannot inspect a dirty database in read-only mode. Repair only an
//! anonymous copy here. The real database remains untouched until unlock.
use crate::{Error, HEADER, Store, random};
use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions, OpenOptionsExt};
use redb::{Builder, DatabaseError, StorageBackend, StorageError, backends::FileBackend};
use std::{fs::File, io, ops::Bound::Unbounded};

pub(super) fn open_error(error: DatabaseError) -> Error {
    match error {
        DatabaseError::Storage(StorageError::Corrupted(_)) | DatabaseError::UpgradeRequired(_) => {
            Error::Corrupt
        }
        DatabaseError::Storage(StorageError::Io(err))
            if matches!(
                err.kind(),
                io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
            ) =>
        {
            Error::Corrupt
        }
        _ => Error::Unavailable,
    }
}

/// Create the scratch file under the already verified profile handle. No
/// decrypted record ever enters it. The OS cleans it up even after a crash.
fn scratch(dir: &Dir) -> Result<File, Error> {
    let name = format!("recover-{:032x}.part", u128::from_le_bytes(random()?));
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .create_new(true)
        .follow(FollowSymlinks::No);
    #[cfg(unix)]
    options.mode(0o600);
    #[cfg(windows)]
    {
        const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
        options
            .share_mode(0)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE);
    }
    let file = dir
        .open_with(&name, &options)
        .map_err(|_| Error::Unavailable)?;
    #[cfg(unix)]
    dir.remove_file(&name).map_err(|_| Error::Unavailable)?;
    #[cfg(windows)]
    oblique_windows_shell::require_private(&file).map_err(|_| Error::Unavailable)?;
    Ok(file.into_std())
}

fn snapshot(dir: &Dir, source: &FileBackend) -> Result<FileBackend, Error> {
    let len = source.len().map_err(|_| Error::Unavailable)?;
    // At most 100 slots with four bounded records and one global record.
    // Allow space for redb's allocation and the preceding transaction.
    if len == 0 || len > 16 * 1024 * 1024 * 1024 {
        return Err(Error::Corrupt);
    }
    let copy = FileBackend::new(scratch(dir)?);
    copy.set_len(len).map_err(|_| Error::Unavailable)?;
    let mut buffer = vec![0; 64 * 1024];
    let mut offset = 0;
    while offset < len {
        let chunk = (len - offset).min(buffer.len() as u64) as usize;
        source
            .read(offset, &mut buffer[..chunk])
            .map_err(|_| Error::Unavailable)?;
        copy.write(offset, &buffer[..chunk])
            .map_err(|_| Error::Unavailable)?;
        offset += chunk as u64;
    }
    if source.len().map_err(|_| Error::Unavailable)? != len {
        return Err(Error::Unavailable);
    }
    Ok(copy)
}

pub(super) fn header(dir: &Dir, file: &File, builder: &Builder) -> Result<Option<Vec<u8>>, Error> {
    let backend = || {
        file.try_clone()
            .map(FileBackend::new)
            .map_err(|_| Error::Unavailable)
    };
    match builder.open_read_only_with_backend(backend()?) {
        Ok(reader) => Store::fetch(&reader, HEADER),
        Err(DatabaseError::RepairAborted) => {
            // Use the same range locks redb uses. A separate flock would
            // leave a race with a writer using native byte-range locks.
            let source = backend()?;
            if !source
                .try_lock_shared_range(Unbounded, Unbounded)
                .map_err(|_| Error::Unavailable)?
            {
                return Err(Error::Unavailable);
            }
            let copy = snapshot(dir, &source);
            // The original file handle remains open, so explicitly release
            // the clone's range lock, including after a failed copy.
            source.close().map_err(|_| Error::Unavailable)?;
            let repaired = builder.create_with_backend(copy?).map_err(open_error)?;
            Store::fetch(&repaired, HEADER)
        }
        Err(other) => Err(open_error(other)),
    }
}
