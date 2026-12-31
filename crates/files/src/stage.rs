// SPDX-License-Identifier: GPL-3.0-or-later
//! The unfinished file. It lies beside its later place, so the last step is a
//! rename, and nobody can take half a film for a whole one.
use crate::{
    Kept, Saved, Trouble,
    names::{numbered, stored_name},
    system,
};
use std::{
    fs::{self, File},
    io::{self, ErrorKind, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

/// Stays free on the disk beside the file.
const RESERVE: u64 = 16 << 20;

/// Another program has the file for a moment, on Windows a virus scanner:
/// access denied and sharing violation. Elsewhere `EBUSY` and `ETXTBSY`.
const HELD: [i32; 2] = if cfg!(windows) { [5, 32] } else { [16, 26] };

/// After [`Trouble`] the file stays on the disk. What the last
/// [`keep`](Self::keep) has told is enough to go on.
pub struct Stage {
    folder: PathBuf,
    file: File,
    now: Kept,
    size: u64,
    /// A disk which has once failed to confirm can call the next try a success.
    doubt: Option<Trouble>,
}

impl Stage {
    pub fn create(folder: &Path, size: u64) -> Result<Self, Trouble> {
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|_| Trouble::Io)?;
        Self::fresh(folder, u128::from_ne_bytes(random), size)
    }

    fn fresh(folder: &Path, number: u128, size: u64) -> Result<Self, Trouble> {
        let part = format!(".oblique-{number:032x}.part");
        let path = folder.join(&part);
        let fail = |error| trouble(&error, folder, size);
        let mut options = File::options();
        let file = options.write(true).create_new(true).open(&path);
        let file = file.map_err(fail)?;
        let made = system::mark(&path).and_then(|()| system::identity(&file, &path));
        drop(file);
        let stage = made.map_err(fail).and_then(|file| {
            let done = 0;
            Self::reopen(folder, &Kept { part, file, done }, size)
        });
        // For example the disk is too full. An empty file is of no use.
        if !matches!(stage, Ok(_) | Err(Trouble::Changed)) {
            let _ = fs::remove_file(path);
        }
        stage
    }

    /// Everything behind `kept.done` is cut off, because it is not certain.
    pub fn reopen(folder: &Path, kept: &Kept, size: u64) -> Result<Self, Trouble> {
        let file = open(folder, kept)?;
        let fail = |error| trouble(&error, folder, size);
        let long = file.metadata().map_err(fail)?.len();
        if kept.done > size || kept.done > long {
            return Err(Trouble::Changed);
        }
        file.set_len(kept.done).map_err(fail)?;
        room(folder, size - kept.done)?;
        Ok(Self {
            folder: folder.to_owned(),
            file,
            now: kept.clone(),
            size,
            doubt: None,
        })
    }

    /// All of it or, for the count, nothing. The next try writes over the rest.
    pub fn append(&mut self, bytes: &[u8]) -> Result<(), Trouble> {
        let place = self.file.seek(SeekFrom::Start(self.now.done));
        place
            .and_then(|_| self.file.write_all(bytes))
            .map_err(|error| self.trouble(&error))?;
        self.now.done += bytes.len() as u64;
        Ok(())
    }

    /// Tell only what survives a power cut.
    pub fn keep(&mut self) -> Result<Kept, Trouble> {
        self.sync(File::sync_data)?;
        // Some disks give a file its number only with its first byte.
        let file = system::identity(&self.file, &self.folder.join(&self.now.part));
        self.now.file = file.map_err(|error| self.trouble(&error))?;
        Ok(self.now.clone())
    }

    /// Give the whole file its name. An existing file is never replaced.
    pub fn publish(mut self, name: &str) -> Result<Saved, Trouble> {
        let long = self.file.metadata().map(|meta| meta.len());
        let long = long.map_err(|error| self.trouble(&error))?;
        if self.now.done != self.size || long != self.size {
            return Err(Trouble::Changed);
        }
        self.sync(File::sync_all)?;
        let (folder, part) = (self.folder, self.now.part);
        let name = system::publish(self.file, &folder.join(part), &stored_name(name));
        let name = name.map_err(|error| trouble(&error, &folder, 0))?;
        Ok(Saved {
            path: folder.join(name.ok_or(Trouble::Names)?),
            certain: system::confirmed(&folder),
        })
    }

    /// Delete it. [`Trouble::Changed`]: it is no longer there, and what stands
    /// in its place is left alone.
    pub fn discard(self) -> Result<(), Trouble> {
        let path = self.folder.join(self.now.part);
        system::discard(self.file, &path).map_err(|error| trouble(&error, &self.folder, 0))
    }

    fn sync(&mut self, sync: fn(&File) -> io::Result<()>) -> Result<(), Trouble> {
        if self.doubt.is_none() {
            self.doubt = sync(&self.file).err().map(|error| self.trouble(&error));
        }
        self.doubt.map_or(Ok(()), Err)
    }

    fn trouble(&self, error: &io::Error) -> Trouble {
        trouble(error, &self.folder, self.size.saturating_sub(self.now.done))
    }
}

impl Kept {
    /// As [`Stage::discard`]. Needs no room on the disk, unlike [`Stage::reopen`].
    pub fn discard(&self, folder: &Path) -> Result<(), Trouble> {
        let file = open(folder, self)?;
        system::discard(file, &folder.join(&self.part)).map_err(|error| trouble(&error, folder, 0))
    }
}

/// The very file which was created, for this program alone.
fn open(folder: &Path, kept: &Kept) -> Result<File, Trouble> {
    // The name comes from a record. It must not lead out of the folder.
    let digits = kept.part.strip_prefix(".oblique-");
    let digits = digits.and_then(|rest| rest.strip_suffix(".part"));
    if !digits.is_some_and(|d| d.len() == 32 && d.bytes().all(|b| b.is_ascii_hexdigit())) {
        return Err(Trouble::Changed);
    }
    let path = folder.join(&kept.part);
    let fail = |error| trouble(&error, folder, 0);
    let file = patiently(|| system::open(&path)).map_err(fail)?;
    let (volume, index) = system::identity(&file, &path).map_err(fail)?;
    if index != kept.file.1 || cfg!(windows) && volume != kept.file.0 {
        return Err(Trouble::Changed);
    }
    Ok(file)
}

fn room(folder: &Path, rest: u64) -> Result<(), Trouble> {
    let free = system::free(folder).map_err(|error| trouble(&error, folder, rest))?;
    let need = rest.saturating_add(RESERVE);
    if free < need {
        return Err(Trouble::Full { need, free });
    }
    Ok(())
}

fn trouble(error: &io::Error, folder: &Path, rest: u64) -> Trouble {
    match error.kind() {
        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => Trouble::Denied,
        _ if !folder.is_dir() => Trouble::NoFolder,
        _ if held(error) => Trouble::Busy,
        ErrorKind::NotFound | ErrorKind::InvalidData => Trouble::Changed,
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded | ErrorKind::FileTooLarge => {
            Trouble::Full {
                need: rest.saturating_add(RESERVE),
                free: system::free(folder).unwrap_or(0),
            }
        }
        _ => Trouble::Io,
    }
}

pub(crate) fn held(error: &io::Error) -> bool {
    error
        .raw_os_error()
        .is_some_and(|code| HELD.contains(&code))
}

pub(crate) fn patiently<T>(work: impl Fn() -> io::Result<T>) -> io::Result<T> {
    for _ in 0..5 {
        match work() {
            Err(error) if held(&error) => thread::sleep(Duration::from_millis(200)),
            done => return done,
        }
    }
    work()
}

/// Rename to the first of the names which is free, `None` if none of them is.
pub(crate) fn place(
    name: &str,
    rename: impl Fn(&str) -> io::Result<()>,
) -> io::Result<Option<String>> {
    for number in 1..=99 {
        let name = numbered(name, number);
        match patiently(|| rename(&name)) {
            Ok(()) => return Ok(Some(name)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests;
