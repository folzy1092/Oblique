// SPDX-License-Identifier: GPL-3.0-or-later
//! What the worker does about a lost connection, and what it never repeats.
use std::time::Instant;

use crate::{Failure, VaultError};

/// The state of the worker while the account is offline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Link {
    /// Nothing happens until the person connects.
    #[default]
    Idle,
    /// The same, and another attempt would fail in the same way.
    Refused,
    /// An attempt is under way or has succeeded.
    Working,
    /// The next attempt starts at `at`.
    Waiting { at: Instant },
}

impl Link {
    pub(crate) fn offline(next: Option<Instant>, refused: bool) -> Self {
        match next {
            Some(at) => Self::Waiting { at },
            None if refused => Self::Refused,
            None => Self::Idle,
        }
    }
}

/// No number of attempts changes these answers.
pub(crate) fn hopeless(failure: Failure) -> bool {
    matches!(
        failure,
        Failure::Revoked
            | Failure::ConflictingSession
            | Failure::Identity
            | Failure::Credentials
            | Failure::Vault(VaultError::Corrupt | VaultError::Locked)
    )
}
