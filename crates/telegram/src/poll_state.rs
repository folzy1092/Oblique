//! Worker-local ordinary poll and single-answer quiz vote intent. No RPC, persistence,
//! timer, payment, secret-chat, voter-identity or automatic retry operation.
//! The adapter must supply fresh authenticated poll observations and derive
//! eligibility from the current peer, message, permissions and poll flags.
//! Unknown or unsupported flags never mean permission. The revision is a
//! strictly increasing worker observation serial, not a guessed server date.
//! UI identity cannot authorize a wire request; revalidate before dispatch.
//! An independent poll read/update, even with matching choices or a newer
//! local revision, cannot establish that an earlier RPC has stopped executing.
//! The adapter must keep dispatched fences alive beyond view disposal and
//! across reconnects for the same account/poll. A generation change rejects
//! stale callbacks; it alone is not evidence that the earlier RPC terminated.
//! Do not reconstruct a writable state for an unresolved dispatch merely
//! because the view, connection, or worker was recreated.
use std::sync::Arc;

const MAX_OPTIONS: usize = 10;
const MAX_OPTION_BYTES: usize = 32;

/// Maps to the current Oblique Scope (local slot 1–100, generation), signed
/// dialog PeerId, positive MessageId, and the server poll ID. All are required.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct PollKey {
    pub(crate) account: u64,
    pub(crate) generation: u64,
    pub(crate) peer: i64,
    pub(crate) message: i32,
    pub(crate) poll: i64,
}

impl PollKey {
    fn valid(self) -> bool {
        (1..=100).contains(&self.account)
            && self.generation != 0
            && self.peer != 0
            && self.message > 0
            && self.poll != 0
    }
}

/// Opaque MTProto answer bytes, not a displayed label or an option index.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct OptionId(Vec<u8>);

impl OptionId {
    pub(crate) fn new(bytes: &[u8]) -> Result<Self, Error> {
        if !(1..=MAX_OPTION_BYTES).contains(&bytes.len()) {
            return Err(Error::Options);
        }
        Ok(Self(bytes.to_vec()))
    }
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PollKind {
    Ordinary,
    Quiz,
    Paid,
    Secret,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Single,
    Multiple,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Access {
    Open,
    Closed,
    Ineligible,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Revoting {
    Allowed,
    Denied,
    Unknown,
}

/// Read-only observation of the current user's own vote. `None` is unknown,
/// not a known empty choice; no other voters or results are represented.
pub(crate) struct Observation {
    pub(crate) key: PollKey,
    pub(crate) revision: u64,
    pub(crate) kind: PollKind,
    pub(crate) mode: Mode,
    pub(crate) access: Access,
    pub(crate) revoting: Revoting,
    pub(crate) options: Vec<OptionId>,
    pub(crate) chosen: Option<Vec<OptionId>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    Identity,
    Options,
    Selection,
    Closed,
    Ineligible,
    Unsupported,
    Unknown,
    RevoteDenied,
    Busy,
    Empty,
    Unchanged,
    Stale,
    Uncertain,
    Conflict,
    Exhausted,
}

fn normalize(
    options: &[OptionId],
    selection: &[OptionId],
    mode: Mode,
) -> Result<Vec<OptionId>, Error> {
    if selection.len() > options.len()
        || (mode == Mode::Single && selection.len() > 1)
        || selection
            .iter()
            .enumerate()
            .any(|(i, id)| !options.contains(id) || selection[..i].contains(id))
    {
        return Err(Error::Selection);
    }
    // Consistent option order regardless of server response or click order.
    Ok(options
        .iter()
        .filter(|id| selection.contains(id))
        .cloned()
        .collect())
}

fn same_options(a: &[OptionId], b: &[OptionId]) -> bool {
    a.len() == b.len() && a.iter().all(|id| b.contains(id))
}

fn supported(kind: PollKind, mode: Mode) -> bool {
    kind == PollKind::Ordinary || kind == PollKind::Quiz && mode == Mode::Single
}

impl Observation {
    fn validated(mut self) -> Result<Self, Error> {
        if !self.key.valid() || self.revision == 0 {
            return Err(Error::Identity);
        }
        if !(2..=MAX_OPTIONS).contains(&self.options.len())
            || self
                .options
                .iter()
                .enumerate()
                .any(|(i, id)| self.options[..i].contains(id))
        {
            return Err(Error::Options);
        }
        // Unsupported or inaccessible polls must not expose own-vote data,
        // even if the input incorrectly supplies it.
        if !supported(self.kind, self.mode)
            || !matches!(self.access, Access::Open | Access::Closed)
            || self.mode == Mode::Unknown
        {
            self.chosen = None;
        }
        // This client offers classic quiz answers exactly once, even when a
        // newer server supports additional quiz variants.
        if self.kind == PollKind::Quiz {
            self.revoting = Revoting::Denied;
        }
        self.chosen = self
            .chosen
            .as_deref()
            .map(|s| normalize(&self.options, s, self.mode))
            .transpose()?;
        Ok(self)
    }
}

/// One explicitly requested vote; not serializable and not a wire capability.
/// The nonce distinguishes two local state instances even if all IDs/serials match.
#[derive(Clone)]
pub(crate) struct VoteIntent {
    state: Arc<()>,
    serial: u64,
    key: PollKey,
    observed_revision: u64,
    kind: PollKind,
    mode: Mode,
    options: Vec<OptionId>,
}
impl VoteIntent {
    pub(crate) fn key(&self) -> PollKey {
        self.key
    }
    pub(crate) fn observed_revision(&self) -> u64 {
        self.observed_revision
    }
    pub(crate) fn options(&self) -> &[OptionId] {
        &self.options
    }
    fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.state, &other.state) && self.serial == other.serial
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Observed {
    Updated,
    ChoiceMatchesIntent,
    IneligiblePending,
    UnsentInvalidated,
}

pub(crate) struct PollState {
    observation: Observation,
    selection: Vec<OptionId>,
    token: Arc<()>,
    serial: u64,
    pending: Option<VoteIntent>,
    dispatched: bool,
    uncertain: bool,
}
impl PollState {
    pub(crate) fn new(observation: Observation) -> Result<Self, Error> {
        let observation = observation.validated()?;
        let selection = observation.chosen.clone().unwrap_or_default();
        Ok(Self {
            observation,
            selection,
            token: Arc::new(()),
            serial: 0,
            pending: None,
            dispatched: false,
            uncertain: false,
        })
    }
    pub(crate) fn key(&self) -> PollKey {
        self.observation.key
    }
    pub(crate) fn revision(&self) -> u64 {
        self.observation.revision
    }
    pub(crate) fn options(&self) -> &[OptionId] {
        &self.observation.options
    }
    pub(crate) fn kind(&self) -> PollKind {
        self.observation.kind
    }
    pub(crate) fn mode(&self) -> Mode {
        self.observation.mode
    }
    pub(crate) fn revoting(&self) -> Revoting {
        self.observation.revoting
    }
    pub(crate) fn uncertain(&self) -> bool {
        self.uncertain
    }
    pub(crate) fn can_edit(&self) -> Result<(), Error> {
        self.editable()
    }
    pub(crate) fn selection(&self) -> &[OptionId] {
        &self.selection
    }
    pub(crate) fn confirmed(&self) -> Option<&[OptionId]> {
        self.observation.chosen.as_deref()
    }
    pub(crate) fn access(&self) -> Access {
        self.observation.access
    }
    pub(crate) fn pending(&self) -> bool {
        self.pending.is_some()
    }

    fn access_check(&self) -> Result<(), Error> {
        match self.observation.access {
            Access::Closed => return Err(Error::Closed),
            Access::Ineligible => return Err(Error::Ineligible),
            Access::Unknown => return Err(Error::Unknown),
            Access::Open => {}
        }
        if !supported(self.observation.kind, self.observation.mode) {
            return Err(Error::Unsupported);
        }
        if self.observation.mode == Mode::Unknown {
            return Err(Error::Unknown);
        }
        let chosen = self.confirmed().ok_or(Error::Unknown)?;
        if !chosen.is_empty() {
            match self.observation.revoting {
                Revoting::Denied => return Err(Error::RevoteDenied),
                Revoting::Unknown => return Err(Error::Unknown),
                Revoting::Allowed => {}
            }
        }
        Ok(())
    }
    fn editable(&self) -> Result<(), Error> {
        if self.uncertain {
            return Err(Error::Uncertain);
        }
        if self.pending() {
            return Err(Error::Busy);
        }
        self.access_check()
    }

    /// Local row selection only. No vote intent is produced, for either mode.
    pub(crate) fn toggle(&mut self, option: &OptionId) -> Result<(), Error> {
        self.editable()?;
        if !self.observation.options.contains(option) {
            return Err(Error::Selection);
        }
        if self.selection.contains(option) {
            self.selection.retain(|id| id != option);
        } else if self.observation.mode == Mode::Single {
            self.selection = vec![option.clone()];
        } else {
            self.selection.push(option.clone());
        }
        self.selection = normalize(
            &self.observation.options,
            &self.selection,
            self.observation.mode,
        )?;
        Ok(())
    }
    pub(crate) fn request_vote(&mut self) -> Result<VoteIntent, Error> {
        self.editable()?;
        if self.selection.is_empty() {
            return Err(Error::Empty);
        }
        self.intent(self.selection.clone())
    }
    /// Retraction has its own explicit action, never an empty accidental tap.
    pub(crate) fn request_retract(&mut self) -> Result<VoteIntent, Error> {
        self.editable()?;
        if self.observation.kind == PollKind::Quiz {
            return Err(Error::RevoteDenied);
        }
        if self.confirmed().is_some_and(|s| s.is_empty()) {
            return Err(Error::Unchanged);
        }
        self.intent(Vec::new())
    }
    fn intent(&mut self, options: Vec<OptionId>) -> Result<VoteIntent, Error> {
        if self.confirmed() == Some(options.as_slice()) {
            return Err(Error::Unchanged);
        }
        self.serial = self.serial.checked_add(1).ok_or(Error::Exhausted)?;
        let intent = VoteIntent {
            state: Arc::clone(&self.token),
            serial: self.serial,
            key: self.observation.key,
            observed_revision: self.observation.revision,
            kind: self.observation.kind,
            mode: self.observation.mode,
            options,
        };
        self.pending = Some(intent.clone());
        self.dispatched = false;
        Ok(intent)
    }
    fn matching(&self, intent: &VoteIntent) -> Result<(), Error> {
        if self.pending.as_ref().is_some_and(|p| p.same(intent)) {
            Ok(())
        } else {
            Err(Error::Stale)
        }
    }
    /// Dispatch fence for an intent not yet sent. A new observation invalidates
    /// its original snapshot; the adapter must revalidate and never replay it.
    pub(crate) fn may_dispatch(&self, intent: &VoteIntent) -> bool {
        self.matching(intent).is_ok()
            && !self.dispatched
            && !self.uncertain
            && self.observation.revision == intent.observed_revision
            && self.access_check().is_ok()
    }

    /// Consume the one-shot dispatch permit immediately before the adapter's
    /// authenticated RPC. Calling twice never authorizes a duplicate send.
    pub(crate) fn take_dispatch(&mut self, intent: &VoteIntent) -> Result<(), Error> {
        if !self.may_dispatch(intent) {
            return Err(Error::Stale);
        }
        self.dispatched = true;
        Ok(())
    }

    fn fresh(&mut self, observation: Observation) -> Result<Observation, Error> {
        if observation.key != self.observation.key
            || observation.revision <= self.observation.revision
        {
            return Err(Error::Stale);
        }
        let revision = observation.revision;
        match observation.validated() {
            Ok(o) => Ok(o),
            Err(e) => {
                // Current malformed data cannot leave old permissions usable.
                self.observation.revision = revision;
                self.observation.access = Access::Unknown;
                self.observation.chosen = None;
                self.selection.clear();
                if !self.dispatched {
                    self.pending = None;
                } else {
                    // A malformed observation does not terminate an RPC.
                    self.uncertain = true;
                }
                Err(e)
            }
        }
    }
    fn replace(&mut self, observation: Observation, retain_selection: bool) {
        if !retain_selection {
            self.selection = observation.chosen.clone().unwrap_or_default();
        }
        self.observation = observation;
    }

    /// Independent authenticated update. It describes current UI truth only;
    /// even a matching choice can be from a different client. A dispatched
    /// fence survives any independent observation, permission loss, or reopen.
    pub(crate) fn observe(&mut self, observation: Observation) -> Result<Observed, Error> {
        let observation = self.fresh(observation)?;
        let same_config = self.observation.options == observation.options
            && self.observation.mode == observation.mode
            && self.observation.kind == observation.kind
            && self.observation.access == observation.access
            && self.observation.revoting == observation.revoting;
        let same_chosen = self.observation.chosen == observation.chosen;
        let desired = self.pending.as_ref().is_some_and(|p| {
            observation.kind == p.kind
                && observation.mode == p.mode
                && observation
                    .chosen
                    .as_deref()
                    .is_some_and(|choices| same_options(choices, p.options()))
        });
        self.replace(
            observation,
            same_config && same_chosen && !self.uncertain && !desired,
        );
        let nonvotable = self.observation.access != Access::Open
            || !supported(self.observation.kind, self.observation.mode)
            || self.observation.mode == Mode::Unknown
            || self.observation.chosen.is_none();
        if self.pending() && !self.dispatched {
            // No RPC was sent. Fresh snapshot invalidates its old permit.
            self.pending = None;
            self.uncertain = false;
            return Ok(if nonvotable {
                Observed::IneligiblePending
            } else {
                Observed::UnsentInvalidated
            });
        }
        if self.pending() && nonvotable {
            // Hide unavailable choice, but never silently release in-flight
            // dispatch authority. A later reopen still has the same fence.
            self.uncertain = true;
            return Ok(Observed::IneligiblePending);
        }
        if desired {
            // This is a UI event, NOT terminal acknowledgment.
            return Ok(Observed::ChoiceMatchesIntent);
        }
        Ok(Observed::Updated)
    }

    /// CAUSAL TERMINAL acknowledgment, from the exact dispatched RPC or a
    /// verified barrier proving that it can no longer change this poll.
    /// The caller must fence stale callbacks before assigning a fresh revision.
    /// A generic success without fresh own-vote information is not a confirmed
    /// choice; independent reads must use observe(), never this method.
    /// A conflicting observation becomes UI truth, never an automatic retry.
    pub(crate) fn acknowledge(
        &mut self,
        intent: &VoteIntent,
        observation: Observation,
    ) -> Result<(), Error> {
        self.matching(intent)?;
        if !self.dispatched {
            return Err(Error::Stale);
        }
        let observation = self.fresh(observation)?;
        let result = match observation.chosen.as_deref() {
            Some(choices)
                if supported(observation.kind, observation.mode)
                    && observation.kind == intent.kind
                    && observation.mode == intent.mode
                    && same_options(choices, intent.options()) =>
            {
                Ok(())
            }
            Some(_) => Err(Error::Conflict),
            None => Err(Error::Uncertain),
        };
        self.replace(observation, false);
        self.pending = None;
        self.dispatched = false;
        // The RPC has terminally completed. Unknown own-vote still blocks
        // access_check until fresh authenticated data arrives.
        self.uncertain = false;
        result
    }
    /// Cancel an unsent intent, or record the exact RPC's definitive terminal
    /// refusal with proof it cannot later execute. Not a transport failure.
    /// Retrying requires another explicit action against current own-vote.
    pub(crate) fn reject(&mut self, intent: &VoteIntent) -> Result<(), Error> {
        self.matching(intent)?;
        self.pending = None;
        self.dispatched = false;
        self.uncertain = false;
        self.selection = self.observation.chosen.clone().unwrap_or_default();
        Ok(())
    }
    /// Timeout, disconnect, cancellation after dispatch, or unknown delivery:
    /// retain the exact dispatch fence until causal terminal proof arrives.
    /// Independent reads can update UI truth, but cannot allow another send.
    pub(crate) fn mark_uncertain(&mut self, intent: &VoteIntent) -> Result<(), Error> {
        self.matching(intent)?;
        if !self.dispatched {
            return Err(Error::Stale);
        }
        self.uncertain = true;
        // Last observed choice is no longer a confirmed current result.
        self.observation.chosen = None;
        self.selection.clear();
        Ok(())
    }
}
