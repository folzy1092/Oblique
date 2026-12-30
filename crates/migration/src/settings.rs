// SPDX-License-Identifier: GPL-3.0-or-later
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use crate::{
    Error,
    rules::{RULES, Rule, rule},
};

pub(crate) const PORTABLE: &str = "oblique-preferences-v1";
/// V1 always meant a full set on top of MawGram's defaults. The choice
/// cannot be recovered from old files which omitted all style switches.
pub(crate) const PORTABLE_NATIVE: &str = "oblique-native-preferences-v2";

pub(crate) const PORTABLE_DISPLAY: &str = "oblique-display-v3";

/// Oblique's additional display settings have a separate, closed schema. They
/// are never read from a legacy config, a plugin or arbitrary JSON metadata.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Scheme {
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Display {
    pub scheme: Scheme,
    pub compact: bool,
    pub profile: bool,
    pub hide_archive: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub player_index: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub small_radius: Option<u8>,
}

impl Display {
    pub(crate) fn validate(self, prefs: &Preferences) -> Result<(), Error> {
        if !prefs.contains_explicit("maw_rail_items")
            || !prefs.contains_explicit("maw_glass_radius")
            || self.small_radius.is_some_and(|value| {
                !(3..8).contains(&value) || prefs.integer("maw_glass_radius") != Some(8)
            })
            || self.player_index.is_some_and(|index| {
                let actions = prefs
                    .rail_items(false)
                    .filter(|item| {
                        matches!(
                            *item,
                            "chats" | "contacts" | "archive" | "search" | "settings" | "night"
                        )
                    })
                    .count();
                usize::from(index) > actions
            })
        {
            return Err(Error::InvalidSetting);
        }
        Ok(())
    }

    // An explicit legacy patch takes precedence over an earlier native choice,
    // including when the fallback (eight pixels) happens to match the patch.
    pub(crate) fn overlay(mut self, patch: &Preferences) -> Self {
        if patch.contains_explicit("maw_glass_radius") {
            self.small_radius = None;
        }
        if patch.contains_explicit("maw_rail_items") {
            self.player_index = None;
        }
        self
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Style {
    GlassMd3e,
    Md3e,
    BaseMd3,
    Telegram,
}

/// No arbitrary strings survive validation. Text is restricted to a canonical
/// RGB color and two lists of known navigation items.
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(untagged)]
enum Value {
    Switch(bool),
    Number(i32),
    Text(String),
}

impl Value {
    fn checked(self, spec: Rule) -> Result<(Self, bool), Error> {
        match (spec, self) {
            (Rule::Bool(_), Self::Switch(b)) => Ok((Self::Switch(b), false)),
            (Rule::Integer(_, lo, hi), Self::Number(n)) => {
                let safe = n.clamp(lo, hi);
                Ok((Self::Number(safe), safe != n))
            }
            (Rule::Color(_), Self::Text(s)) => {
                let normalized = s.trim().to_ascii_uppercase();
                parse_rgb(&normalized).ok_or(Error::InvalidSetting)?;
                Ok((Self::Text(normalized), false))
            }
            (Rule::Rail(_), Self::Text(s)) => {
                if s.len() > 96 {
                    return Err(Error::InvalidSetting);
                }
                let mut items = Vec::new();
                for name in s.split(',').map(str::trim) {
                    match name {
                        "chats" | "contacts" | "calls" | "saved" | "settings" | "search"
                        | "archive" | "plugins" | "night" => {
                            if !items.contains(&name) {
                                items.push(name);
                            }
                        }
                        "" | "ghost" | "ai" => (),
                        // maw_side_rail.cpp::ActiveIds ignores an ID it does
                        // not know. Its preset reader accepts this alphabet.
                        _ if name
                            .bytes()
                            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_')) => {}
                        _ => return Err(Error::InvalidSetting),
                    }
                }
                let canonical = items.join(",");
                let changed = canonical != s;
                Ok((Self::Text(canonical), changed))
            }
            _ => Err(Error::InvalidSetting),
        }
    }
}

pub(crate) fn parse_rgb(text: &str) -> Option<[u8; 3]> {
    let hex = text.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let number = u32::from_str_radix(hex, 16).ok()?;
    let [_, red, green, blue] = number.to_be_bytes();
    Some([red, green, blue])
}

/// Canonical overrides. Missing values resolve through the versioned MawGram
/// defaults, including in sparse extera.json files. No setting executes code.
#[derive(Clone, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Preferences(BTreeMap<String, Value>);

/// Aggregate diagnostics only. Classification never inspects the skipped value
/// and does not preserve the input key, its spelling, or a path.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Skipped {
    pub plugins: u32,
    pub connections: u32,
    pub local: u32,
    pub restricted: u32,
    pub other: u32,
    /// Known settings whose value the pinned reader would also refuse. Older
    /// records never contain them and keep their exact bytes.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub invalid: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl Skipped {
    fn record(&mut self, key: &str) {
        let bucket = if key.starts_with("plugins_") || key.starts_with("guard_") {
            &mut self.plugins
        } else if ["ws_proxy", "mtproxy_", "ai_chat_", "port_llm_", "exd_sync_"]
            .iter()
            .any(|prefix| key.starts_with(prefix))
        {
            &mut self.connections
        } else if matches!(
            key,
            "maw_video_bg_path"
                | "maw_wallpapers_library"
                | "maw_wallpapers_active_id"
                | "maw_chat_wallpapers"
                | "maw_quick_bar_peers"
                | "maw_keep_unread_peers"
                | "keep_locally_peers"
                | "notify_sound"
                | "ringtone_sound"
        ) {
            &mut self.local
        } else if key.starts_with("ayu_")
            || key.starts_with("ghost_")
            || matches!(
                key,
                "local_premium"
                    | "local_premium_emoji"
                    | "premium_no_ads"
                    | "poll_results_before_voting"
                    | "deleted_mark"
                    | "translucent_deleted"
                    | "exd_save_ttl"
            )
        {
            &mut self.restricted
        } else {
            &mut self.other
        };
        *bucket += 1;
    }

    pub(crate) fn total(self) -> u64 {
        [
            self.plugins,
            self.connections,
            self.local,
            self.restricted,
            self.other,
            self.invalid,
        ]
        .into_iter()
        .map(u64::from)
        .sum()
    }
}

#[derive(Default)]
pub(crate) struct Counts {
    pub(crate) accepted: usize,
    pub(crate) skipped: Skipped,
    pub(crate) adjusted: usize,
    /// Names from RULES for the review only, never recorded in the journal.
    pub(crate) invalid: BTreeSet<&'static str>,
}

/// Qt reads 20.0 and 2e1 as the integer 20. A fraction or a number outside
/// the range has no faithful integer, so it stays invalid.
fn whole(raw: &RawValue) -> Option<i32> {
    let number: f64 = serde_json::from_str(raw.get()).ok()?;
    let value = number as i32;
    (f64::from(value) == number).then_some(value)
}

impl Preferences {
    /// An Oblique export is checksummed and must be exact. MawGram drops one
    /// invalid value and keeps the rest (maw_presets_store.cpp::Sanitize), so
    /// a single bad field must not hide every other choice. It is counted.
    pub(crate) fn parse<'a>(
        fields: impl IntoIterator<Item = (String, &'a RawValue)>,
        exact: bool,
        counts: &mut Counts,
    ) -> Result<Self, Error> {
        let mut map = BTreeMap::new();
        for (key, raw) in fields {
            // Never deserialize the value of a skipped field, even if it is a
            // secret, an unknown object, a file path or opaque plugin state.
            let Some((known, spec)) = rule(&key) else {
                counts.skipped.record(&key);
                continue;
            };
            let (safe, adjusted) = match Self::value(known, spec, exact, raw) {
                Ok(result) => result,
                Err(error) if exact => return Err(error),
                Err(_) => {
                    counts.skipped.invalid += 1;
                    counts.invalid.insert(known);
                    continue;
                }
            };
            counts.accepted += 1;
            counts.adjusted += usize::from(adjusted);
            map.insert(known.to_owned(), safe);
        }
        Ok(Self(map))
    }

    fn value(known: &str, spec: Rule, exact: bool, raw: &RawValue) -> Result<(Value, bool), Error> {
        if raw.get().len() > 1024 {
            return Err(Error::InvalidSetting);
        }
        let value = match serde_json::from_str(raw.get()) {
            // Sanitize lowercases a list of items before checking it.
            Ok(Value::Text(text)) if !exact && matches!(spec, Rule::Rail(_)) => {
                let lower = Value::Text(text.to_ascii_lowercase());
                let changed = lower != Value::Text(text);
                return lower
                    .checked(spec)
                    .map(|(value, adjusted)| (value, adjusted || changed));
            }
            Ok(value) => value,
            Err(_) if exact => return Err(Error::InvalidSetting),
            Err(_) => Value::Number(whole(raw).ok_or(Error::InvalidSetting)?),
        };
        // These numbers identify distinct actions, not a magnitude. An
        // unknown negative action must not become a reply on a double click.
        match (known, &value) {
            ("maw_studio_bg_style", Value::Number(n)) if !(-1..=6).contains(n) => {
                Ok((Value::Number(0), true))
            }
            ("double_click_incoming" | "double_click_outgoing", Value::Number(n))
                if !(0..=5).contains(n) =>
            {
                Ok((Value::Number(5), true))
            }
            _ => value.checked(spec),
        }
    }

    pub(crate) fn validate(&self) -> Result<(), Error> {
        for (k, v) in &self.0 {
            let (_, spec) = rule(k).ok_or(Error::CorruptJournal)?;
            if v.clone()
                .checked(spec)
                .map_err(|_| Error::CorruptJournal)?
                .0
                != *v
            {
                return Err(Error::CorruptJournal);
            }
        }
        Ok(())
    }

    pub(crate) fn retain_missing(&mut self, existing: &Self) {
        for (key, value) in &existing.0 {
            self.0.entry(key.clone()).or_insert_with(|| value.clone());
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn canonical_len(&self) -> Result<u64, Error> {
        serde_json::to_vec(self)
            .map(|bytes| bytes.len() as u64)
            .map_err(|_| Error::Malformed)
    }

    pub(crate) fn contains_patch(&self, patch: &Self) -> bool {
        patch
            .0
            .iter()
            .all(|(key, value)| self.0.get(key) == Some(value))
    }

    /// Include explicit overrides equal to a MawGram default. They can still
    /// change native settings, even when the merged key diff would be empty.
    pub fn explicit_keys(&self) -> impl Iterator<Item = &'static str> + '_ {
        Self::supported_keys().filter(|key| self.contains_explicit(key))
    }

    pub fn supported_keys() -> impl ExactSizeIterator<Item = &'static str> {
        RULES.iter().map(|r| r.0)
    }

    pub fn contains_explicit(&self, key: &str) -> bool {
        self.0.contains_key(key)
    }

    /// Compare the actual saved overrides without filling missing values.
    /// An absent field and an explicit default differ when the default
    /// layer changes or a user has already edited the native preference.
    pub fn explicit_differences<'a>(
        &'a self,
        other: &'a Self,
    ) -> impl Iterator<Item = &'static str> + 'a {
        Self::supported_keys().filter(|key| self.0.get(*key) != other.0.get(*key))
    }

    /// Compare the values after applying MawGram defaults on both sides.
    pub fn differences<'a>(&'a self, other: &'a Self) -> impl Iterator<Item = &'static str> + 'a {
        Self::supported_keys().filter(|key| {
            self.bool(key) != other.bool(key)
                || self.integer(key) != other.integer(key)
                || self.text(key) != other.text(key)
        })
    }

    pub fn bool(&self, key: &str) -> Option<bool> {
        let (_, Rule::Bool(default)) = rule(key)? else {
            return None;
        };
        match self.0.get(key) {
            Some(Value::Switch(value)) => Some(*value),
            _ => Some(default),
        }
    }

    pub fn integer(&self, key: &str) -> Option<i32> {
        let (_, Rule::Integer(default, _, _)) = rule(key)? else {
            return None;
        };
        match self.0.get(key) {
            Some(Value::Number(value)) => Some(*value),
            _ => Some(default),
        }
    }

    fn text(&self, key: &str) -> Option<&str> {
        let (_, Rule::Color(default) | Rule::Rail(default)) = rule(key)? else {
            return None;
        };
        match self.0.get(key) {
            Some(Value::Text(value)) => Some(value.as_str()),
            _ => Some(default),
        }
    }

    pub fn rail_items(&self, bottom: bool) -> impl Iterator<Item = &str> {
        self.text(if bottom {
            "maw_rail_bottom_items"
        } else {
            "maw_rail_items"
        })
        .unwrap_or_default()
        .split(',')
        .filter(|item| !item.is_empty())
    }

    /// Mirrors maw_glass.cpp, including Glass taking priority over base MD3.
    pub fn style(&self) -> Style {
        if self.bool("maw_glass") == Some(true) {
            Style::GlassMd3e
        } else if self.bool("md3") != Some(true) {
            Style::Telegram
        } else if self.bool("maw_base_md3") == Some(true) {
            Style::BaseMd3
        } else {
            Style::Md3e
        }
    }

    pub fn accent(&self) -> [u8; 3] {
        self.text("maw_accent_color")
            .and_then(parse_rgb)
            .unwrap_or([0xA6, 0x97, 0x9C])
    }

    /// Native controls may set only typed, in-range entries in the same
    /// allowlist as the importer. Never truncate or coerce edits on export.
    fn set(&mut self, key: &str, value: Value) -> Result<(), Error> {
        let (key, spec) = rule(key).ok_or(Error::InvalidSetting)?;
        let (checked, adjusted) = value.checked(spec)?;
        if adjusted {
            return Err(Error::InvalidSetting);
        }
        self.0.insert(key.into(), checked);
        Ok(())
    }

    pub fn set_switch(&mut self, key: &str, value: bool) -> Result<(), Error> {
        self.set(key, Value::Switch(value))
    }

    pub fn set_number(&mut self, key: &str, value: i32) -> Result<(), Error> {
        self.set(key, Value::Number(value))
    }

    pub fn set_rail(&mut self, bottom: bool, items: &[&str]) -> Result<(), Error> {
        if items.len() > 9
            || items
                .iter()
                .any(|s| s.is_empty() || s.len() > 8 || s.contains(','))
        {
            return Err(Error::InvalidSetting);
        }
        let key = if bottom {
            "maw_rail_bottom_items"
        } else {
            "maw_rail_items"
        };
        self.set(key, Value::Text(items.join(",")))
    }

    pub fn set_accent(&mut self, [r, g, b]: [u8; 3]) -> Result<(), Error> {
        self.set(
            "maw_accent_color",
            Value::Text(format!("#{r:02X}{g:02X}{b:02X}")),
        )
    }

    pub(crate) fn portable_digest(
        &self,
        native: bool,
        display: Option<Display>,
    ) -> Result<String, Error> {
        let bytes = serde_json::to_vec(self).map_err(|_| Error::Malformed)?;
        let mut digest = Sha256::new();
        if let Some(extra) = display {
            if !native {
                return Err(Error::InvalidSetting);
            }
            extra.validate(self)?;
            digest.update(PORTABLE_DISPLAY.as_bytes());
            digest.update([0]);
            digest.update(serde_json::to_vec(&extra).map_err(|_| Error::Malformed)?);
            digest.update([0]);
        } else if native {
            // Include the interpretation in the integrity check. Keep the
            // original byte sequence for every previously valid V1 file.
            digest.update(PORTABLE_NATIVE.as_bytes());
            digest.update([0]);
        }
        digest.update(bytes);
        Ok(format!("{:x}", digest.finalize()))
    }

    pub(crate) fn export(&self, native: bool, display: Option<Display>) -> Result<Vec<u8>, Error> {
        self.validate()?;
        if self.0.is_empty() {
            return Err(Error::NoSettings);
        }
        #[derive(Serialize)]
        struct Portable<'a> {
            format: &'static str,
            settings: &'a Preferences,
            #[serde(skip_serializing_if = "Option::is_none")]
            display: Option<Display>,
            sha256: String,
        }
        serde_json::to_vec(&Portable {
            format: if display.is_some() {
                PORTABLE_DISPLAY
            } else if native {
                PORTABLE_NATIVE
            } else {
                PORTABLE
            },
            settings: self,
            display,
            sha256: self.portable_digest(native, display)?,
        })
        .map_err(|_| Error::Malformed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_wallpaper_ids_never_select_a_random_or_unrelated_effect() {
        for id in [i32::MIN, -2, -1, 0, 1, 2, 3, 4, 5, 6, 7, i32::MAX] {
            let mut counts = Counts::default();
            let raw = RawValue::from_string(id.to_string()).unwrap();
            let key = "maw_studio_bg_style";
            let prefs =
                Preferences::parse([(key.to_owned(), raw.as_ref())], true, &mut counts).unwrap();
            let valid = (-1..=6).contains(&id);
            assert_eq!(prefs.integer(key), Some(if valid { id } else { 0 }));
            assert_eq!((counts.accepted, counts.adjusted), (1, usize::from(!valid)));
        }
    }

    #[test]
    fn unknown_gestures_cannot_enable_an_action() {
        for key in ["double_click_incoming", "double_click_outgoing"] {
            for number in [i32::MIN, -1, 0, 1, 2, 3, 4, 5, 6, i32::MAX] {
                let mut counts = Counts::default();
                let raw = RawValue::from_string(number.to_string()).unwrap();
                let prefs = Preferences::parse([(key.to_owned(), raw.as_ref())], true, &mut counts)
                    .unwrap();
                let unknown = !(0..=5).contains(&number);
                assert_eq!(prefs.integer(key), Some(if unknown { 5 } else { number }));
                assert_eq!(
                    (counts.accepted, counts.adjusted),
                    (1, usize::from(unknown))
                );
                prefs.validate().unwrap();
            }
        }
    }

    #[test]
    fn rules_are_unique_and_defaults_round_trip() {
        assert!(RULES.windows(2).all(|pair| pair[0].0 < pair[1].0));
        let defaults = Preferences::default();
        for &(key, spec) in RULES {
            let v = match spec {
                Rule::Bool(_) => Value::Switch(defaults.bool(key).unwrap()),
                Rule::Integer(_, _, _) => Value::Number(defaults.integer(key).unwrap()),
                Rule::Color(_) | Rule::Rail(_) => {
                    Value::Text(defaults.text(key).unwrap().to_string())
                }
            };
            let (checked, adjusted) = v.clone().checked(spec).unwrap();
            assert!(!adjusted && checked == v, "invalid default for {key}");
        }
    }
}
