//! OB-UNREAD-01 / UI-05, NET-05: presentation-only unread badge and filter.
//!
//! The trusted dialog adapter supplies the current scoped count and manual
//! mark. Unknown is not a read receipt or a reason to synthesize a message.
//! No RPC, account storage, dialog mutation or notification side effects.

/// The badge's display text uses the current Oblique list behavior: compact
/// counts cap at `999+`; disabling number rounding shows all decimal digits.
/// The separate generic MawGram K/M/B formatter is not the dialog badge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UnreadBadge {
    Hidden,
    Dot,
    Count(String),
}

/// `None` count means the snapshot is unavailable; `None` mark means that
/// the manual mark is unknown. A known positive count always wins. Unknown
/// count never yields a badge or unread-filter match based on a mark alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnreadState {
    count: Option<u32>,
    manual_mark: Option<bool>,
}

impl UnreadState {
    pub const fn new(count: Option<u32>, manual_mark: Option<bool>) -> Self {
        Self { count, manual_mark }
    }

    pub const fn count(self) -> Option<u32> {
        self.count
    }

    /// Apply a confirmed manual-mark clear to this local value only. A real
    /// adapter must verify the server/account/event; this never marks messages
    /// read or changes the known message count (including an unknown count).
    pub const fn clear_mark(self) -> Self {
        Self::new(self.count, Some(false))
    }

    /// Shared decision for the unread filter and badge. Unknown is excluded
    /// rather than treated as a positive match; it is not asserted read.
    pub const fn is_unread(self) -> bool {
        match self.count {
            Some(0) => matches!(self.manual_mark, Some(true)),
            Some(_) => true,
            None => false,
        }
    }

    pub fn badge(self, disable_number_rounding: bool) -> UnreadBadge {
        if !self.is_unread() {
            return UnreadBadge::Hidden;
        }
        match self.count {
            Some(0) => UnreadBadge::Dot,
            Some(count) => UnreadBadge::Count(if !disable_number_rounding && count >= 1000 {
                "999+".to_owned()
            } else {
                count.to_string()
            }),
            None => UnreadBadge::Hidden,
        }
    }
}

/// Convenience adapter for a dialog with a known unsigned count.
pub const fn is_unread(count: u32, manual_mark: Option<bool>) -> bool {
    UnreadState::new(Some(count), manual_mark).is_unread()
}

/// Convenience adapter for the existing known-count chat row.
pub fn badge(count: u32, manual_mark: Option<bool>, disable_number_rounding: bool) -> UnreadBadge {
    UnreadState::new(Some(count), manual_mark).badge(disable_number_rounding)
}
