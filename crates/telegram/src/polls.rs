// SPDX-License-Identifier: GPL-3.0-or-later
//! Ordinary direct/basic-group polls and classic quizzes. TL pattern reference: Oxigram
//! 4c0445b1, core/src/chats.rs get_poll/send_vote (MIT, Timon2306).
//! Independent implementation; never expose voter identities or auto-retry.
use crate::{
    Failure, MessageId, PeerId, Scope, chats,
    poll_state::{Access, Mode, Observation, OptionId, PollKey, PollKind, PollState, Revoting},
    wire::Wire,
};
use grammers_client::tl::{enums as e, functions as f, types as t};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock, Weak},
};

const MAX_FENCES: usize = 128;
type FenceKey = (i64, i64); // authenticated owner and global poll ID
type Fences = HashMap<FenceKey, Arc<()>>;
static FENCES: OnceLock<Mutex<Fences>> = OnceLock::new();

fn fences() -> &'static Mutex<Fences> {
    FENCES.get_or_init(|| Mutex::new(HashMap::new()))
}
fn blocked(key: FenceKey) -> bool {
    fences()
        .lock()
        .map_or(true, |v| v.contains_key(&key) || v.len() >= MAX_FENCES)
}
struct Lease {
    key: FenceKey,
    token: Arc<()>,
    dispatched: bool,
}
impl Lease {
    fn reserve(key: FenceKey) -> Result<Self, Failure> {
        let mut v = fences().lock().map_err(|_| Failure::State)?;
        if v.len() >= MAX_FENCES || v.contains_key(&key) {
            return Err(Failure::Unconfirmed);
        }
        let token = Arc::new(());
        v.insert(key, token.clone());
        Ok(Self {
            key,
            token,
            dispatched: false,
        })
    }
    fn release(&self) {
        if let Ok(mut v) = fences().lock()
            && v.get(&self.key)
                .is_some_and(|p| Arc::ptr_eq(p, &self.token))
        {
            v.remove(&self.key);
        }
    }
    fn terminal(self) {
        self.release();
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        // Cancellation before dispatch is proof that this permit never wrote.
        // Cancellation after dispatch is not terminal proof.
        if !self.dispatched {
            self.release();
        }
    }
}

#[cfg(test)]
pub(crate) fn reserved_for_test(owner: i64, poll: i64) -> bool {
    fences().lock().unwrap().contains_key(&(owner, poll))
}

// The current-thread synthetic account can arrange a real ticket revocation
// at the exact reserve boundary without relying on Tokio yield scheduling.
#[cfg(test)]
type ReserveHook = (FenceKey, Box<dyn FnOnce()>);
#[cfg(test)]
thread_local! {
    static RESERVE_HOOK: std::cell::RefCell<Option<ReserveHook>> = const { std::cell::RefCell::new(None) };
}
#[cfg(test)]
pub(crate) fn on_reserve_for_test(owner: i64, poll: i64, hook: impl FnOnce() + 'static) {
    RESERVE_HOOK.with(|slot| {
        assert!(slot.borrow().is_none());
        *slot.borrow_mut() = Some(((owner, poll), Box::new(hook)));
    });
}
#[cfg(test)]
fn after_reserve_for_test(key: FenceKey) {
    RESERVE_HOOK.with(|slot| {
        if slot.borrow().as_ref().is_some_and(|(k, _)| *k == key) {
            let (_, hook) = slot.borrow_mut().take().unwrap();
            hook();
        }
    });
}

#[derive(Clone, PartialEq, Eq)]
struct Choice {
    id: OptionId,
    text: String,
    voters: Option<i32>,
}

/// Display-only projection, opaque answer IDs and authenticated owner private.
/// No URL, voter list, raw TL, serialization or network capability.
#[derive(Clone)]
pub struct PollView {
    scope: Scope,
    owner: i64,
    peer: PeerId,
    message: MessageId,
    poll: i64,
    question: String,
    choices: Vec<Choice>,
    chosen: Option<Vec<usize>>,
    multiple: bool,
    quiz: bool,
    public_votes: bool,
    revote: bool,
    closed: bool,
    // A local timer can disable voting, but only the server can reveal a
    // hidden result by authoritatively closing the poll.
    server_closed: bool,
    hidden_results: bool,
    total: Option<i32>,
    correct: Option<usize>,
    explanation: Option<String>,
    uncertain: bool,
}
impl PollView {
    pub fn scope(&self) -> Scope {
        self.scope
    }
    pub(crate) fn delivery_current(
        &self,
        wire: &Wire,
        scope: Scope,
        ticket: &Weak<()>,
    ) -> Result<(), Failure> {
        if self.scope != scope {
            return Err(Failure::Stale);
        }
        current(wire, self.owner, ticket)
    }
    pub fn owner(&self) -> i64 {
        self.owner
    }
    pub fn peer(&self) -> PeerId {
        self.peer
    }
    pub fn message(&self) -> MessageId {
        self.message
    }
    pub fn poll_id(&self) -> i64 {
        self.poll
    }
    pub fn question(&self) -> &str {
        &self.question
    }
    pub fn choices(&self) -> impl Iterator<Item = (&str, Option<i32>)> {
        self.choices.iter().map(|c| (c.text.as_str(), c.voters))
    }
    pub fn chosen(&self) -> Option<&[usize]> {
        self.chosen.as_deref()
    }
    pub fn multiple(&self) -> bool {
        self.multiple
    }
    pub fn quiz(&self) -> bool {
        self.quiz
    }
    pub fn correct_option(&self) -> Option<usize> {
        self.correct
    }
    pub fn explanation(&self) -> Option<&str> {
        self.explanation.as_deref()
    }
    /// Synthetic display-only settled view for native lab visibility tests.
    /// Closed and explicitly non-dispatchable: it cannot authorize a vote.
    #[cfg(feature = "lab")]
    pub fn lab_solved_quiz(scope: Scope, owner: i64, peer: PeerId, message: MessageId) -> Self {
        Self {
            scope,
            owner,
            peer,
            message,
            poll: 71199,
            question: "Синтетический вопрос".into(),
            choices: vec![
                Choice {
                    id: OptionId::new(&[1]).unwrap(),
                    text: "Первый ответ".into(),
                    voters: Some(2),
                },
                Choice {
                    id: OptionId::new(&[2]).unwrap(),
                    text: "Второй ответ".into(),
                    voters: Some(1),
                },
            ],
            chosen: Some(vec![1]),
            multiple: false,
            quiz: true,
            public_votes: false,
            revote: false,
            closed: true,
            server_closed: true,
            hidden_results: false,
            total: Some(3),
            correct: Some(0),
            explanation: Some("Синтетическое объяснение".into()),
            uncertain: true,
        }
    }
    pub fn can_retract(&self) -> bool {
        !self.quiz && self.can_edit() && self.chosen.as_ref().is_some_and(|c| !c.is_empty())
    }
    pub fn public_votes(&self) -> bool {
        self.public_votes
    }
    pub fn closed(&self) -> bool {
        self.closed
    }
    pub fn total(&self) -> Option<i32> {
        self.total
    }
    pub fn uncertain(&self) -> bool {
        self.uncertain
    }
    pub fn can_edit(&self) -> bool {
        !self.uncertain
            && !self.closed
            && self
                .chosen
                .as_ref()
                .is_some_and(|c| c.is_empty() || self.revote)
    }
    fn same_definition(&self, other: &Self) -> bool {
        self.scope == other.scope
            && self.owner == other.owner
            && self.peer == other.peer
            && self.message == other.message
            && self.poll == other.poll
            && self.question == other.question
            && self.multiple == other.multiple
            && self.quiz == other.quiz
            && self.public_votes == other.public_votes
            && self.revote == other.revote
            && self.closed == other.closed
            && self.server_closed == other.server_closed
            && self.hidden_results == other.hidden_results
            && self.choices.len() == other.choices.len()
            && self
                .choices
                .iter()
                .zip(&other.choices)
                .all(|(a, b)| a.id == b.id && a.text == b.text)
    }
    fn observation(&self, revision: u64) -> Observation {
        Observation {
            key: PollKey {
                account: self.scope.account.0,
                generation: self.scope.generation,
                peer: self.peer.0,
                message: self.message.0,
                poll: self.poll,
            },
            revision,
            kind: if self.quiz {
                PollKind::Quiz
            } else {
                PollKind::Ordinary
            },
            mode: if self.multiple {
                Mode::Multiple
            } else {
                Mode::Single
            },
            access: if self.closed {
                Access::Closed
            } else {
                Access::Open
            },
            revoting: if self.revote {
                Revoting::Allowed
            } else {
                Revoting::Denied
            },
            options: self.choices.iter().map(|c| c.id.clone()).collect(),
            chosen: self.chosen.as_ref().map(|indices| {
                indices
                    .iter()
                    .map(|i| self.choices[*i].id.clone())
                    .collect()
            }),
        }
    }
    pub(crate) fn valid_selection(&self, indices: &[usize]) -> bool {
        self.can_edit()
            && indices.len() <= self.choices.len()
            && (self.multiple || indices.len() <= 1)
            && indices
                .iter()
                .enumerate()
                .all(|(i, v)| *v < self.choices.len() && !indices[..i].contains(v))
            && (!indices.is_empty() || self.can_retract())
    }
}

fn plain(text: &e::TextWithEntities, max: usize) -> Option<String> {
    let e::TextWithEntities::Entities(text) = text;
    if !text.entities.is_empty() {
        return None;
    }
    clean_text(&text.text, max)
}

fn clean_text(text: &str, max: usize) -> Option<String> {
    if text.is_empty()
        || text.len() > max
        || text.chars().any(|c| {
            c.is_control() && c != '\n'
                || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return None;
    }
    Some(text.to_owned())
}

fn ordinary_peer(peer: PeerId) -> bool {
    peer.0 != 0 && peer.0 > -1_000_000_000_000
}

fn eligible_row(row: &t::Message) -> bool {
    !chats::restricted(row)
        && row.id > 0
        && row.date > 0
        && !row.post
        && !row.legacy
        && !row.offline
        && row.fwd_from.is_none()
        && row.saved_peer_id.is_none()
        && row.paid_message_stars.is_none()
        && !row.paid_suggested_post_stars
        && !row.paid_suggested_post_ton
        && row.suggested_post.is_none()
        && row.via_business_bot_id.is_none()
        && row.guestchat_via_from.is_none()
        && row.grouped_id.is_none()
        && row.rich_message.is_none()
        && !row.from_scheduled
        && row.schedule_repeat_period.is_none()
        && row.reply_markup.is_none()
        && row.quick_reply_shortcut_id.is_none()
        && row.report_delivery_until_date.is_none()
}

fn projected(
    scope: Scope,
    owner: i64,
    peer: PeerId,
    id: MessageId,
    row: &t::Message,
) -> Result<PollView, Failure> {
    if !ordinary_peer(peer)
        || owner <= 0
        || scope.generation == 0
        || !eligible_row(row)
        || chats::peer_id(&row.peer_id)? != peer
        || row.id != id.0
    {
        return Err(Failure::Denied);
    }
    let Some(e::MessageMedia::Poll(media)) = &row.media else {
        return Err(Failure::Changed);
    };
    if media.attached_media.is_some() {
        return Err(Failure::Unsupported);
    }
    let mut view = definition(scope, owner, peer, id, &media.poll)?;
    results(&mut view, &media.results)?;
    Ok(view)
}

fn poll_parts(poll: &t::Poll) -> Result<(String, Vec<Choice>), Failure> {
    if poll.id == 0
        || poll.quiz && poll.multiple_choice
        || poll.open_answers
        || poll.subscribers_only
        || poll.countries_iso2.is_some()
        || !(2..=10).contains(&poll.answers.len())
        || (poll.close_period.is_some() && poll.close_date.is_none())
    {
        return Err(Failure::Unsupported);
    }
    let question = plain(&poll.question, 4096).ok_or(Failure::Unsupported)?;
    let mut choices = Vec::with_capacity(poll.answers.len());
    for answer in &poll.answers {
        let e::PollAnswer::Answer(answer) = answer else {
            return Err(Failure::Unsupported);
        };
        if answer.media.is_some() || answer.added_by.is_some() || answer.date.is_some() {
            return Err(Failure::Unsupported);
        }
        let id = OptionId::new(&answer.option).map_err(|_| Failure::Protocol)?;
        if choices.iter().any(|c: &Choice| c.id == id) {
            return Err(Failure::Protocol);
        }
        choices.push(Choice {
            id,
            text: plain(&answer.text, 1024).ok_or(Failure::Unsupported)?,
            voters: None,
        });
    }
    Ok((question, choices))
}

fn definition(
    scope: Scope,
    owner: i64,
    peer: PeerId,
    id: MessageId,
    poll: &e::Poll,
) -> Result<PollView, Failure> {
    let e::Poll::Poll(poll) = poll;
    let (question, choices) = poll_parts(poll)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok());
    let closed = poll.closed
        || poll
            .close_date
            .is_some_and(|d| d <= 0 || now.is_none_or(|n| i64::from(d) <= n));
    Ok(PollView {
        scope,
        owner,
        peer,
        message: id,
        poll: poll.id,
        question,
        choices,
        chosen: None,
        multiple: poll.multiple_choice,
        quiz: poll.quiz,
        public_votes: poll.public_voters,
        // Classic quiz support is deliberately one answer, once. Never infer
        // new quiz permissions from an absent older flag.
        revote: !poll.quiz && !poll.revoting_disabled,
        closed,
        server_closed: poll.closed,
        hidden_results: poll.hide_results_until_close,
        total: None,
        correct: None,
        explanation: None,
        uncertain: blocked((owner, poll.id)),
    })
}

/// Nonempty placeholder is not authority; exact raw poll will be fetched only
/// after the native user's explicit open. No question from restricted rows.
pub(crate) fn row_marker(row: &t::Message) -> bool {
    eligible_row(row)
        && chats::peer_id(&row.peer_id).is_ok_and(ordinary_peer)
        && matches!(&row.media, Some(e::MessageMedia::Poll(m))
        if m.attached_media.is_none() && matches!(&m.poll,e::Poll::Poll(p)
            if if p.quiz {
                // A broken/unsupported quiz keeps its ordinary media line,
                // not a button that can never open a valid quiz.
                poll_parts(p).is_ok()
            } else {
                !p.open_answers && !p.subscribers_only && p.countries_iso2.is_none()
            }))
}

fn results(view: &mut PollView, value: &e::PollResults) -> Result<(), Failure> {
    let e::PollResults::Results(r) = value;
    view.chosen = None;
    view.total = None;
    view.correct = None;
    view.explanation = None;
    for c in &mut view.choices {
        c.voters = None;
    }
    if !view.quiz
        && (r.solution.is_some() || r.solution_entities.is_some() || r.solution_media.is_some())
    {
        return Err(Failure::Unsupported);
    }
    let Some(rows) = &r.results else {
        return Ok(());
    };
    if rows.len() > view.choices.len() || r.total_voters.is_some_and(|n| n < 0) {
        return Err(Failure::Protocol);
    }
    let mut seen = Vec::new();
    let mut chosen = Vec::new();
    let mut correct = None;
    for row in rows {
        let e::PollAnswerVoters::Voters(row) = row;
        let Some(i) = view
            .choices
            .iter()
            .position(|c| c.id.bytes() == row.option.as_slice())
        else {
            return Err(Failure::Protocol);
        };
        if seen.contains(&i)
            || row.correct && (!view.quiz || correct.is_some())
            || row
                .voters
                .is_some_and(|n| n < 0 || r.total_voters.is_some_and(|total| n > total))
        {
            return Err(Failure::Protocol);
        }
        seen.push(i);
        if row.chosen {
            chosen.push(i);
        }
        if row.correct {
            correct = Some(i);
        }
        // Ordinary polls retain their existing count behavior. Quiz results,
        // including aggregates which may hint at the answer, wait for the
        // authenticated user's completed vote or an actual server closure.
        if !view.quiz && (!view.hidden_results || view.closed) {
            view.choices[i].voters = row.voters;
        }
    }
    if !r.min && seen.len() == view.choices.len() {
        if !view.multiple && chosen.len() > 1 {
            return Err(Failure::Protocol);
        }
        chosen.sort_unstable();
        view.chosen = Some(chosen);
    }
    if !view.quiz {
        if !view.hidden_results || view.closed {
            view.total = r.total_voters;
        }
        return Ok(());
    }
    let complete = !r.min && view.chosen.is_some();
    let answered = view.chosen.as_ref().is_some_and(|c| !c.is_empty());
    let visible = complete && (view.server_closed || answered && !view.hidden_results);
    if visible {
        // Only a single explicit correct marker proves which answer was
        // correct. Its absence is unknown, not proof that all answers are wrong.
        view.correct = correct;
        if correct.is_some()
            && r.solution_media.is_none()
            && r.solution_entities
                .as_ref()
                .is_none_or(|entities| entities.is_empty())
        {
            view.explanation = r.solution.as_deref().and_then(|s| clean_text(s, 1024));
        }
        for row in rows {
            let e::PollAnswerVoters::Voters(row) = row;
            if let Some(choice) = view.choices.iter_mut().find(|c| c.id.bytes() == row.option) {
                choice.voters = row.voters;
            }
        }
        view.total = r.total_voters;
    }
    Ok(())
}

fn current(wire: &Wire, owner: i64, ticket: &Weak<()>) -> Result<(), Failure> {
    if owner <= 0
        || wire.session.owner()? != Some(owner)
        || ticket.strong_count() == 0
        || !wire.mutation_clear()
    {
        return Err(Failure::Stale);
    }
    Ok(())
}

async fn active(wire: &Wire, owner: i64, ticket: &Weak<()>) -> Result<(), Failure> {
    tokio::task::yield_now().await;
    current(wire, owner, ticket)
}

/// Poll-scoped equivalent of the direct document permission check, with
/// expected-owner and ordered recovery gates before/after each awaited read.
/// Do not learn private-chat sharing facts from another owner's answer.
async fn direct_rights(
    wire: &Wire,
    peer: PeerId,
    owner: i64,
    ticket: &Weak<()>,
) -> Result<(), Failure> {
    active(wire, owner, ticket).await?;
    if peer.0 <= 0 {
        return Err(Failure::Denied);
    }
    let input = chats::resolve(wire, peer).await?;
    active(wire, owner, ticket).await?;
    let e::users::UserFull::Full(full) = wire
        .checked(&f::users::GetFullUser { id: input.into() })
        .await?;
    active(wire, owner, ticket).await?;
    let e::UserFull::Full(info) = full.full_user;
    let e::PeerSettings::Settings(settings) = &info.settings;
    let mut users = full.users.iter().filter(|u| u.id() == peer.0);
    let Some(e::User::User(user)) = users.next() else {
        return Err(Failure::Denied);
    };
    if full.users.len() > 10_000 || users.next().is_some() || info.id != peer.0 {
        return Err(Failure::Denied);
    }
    if !user.min {
        wire.sharing.full(&info);
    }
    if user.min
        || user.bot
        || user.deleted
        || user.restricted
        || user.restriction_reason.is_some()
        || user.is_self != (peer.0 == owner)
        || info.blocked
        || info.noforwards_my_enabled
        || info.noforwards_peer_enabled
        || info.ttl_period.is_some()
        || info.send_paid_messages_stars.is_some()
        || user.send_paid_messages_stars.is_some()
        || settings.charge_paid_message_stars.is_some()
    {
        return Err(Failure::Denied);
    }
    current(wire, owner, ticket)
}

async fn rights(wire: &Wire, peer: PeerId, owner: i64, ticket: &Weak<()>) -> Result<(), Failure> {
    active(wire, owner, ticket).await?;
    if !ordinary_peer(peer) {
        return Err(Failure::Denied);
    }
    if peer.0 > 0 {
        direct_rights(wire, peer, owner, ticket).await?;
    } else {
        let chat_id = -peer.0;
        let e::messages::ChatFull::Full(full) =
            wire.checked(&f::messages::GetFullChat { chat_id }).await?;
        active(wire, owner, ticket).await?;
        let e::ChatFull::Full(info) = full.full_chat else {
            return Err(Failure::Denied);
        };
        if info.id != chat_id || info.ttl_period.is_some() {
            return Err(Failure::Denied);
        }
        let e::ChatParticipants::Participants(participants) = info.participants else {
            return Err(Failure::Denied);
        };
        if participants.chat_id != chat_id
            || participants.participants.len() > 10000
            || participants
                .participants
                .iter()
                .filter(|p| match p {
                    e::ChatParticipant::Participant(p) => p.user_id == owner,
                    e::ChatParticipant::Creator(p) => p.user_id == owner,
                    e::ChatParticipant::Admin(p) => p.user_id == owner,
                })
                .count()
                != 1
        {
            return Err(Failure::Denied);
        }
        let mut matching = full.chats.iter().filter(|c| c.id() == chat_id);
        let Some(e::Chat::Chat(c)) = matching.next() else {
            return Err(Failure::Denied);
        };
        if matching.next().is_some()
            || c.left
            || c.deactivated
            || c.noforwards
            || c.migrated_to.is_some()
            || c.default_banned_rights
                .as_ref()
                .is_some_and(|e::ChatBannedRights::Rights(r)| r.view_messages)
        {
            return Err(Failure::Denied);
        }
    }
    active(wire, owner, ticket).await
}

fn poll_update<'a>(
    updates: &'a e::Updates,
    view: &PollView,
) -> Result<Option<&'a t::UpdateMessagePoll>, Failure> {
    let updates: &[e::Update] = match updates {
        e::Updates::Updates(u) => &u.updates,
        e::Updates::Combined(u) => &u.updates,
        e::Updates::UpdateShort(u) => std::slice::from_ref(&u.update),
        _ => return Ok(None),
    };
    let mut matches = updates.iter().filter_map(|u| match u {
        e::Update::MessagePoll(u) if u.poll_id == view.poll => Some(u),
        _ => None,
    });
    let Some(u) = matches.next() else {
        return Ok(None);
    };
    if matches.next().is_some()
        || u.top_msg_id.is_some()
        || u.peer
            .as_ref()
            .is_some_and(|p| chats::peer_id(p) != Ok(view.peer))
        || u.msg_id.is_some_and(|id| id != view.message.0)
        || u.peer.is_some() != u.msg_id.is_some()
    {
        return Err(Failure::Protocol);
    }
    // A hash-zero refresh can include the full definition. Accept only the
    // exact current definition; changed/closed/unsupported polls require reopen.
    if let Some(poll) = &u.poll {
        let updated = definition(view.scope, view.owner, view.peer, view.message, poll)?;
        if !view.same_definition(&updated) {
            return Err(Failure::Changed);
        }
    }
    Ok(Some(u))
}

async fn load(
    wire: &Wire,
    owner: i64,
    scope: Scope,
    peer: PeerId,
    id: MessageId,
    ticket: &Weak<()>,
) -> Result<PollView, Failure> {
    current(wire, owner, ticket)?;
    rights(wire, peer, owner, ticket).await?;
    let raw = wire
        .checked(&f::messages::GetMessages {
            id: vec![t::InputMessageId { id: id.0 }.into()],
        })
        .await?;
    active(wire, owner, ticket).await?;
    let rows = match raw {
        e::messages::Messages::Messages(m) => m.messages,
        e::messages::Messages::Slice(m) => m.messages,
        _ => return Err(Failure::Protocol),
    };
    let [e::Message::Message(row)] = rows.as_slice() else {
        return Err(Failure::Changed);
    };
    let mut view = projected(scope, owner, peer, id, row)?;
    if view.chosen.is_none()
        || view.quiz
            && (view.server_closed || !view.hidden_results)
            && view.correct.is_none()
            && (view.server_closed || view.chosen.as_ref().is_some_and(|c| !c.is_empty()))
    {
        active(wire, owner, ticket).await?;
        let input = chats::resolve(wire, peer).await?;
        active(wire, owner, ticket).await?;
        let update = wire
            .checked(&f::messages::GetPollResults {
                peer: input.into(),
                msg_id: id.0,
                poll_hash: 0,
            })
            .await?;
        active(wire, owner, ticket).await?;
        if let Some(u) = poll_update(&update, &view)? {
            results(&mut view, &u.results)?;
        }
    }
    rights(wire, peer, owner, ticket).await?;
    view.delivery_current(wire, scope, ticket)?;
    Ok(view)
}

pub(crate) async fn open(
    wire: &Wire,
    owner: i64,
    scope: Scope,
    peer: PeerId,
    id: MessageId,
    ticket: &Weak<()>,
) -> Result<PollView, Failure> {
    // The UI's known owner is not authorization. An old open request cannot
    // read a newly authorized account's poll before an Owner event reaches it.
    current(wire, owner, ticket)?;
    load(wire, owner, scope, peer, id, ticket).await
}

pub(crate) async fn vote(
    wire: &Wire,
    displayed: &PollView,
    indices: &[usize],
    ticket: &Weak<()>,
) -> Result<PollView, Failure> {
    current(wire, displayed.owner, ticket)?;
    if !displayed.valid_selection(indices) || blocked((displayed.owner, displayed.poll)) {
        return Err(Failure::Denied);
    }
    let mut fresh = load(
        wire,
        displayed.owner,
        displayed.scope,
        displayed.peer,
        displayed.message,
        ticket,
    )
    .await?;
    if !displayed.same_definition(&fresh)
        || displayed.chosen != fresh.chosen
        || !fresh.valid_selection(indices)
    {
        return Err(Failure::Changed);
    }
    let mut state = PollState::new(fresh.observation(1)).map_err(|_| Failure::Denied)?;
    let wanted: Vec<_> = indices
        .iter()
        .map(|i| fresh.choices[*i].id.clone())
        .collect();
    let intent = if wanted.is_empty() {
        state.request_retract()
    } else {
        for option in state.options().to_vec() {
            if state.selection().contains(&option) != wanted.contains(&option) {
                state.toggle(&option).map_err(|_| Failure::Denied)?;
            }
        }
        state.request_vote()
    }
    .map_err(|_| Failure::Denied)?;
    active(wire, fresh.owner, ticket).await?;
    let input = chats::resolve(wire, fresh.peer).await?;
    // The final rights proof follows peer resolution, not the earlier read.
    rights(wire, fresh.peer, fresh.owner, ticket).await?;
    let request = f::messages::SendVote {
        peer: input.into(),
        msg_id: fresh.message.0,
        options: intent
            .options()
            .iter()
            .map(|o| o.bytes().to_vec())
            .collect(),
    };
    let mut lease = Lease::reserve((fresh.owner, fresh.poll))?;
    #[cfg(test)]
    after_reserve_for_test((fresh.owner, fresh.poll));
    // Reserve may block. Let an already-issued cancellation settle first.
    // Drop releases an undispatched lease even when this future is cancelled.
    tokio::task::yield_now().await;
    current(wire, fresh.owner, ticket)?;
    state.take_dispatch(&intent).map_err(|_| Failure::Stale)?;
    lease.dispatched = true;
    let response = wire.checked(&request).await;
    let response = match response {
        Ok(r) => r,
        Err(error) => {
            let _ = state.mark_uncertain(&intent);
            // Keep lease for this process even when transport reports ambiguity.
            return Err(error);
        }
    };
    current(wire, fresh.owner, ticket)?;
    if fresh.quiz {
        // A quiz has one explicit answer. A generic success or a deficient
        // update cannot make another attempt safe. Re-read the exact message
        // and any needed full poll data under fresh permissions. On ambiguous
        // failure keep the existing process-wide dispatch fence.
        let _ = poll_update(&response, &fresh)?;
        let mut verified = load(
            wire,
            fresh.owner,
            fresh.scope,
            fresh.peer,
            fresh.message,
            ticket,
        )
        .await?;
        if !fresh.same_definition(&verified) || verified.chosen.as_deref() != Some(indices) {
            return Err(Failure::Unconfirmed);
        }
        state
            .acknowledge(&intent, verified.observation(2))
            .map_err(|_| Failure::Unconfirmed)?;
        lease.terminal();
        verified.uncertain = blocked((verified.owner, verified.poll));
        return Ok(verified);
    }
    // A successful exact RPC is terminal, even if its own-choice result is
    // missing or inconsistent. No retry; display unknown until explicit refresh.
    lease.terminal();
    let update = poll_update(&response, &fresh);
    if let Ok(Some(u)) = update {
        results(&mut fresh, &u.results)?;
    } else {
        fresh.chosen = None;
        fresh.total = None;
        for c in &mut fresh.choices {
            c.voters = None;
        }
    }
    let _ = state.acknowledge(&intent, fresh.observation(2));
    fresh.uncertain = blocked((fresh.owner, fresh.poll));
    rights(wire, fresh.peer, fresh.owner, ticket).await?;
    Ok(fresh)
}
