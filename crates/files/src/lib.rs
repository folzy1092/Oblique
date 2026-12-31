// SPDX-License-Identifier: GPL-3.0-or-later
//! Save a file from a message where the person wants it. Unlike the profile
//! and the exports of `oblique-migration`, the folder can be shared, on a
//! network drive or in a cloud: it was chosen, and nothing private is read.
#![forbid(unsafe_code)]

mod names;
mod stage;
#[cfg(unix)]
#[path = "unix.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;
pub use names::{opens, stored_name};
pub use stage::Stage;
use std::path::PathBuf;

/// What a power cut leaves of an unfinished file, and how to find it again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    pub part: String,
    /// Volume and index. The volume counts only on Windows and is 0 elsewhere.
    pub file: (u64, u64),
    pub done: u64,
}

pub struct Saved {
    /// Can end in « (2)». The person has to see this name, not the wanted one.
    pub path: PathBuf,
    /// The disk has confirmed the name too, where a system can ask for that.
    pub certain: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// The folder is missing, or its disk has been pulled out.
    NoFolder,
    /// This person may not write there.
    Denied,
    Full {
        need: u64,
        free: u64,
    },
    /// The unfinished file is gone, replaced, linked or shorter than it was.
    Changed,
    /// Another program holds it, or an earlier thread of this one.
    Busy,
    /// The name and its variants up to « (99)» are taken.
    Names,
    Io,
}
