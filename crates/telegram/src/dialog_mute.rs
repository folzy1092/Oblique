//! OB-MUTE-01 / UI-05, NET-05: presentation-only dialog mute state.
//!
//! No RPC, clock reads, system notification dispatch, or account storage. The
//! trusted dialog adapter must supply the state for the current account/peer
//! and distinguish an absent override in a known snapshot (inherit) from an
//! unread or unavailable snapshot (unknown). Telegram's separate `silent`
//! flag is not an alias for `mute_until` and is not interpreted here.

/// The `mute_until` sentinel used by Telegram Desktop for indefinite mute.
pub const PROTOCOL_FOREVER: i64 = i32::MAX as i64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MuteError {
    NegativeTime,
    NegativeDuration,
    InvalidProtocolValue,
    Overflow,
}

/// Explicit Unix seconds. The caller supplies the observation time instead of
/// coupling display state to an implicit wall clock. Negative dates are not
/// valid mute observations. No conversion to milliseconds or subtraction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct UnixTime(i64);

impl UnixTime {
    pub fn new(seconds: i64) -> Result<Self, MuteError> {
        if seconds < 0 {
            return Err(MuteError::NegativeTime);
        }
        Ok(Self(seconds))
    }

    pub fn seconds(self) -> i64 {
        self.0
    }
}

/// A known explicit mute policy (category or dialog). `Audible` only means no
/// mute restriction in this model; OS settings and other notification options
/// can still prevent an actual notification or sound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MuteSetting {
    Audible,
    Until(UnixTime),
    Forever,
}

impl MuteSetting {
    /// Decode a *present* Telegram `mute_until` int. Zero is explicit unmute;
    /// the signed 32-bit maximum means permanent mute, not a date to expire.
    /// Absent fields are represented separately by the trusted adapter.
    /// A negative value or an out-of-range value is malformed, not audible.
    pub fn from_protocol(value: i64) -> Result<Self, MuteError> {
        match value {
            0 => Ok(Self::Audible),
            PROTOCOL_FOREVER => Ok(Self::Forever),
            1..PROTOCOL_FOREVER => Ok(Self::Until(UnixTime::new(value)?)),
            _ => Err(MuteError::InvalidProtocolValue),
        }
    }

    /// Construct a finite *local model* deadline. This does not encode or
    /// authorize a Telegram request. It uses i64 Unix time independently of
    /// the protocol sentinel; a later wire adapter must validate its format.
    /// Zero duration is explicit unmute and overflow fails closed.
    pub fn for_duration(now: UnixTime, seconds: i64) -> Result<Self, MuteError> {
        if seconds < 0 {
            return Err(MuteError::NegativeDuration);
        }
        if seconds == 0 {
            return Ok(Self::Audible);
        }
        let deadline = now.0.checked_add(seconds).ok_or(MuteError::Overflow)?;
        Ok(Self::Until(UnixTime(deadline)))
    }

    pub fn effective(self, now: UnixTime) -> MuteState {
        match self {
            Self::Forever => MuteState::MutedForever,
            Self::Until(expiry) if now < expiry => MuteState::MutedUntil(expiry),
            Self::Audible | Self::Until(_) => MuteState::Audible,
        }
    }
}

/// An absent override is meaningful only in a known dialog snapshot.
/// `Unknown` does not silently inherit or claim an audible dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogMute {
    Unknown,
    Inherit,
    Explicit(MuteSetting),
}

impl DialogMute {
    /// Apply category policy only when the adapter knows the dialog inherits.
    /// An expired explicit mute is explicit audible; it does not implicitly
    /// reset to a still-muted category. Reset is a distinct model operation.
    /// `None` category means unavailable or unknown, not an audible default.
    pub fn effective(self, category: Option<MuteSetting>, now: UnixTime) -> MuteState {
        match self {
            Self::Unknown => MuteState::Unknown,
            Self::Explicit(setting) => setting.effective(now),
            Self::Inherit => category.map_or(MuteState::Unknown, |setting| setting.effective(now)),
        }
    }

    /// Model a confirmed reset to inherited settings. This is a pure value
    /// transition, not permission to change a real account or send an RPC.
    pub fn reset(self) -> Self {
        Self::Inherit
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MuteState {
    Unknown,
    Audible,
    MutedUntil(UnixTime),
    MutedForever,
}

impl MuteState {
    /// A tri-state display hint: unknown must remain distinguishable from a
    /// known unmuted dialog, even if the UI draws no badge for either state.
    pub fn is_muted(self) -> Option<bool> {
        match self {
            Self::Unknown => None,
            Self::Audible => Some(false),
            Self::MutedUntil(_) | Self::MutedForever => Some(true),
        }
    }
}
