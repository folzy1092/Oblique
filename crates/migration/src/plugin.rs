// SPDX-License-Identifier: GPL-3.0-or-later
//! Read one explicitly selected SDK file as locked bytes. No directory
//! enumeration, profile discovery, companion files, settings or trust records.
use crate::{Error, paths};
use std::path::Path;

pub const MAX_SOURCE_BYTES: usize = 512 * 1024;
pub const MAX_MANIFEST_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    Plugin,
    Python,
    ElyxMetadata,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Identity(paths::Identity, paths::Identity);

pub struct Selected {
    input: paths::Input,
    directory: paths::Identity,
    format: Format,
}

impl Selected {
    pub fn format(&self) -> Format {
        self.format
    }

    pub fn identity(&self) -> Identity {
        Identity(self.directory, self.input.id)
    }

    /// No path, file handle or ability to open siblings escapes this API.
    pub fn bytes(&self) -> &[u8] {
        &self.input.data
    }
}

pub fn select(path: &Path) -> Result<Selected, Error> {
    if !path.is_absolute() || path.as_os_str().len() > 4096 || path.components().count() > 64 {
        return Err(Error::UnsafePath);
    }
    let path = paths::checked_path(path, true)?;
    let name = path.file_name().ok_or(Error::UnsafePath)?;
    let extension = path.extension().ok_or(Error::UnsupportedSource)?;
    let (format, limit) = if extension.eq_ignore_ascii_case("plugin") {
        (Format::Plugin, MAX_SOURCE_BYTES)
    } else if extension.eq_ignore_ascii_case("py") {
        (Format::Python, MAX_SOURCE_BYTES)
    } else if name.eq_ignore_ascii_case("metainfo.json") {
        (Format::ElyxMetadata, MAX_MANIFEST_BYTES)
    } else {
        return Err(Error::UnsupportedSource);
    };

    let parent = path.parent().ok_or(Error::UnsafePath)?;
    for (depth, dir) in parent.ancestors().enumerate() {
        let Some(component) = dir.file_name() else {
            continue;
        };
        if [
            "settings",
            "plugin_deps",
            "ai_ports",
            "__pycache__",
            "_trusted",
            "_state",
        ]
        .iter()
        .any(|blocked| component.eq_ignore_ascii_case(blocked))
        {
            return Err(Error::UnsafePath);
        }
        if component.eq_ignore_ascii_case("tdata")
            && (depth != 1
                || format == Format::ElyxMetadata
                || !parent
                    .file_name()
                    .is_some_and(|p| p.eq_ignore_ascii_case("plugins")))
        {
            return Err(Error::UnsafePath);
        }
    }
    let dir = paths::open_dir(parent)?;
    let directory = paths::identity(&dir.dir_metadata()?);
    let input = paths::read_file(&dir, name, limit as u64, false)?;
    Ok(Selected {
        input,
        directory,
        format,
    })
}
