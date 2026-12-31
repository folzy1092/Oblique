// SPDX-License-Identifier: GPL-3.0-or-later
//! Isolated ordinary anonymous poll creation planner; no RPC, persistence or UI.
//! Layer 233: Poll.multiple_choice and InputPollAnswer (TextWithEntities,
//! optional InputMedia). Input answers have no client-assigned option bytes.
//! This slice omits quiz, public voters, open answers, media, scheduling and
//! channels. Do not construct PollAnswer (the output type) for input answers.
//! The authenticated adapter must recheck the account lease, resolved peer,
//! non-bot direct/basic group and current send/poll permissions at confirmation
//! and immediately before dispatch. Unknown rights are not permission. Bind
//! the explicit user confirmation to the exact canonical draft shown in UI.
//! Use a fresh nonzero sendMedia random_id; no automatic retry after dispatch,
//! even across adapter recreation. This process-local planner is not a
//! persistent duplicate fence or proof of delivery.
use std::sync::atomic::{AtomicU64, Ordering};

/// Conservative UTF-16 limits also bound scalar count and UTF-8 bytes.
pub const MAX_QUESTION_CHARS: usize = 300;
pub const MAX_OPTION_CHARS: usize = 100;
pub const MAX_OPTIONS: usize = 10;
static NEXT_LIFETIME: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Scope {
    account: u64,
    generation: u64,
    peer: i64,
}

impl Scope {
    pub fn new(account: u64, generation: u64, peer: i64) -> Option<Self> {
        (matches!(account, 1..=100)
            && generation != 0
            && ((1..=0xffffffffff).contains(&peer) || (-999_999_999_999..=-1).contains(&peer)))
        .then_some(Self {
            account,
            generation,
            peer,
        })
    }
    pub fn peer(self) -> i64 {
        self.peer
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Single,
    Multiple,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Invalid {
    Question,
    OptionCount,
    Option,
    DuplicateOption,
}

pub struct Draft {
    question: String,
    options: Vec<String>,
    mode: Mode,
}

fn valid_text(value: &str, max_chars: usize) -> bool {
    !value.is_empty() && value.len() <= max_chars * 4
        && value.encode_utf16().count() <= max_chars
        && !value.chars().any(|c| c.is_control() ||
            matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200b}' | '\u{feff}'))
        && value.chars().any(|c| !c.is_whitespace())
}

impl Draft {
    /// Validate raw bounds before trimming so padding cannot evade bounds.
    /// The caller previews exactly these getters, including canonical trim.
    pub fn new(question: &str, options: &[&str], mode: Mode) -> Result<Self, Invalid> {
        if !valid_text(question, MAX_QUESTION_CHARS) {
            return Err(Invalid::Question);
        }
        if !(2..=MAX_OPTIONS).contains(&options.len()) {
            return Err(Invalid::OptionCount);
        }
        let mut canonical: Vec<String> = Vec::with_capacity(options.len());
        for option in options {
            if !valid_text(option, MAX_OPTION_CHARS) {
                return Err(Invalid::Option);
            }
            let trimmed = option.trim();
            if canonical
                .iter()
                .any(|s| s.to_lowercase() == trimmed.to_lowercase())
            {
                return Err(Invalid::DuplicateOption);
            }
            canonical.push(trimmed.to_owned());
        }
        Ok(Self {
            question: question.trim().to_owned(),
            options: canonical,
            mode,
        })
    }
    pub fn question(&self) -> &str {
        &self.question
    }
    pub fn options(&self) -> impl ExactSizeIterator<Item = &str> {
        self.options.iter().map(String::as_str)
    }
    pub fn mode(&self) -> Mode {
        self.mode
    }
}

/// A verified current adapter decision, not an inference from the numeric ID.
/// Other includes unknown, self-chat, bot, channel, and unsupported peers.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Access {
    DirectAllowed,
    BasicGroupAllowed,
    OtherOrDenied,
}

impl Access {
    fn allows(self, scope: Scope) -> bool {
        matches!(
            (self, scope.peer),
            (Self::DirectAllowed, 1..) | (Self::BasicGroupAllowed, ..=-1)
        )
    }
}

/// Non-Clone, immutable one-action grant. No send happens here.
pub struct Consent {
    scope: Scope,
    draft: Draft,
}

impl Consent {
    pub fn confirm(
        scope: Scope,
        draft: Draft,
        access: Access,
        explicitly_confirmed: bool,
    ) -> Option<Self> {
        (explicitly_confirmed && access.allows(scope)).then_some(Self { scope, draft })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Ready,
    AwaitingAck,
    Accepted,
    Refused,
    Cancelled,
    Uncertain,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Ack {
    /// Adapter has positively correlated the server result to the creation.
    Accepted,
    /// Explicit, correlated server rejection; never infer from a timeout.
    Refused,
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Ticket {
    lifetime: u64,
    scope: Scope,
}

/// Immutable projection of one input payload, not a network request.
/// Encode responses using Layer233 InputPollAnswer, not generated IDs.
/// Set public_voters=false, quiz=false, open_answers=false; no attached media,
/// correct answers or solution; no automatic close or additional fields.
/// The adapter must map protocol defaults explicitly and keep the question
/// and options as plain TextWithEntities with empty entity lists.
pub struct Request<'a> {
    ticket: Ticket,
    random_id: i64,
    draft: &'a Draft,
}
impl Request<'_> {
    pub fn ticket(&self) -> Ticket {
        self.ticket
    }
    pub fn peer(&self) -> i64 {
        self.ticket.scope.peer
    }
    pub fn random_id(&self) -> i64 {
        self.random_id
    }
    pub fn question(&self) -> &str {
        self.draft.question()
    }
    pub fn options(&self) -> impl ExactSizeIterator<Item = &str> {
        self.draft.options()
    }
    pub fn multiple_choice(&self) -> bool {
        self.draft.mode() == Mode::Multiple
    }
}

pub struct Plan {
    scope: Scope,
    draft: Draft,
    random_id: i64,
    ticket: Ticket,
    state: State,
}

impl Plan {
    pub fn begin(consent: Consent, random_id: i64) -> Option<Self> {
        if random_id == 0 {
            return None;
        }
        let lifetime = NEXT_LIFETIME
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .ok()?;
        Some(Self {
            scope: consent.scope,
            draft: consent.draft,
            random_id,
            ticket: Ticket {
                lifetime,
                scope: consent.scope,
            },
            state: State::Ready,
        })
    }
    pub fn state(&self) -> State {
        self.state
    }

    /// Hand off once. Lease/rights are revalidated by caller under its send
    /// fence; a later transport failure is never interpreted as an unsent job.
    pub fn take_request(&mut self, current: Scope, access: Access) -> Option<Request<'_>> {
        if self.scope != current || !access.allows(current) {
            self.cancel();
            return None;
        }
        if self.state != State::Ready {
            return None;
        }
        self.state = State::AwaitingAck;
        Some(Request {
            ticket: self.ticket,
            random_id: self.random_id,
            draft: &self.draft,
        })
    }

    /// Unknown, stale or cancelled in-flight results cannot re-enable send.
    /// Unrelated tickets are ignored; they are not evidence about this poll.
    pub fn acknowledge(&mut self, current: Scope, ticket: Ticket, ack: Ack) -> bool {
        if current != self.scope {
            self.cancel();
            return false;
        }
        if ticket != self.ticket || self.state != State::AwaitingAck {
            return false;
        }
        self.state = match ack {
            Ack::Accepted => State::Accepted,
            Ack::Refused => State::Refused,
            Ack::Unknown => State::Uncertain,
        };
        true
    }

    pub fn cancel(&mut self) {
        self.state = match self.state {
            State::Ready => State::Cancelled,
            State::AwaitingAck => State::Uncertain,
            terminal => terminal,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scope(peer: i64) -> Scope {
        Scope::new(1, 2, peer).unwrap()
    }
    fn draft(mode: Mode) -> Draft {
        Draft::new(" Q ", &[" A ", "B"], mode).unwrap()
    }
    fn plan(mode: Mode) -> Plan {
        Plan::begin(
            Consent::confirm(scope(45), draft(mode), Access::DirectAllowed, true).unwrap(),
            -10,
        )
        .unwrap()
    }
    #[test]
    fn bounded_signed_scope() {
        for peer in [
            0,
            i64::MIN,
            i64::MAX,
            -1_000_000_000_000,
            -1_000_000_000_001,
        ] {
            assert!(Scope::new(1, 1, peer).is_none());
        }
        assert!(Scope::new(100, 1, 0xffffffffff).is_some());
        assert!(Scope::new(1, 1, -999_999_999_999).is_some());
        assert!(Scope::new(0, 1, 1).is_none());
        assert!(Scope::new(101, 1, 1).is_none());
        assert!(Scope::new(1, 0, 1).is_none());
    }
    #[test]
    fn canonical_preview_and_unicode_bound() {
        let q = "🎵".repeat(150);
        let a = "á".repeat(100);
        assert!(Draft::new(&q, &[&a, "b"], Mode::Single).is_ok());
        assert_eq!(
            draft(Mode::Multiple).options().collect::<Vec<_>>(),
            ["A", "B"]
        );
        assert_eq!(draft(Mode::Multiple).question(), "Q");
        assert_eq!(
            Draft::new(&"q".repeat(301), &["a", "b"], Mode::Single).err(),
            Some(Invalid::Question)
        );
        assert_eq!(
            Draft::new("q", &[&"a".repeat(101), "b"], Mode::Single).err(),
            Some(Invalid::Option)
        );
    }
    #[test]
    fn invalid_options_and_controls() {
        for answers in [&[][..], &["a"][..], &["x"; 11][..]] {
            assert_eq!(
                Draft::new("q", answers, Mode::Single).err(),
                Some(Invalid::OptionCount)
            );
        }
        assert_eq!(
            Draft::new("q", &["A ", "a"], Mode::Single).err(),
            Some(Invalid::DuplicateOption)
        );
        for q in [" ", "\nq", "q\u{202e}", "\0"] {
            assert_eq!(
                Draft::new(q, &["a", "b"], Mode::Single).err(),
                Some(Invalid::Question)
            );
        }
        assert_eq!(
            Draft::new("q", &["a", " "], Mode::Single).err(),
            Some(Invalid::Option)
        );
    }
    #[test]
    fn denied_or_wrong_kind_consent() {
        assert!(
            Consent::confirm(scope(3), draft(Mode::Single), Access::DirectAllowed, false).is_none()
        );
        assert!(
            Consent::confirm(scope(3), draft(Mode::Single), Access::OtherOrDenied, true).is_none()
        );
        assert!(
            Consent::confirm(scope(-3), draft(Mode::Single), Access::DirectAllowed, true).is_none()
        );
        assert!(
            Consent::confirm(
                scope(3),
                draft(Mode::Single),
                Access::BasicGroupAllowed,
                true
            )
            .is_none()
        );
        assert!(
            Plan::begin(
                Consent::confirm(
                    scope(-3),
                    draft(Mode::Single),
                    Access::BasicGroupAllowed,
                    true
                )
                .unwrap(),
                0
            )
            .is_none()
        );
    }
    #[test]
    fn one_shot_and_exact_input() {
        for (mode, multiple) in [(Mode::Single, false), (Mode::Multiple, true)] {
            let mut p = plan(mode);
            let request = p.take_request(scope(45), Access::DirectAllowed).unwrap();
            assert_eq!(request.peer(), 45);
            assert_eq!(request.random_id(), -10);
            assert_eq!(request.question(), "Q");
            assert_eq!(request.options().collect::<Vec<_>>(), ["A", "B"]);
            assert_eq!(request.multiple_choice(), multiple);
            let ticket = request.ticket();
            assert!(p.take_request(scope(45), Access::DirectAllowed).is_none());
            assert!(p.acknowledge(scope(45), ticket, Ack::Accepted));
            assert_eq!(p.state(), State::Accepted);
            assert!(!p.acknowledge(scope(45), ticket, Ack::Unknown));
            assert!(p.take_request(scope(45), Access::DirectAllowed).is_none());
        }
    }
    #[test]
    fn stale_and_cancel_are_terminal() {
        let mut p = plan(Mode::Single);
        assert!(p.take_request(scope(46), Access::DirectAllowed).is_none());
        assert_eq!(p.state(), State::Cancelled);
        let mut p = plan(Mode::Single);
        let ticket = p
            .take_request(scope(45), Access::DirectAllowed)
            .unwrap()
            .ticket();
        p.cancel();
        assert_eq!(p.state(), State::Uncertain);
        assert!(!p.acknowledge(scope(45), ticket, Ack::Accepted));
        assert!(p.take_request(scope(45), Access::DirectAllowed).is_none());
        let mut p = plan(Mode::Single);
        let ticket = p
            .take_request(scope(45), Access::DirectAllowed)
            .unwrap()
            .ticket();
        assert!(!p.acknowledge(Scope::new(1, 3, 45).unwrap(), ticket, Ack::Accepted));
        assert_eq!(p.state(), State::Uncertain);
    }
    #[test]
    fn unrelated_ticket_and_terminal_outcomes() {
        let mut first = plan(Mode::Single);
        let other = first
            .take_request(scope(45), Access::DirectAllowed)
            .unwrap()
            .ticket();
        for (ack, state) in [
            (Ack::Unknown, State::Uncertain),
            (Ack::Refused, State::Refused),
        ] {
            let mut p = plan(Mode::Single);
            let ticket = p
                .take_request(scope(45), Access::DirectAllowed)
                .unwrap()
                .ticket();
            assert!(!p.acknowledge(scope(45), other, Ack::Accepted));
            assert_eq!(p.state(), State::AwaitingAck);
            assert!(p.acknowledge(scope(45), ticket, ack));
            assert_eq!(p.state(), state);
            assert!(p.take_request(scope(45), Access::DirectAllowed).is_none());
        }
    }
}
