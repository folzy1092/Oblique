// SPDX-License-Identifier: GPL-3.0-or-later
//! Exact versioned input formats. No directory enumeration or searching for
//! legacy profiles. Dynamic JSON values remain borrowed from a wiped buffer.
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    fmt,
    fs::File,
    path::{Path, PathBuf},
};

use serde::{
    Deserialize, Deserializer,
    de::{self, MapAccess, Visitor},
};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use crate::{
    AuthStatus, Error, Plan, Preferences, Profile, Summary, journal,
    paths::{self, Identity, Input},
    settings::{Counts, Display, PORTABLE, PORTABLE_DISPLAY, PORTABLE_NATIVE, parse_rgb},
};

const MAX_CONFIG: u64 = 1024 * 1024;
const MAX_PRESET: u64 = 128 * 1024;
const MAX_COLLECTION: u64 = 4 * 1024 * 1024;
pub(crate) const MAX_SOURCE_BYTES: u64 = MAX_CONFIG + MAX_COLLECTION;
pub(crate) const MAX_PRESETS: usize = 64;
pub(crate) const MAX_FIELDS: usize = 1024;
const MAX_DEPTH: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MawGramVersion {
    V0_7_0,
}

impl std::str::FromStr for MawGramVersion {
    type Err = Error;
    fn from_str(version: &str) -> Result<Self, Error> {
        match version {
            "0.7.0" => Ok(Self::V0_7_0),
            _ => Err(Error::UnsupportedSchema),
        }
    }
}

/// The live format carries no reliable schema version. The caller must obtain
/// confirmation of 0.7.0. Only extera.json and optional exd_presets.json are
/// opened at this exact directory, never its siblings or account databases.
pub fn preview_mawgram(tdata_dir: &Path, version: MawGramVersion) -> Result<Plan, Error> {
    let dir = paths::checked_path(tdata_dir, true)?;
    if !dir
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("tdata"))
    {
        return Err(Error::UnsupportedSource);
    }
    match version {
        MawGramVersion::V0_7_0 => Source {
            dir,
            kind: Kind::MawGram,
        }
        .preview(),
    }
}

/// Explicit, user-selected .mawpreset or .obliquepreset outside private tdata.
pub fn preview_preset(path: &Path) -> Result<Plan, Error> {
    let path = paths::checked_path(path, false)?;
    let extension = path.extension().ok_or(Error::UnsupportedSource)?;
    let portable = extension.eq_ignore_ascii_case("obliquepreset");
    if !portable && !extension.eq_ignore_ascii_case("mawpreset") {
        return Err(Error::UnsupportedSource);
    }
    Source {
        dir: path.parent().ok_or(Error::UnsafePath)?.to_owned(),
        kind: Kind::Preset {
            name: path.file_name().ok_or(Error::UnsafePath)?.to_owned(),
            portable,
        },
    }
    .preview()
}

#[derive(Clone)]
enum Kind {
    MawGram,
    Preset {
        name: OsString,
        portable: bool,
    },
    #[cfg(feature = "fixtures")]
    Fixture,
}

#[derive(Clone)]
pub(crate) struct Source {
    dir: PathBuf,
    kind: Kind,
}

#[derive(Clone, Eq, PartialEq)]
pub(crate) struct Snapshot {
    directory: Identity,
    files: Vec<(Identity, [u8; 32])>,
}

impl Source {
    pub(crate) fn is_preset(&self) -> bool {
        matches!(self.kind, Kind::Preset { .. })
    }

    pub(crate) fn applies_explicit_only(&self) -> bool {
        matches!(
            self.kind,
            Kind::Preset {
                portable: false,
                ..
            }
        )
    }

    #[cfg(feature = "fixtures")]
    pub(crate) fn fixture(dir: PathBuf) -> Result<Plan, Error> {
        Self {
            dir,
            kind: Kind::Fixture,
        }
        .preview()
    }

    fn read(&self) -> Result<(Snapshot, Vec<Input>), Error> {
        let dir = paths::open_dir(&self.dir)?;
        let (name, cap) = match &self.kind {
            Kind::MawGram => (OsStr::new("extera.json"), MAX_CONFIG),
            Kind::Preset { name, .. } => (name.as_os_str(), MAX_PRESET),
            #[cfg(feature = "fixtures")]
            Kind::Fixture => (OsStr::new(crate::fixtures::NAME), MAX_CONFIG),
        };
        let mut inputs = vec![paths::read_file(&dir, name, cap, false)?];
        if matches!(self.kind, Kind::MawGram) {
            match paths::read_file(&dir, OsStr::new("exd_presets.json"), MAX_COLLECTION, false) {
                Ok(file) => inputs.push(file),
                Err(Error::Missing) => (),
                Err(error) => return Err(error),
            }
        }
        let snapshot = Snapshot {
            directory: paths::identity(&dir.dir_metadata()?),
            files: inputs
                .iter()
                .map(|f| (f.id, Sha256::digest(&f.data).into()))
                .collect(),
        };
        Ok((snapshot, inputs))
    }

    pub(crate) fn verify(&self, snapshot: &Snapshot) -> Result<Vec<File>, Error> {
        let (current, inputs) = self.read().map_err(|error| match error {
            Error::Missing | Error::TooLarge => Error::SourceChanged,
            other => other,
        })?;
        if &current != snapshot {
            return Err(Error::SourceChanged);
        }
        Ok(inputs.into_iter().map(|f| f.lock).collect())
    }

    pub(crate) fn check_destination(&self, destination: &Path) -> Result<(), Error> {
        let path = paths::checked_path(destination, false)?;
        if self.dir.starts_with(&path)
            || (!matches!(self.kind, Kind::Preset { .. }) && path.starts_with(&self.dir))
        {
            return Err(Error::UnsafePath);
        }
        Ok(())
    }

    fn preview(self) -> Result<Plan, Error> {
        let (snapshot, inputs) = self.read()?;
        let mut counts = Counts::default();
        let mut collection = Vec::new();
        let mut invalid_saved = BTreeSet::new();
        let mut native_export = false;
        let mut display = None;
        let root = parse_map(&inputs[0].data)?;
        #[cfg(feature = "fixtures")]
        let mut fixture = None;
        let preferences = match &self.kind {
            Kind::MawGram => {
                // Unexpected envelope or claimed schema must not be interpreted
                // as the unversioned flat format of the confirmed reference.
                if ["format", "version", "schema", "schema_version", "settings"]
                    .iter()
                    .any(|key| root.contains_key(*key))
                {
                    return Err(Error::UnsupportedSchema);
                }
                if let Some(extra) = inputs.get(1) {
                    let presets = parse_map(&extra.data)?;
                    if presets.len() > MAX_PRESETS {
                        return Err(Error::TooLarge);
                    }
                    for (name, payload) in presets {
                        if name.is_empty() || name.encode_utf16().count() > 128 {
                            return Err(Error::Malformed);
                        }
                        let prefs = Preferences::parse(raw_object(payload)?, false, &mut counts)?;
                        if prefs.len() != 0 {
                            collection.push(prefs);
                        }
                    }
                    invalid_saved = std::mem::take(&mut counts.invalid);
                }
                Preferences::parse(root, false, &mut counts)?
            }
            Kind::Preset { portable, .. } => {
                let (set, native, extra) = parse_preset(root, *portable, &mut counts)?;
                display = extra;
                native_export = native;
                set
            }
            #[cfg(feature = "fixtures")]
            Kind::Fixture => {
                let (profile, prefs) = crate::fixtures::parse(root, &mut counts)?;
                fixture = Some(profile);
                prefs
            }
        };
        if counts.accepted == 0 {
            return Err(if counts.skipped.invalid > 0 {
                Error::InvalidSetting
            } else {
                Error::NoSettings
            });
        }
        // A portable export always replaces the reviewed main set. Its
        // default layer and the merge policy are independent choices.
        let overlay = self.applies_explicit_only() || preferences.len() == 0;
        let mut profile = Profile {
            summary: Summary {
                accounts: 0,
                active: None,
                auth: AuthStatus::Unsupported,
                accepted: counts.accepted,
                skipped: counts.skipped.total() as usize,
                skipped_by_class: (counts.skipped.total() != 0).then_some(counts.skipped),
                retained: 0,
                adjusted: counts.adjusted,
                presets: collection.len(),
                loaded: None,
                source_bytes: inputs.iter().map(|f| f.data.len() as u64).sum(),
                required_bytes: 0,
            },
            native_base: native_export || overlay,
            display,
            inherited_display: false,
            preferences,
            presets: collection,
            #[cfg(feature = "fixtures")]
            slots: vec![],
            #[cfg(feature = "fixtures")]
            views: vec![],
        };
        #[cfg(feature = "fixtures")]
        if let Some(fixture) = fixture {
            fixture.install(&mut profile)?;
        }
        profile.summary.required_bytes = journal::estimate(&profile)?;
        profile.validate()?;
        Ok(Plan {
            storage: None,
            sparse: overlay.then(|| profile.preferences.clone()),
            input: crate::Input::Files(self, snapshot),
            selection: crate::Selection::Unspecified,
            invalid: counts.invalid.into_iter().collect(),
            invalid_saved: invalid_saved.into_iter().collect(),
            profile,
        })
    }
}

pub(crate) type RawMap<'a> = BTreeMap<String, &'a RawValue>;

/// Deserialize only the keys. Reject duplicate decoded keys so an escaped
/// spelling cannot silently replace an earlier choice.
struct Object<'a>(RawMap<'a>);

impl<'de> Deserialize<'de> for Object<'de> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct ObjectVisitor;
        impl<'de> Visitor<'de> for ObjectVisitor {
            type Value = Object<'de>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("object")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut input: M) -> Result<Self::Value, M::Error> {
                let mut map = BTreeMap::new();
                while let Some(key) = input.next_key::<String>()? {
                    if map.len() >= MAX_FIELDS
                        || key.is_empty()
                        || key.len() > 512
                        || key.chars().any(char::is_control)
                        || map.contains_key(&key)
                    {
                        return Err(de::Error::custom("invalid field"));
                    }
                    map.insert(key, input.next_value::<&RawValue>()?);
                }
                Ok(Object(map))
            }
        }
        d.deserialize_map(ObjectVisitor)
    }
}

/// RawValue skips the ordinary recursive visitor. Bound nesting before
/// handing anything, even a deliberately ignored field, to serde_json.
fn parse_map(bytes: &[u8]) -> Result<RawMap<'_>, Error> {
    let mut quoted = false;
    let mut escape = false;
    let mut depth = 0_usize;
    for b in bytes {
        match *b {
            _ if escape => escape = false,
            b'\\' if quoted => escape = true,
            b'"' => quoted = !quoted,
            b'{' | b'[' if !quoted => {
                depth += 1;
                if depth > MAX_DEPTH {
                    return Err(Error::TooLarge);
                }
            }
            b'}' | b']' if !quoted => depth = depth.checked_sub(1).ok_or(Error::Malformed)?,
            _ => (),
        }
    }
    if quoted || depth != 0 {
        return Err(Error::Malformed);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| Error::Malformed)?;
    serde_json::from_str::<Object>(text)
        .map(|o| o.0)
        .map_err(|_| Error::Malformed)
}

pub(crate) fn raw_object(value: &RawValue) -> Result<RawMap<'_>, Error> {
    serde_json::from_str::<Object>(value.get())
        .map(|o| o.0)
        .map_err(|_| Error::Malformed)
}

pub(crate) fn take<'a>(root: &mut RawMap<'a>, key: &str) -> Result<&'a RawValue, Error> {
    root.remove(key).ok_or(Error::Malformed)
}

pub(crate) fn format_is(root: &mut RawMap<'_>, expected: &str) -> Result<(), Error> {
    let raw = root.remove("format").ok_or(Error::UnsupportedSchema)?;
    if serde_json::from_str::<&str>(raw.get()).ok() != Some(expected) {
        return Err(Error::UnsupportedSchema);
    }
    Ok(())
}

fn parse_preset(
    mut root: RawMap<'_>,
    portable: bool,
    counts: &mut Counts,
) -> Result<(Preferences, bool, Option<Display>), Error> {
    let format = if portable {
        match root
            .get("format")
            .and_then(|value| serde_json::from_str::<&str>(value.get()).ok())
        {
            Some(PORTABLE_DISPLAY) => PORTABLE_DISPLAY,
            Some(PORTABLE_NATIVE) => PORTABLE_NATIVE,
            _ => PORTABLE,
        }
    } else {
        "mawgram-preset-v1"
    };
    format_is(&mut root, format)?;
    let native = matches!(format, PORTABLE_NATIVE | PORTABLE_DISPLAY);
    let display = if format == PORTABLE_DISPLAY {
        let raw = take(&mut root, "display")?;
        if raw.get().len() > 1024 {
            return Err(Error::TooLarge);
        }
        // Serde also accepts externally tagged unit variants as objects,
        // and explicit null for Option. Neither spelling is a V3 display.
        let fields = raw_object(raw)?;
        if fields
            .get("scheme")
            .is_none_or(|v| !v.get().starts_with('"'))
            || fields.values().any(|v| v.get() == "null")
        {
            return Err(Error::InvalidSetting);
        }
        Some(serde_json::from_str::<Display>(raw.get()).map_err(|_| Error::InvalidSetting)?)
    } else {
        None
    };
    let settings = take(&mut root, "settings")?;
    let prefs = Preferences::parse(raw_object(settings)?, portable, counts)?;
    if portable {
        let digest = take(&mut root, "sha256")?;
        if !root.is_empty()
            || counts.skipped.total() != 0
            || counts.adjusted != 0
            || serde_json::from_str::<&str>(digest.get()).ok()
                != Some(&prefs.portable_digest(native, display)?)
        {
            return Err(Error::Checksum);
        }
    } else {
        // Optional display metadata written by maw_presets_store.cpp. QString
        // measures UTF-16 units. Verify the type and bounds, then discard it.
        for (key, raw) in root {
            let limit = match key.as_str() {
                "name" => 64,
                "author" => 48,
                "description" => 220,
                "accent" => 7,
                _ => return Err(Error::UnsupportedSchema),
            };
            // A JSON escape may take six bytes per UTF-16 code unit.
            if raw.get().len() > 6 * limit + 2 {
                return Err(Error::Malformed);
            }
            let value = zeroize::Zeroizing::new(
                serde_json::from_str::<String>(raw.get()).map_err(|_| Error::Malformed)?,
            );
            if value.encode_utf16().count() > limit
                || (key == "accent" && parse_rgb(&value).is_none())
            {
                return Err(Error::Malformed);
            }
        }
    }
    Ok((prefs, native, display))
}
