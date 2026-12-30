// SPDX-License-Identifier: GPL-3.0-or-later
//! Opt-in, non-authenticating fixture format. All local text is generated and
//! validated against a fixed vocabulary, never supplied as arbitrary input.
use std::{collections::BTreeSet, io::Write, path::Path};

use serde::{Deserialize, Serialize};

use crate::{
    AuthStatus, Error, Plan, Preferences, Profile, journal, paths,
    settings::Counts,
    source::{self, RawMap, Source},
};

pub(crate) const NAME: &str = "oblique-synthetic-v1.json";
const FORMAT: &str = "oblique-synthetic-v1";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FixtureView {
    pub slot: u8,
    pub dialog: u16,
    pub anchor: u32,
    pub draft: String,
    pub cursor: u8,
    pub position_ms: u32,
    /// Historical state only. No migration operation sends or queues anything.
    pub pending: bool,
    pub offline: bool,
    pub muted: bool,
}

impl FixtureView {
    fn new(slot: u8) -> Self {
        Self {
            slot,
            dialog: u16::from(slot) * 100 + 1,
            anchor: u32::from(slot) * 1000 + 10,
            draft: format!("Synthetic draft {slot}"),
            cursor: 5,
            position_ms: u32::from(slot) * 1_000,
            pending: slot.is_multiple_of(2),
            offline: slot == 3,
            muted: slot.is_multiple_of(3),
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Roster {
    slots: Vec<u8>,
    active: u8,
    views: Vec<FixtureView>,
}

fn check_slots(slots: &[u8], active: u8) -> Result<(), Error> {
    if slots.is_empty()
        || slots.len() > 100
        || !slots.contains(&active)
        || slots.iter().any(|n| *n >= 100)
        || slots.iter().collect::<BTreeSet<_>>().len() != slots.len()
    {
        return Err(Error::InvalidRoster);
    }
    Ok(())
}

impl Roster {
    pub(crate) fn install(self, profile: &mut Profile) -> Result<(), Error> {
        profile.summary.accounts = self.slots.len();
        profile.summary.active = Some(self.active);
        profile.summary.auth = AuthStatus::SyntheticOnly;
        profile.slots = self.slots;
        profile.views = self.views;
        profile.validate_fixture()
    }
}

impl Profile {
    pub(crate) fn validate_fixture(&self) -> Result<(), Error> {
        check_slots(&self.slots, self.active().ok_or(Error::InvalidRoster)?)?;
        if self.views.len() != self.slots.len() {
            return Err(Error::InvalidRoster);
        }
        for (view, &slot) in self.views.iter().zip(&self.slots) {
            if slot != view.slot
                || view.dialog >= 10_000
                || view.anchor > 100_000
                || view.draft != format!("Synthetic draft {slot}")
                || usize::from(view.cursor) > view.draft.len()
                || view.position_ms > 86_400_000
            {
                return Err(Error::InvalidRoster);
            }
        }
        Ok(())
    }

    pub fn fixture_view(&self, slot: u8) -> Option<&FixtureView> {
        self.views.iter().find(|view| view.slot == slot)
    }
}

impl Plan {
    /// Optional subset. The caller explicitly chooses the new active slot.
    /// The order always follows the reviewed source, never a sorted index.
    pub fn select_slots(&self, slots: &[u8], active: u8) -> Result<Self, Error> {
        check_slots(slots, active)?;
        if self.summary().auth != AuthStatus::SyntheticOnly
            || slots.iter().any(|slot| !self.profile.slots.contains(slot))
        {
            return Err(Error::InvalidRoster);
        }
        let mut profile = self.profile.clone();
        profile.slots.retain(|slot| slots.contains(slot));
        profile.views.retain(|view| slots.contains(&view.slot));
        profile.summary.accounts = slots.len();
        profile.summary.active = Some(active);
        profile.summary.required_bytes = journal::estimate(&profile)?;
        profile.validate()?;
        Ok(Self {
            profile,
            storage: None,
            input: self.input.clone(),
            sparse: self.sparse.clone(),
            selection: self.selection.clone(),
            invalid: self.invalid.clone(),
            invalid_saved: self.invalid_saved.clone(),
        })
    }
}

pub(crate) fn parse(
    mut root: RawMap<'_>,
    counts: &mut Counts,
) -> Result<(Roster, Preferences), Error> {
    source::format_is(&mut root, FORMAT)?;
    let raw = source::take(&mut root, "roster")?;
    let roster = serde_json::from_str(raw.get()).map_err(|_| Error::InvalidRoster)?;
    let settings = source::take(&mut root, "settings")?;
    if !root.is_empty() {
        return Err(Error::UnsupportedSchema);
    }
    let prefs = Preferences::parse(source::raw_object(settings)?, true, counts)?;
    Ok((roster, prefs))
}

/// Create a new fixture in an empty private folder. No overwrite, even for a
/// previous test run. This writer neither reads nor creates MawGram storage.
pub fn write_fixture(directory: &Path, slots: &[u8], active: u8) -> Result<(), Error> {
    check_slots(slots, active)?;
    let dir = paths::private_dir(directory, true)?;
    if dir.entries()?.next().transpose()?.is_some() {
        return Err(Error::ProfileConflict);
    }
    let data = serde_json::json!({
        "format": FORMAT,
        "roster": Roster {
            slots: slots.to_vec(), active,
            views: slots.iter().copied().map(FixtureView::new).collect(),
        },
        "settings": {
            "maw_glass": false, "md3": true, "maw_base_md3": false,
            "maw_accent_color": "#A6979C", "maw_glass_radius": 22,
            "maw_glass_opacity": 53, "maw_anim_fps": 180,
            "maw_rail_items": "chats,saved,contacts,settings",
            "maw_studio_bg_style": 3, "maw_quick_bar_enabled": true,
        },
    });
    let mut file = paths::create_new(&dir, NAME)?;
    file.write_all(&serde_json::to_vec(&data).map_err(|_| Error::Malformed)?)?;
    file.sync_all()?;
    paths::sync_dir(&dir)
}

pub fn preview_fixture(directory: &Path) -> Result<Plan, Error> {
    Source::fixture(paths::checked_path(directory, false)?)
}

#[cfg(test)]
mod scale;
