//! F-10, compact ID format from MawGram's unmerged 266d21cb branch.
//! Format validation establishes no authority over real peers. Only a
//! fixed, explicitly labelled sample can enter the local lab renderer.
#![forbid(unsafe_code)]

use serde::{Deserialize, Deserializer, de};
use serde_json::value::RawValue;
use std::collections::HashSet;

#[cfg(any(test, feature = "lab"))]
mod lab;
#[cfg(feature = "lab")]
pub use lab::preview;
#[cfg(test)]
mod tests;

const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_ID: u64 = (1 << 48) - 1;

#[derive(PartialEq, Eq, Hash)]
struct Id(u64);

#[derive(Deserialize, PartialEq, Eq)]
struct Lists {
    supporters: HashSet<Id>,
    #[serde(rename = "supporterChannels")]
    channels: HashSet<Id>,
}

/// Structural validation only. Neither raw IDs nor a badge assignment
/// API are exposed. There is no approved live issuer in this build.
#[derive(PartialEq, Eq)]
pub struct Snapshot(Lists);

/// Does not contain raw input, IDs, field names or parser diagnostics.
#[derive(Debug, PartialEq, Eq)]
pub struct InvalidSnapshot;

impl Snapshot {
    pub fn parse(bytes: &[u8]) -> Result<Self, InvalidSnapshot> {
        if bytes.is_empty() || bytes.len() > MAX_BYTES || !bounded_object(bytes) {
            return Err(InvalidSnapshot);
        }
        let input = std::str::from_utf8(bytes).map_err(|_| InvalidSnapshot)?;
        serde_json::from_str(input)
            .map(Self)
            .map_err(|_| InvalidSnapshot)
    }

    /// Number of distinct (user, channel) entries, counted separately.
    pub fn counts(&self) -> (usize, usize) {
        (self.0.supporters.len(), self.0.channels.len())
    }
}

// A derived struct also accepts positional arrays. Require the original
// object format and bound nesting even in ignored metadata and RawValue.
fn bounded_object(bytes: &[u8]) -> bool {
    if bytes.trim_ascii_start().first() != Some(&b'{') {
        return false;
    }
    let mut quoted = false;
    let mut depth = 0usize;
    let mut cursor = bytes.iter();
    while let Some(&byte) = cursor.next() {
        match byte {
            b'\\' if quoted => {
                cursor.next();
            }
            b'"' => quoted = !quoted,
            b'[' | b'{' if !quoted => {
                depth += 1;
                if depth > 32 {
                    return false;
                }
            }
            b']' | b'}' if !quoted => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    depth == 0 && !quoted
}

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = <&RawValue>::deserialize(deserializer)?.get();
        let id = if raw.starts_with('"') {
            // Up to fifteen digits, each possibly escaped as \u0030.
            (raw.len() <= 15 * 6 + 2)
                .then(|| serde_json::from_str::<String>(raw).ok())
                .flatten()
                .filter(|s| s.len() <= 15 && s.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|s| s.parse().ok())
        } else {
            integral_number(raw)
        };
        id.filter(|n| (1..=MAX_ID).contains(n))
            .map(Self)
            .ok_or_else(|| de::Error::custom("invalid supporter entry"))
    }
}

// The branch accepts whole JSON numbers (including 1.0 or 1e2). Work
// directly on the validated token so a rounded fraction can never match
// another identity. For an exact integer all digits after the shifted
// decimal point must be zero. No allocation or loop depends on exponent.
fn integral_number(token: &str) -> Option<u64> {
    if !token.as_bytes().first()?.is_ascii_digit() {
        return None;
    }
    if !token.contains(['.', 'e', 'E']) {
        return token.parse().ok();
    }
    let (base, exponent) = match token.split_once(['e', 'E']) {
        Some((base, exp)) => (base, exp.parse::<i32>().ok()?),
        None => (token, 0),
    };
    let (whole, fraction) = base.split_once('.').unwrap_or((base, ""));
    let point = i32::try_from(whole.len()).ok()?.checked_add(exponent)?;
    let point = usize::try_from(point).ok()?;
    let mut result = 0u64;
    for (index, digit) in whole.bytes().chain(fraction.bytes()).enumerate() {
        if index < point {
            result = result
                .checked_mul(10)?
                .checked_add(u64::from(digit - b'0'))?;
        } else if digit != b'0' {
            return None;
        }
    }
    let padding = point.saturating_sub(whole.len() + fraction.len());
    result.checked_mul(10u64.checked_pow(padding.try_into().ok()?)?)
}
