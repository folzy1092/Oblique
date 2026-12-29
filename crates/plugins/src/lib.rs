// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only SDK declaration preview and opt-in encrypted quarantine.
//! Call on an I/O worker after an explicit local file selection. The result
//! describes unverified claims. No API enables, installs or executes a plugin.
#![forbid(unsafe_code)]

mod manifest;
mod quarantine;
#[cfg(test)]
mod tests;

pub use oblique_migration::plugin::Format;
use oblique_migration::plugin::{self, Identity};
use oblique_store::PluginQuarantine;
use sha2::{Digest, Sha256};
use std::{
    fmt,
    path::{Path, PathBuf},
};

pub use quarantine::list;

/// SDK declarations, never permissions granted by the host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Permission {
    Ui,
    MessagesRead,
    MessagesSend,
    Network,
    Files,
    Intents,
    Settings,
    Hooks,
    Native,
    Unknown,
}

impl Permission {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ui => "ui",
            Self::MessagesRead => "messages.read",
            Self::MessagesSend => "messages.send",
            Self::Network => "network",
            Self::Files => "files",
            Self::Intents => "intents",
            Self::Settings => "settings",
            Self::Hooks => "hooks",
            Self::Native => "native",
            Self::Unknown => "unknown",
        }
    }
}

/// Display as untrusted plain text. None means the plugin did not declare
/// permissions. Neither an absent nor an empty list proves what code would do.
#[derive(Clone, Eq, PartialEq)]
pub struct Metadata {
    pub id: String,
    pub name: String,
    pub version: String,
    pub sdk_version: Option<String>,
    pub bytes: usize,
    pub format: Format,
    pub requests_dependencies: bool,
    pub permissions: Option<Vec<Permission>>,
    digest: [u8; 32],
    generation: [u8; 16],
}

impl fmt::Debug for Metadata {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Metadata")
            .field("format", &self.format)
            .field("bytes", &self.bytes)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Consent {
    #[default]
    Decline,
    KeepDisabled,
}

pub struct Review {
    path: PathBuf,
    source: Identity,
    metadata: Metadata,
}

impl fmt::Debug for Review {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Review")
            .field("metadata", &self.metadata)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("Choose a .plugin, .py or standalone metainfo.json file. Archives are unsupported.")]
    Unsupported,
    #[error("Choose one local regular file without links or private runtime data.")]
    UnsafePath,
    #[error("The selected file is missing, busy or unreadable.")]
    Unavailable,
    #[error("The declaration is invalid, ambiguous or outside the literal SDK subset.")]
    Manifest,
    #[error("The selected file exceeds a review limit.")]
    Limit,
    #[error("The selected file changed. Review it again.")]
    Changed,
    #[error("Saving a disabled copy requires explicit approval.")]
    Declined,
    #[error("A copy with this ID already exists. Review the saved copy separately.")]
    Duplicate,
    #[error("The saved copy is missing or changed. Refresh the list before removal.")]
    Stale,
    #[error("The encrypted quarantine is full.")]
    Full,
    #[error("The quarantine is damaged or from an unsupported version.")]
    Corrupt,
    #[error("The encrypted quarantine is unavailable or busy.")]
    Storage,
}

impl From<oblique_store::Error> for Error {
    fn from(value: oblique_store::Error) -> Self {
        match value {
            oblique_store::Error::Corrupt => Self::Corrupt,
            _ => Self::Storage,
        }
    }
}

impl From<oblique_migration::Error> for Error {
    fn from(value: oblique_migration::Error) -> Self {
        use oblique_migration::Error as Migration;
        match value {
            Migration::UnsupportedSource => Self::Unsupported,
            Migration::UnsafePath => Self::UnsafePath,
            Migration::SourceChanged => Self::Changed,
            Migration::TooLarge => Self::Limit,
            _ => Self::Unavailable,
        }
    }
}

/// Does not touch the destination or retain the body or an open file handle.
pub fn preview(path: &Path) -> Result<Review, Error> {
    let file = plugin::select(path)?;
    let mut generation = [0u8; 16];
    getrandom::fill(&mut generation).map_err(|_| Error::Unavailable)?;
    let metadata = manifest::parse(file.format(), file.bytes(), generation)?;
    Ok(Review {
        path: path.into(),
        source: file.identity(),
        metadata,
    })
}

impl Review {
    pub fn metadata(&self) -> &Metadata {
        &self.metadata
    }

    /// Consume this review once. Reopen under a shared lock and bind consent
    /// to both the exact file identity and every byte, including the body.
    pub fn quarantine(self, store: PluginQuarantine<'_>, consent: Consent) -> Result<(), Error> {
        if consent != Consent::KeepDisabled {
            return Err(Error::Declined);
        }
        let file = plugin::select(&self.path).map_err(|error| match error {
            oblique_migration::Error::Missing | oblique_migration::Error::TooLarge => {
                Error::Changed
            }
            other => other.into(),
        })?;
        if file.identity() != self.source
            || file.format() != self.metadata.format
            || <[u8; 32]>::from(Sha256::digest(file.bytes())) != self.metadata.digest
        {
            return Err(Error::Changed);
        }
        quarantine::add(store, self.metadata, file.bytes())
    }
}

/// Remove just the explicitly selected encrypted copy. A stale selection,
/// even one with the same ID and content, cannot remove a replacement.
pub fn remove(store: PluginQuarantine<'_>, selected: &Metadata) -> Result<(), Error> {
    quarantine::remove(store, selected)
}
