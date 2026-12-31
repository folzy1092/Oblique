// SPDX-License-Identifier: GPL-3.0-or-later
//! Import only reviewed, non-sensitive MawGram preferences. No account database,
//! authentication material, plugins, external files or network program is opened
//! by preferences migration. The separate plugin reader opens one selected file.
//! Previews are read-only. Commit requires the same source and a private, isolated
//! destination. A separate opt-in feature exercises ordered **synthetic** slots.
#![forbid(unsafe_code)]

mod attachment;
mod diagnostics;
pub use attachment::{check_text_destination, export_text_attachment};
mod export;
#[cfg(feature = "fixtures")]
mod fixtures;
mod journal;
mod paths;
pub mod plugin;
mod rules;
mod settings;
mod source;

use std::{
    fmt, io,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

use serde::{Deserialize, Serialize};

pub use diagnostics::FrameReport;
pub use export::{export_settings_if, export_settings_outside_journal_if, export_settings_to};
#[cfg(feature = "fixtures")]
pub use fixtures::{FixtureView, preview_fixture, write_fixture};
pub use journal::{
    PublishedUndo, UndoPlan, preview_undo, reopen, reopen_for_vault, rollback, rollback_if,
    rollback_when, with_fresh_vault, with_selection, with_selection_history,
};
pub use settings::{Display, Preferences, Scheme, Skipped, Style};
pub use source::{MawGramVersion, preview_mawgram, preview_preset};

/// No variant here grants access to a Telegram session.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum AuthStatus {
    Unsupported,
    #[cfg(feature = "fixtures")]
    SyntheticOnly,
}

/// Counts describe the selected safe inputs only. A real account count and
/// active slot are unknown, represented as 0 and None when auth is unsupported.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Summary {
    pub accounts: usize,
    pub active: Option<u8>,
    pub auth: AuthStatus,
    /// Explicit settings across the main config and any saved presets.
    pub accepted: usize,
    /// Unknown, nonportable or deliberately excluded values. No raw names.
    pub skipped: usize,
    /// Earlier v1 journals recorded only the total. Never infer a breakdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_by_class: Option<Skipped>,
    /// Explicit settings kept from the previous selection, outside `accepted`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub retained: usize,
    /// Numeric limits or rail items adjusted to the supported consumer.
    pub adjusted: usize,
    pub presets: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    loaded: Option<PresetLoad>,
    /// File sizes for a new import, canonical patch size for a saved preset.
    pub source_bytes: u64,
    /// Conservative estimate for the next journal entry, including metadata.
    pub required_bytes: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct PresetLoad {
    index: usize,
    // Reapplying a preset after a native edit needs a separate undo checkpoint,
    // even if the journal's main preferences already contain the same values.
    generation: u16,
}

impl Summary {
    /// Zero-based position in the anonymous collection, never a source name.
    pub fn loaded_preset(&self) -> Option<usize> {
        self.loaded.map(|load| load.index)
    }
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// A verified portable preference set, never a Telegram identity or session.
/// Only the opt-in fixture format can populate slots and per-slot view data.
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    summary: Summary,
    // Old journals materialized a complete MawGram defaults layer. A chain
    // consisting only of overlays must use the original Oblique defaults.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    native_base: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    display: Option<Display>,
    // A complete MawGram preset can have the very same keys, values and
    // byte count as a v3 import. Only the latter actually chose the layout.
    // Omit false to retain the exact selection digest of older records.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    inherited_display: bool,
    preferences: Preferences,
    presets: Vec<Preferences>,
    #[cfg(feature = "fixtures")]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    slots: Vec<u8>,
    #[cfg(feature = "fixtures")]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    views: Vec<FixtureView>,
}

impl Profile {
    /// Construct a detached snapshot for the same review and atomic export
    /// path as a saved profile. No copied journal, account or vault fields.
    pub fn display_snapshot(preferences: Preferences, display: Display) -> Result<Self, Error> {
        let bytes = preferences.export(true, Some(display))?;
        let mut profile = Self {
            summary: Summary {
                accounts: 0,
                active: None,
                auth: AuthStatus::Unsupported,
                accepted: preferences.len(),
                skipped: 0,
                skipped_by_class: None,
                retained: 0,
                adjusted: 0,
                presets: 0,
                loaded: None,
                source_bytes: bytes.len() as u64,
                required_bytes: 0,
            },
            native_base: true,
            display: Some(display),
            inherited_display: false,
            preferences,
            presets: Vec::new(),
            #[cfg(feature = "fixtures")]
            slots: Vec::new(),
            #[cfg(feature = "fixtures")]
            views: Vec::new(),
        };
        profile.summary.required_bytes = journal::estimate(&profile)?;
        profile.validate()?;
        Ok(profile)
    }

    pub fn display(&self) -> Option<Display> {
        self.display
    }

    // v3 rejects skipped or adjusted input, loads no named set, and counts
    // only its main preferences. Source length alone cannot identify it.
    fn possible_display_replacement(&self) -> bool {
        self.display.is_some()
            && self.summary.loaded.is_none()
            && self.summary.skipped == 0
            && self.summary.adjusted == 0
            && self.summary.accepted == self.preferences.len()
            // v3 has fixed field names, no aliases, canonical integers,
            // booleans and ASCII choices. Whitespace, escapes and RGB
            // normalization cannot make its wire form shorter than this.
            && self.export_settings().is_ok_and(|bytes| self.summary.source_bytes >= bytes.len() as u64)
    }

    /// True when an overlay kept an earlier layout. An ambiguous legacy
    /// record with no marker retains the earlier v3 replacement behavior.
    pub fn inherits_display(&self) -> bool {
        self.display.is_some() && (self.inherited_display || !self.possible_display_replacement())
    }

    /// Local correlation for an encrypted UI undo record. Only validated
    /// non-secret import fields enter this digest. Never an authentication ID.
    pub fn selection_digest(&self) -> Result<[u8; 32], Error> {
        use sha2::{Digest, Sha256};
        let mut digest = Sha256::new();
        serde_json::to_writer(&mut digest, self).map_err(|_| Error::Malformed)?;
        Ok(digest.finalize().into())
    }

    /// Whether to replay the explicit set over Oblique defaults when no
    /// encrypted local preferences exist yet.
    pub fn uses_native_defaults(&self) -> bool {
        self.native_base
    }

    pub fn summary(&self) -> &Summary {
        &self.summary
    }

    pub fn slots(&self) -> &[u8] {
        #[cfg(feature = "fixtures")]
        {
            &self.slots
        }
        #[cfg(not(feature = "fixtures"))]
        {
            &[]
        }
    }

    pub fn active(&self) -> Option<u8> {
        self.summary.active
    }
    pub fn style(&self) -> Style {
        self.preferences.style()
    }
    pub fn accent(&self) -> [u8; 3] {
        self.preferences.accent()
    }
    pub fn bool(&self, key: &str) -> Option<bool> {
        self.preferences.bool(key)
    }
    pub fn integer(&self, key: &str) -> Option<i32> {
        self.preferences.integer(key)
    }
    pub fn preferences(&self) -> &Preferences {
        &self.preferences
    }
    /// Saved presets retain their settings, never their free-text names.
    pub fn presets(&self) -> &[Preferences] {
        &self.presets
    }

    /// Prepare a sparse overlay from one already imported set. The reviewed
    /// selection is also the source, so no MawGram files are needed at commit.
    /// Set `reapply` only when the same load was applied and local edits since
    /// then would be overwritten. A retry of a missed vault write must use false.
    pub fn preview_saved_preset(&self, index: usize, reapply: bool) -> Result<Plan, Error> {
        self.validate()?;
        if self.summary.auth != AuthStatus::Unsupported {
            return Err(Error::ProfileConflict);
        }
        let patch = self.presets.get(index).ok_or(Error::NoSettings)?;
        let generation = match self.summary.loaded {
            Some(load) if load.index == index => load
                .generation
                .checked_add(u16::from(reapply))
                .ok_or(Error::StorageLimit)?,
            _ => 0,
        };
        let mut profile = self.clone();
        profile.display = self.display.map(|d| d.overlay(patch));
        // The loaded-set reference unambiguously identifies this overlay.
        profile.inherited_display = false;
        profile.preferences = patch.clone();
        profile.preferences.retain_missing(&self.preferences);
        profile.summary = Summary {
            loaded: Some(PresetLoad { index, generation }),
            accepted: patch.len(),
            retained: profile.preferences.len() - patch.len()
                + self.presets.iter().map(Preferences::len).sum::<usize>(),
            source_bytes: patch.canonical_len()?,
            skipped: 0,
            skipped_by_class: None,
            adjusted: 0,
            required_bytes: 0,
            ..self.summary.clone()
        };
        profile.summary.required_bytes = journal::estimate(&profile)?;
        profile.validate()?;
        Ok(Plan {
            input: Input::SavedPreset,
            storage: None,
            sparse: Some(patch.clone()),
            selection: Selection::Reviewed(Some(Box::new(self.clone()))),
            invalid: vec![],
            invalid_saved: vec![],
            profile,
        })
    }

    pub fn has_main_settings(&self) -> bool {
        self.preferences.len() > 0
    }

    /// Export the reviewed main preferences only. No account slots, identity,
    /// diagnostics, presets or paths are present in this interchange format.
    pub fn export_settings(&self) -> Result<Vec<u8>, Error> {
        self.preferences.export(self.native_base, self.display)
    }

    fn validate(&self) -> Result<(), Error> {
        let s = &self.summary;
        if (self.inherited_display && !self.possible_display_replacement())
            || s.accounts != self.slots().len()
            || s.presets != self.presets.len()
            || s.presets > source::MAX_PRESETS
            || s.accepted.checked_add(s.retained)
                != Some(
                    self.preferences.len()
                        + self.presets.iter().map(Preferences::len).sum::<usize>(),
                )
            || s.skipped_by_class
                .is_some_and(|c| c.total() != s.skipped as u64)
            || s.accepted == 0
            || s.adjusted > s.accepted
            || s.skipped > source::MAX_FIELDS * (source::MAX_PRESETS + 1)
            || s.source_bytes == 0
            || s.source_bytes > source::MAX_SOURCE_BYTES
            || s.required_bytes < journal::OVERHEAD
            || s.required_bytes > journal::MAX_ENTRY + journal::OVERHEAD
        {
            return Err(Error::CorruptJournal);
        }
        self.preferences.validate()?;
        if let Some(display) = self.display
            && (!self.native_base
                || s.auth != AuthStatus::Unsupported
                || display.validate(&self.preferences).is_err())
        {
            return Err(Error::CorruptJournal);
        }
        for preset in &self.presets {
            if preset.len() == 0 {
                return Err(Error::CorruptJournal);
            }
            preset.validate()?;
        }
        if let Some(load) = s.loaded {
            let patch = self.presets.get(load.index).ok_or(Error::CorruptJournal)?;
            if s.auth != AuthStatus::Unsupported
                || s.accepted != patch.len()
                || s.skipped != 0
                || s.adjusted != 0
                || s.source_bytes != patch.canonical_len()?
                || !self.preferences.contains_patch(patch)
            {
                return Err(Error::CorruptJournal);
            }
        }
        match s.auth {
            AuthStatus::Unsupported => {
                if s.accounts != 0 || s.active.is_some() {
                    return Err(Error::CorruptJournal);
                }
                #[cfg(feature = "fixtures")]
                if !self.views.is_empty() {
                    return Err(Error::CorruptJournal);
                }
            }
            #[cfg(feature = "fixtures")]
            AuthStatus::SyntheticOnly => self.validate_fixture()?,
        }
        Ok(())
    }
}

impl fmt::Debug for Profile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Profile")
            .field("summary", &self.summary)
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
pub(crate) enum Selection {
    Unspecified,
    Reviewed(Option<Box<Profile>>),
}

#[derive(Clone)]
enum Input {
    Files(source::Source, source::Snapshot),
    SavedPreset,
}

/// User-reviewed snapshot. The source path and digest are intentionally private
/// and never persisted in the journal, exported or exposed through Debug.
pub struct Plan {
    input: Input,
    storage: Option<(std::path::PathBuf, StorageEstimate)>,
    sparse: Option<Preferences>,
    selection: Selection,
    invalid: Vec<&'static str>,
    invalid_saved: Vec<&'static str>,
    profile: Profile,
}

/// Local information for one preview only. It is never serialized, logged,
/// exported with the settings or used as a reservation.
#[derive(Clone, Copy)]
pub struct StorageEstimate {
    pub available: u64,
    pub required: u64,
}

impl StorageEstimate {
    pub fn sufficient(self) -> bool {
        self.available >= self.required
    }
}

impl fmt::Debug for Plan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Plan")
            .field("summary", &self.summary())
            .finish_non_exhaustive()
    }
}

impl Plan {
    /// Check a reviewed destination without creating a directory or lock.
    /// The writer still checks its actual volume immediately before staging.
    pub fn inspect_storage(mut self, destination: &Path) -> Result<Self, Error> {
        let Selection::Reviewed(previous) = &self.selection else {
            return Err(Error::ProfileConflict);
        };
        let path = paths::checked_path(destination, false)?;
        if let Input::Files(source, _) = &self.input {
            source.check_destination(&path)?;
        }
        let estimate = journal::storage_estimate(&path, previous.as_deref(), self.profile())?;
        self.storage = Some((path, estimate));
        Ok(self)
    }

    /// Known main settings whose value this review dropped. The names come
    /// from the reviewed rules, not from the file, and expire with the plan.
    pub fn invalid_settings(&self) -> &[&'static str] {
        &self.invalid
    }

    /// The same for the saved sets beside extera.json, without repeats. The
    /// main set can hold a valid value for a setting that is named here.
    pub fn invalid_saved_settings(&self) -> &[&'static str] {
        &self.invalid_saved
    }

    pub fn storage_estimate(&self) -> Option<StorageEstimate> {
        self.storage.as_ref().map(|(_, disk)| *disk)
    }

    /// The keys supplied by the selected file or saved set before any merge.
    /// None is a replacement. An empty set preserves all native choices.
    pub fn sparse_overrides(&self) -> Option<&Preferences> {
        self.sparse.as_ref()
    }

    /// All Oblique interchange versions replace the reviewed main set.
    /// A selected .mawpreset or an already saved preset is a sparse edit.
    pub fn replaces_from_export(&self) -> bool {
        matches!(&self.input, Input::Files(source, _) if source.is_preset() && !source.applies_explicit_only())
    }

    pub fn summary(&self) -> &Summary {
        self.profile.summary()
    }
    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    /// Bind this preview to the current destination. A MawGram preset applies
    /// only its explicit overrides, just like ApplySafe at 005e8da8. A complete
    /// Oblique export replaces the main set. Neither file replaces the saved
    /// presets. A directory import with only saved sets keeps the main set.
    pub fn review_against(mut self, current: Option<&Profile>) -> Result<Self, Error> {
        let Input::Files(source, _) = &self.input else {
            return Err(Error::ProfileConflict);
        };
        if !matches!(self.selection, Selection::Unspecified) {
            return Err(Error::ProfileConflict);
        }
        if let Some(previous) = current {
            previous.validate()?;
            if previous.summary.auth != self.summary().auth {
                return Err(Error::ProfileConflict);
            }
            let profile = &mut self.profile;
            if source.applies_explicit_only() || profile.preferences.len() == 0 {
                profile.native_base = previous.native_base;
                profile.display = previous.display.map(|d| d.overlay(&profile.preferences));
                let incoming = profile.preferences.len();
                profile.preferences.retain_missing(&previous.preferences);
                profile.summary.retained += profile.preferences.len() - incoming;
                // Keep unambiguous overlay bytes identical, including their
                // estimated size. A retry must still find the old selection.
                profile.inherited_display = profile.possible_display_replacement();
            }
            if source.is_preset() {
                profile.presets.clone_from(&previous.presets);
                profile.summary.presets = profile.presets.len();
                profile.summary.retained +=
                    profile.presets.iter().map(Preferences::len).sum::<usize>();
            }
            profile.summary.required_bytes = 0;
            profile.summary.required_bytes = journal::estimate(profile)?;
            profile.validate()?;
        }
        self.selection = Selection::Reviewed(current.cloned().map(Box::new));
        Ok(self)
    }

    /// Call on an I/O worker only after the user confirms the preview.
    /// Cancellation is honored until publication of the durable commit marker.
    /// An identical retry returns the same profile without adding history.
    pub fn commit(&self, destination: &Path, cancel: &AtomicBool) -> Result<Profile, Error> {
        self.commit_when(destination, cancel, || Ok(()))
    }

    /// Check that the destination's setup state is still the one the user
    /// saw. The last check runs under the same lock as vault initialization.
    pub fn commit_when(
        &self,
        destination: &Path,
        cancel: &AtomicBool,
        check: impl FnOnce() -> Result<(), Error>,
    ) -> Result<Profile, Error> {
        self.commit_with_predecessor(destination, cancel, check)
            .map(|(selected, _)| selected)
    }

    /// Return the direct undo target from the same locked journal. A retry
    /// can have a predecessor that was never applied to the encrypted vault.
    /// The report currently displayed by the UI may already be the result.
    pub fn commit_with_predecessor(
        &self,
        destination: &Path,
        cancel: &AtomicBool,
        check: impl FnOnce() -> Result<(), Error>,
    ) -> Result<(Profile, Option<Profile>), Error> {
        check_cancel(cancel)?;
        let path = paths::checked_path(destination, false)?;
        let destination = path.as_path();
        if let Some((reviewed, _)) = &self.storage
            && reviewed.as_os_str() != destination.as_os_str()
        {
            return Err(Error::ProfileConflict);
        }
        let locked = match &self.input {
            Input::Files(source, snapshot) => {
                let locked = source.verify(snapshot)?;
                source.check_destination(destination)?;
                locked
            }
            // journal::commit compares the exact reviewed source under its
            // exclusive lock. A replaced collection must never rebind an index.
            Input::SavedPreset => Vec::new(),
        };
        check_cancel(cancel)?;
        let result = journal::commit(destination, &self.profile, &self.selection, cancel, || {
            check_cancel(cancel)?;
            // The setup check can take time. A shared descriptor lock cannot
            // prevent the original directory entry being replaced on Unix.
            // Reopen and compare all approved inputs after the callback too.
            check()?;
            check_cancel(cancel)?;
            if let Input::Files(source, snapshot) = &self.input {
                source.verify(snapshot)?;
            }
            check_cancel(cancel)
        });
        drop(locked);
        result
    }
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), Error> {
    if cancel.load(Ordering::Acquire) {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

/// Errors are deliberately closed and path-free, even for malformed JSON.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("Choose the exact supported source or an exported MawGram preset.")]
    UnsupportedSource,
    #[error("Choose MawGram 0.7.0 settings, a MawGram v1 preset or an Oblique v1/v2/v3 export.")]
    UnsupportedSchema,
    #[error("Choose a separate local directory without links, aliases or parent traversal.")]
    UnsafePath,
    #[error("The selected source or its required file is missing.")]
    Missing,
    #[error("Required local read or private storage permissions are missing.")]
    Permission,
    #[error("A file is in use. Close the source yourself before trying again.")]
    Busy,
    #[error("The selected data exceeds the import size or complexity limit.")]
    TooLarge,
    #[error("Invalid or ambiguous settings file. Keep the original and export a fresh preset.")]
    Malformed,
    #[error("An approved setting has an invalid type or value.")]
    InvalidSetting,
    #[error("No compatible settings were found. The original is unchanged.")]
    NoSettings,
    #[error("Choose a new file name. An existing export will never be overwritten.")]
    ExportExists,
    #[error("Choose an export directory outside the Oblique recovery journal.")]
    JournalDestination,
    #[error("The settings checksum is incorrect.")]
    Checksum,
    #[error("The source changed after preview. Review a new preview.")]
    SourceChanged,
    #[error("An account slot is missing, duplicated, or outside the 0–99 range.")]
    InvalidRoster,
    #[error("This destination belongs to another profile or profile type.")]
    ProfileConflict,
    #[error("There is insufficient free space to commit the import.")]
    NoSpace,
    #[error("Migration was cancelled before commit.")]
    Cancelled,
    #[error("The recovery journal is damaged or incompatible. Preserve it for review.")]
    CorruptJournal,
    #[error("The migration history reached its storage limit. Choose a new private destination.")]
    StorageLimit,
    #[error("Publication may have completed. Reopen and verify the destination before retrying.")]
    CheckAfterRestart,
    #[error("A local file operation failed. Check the location and disk permissions.")]
    Io,
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::NotFound => Self::Missing,
            io::ErrorKind::PermissionDenied => Self::Permission,
            io::ErrorKind::WouldBlock | io::ErrorKind::AlreadyExists => Self::Busy,
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Self::NoSpace,
            _ => Self::Io,
        }
    }
}
