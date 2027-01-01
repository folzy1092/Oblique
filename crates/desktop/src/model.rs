//! Presentation state belongs to exactly one generation of one local account.
use crate::profile::Drafts;
use oblique_telegram::{
    Auth, Author, Byline, Command, Dialog, Event, Failure, Message, MessageId, NotifyDefaults,
    PeerId, QrImage, Scope, SendOptions,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};
use zeroize::Zeroize;

pub(crate) mod answered;
mod chat_menu;
pub(crate) mod cloud_draft;
pub(crate) mod contacts;
mod content;
mod deleted;
pub(crate) mod dialog_order;
mod find;
pub(crate) mod folders;
pub(crate) mod global_search;
pub(crate) mod held;
pub(crate) use find::Find;
#[cfg(test)]
mod dialog_filter_tests;
pub(crate) mod dialog_search;
mod draft_versions;
mod history;
mod history_reset;
pub(crate) mod invite;
pub(crate) mod new_channel;
pub(crate) mod new_group;
mod next_send;
mod notices;
pub(crate) use notices::Seen;
mod paired_drafts;
pub(crate) mod profile;
mod reaction_counts;
mod reconnect;
pub(crate) mod renewal;
pub(crate) use reconnect::Reconnect as KeptChoices;
mod retention;
#[cfg(test)]
mod scaling;
mod shared_history;
pub(crate) mod stored_forward;
#[cfg(test)]
mod type_ahead;
mod unread_recovery;
mod unsigned;
mod whole_list;

// Keep the existing Unicode scalar limits without allocating an intermediate
// String or copying the rest of a long message.
pub fn text_prefix(text: &str, limit: usize) -> &str {
    if text.len() > limit
        && let Some((end, _)) = text.char_indices().nth(limit)
    {
        &text[..end]
    } else {
        text
    }
}

// Presentation only. A line break in a chat title or pending message must
// not move confirmation controls outside a small window.
pub fn short_line(text: &str, limit: usize) -> String {
    let prefix = text_prefix(text, limit);
    let mut line = String::with_capacity(prefix.len());
    for (i, word) in prefix.split_whitespace().enumerate() {
        if i != 0 {
            line.push(' ');
        }
        line.push_str(word);
    }
    if text.len() != prefix.len() {
        line.push('…');
    }
    line
}

pub struct Sending {
    options: SendOptions,
    selected: SendOptions,
    request: u64,
    text: String,
    pub(crate) reply: Option<MessageId>,
    was_reply: bool,
    restored_reply: bool,
    // IME text in the otherwise blank field is not a committed replacement.
    pub(crate) preedit: zeroize::Zeroizing<String>,
    replaced: bool,
    persistent: bool,
}

impl Sending {
    // The active editor can already hold a different draft by this point.
    pub(crate) fn preparing_preview(&self) -> Option<&str> {
        (self.persistent && !crate::paste_guard::looks_like_secret(&self.text))
            .then_some(self.text.as_str())
    }
}

impl Drop for Sending {
    fn drop(&mut self) {
        self.text.zeroize();
    }
}

struct Reading {
    request: u64,
    through: MessageId,
    failed: bool,
    /// Everything that was in the chat, whether or not it is loaded here.
    whole: bool,
}

pub struct Pending {
    pub options: SendOptions,
    request: Option<u64>,
    pub peer: PeerId,
    pub id: i64,
    pub text: String,
    pub reply_to: Option<MessageId>,
    /// Then there is no text.
    pub forward: Option<stored_forward::StoredForward>,
}

#[derive(Default)]
pub struct Timeline {
    pub rows: VecDeque<Message>,
    answers: answered::Answers,
    reactions: HashMap<MessageId, oblique_telegram::ReactionCounts>,
    // Only confirmed history pages advance the cursor. Live edits can arrive first.
    pub before: Option<MessageId>,
    // Sum of `content::row_bytes`, maintained at the row mutation sites.
    text_bytes: usize,
    // The earliest date in any copy below, or one that has left them since.
    next_expiry: Option<i32>,
    // The shared history index tracks changes at the ends separately.
    pub(crate) shared_revision: u64,
    pub heights: crate::heights::Heights,
    pub anchor: Option<(MessageId, f32)>,
    /// The place for which the rows above the view have been measured, and
    /// what besides their messages has decided about their size.
    pub(crate) settled: Option<((MessageId, f32), crate::chats::Look)>,
    pub at_bottom: bool,
    pub restore: bool,
    // Keep the user's saved target distinct from resize and search anchors
    // until the history view actually consumes it.
    pub(crate) restoring_saved: bool,
    pub(crate) visible_while_restoring: Option<(MessageId, f32)>,
    pub loading: bool,
    // A different scroll area after a gap must not inherit egui's old offset.
    pub(crate) history_epoch: u64,
    refreshing_head: bool,
    history_request: u64,
    history_followups: u8,
    pub(crate) older: crate::chats::older::Older,
    pub(crate) renewal: Option<renewal::Renewal>,
    holes: renewal::Holes,
    drawn: renewal::Drawn,
    covered: renewal::Covered,
    /// The answers from which the person has gone up to other messages.
    pub(crate) returns: crate::chats::corner::Returns,
    pub end: bool,
    pub passive: bool,
    pub restore_cursor: Option<usize>,
    pub results: Vec<Message>,
    pub query: String,
    pub(crate) search: find::Search,
    pub finding: bool,
}

impl Timeline {
    // Both older pages and live messages grow this queue. Avoid doubling
    // a large history for one new row, while keeping growth amortized.
    fn reserve_rows(&mut self, additional: usize) {
        let len = self.rows.len();
        if self.rows.capacity() - len < additional {
            self.rows.reserve_exact(additional.max(len / 8).max(4));
        }
    }

    pub(crate) fn anchor_index(&self) -> Option<usize> {
        let (id, _) = self.anchor?;
        self.rows.binary_search_by_key(&id.0, |row| row.id.0).ok()
    }

    fn reindex(&mut self, previous: Option<usize>) {
        self.restore = true;
        let old_end = self.at_old_end();
        let anchor = previous.and_then(|before| {
            let (id, _) = self.anchor?;
            match self.rows.binary_search_by_key(&id.0, |row| row.id.0) {
                Ok(after) => Some((before, after)),
                Err(next) => {
                    // The anchor was deleted. Start at its successor, or at
                    // the final row if there are no newer messages left.
                    self.anchor = self
                        .rows
                        .get(next)
                        .or_else(|| self.rows.back())
                        .map(|row| (row.id, 0.));
                    None
                }
            }
        });
        self.heights.reindex(self.rows.len(), anchor);
        if old_end {
            self.keep_old_end();
        }
    }

    fn confirm_before(&mut self, oldest: MessageId) {
        if self.before.is_none() {
            // A stale live edit can arrive before the initial page. Remove
            // isolated older rows until their contiguous page is fetched.
            let prefix = self.rows.partition_point(|m| m.id.0 < oldest.0);
            if prefix > 0 {
                self.drain_rows(0..prefix);
                self.heights.discard_prefix(prefix);
            }
        }
        if self.before.is_none_or(|id| oldest.0 < id.0) {
            self.before = Some(oldest);
        }
    }

    /// Puts a page in order before it goes into the history.
    fn arrange(&mut self, peer: PeerId, incoming: &mut Vec<Message>) {
        incoming.retain(|row| row.peer == peer);
        if !incoming.windows(2).all(|w| w[0].id.0 < w[1].id.0) {
            incoming.sort_by_key(|m| m.id.0);
            incoming.dedup_by_key(|m| m.id);
        }
        // A history page can reveal an edit to a previously unloaded hit.
        // Never offer a jump from stale text to a different revision.
        for row in incoming.iter() {
            self.renew_shown(row);
        }
        self.remove_matches(|hit| {
            incoming
                .binary_search_by_key(&hit.id.0, |row| row.id.0)
                .is_ok_and(|i| {
                    let row = &incoming[i];
                    row.text != hit.text || row.extra != hit.extra
                })
        });
    }
    pub fn page(&mut self, peer: PeerId, mut incoming: Vec<Message>) {
        self.arrange(peer, &mut incoming);
        if incoming.is_empty() {
            return;
        }
        self.confirm_before(incoming[0].id);
        for row in &incoming {
            self.watch(row);
            self.renew_answered(row);
        }
        if self.rows.is_empty() {
            self.text_bytes = incoming.iter().map(content::row_bytes).sum();
            self.rows = incoming.into();
            return;
        }
        if incoming.last().is_some_and(|m| m.id.0 < self.rows[0].id.0) {
            let anchor = self.anchor_index();
            self.reserve_rows(incoming.len());
            for row in incoming.into_iter().rev() {
                self.text_bytes += content::row_bytes(&row);
                self.rows.push_front(row);
            }
            self.reindex(anchor);
        } else {
            for item in incoming {
                self.upsert(item);
            }
        }
    }
    pub fn upsert(&mut self, m: Message) {
        self.watch(&m);
        self.text_bytes += content::row_bytes(&m);
        if self.rows.back().is_none_or(|last| last.id.0 < m.id.0) {
            self.reserve_rows(1);
            self.rows.push_back(m);
            return;
        }
        self.shared_revision = self.shared_revision.wrapping_add(1);
        match self.rows.binary_search_by_key(&m.id.0, |row| row.id.0) {
            Ok(index) => {
                // A fresh projection supersedes the whole row. Its optional
                // aggregates can arrive separately or be omitted altogether.
                self.reactions.remove(&m.id);
                self.settled = None;
                self.text_bytes -= content::row_bytes(&self.rows[index]);
                let old = std::mem::replace(&mut self.rows[index], m);
                let row = &mut self.rows[index].byline;
                keep_names(row, old.byline);
            }
            Err(index) => {
                let anchor = self.anchor_index();
                self.reserve_rows(1);
                self.rows.insert(index, m);
                self.reindex(anchor);
            }
        }
    }
}

/// An update can omit the users that the page described.
fn keep_names(row: &mut Byline, old: Byline) {
    if row.group != old.group {
        return;
    }
    let unnamed = |author: &Option<Author>| author.as_ref().is_some_and(|a| a.name.is_empty());
    if unnamed(&row.speaker) && old.speaker.is_some() {
        row.brief = old.brief;
    }
    for (name, old) in [
        (&mut row.author, old.author),
        (&mut row.speaker, old.speaker),
    ] {
        if unnamed(name) {
            *name = old;
        }
    }
}

/// Told when it is not known whether Telegram has changed the setting.
const MUTE_UNKNOWN: &str =
    "Telegram не подтвердил изменение уведомлений. Выберите нужное в меню чата ещё раз.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DialogPage {
    #[default]
    Initial,
    Loading,
    More,
    // A page without any new rows must not trigger a fetch loop.
    Manual,
    Retry,
    End,
}

/// A local view of the current folder. Never sent to the worker or saved.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DialogFilter {
    #[default]
    All,
    Unread,
    Pinned,
    Groups,
    Channels,
}

fn has_unread(dialog: &Dialog) -> bool {
    crate::unread_badge::is_unread(dialog.unread, dialog.unread_mark)
}

pub(crate) fn unread_label(dialog: &Dialog, disable_rounding: bool) -> Option<String> {
    use crate::unread_badge::{UnreadBadge, badge};
    match badge(dialog.unread, dialog.unread_mark, disable_rounding) {
        UnreadBadge::Hidden => None,
        UnreadBadge::Dot => Some(String::new()),
        UnreadBadge::Count(label) => Some(label),
    }
}

impl DialogFilter {
    fn includes(self, dialog: &Dialog) -> bool {
        use oblique_telegram::{GroupInfo, GroupKind};
        // The list has the supergroup. A found message opens the old group.
        if matches!(dialog.group.as_deref(), Some(GroupInfo::Migrated)) {
            return false;
        }
        match self {
            Self::All => true,
            Self::Unread => has_unread(dialog),
            Self::Pinned => dialog.pinned,
            // Both supergroups and broadcast channels have channel IDs.
            // Require a known, active kind from this authorization.
            Self::Groups | Self::Channels => {
                let Some(GroupInfo::Active(group)) = dialog.group.as_deref() else {
                    return false;
                };
                match group.kind {
                    GroupKind::Group
                    | GroupKind::Supergroup
                    | GroupKind::Forum
                    | GroupKind::Gigagroup => self == Self::Groups,
                    GroupKind::Broadcast => self == Self::Channels,
                    GroupKind::Community => false,
                }
            }
        }
    }

    fn matches(self, dialog: &Dialog, archived: bool, query: &str) -> bool {
        dialog.archived == archived
            && self.includes(dialog)
            && (query.is_empty()
                || dialog_search::contains(&dialog.title, query)
                || dialog_search::contains(&dialog.preview, query))
    }
}

const MAX_DIALOGS: usize = 100_000;

// Keep the first visible peer in the active model, separate from egui's
// persisted pixel offset and the saved conversation view.
struct DialogAnchor {
    peer: PeerId,
    row: usize,
    within: f32,
    /// How many rows below the top of the view it was.
    above: usize,
}

pub struct Model {
    pub scope: Scope,
    #[cfg(feature = "lab")]
    pub offline_fixture: bool,
    pub change: Option<crate::actions::Change>,
    pub details: Option<(PeerId, eframe::egui::Id)>,
    pub(crate) forum_topics: crate::chats::forum_topics::TopicPanel,
    pub(crate) forum_history: crate::chats::forum_history::HistoryPanel,
    pub save_document: Option<crate::attachment::Save>,
    shared_history: Option<shared_history::SharedHistory>,
    pub forward: Option<crate::chats::forward::Forward>,
    pub(crate) forward_selection: crate::chats::forward::selection::host::Host,
    pub(crate) bot_callback: crate::chats::bot_callback::Host,
    /// Their answers may still come.
    pub(crate) forwards_closed: Vec<crate::chats::forward::Closed>,
    pub message_link: Option<crate::chats::message_link::PendingLink>,
    pub shot: Option<crate::chats::shot::Shot>,
    pub poll: Option<crate::chats::poll::Panel>,
    pub(crate) moderation: Option<crate::chats::moderation::Panel>,
    pub(crate) moderation_wanted: Option<PeerId>,
    pub(crate) moderation_width: f32,
    pub(crate) moderation_source: Option<oblique_telegram::moderation::Target>,
    pub(crate) moderation_covered: bool,
    pub(crate) removal: Option<crate::chats::removal::Removal>,
    pub(crate) removal_doubts: Vec<(Option<PeerId>, &'static str)>,
    pub(crate) deletion: Option<crate::chats::deletion::Deletion>,
    /// The messages which `deletion::UNKNOWN` is about. None after a lock.
    pub(crate) deletion_doubts: Vec<Option<(PeerId, MessageId)>>,
    pub auth: Auth,
    /// The chats are on the screen while the worker repairs the connection,
    /// since this moment. Only with `Auth::Offline`.
    pub(crate) held: Option<held::Held>,
    pub(crate) line: crate::chats::connection::Line,
    /// Chats from the last connection which this one has not described yet.
    /// What is known about them may be out of date.
    pub(crate) untold: HashSet<PeerId>,
    /// The same, until a page of the list has brought them.
    unpaged: HashSet<PeerId>,
    /// This connection has brought a page of the list.
    first_page: bool,
    pub qr: Option<QrImage>,
    /// What chats inherit, as far as this connection knows.
    pub(crate) notify_defaults: NotifyDefaults,
    notify_asked: bool,
    /// After a refusal: when to ask again, and how often it was refused.
    notify_retry: (Option<Instant>, u8),
    /// Chats whose own mute setting is being changed, with the request.
    pub(crate) muting: HashMap<PeerId, u64>,
    /// The same for the manual unread mark.
    marking: HashMap<PeerId, u64>,
    pub(crate) clock: oblique_telegram::ServerClock,
    /// Like `Timeline::next_expiry`, for the previews of the list.
    next_expiry: Option<i32>,
    /// Passes of egui after which it keeps no text that has just expired.
    pub(crate) stale_passes: u8,
    pub(crate) previews: crate::chats::photo::Previews,
    pub(crate) loads: crate::chats::photo::Loads,
    pub(crate) faces: crate::chats::faces::Faces,
    /// How far others have read the own messages.
    pub(crate) reached: HashMap<PeerId, MessageId>,
    pub(crate) links: crate::chats::links::Links,
    /// Private chats whose messages may only be read, by `Event::Sharing`.
    pub(crate) closed_sharing: HashSet<PeerId>,
    /// Which notifications may sound, by `Event::Sounds`.
    sounds: HashMap<oblique_telegram::Whose, bool>,
    reader: whole_list::Reader,
    pub typing: crate::chats::typing::Indicators,
    pub incoming_call: Option<oblique_telegram::IncomingCall>,
    pub(crate) call_feedback: Option<crate::chats::calls::Feedback>,
    pub(crate) call_revision: u64,
    pub(crate) call_surface_active: bool,
    pub dialogs: Vec<Dialog>,
    pub indices: HashMap<PeerId, usize>,
    pub contacts: contacts::Contacts,
    /// The chats drawn in this frame.
    pub drawn: [Option<PeerId>; 2],
    /// Nobody has touched the window for a while, so nothing is read there.
    pub away: bool,
    pub profile: profile::Profiles,
    pub new_group: new_group::NewGroup,
    pub new_channel: new_channel::NewChannel,
    pub invite: invite::Invite,
    pub(crate) global_search: global_search::Search,
    pub(crate) pinned_bars: crate::chats::pinned_bar::Bars,
    pub(crate) text_selection: crate::chats::text_selection::State,
    pub(crate) reaction_picker: crate::chats::reaction_picker::Picker,
    pub filter: String,
    filter_lower: String,
    dialog_filter: DialogFilter,
    dialog_anchor: Option<DialogAnchor>,
    /// The chat whose menu is open in the list, wherever its row is now.
    pub(crate) row_menu: Option<PeerId>,
    pub archived: bool,
    pub(crate) folders: crate::folder_view::FolderState,
    pub filtered: Vec<usize>,
    pub timelines: HashMap<PeerId, Timeline>,
    timeline_order: VecDeque<PeerId>,
    pub primary: Option<PeerId>,
    pub secondary: Option<PeerId>,
    pub split_pick: bool,
    /// The last frame had room for the second chat beside the first.
    pub(crate) split_fits: bool,
    pub drafts: Drafts,
    pub guard: crate::paste_guard::Guard,
    /// The person sends with Enter alone. The settings decide in every frame.
    pub enter_sends: bool,
    pub resume: crate::view::Resume,
    pub drafts_ready: bool,
    pub draft_changed: bool,
    cloud_draft_revision: cloud_draft::Revision,
    pub replies: HashMap<PeerId, MessageId>,
    pub pending: Vec<Pending>,
    pub sync_delayed: bool,
    pub notice: Option<String>,
    connection_failure: Option<oblique_telegram::Failure>,
    pub error: bool,
    pub pages: [DialogPage; 2],
    pub commands: Vec<Command>,
    send_options: HashMap<PeerId, SendOptions>,
    reconnect: reconnect::Reconnect,
    pub(crate) next_sends: next_send::NextSends,
    /// The pointer has just opened this chat, and its composer comes next.
    pub(crate) take_focus: Option<PeerId>,
    /// It has got the focus from there, and nobody has written in it yet.
    pub(crate) lent_focus: Option<PeerId>,
    /// The next frame puts the cursor into the field above the list.
    pub(crate) find_chat: bool,
    pairs: paired_drafts::Pairs,
    pub send_requested: HashMap<PeerId, Sending>,
    draft_versions: HashMap<PeerId, oblique_store::DraftVersion>,
    reads: HashMap<PeerId, Reading>,
    recent: unread_recovery::Recent,
    next_history_request: u64,
    next_history_epoch: u64,
    // At most one entry per loaded dialog awaiting a first page after a
    // gap. True if the current top already came from a post-gap live event.
    live_heads: HashMap<PeerId, bool>,
    next_request: u64,
}

impl Model {
    pub fn new(scope: Scope) -> Self {
        Self {
            scope,
            #[cfg(feature = "lab")]
            offline_fixture: false,
            change: None,
            details: None,
            forum_topics: Default::default(),
            forum_history: Default::default(),
            save_document: None,
            shared_history: None,
            forward: None,
            forward_selection: Default::default(),
            bot_callback: Default::default(),
            forwards_closed: vec![],
            message_link: None,
            shot: None,
            poll: None,
            moderation: None,
            moderation_wanted: None,
            moderation_width: 0.,
            moderation_source: None,
            moderation_covered: false,
            removal: None,
            removal_doubts: vec![],
            deletion: None,
            deletion_doubts: vec![],
            auth: Auth::Offline,
            held: None,
            line: Default::default(),
            untold: HashSet::new(),
            unpaged: HashSet::new(),
            first_page: false,
            qr: None,
            notify_defaults: Default::default(),
            notify_asked: false,
            notify_retry: Default::default(),
            muting: Default::default(),
            marking: Default::default(),
            clock: Default::default(),
            next_expiry: None,
            stale_passes: 0,
            previews: Default::default(),
            loads: Default::default(),
            faces: Default::default(),
            reached: Default::default(),
            links: Default::default(),
            closed_sharing: HashSet::new(),
            sounds: HashMap::new(),
            reader: Default::default(),
            typing: Default::default(),
            incoming_call: None,
            call_feedback: None,
            call_revision: 0,
            call_surface_active: false,
            dialogs: vec![],
            indices: HashMap::new(),
            contacts: contacts::Contacts::new(scope),
            drawn: [None; 2],
            away: false,
            profile: Default::default(),
            new_group: Default::default(),
            new_channel: Default::default(),
            invite: Default::default(),
            global_search: Default::default(),
            pinned_bars: Default::default(),
            text_selection: Default::default(),
            reaction_picker: Default::default(),
            filter: String::new(),
            filter_lower: String::new(),
            dialog_filter: DialogFilter::All,
            dialog_anchor: None,
            row_menu: None,
            archived: false,
            folders: Default::default(),
            filtered: vec![],
            timelines: HashMap::new(),
            timeline_order: VecDeque::new(),
            primary: None,
            secondary: None,
            split_pick: false,
            split_fits: false,
            drafts: Drafts::default(),
            enter_sends: false,
            guard: Default::default(),
            resume: Default::default(),
            drafts_ready: false,
            draft_changed: false,
            cloud_draft_revision: Default::default(),
            replies: HashMap::new(),
            pending: vec![],
            sync_delayed: false,
            notice: None,
            connection_failure: None,
            error: false,
            pages: Default::default(),
            commands: vec![],
            send_options: HashMap::new(),
            reconnect: Default::default(),
            next_sends: Default::default(),
            take_focus: None,
            lent_focus: None,
            find_chat: false,
            pairs: Default::default(),
            send_requested: HashMap::new(),
            draft_versions: HashMap::new(),
            reads: HashMap::new(),
            recent: Default::default(),
            next_history_request: 0,
            next_history_epoch: 0,
            live_heads: HashMap::new(),
            next_request: 0,
        }
    }
    pub fn dialog(&self, peer: PeerId) -> Option<&Dialog> {
        self.indices.get(&peer).map(|&i| &self.dialogs[i])
    }
    /// What this chat inherits when it has no mute setting of its own.
    pub(crate) fn mute_default(
        &self,
        dialog: &Dialog,
    ) -> Option<oblique_telegram::dialog_mute::MuteSetting> {
        self.notify_defaults
            .of(dialog.peer, dialog.group.as_deref())
    }

    /// Once per connection, after the first chats and what they asked for.
    /// Called for every frame, which is soon enough for a delayed repeat.
    pub(crate) fn request_notify_defaults(&mut self) {
        let due = match self.notify_retry.0 {
            Some(at) => at <= Instant::now(),
            None => !self.notify_asked,
        };
        if self.auth == Auth::Authorized && due && self.first_page && !self.dialogs.is_empty() {
            self.notify_asked = true;
            self.notify_retry.0 = None;
            self.commands.push(Command::NotifyDefaults);
        }
    }

    /// Only confirmed mute policies get a badge. No category defaults are
    /// assumed until the server has named them.
    pub(crate) fn dialog_muted_until(&self, peer: PeerId, now: i64) -> Option<i64> {
        use oblique_telegram::dialog_mute::{MuteState, UnixTime};
        if !self.shows_chats()
            || self.group_unavailable(peer)
            || self.notify_defaults.without_badge(peer)
        {
            return None;
        }
        let dialog = self.dialog(peer)?;
        let category = self.mute_default(dialog);
        match dialog.mute.effective(category, UnixTime::new(now).ok()?) {
            MuteState::MutedForever => Some(i64::MAX),
            MuteState::MutedUntil(at) => Some(at.seconds()),
            MuteState::Audible | MuteState::Unknown => None,
        }
    }

    /// Whether this chat notifies, for its menu. `None` when the menu has no
    /// such item: Saved Messages and forums, as in MawGram, a community, which
    /// needs a request of its own, and any chat which could still be one.
    pub(crate) fn mute_state(
        &self,
        dialog: &Dialog,
        now: Option<i64>,
    ) -> Option<oblique_telegram::dialog_mute::MuteState> {
        let offered = match dialog.group.as_deref() {
            Some(group) => group.can_mute(),
            None => {
                let owner = self.notify_defaults.owner;
                dialog.peer.0 > 0 && owner.is_some_and(|owner| owner != dialog.peer)
            }
        };
        if self.auth != Auth::Authorized || !offered {
            return None;
        }
        let now = oblique_telegram::dialog_mute::UnixTime::new(now?).ok()?;
        Some(dialog.mute.effective(self.mute_default(dialog), now))
    }

    /// The worker's current pinned read does not admit Saved Messages.
    /// A known bot is likewise unsupported; unknown peer facts stay subject to worker preflight.
    pub(crate) fn pin_peer_supported(&self, peer: PeerId) -> bool {
        if self.notify_defaults.owner == Some(peer)
            || matches!(
                self.profile.presence(peer),
                Some(oblique_telegram::profile::Presence::Bot { .. })
            )
        {
            return false;
        }
        !self.profile.details(peer).and_then(|d| d.data()).is_some_and(|p| {
            matches!(&p.subject, oblique_telegram::profile::Subject::Person(person) if person.bot || person.own)
        })
    }

    pub fn group_unavailable(&self, peer: PeerId) -> bool {
        matches!(
            self.dialog(peer).and_then(|d| d.group.as_deref()),
            Some(oblique_telegram::GroupInfo::Unavailable)
        )
    }
    pub fn page(&self) -> DialogPage {
        self.pages[usize::from(self.archived)]
    }
    pub fn request_dialogs(&mut self) {
        if self.auth == Auth::Authorized
            && !matches!(self.page(), DialogPage::Loading | DialogPage::End)
        {
            self.pages[usize::from(self.archived)] = DialogPage::Loading;
            self.commands.push(Command::Dialogs {
                archived: self.archived,
            });
        }
    }
    pub fn select_folder(&mut self, archived: bool) {
        self.cloud_draft_bump();
        self.folders.book.choose_standard(self.scope);
        self.resume.cancel();
        // The results stand in place of the list which is wanted now.
        self.global_search.close();
        self.dialog_anchor = None;
        self.archived = archived;
        self.refilter();
        self.primary = None;
        self.secondary = None;
        self.split_pick = false;
        self.trim_timelines();
        if self.page() == DialogPage::Initial {
            self.request_dialogs();
        }
    }
    pub fn prefetch_dialogs(&mut self, visible: std::ops::Range<usize>) {
        // A sparse local view must not walk the entire account.
        if self.folders.custom(self.scope) {
            return self.prefetch_folder(visible.end);
        }
        // Chats which have been read by themselves can stand below the pages,
        // and those in between are not there yet.
        let paged = |rows: std::ops::Range<usize>| {
            let rows = self.filtered.get(rows).unwrap_or_default();
            rows.iter().any(|&i| self.paged(self.dialogs[i].peer))
        };
        let rows = self.filtered.len();
        let end = visible.end + 5;
        if self.page() == DialogPage::More
            && self.dialog_filter == DialogFilter::All
            && self.filter.trim().is_empty()
            && rows > 0
            && (end >= rows || !paged(end..rows) && paged(visible.start..end))
        {
            self.request_dialogs();
        }
    }
    pub fn dialog_filter(&self) -> DialogFilter {
        self.dialog_filter
    }
    pub fn set_dialog_filter(&mut self, filter: DialogFilter) {
        if self.dialog_filter != filter {
            self.dialog_anchor = None;
            self.dialog_filter = filter;
            self.refilter();
        }
    }
    pub fn capture_dialog_anchor(&mut self, offset: f32, stride: f32) {
        // At the top, let incoming matches and newly pinned chats appear.
        if offset <= 0. {
            self.dialog_anchor = None;
            return;
        }
        let row = (offset / stride) as usize;
        self.dialog_anchor = self.filtered.get(row).map(|&i| DialogAnchor {
            peer: self.dialogs[i].peer,
            row,
            within: offset - row as f32 * stride,
            above: 0,
        });
    }
    pub fn shifted_dialog_offset(&self, stride: f32) -> Option<f32> {
        let anchor = self.dialog_anchor.as_ref()?;
        // Leave wheel, drag and momentum scrolling alone on ordinary frames.
        if self
            .filtered
            .get(anchor.row + anchor.above)
            .is_some_and(|&i| self.dialogs[i].peer == anchor.peer)
        {
            return None;
        }
        let index = self.indices.get(&anchor.peer)?;
        let row = self.filtered_position(*index)?;
        Some(row.saturating_sub(anchor.above) as f32 * stride + anchor.within)
    }
    pub(crate) fn filtered_position(&self, index: usize) -> Option<usize> {
        if self.folders.custom(self.scope) {
            self.filtered.iter().position(|&i| i == index)
        } else {
            self.filtered.binary_search(&index).ok()
        }
    }

    pub fn refilter(&mut self) {
        self.folders.dirty = false;
        self.reset_filter(self.filter.trim().to_lowercase());
    }
    // Only the query changed. Compare the normalized strings because adding
    // a character can change the preceding one in Unicode lowercasing.
    pub fn edit_filter(&mut self) {
        let q = self.filter.trim().to_lowercase();
        if q == self.filter_lower {
            return;
        }
        if self.folders.custom(self.scope) {
            self.reset_filter(q);
        } else if q.starts_with(&self.filter_lower) {
            self.dialog_anchor = None;
            self.filtered.retain(|&i| {
                self.dialog_filter
                    .matches(&self.dialogs[i], self.archived, &q)
            });
            self.filter_lower = q;
        } else {
            self.reset_filter(q);
        }
    }
    fn reset_filter(&mut self, q: String) {
        // A live pin/reorder also rebuilds this list, with the same query.
        if q != self.filter_lower {
            self.dialog_anchor = None;
        }
        self.filter_lower = q;
        self.filtered.clear();
        self.extend_filter(0);
    }
    fn extend_filter(&mut self, start: usize) {
        if self.folders.custom(self.scope) {
            self.filtered.clear();
            let now = self.folder_time();
            if let Some(visible) =
                self.folders
                    .project(self.scope, &self.dialogs, self.notify_defaults, now)
            {
                for peer in visible.peers {
                    if let Some(&i) = self.indices.get(&peer) {
                        let dialog = &self.dialogs[i];
                        let local = if self.dialog_filter == DialogFilter::Pinned {
                            self.folders.book.is_pinned(self.scope, peer)
                                && DialogFilter::All.matches(
                                    dialog,
                                    dialog.archived,
                                    &self.filter_lower,
                                )
                        } else {
                            self.dialog_filter
                                .matches(dialog, dialog.archived, &self.filter_lower)
                        };
                        if local {
                            self.filtered.push(i);
                        }
                    }
                }
            }
            return;
        }
        self.filtered.extend(
            self.dialogs
                .iter()
                .enumerate()
                .skip(start)
                .filter(|(_, d)| {
                    self.dialog_filter
                        .matches(d, self.archived, &self.filter_lower)
                })
                .map(|(i, _)| i),
        );
    }
    // Preview changes and read receipts only affect one row. Keep indices
    // ordered for binary search by keyboard navigation and live updates.
    fn refresh_filter_row(&mut self, index: usize) {
        if self.folders.custom(self.scope) {
            self.folders.dirty = true;
            return;
        }
        let matches =
            self.dialog_filter
                .matches(&self.dialogs[index], self.archived, &self.filter_lower);
        match (matches, self.filtered.binary_search(&index)) {
            (true, Err(at)) => self.filtered.insert(at, index),
            (false, Ok(at)) => {
                self.filtered.remove(at);
            }
            _ => (),
        }
    }
    /// What this account may do in a group or a channel now. Returns the index
    /// of its row if the open list may have it or lose it by that.
    fn learn_group(
        &mut self,
        peer: PeerId,
        info: std::sync::Arc<oblique_telegram::GroupInfo>,
    ) -> Option<usize> {
        if info.lost(peer) {
            // A found chat need not be in the list.
            self.global_search.forget(peer);
        }
        if !crate::chats::pinned_bar::allowed_group(&info) {
            crate::chats::pinned_bar::invalidate(self, Some(peer));
        }
        let index = *self.indices.get(&peer)?;
        self.dialogs[index].group.as_ref()?;
        let closes = matches!(*info, oblique_telegram::GroupInfo::Unavailable);
        if closes && self.change.as_ref().is_some_and(|c| c.peer == peer) {
            crate::actions::lost(self);
        }
        let dialog = &mut self.dialogs[index];
        let included = self.dialog_filter.includes(dialog);
        let clear_preview = info.hide_preview() && !dialog.preview.is_empty();
        if clear_preview {
            dialog.preview.clear();
        }
        if closes {
            self.recent.reset(Some(peer));
            dialog.unread_mark = None;
            dialog.mute = oblique_telegram::dialog_mute::DialogMute::Unknown;
            // A forbidden peer revokes the local history and any
            // attachment selection. Keep the user's own draft.
            if let Some(timeline) = self.timelines.get_mut(&peer) {
                // Keep the pane identity valid in a split layout.
                *timeline = Timeline {
                    passive: true,
                    ..Default::default()
                };
            }
            if self.replies.remove(&peer).is_some() && self.resume.view.second(peer).is_some() {
                self.reconnect.require_reply(peer);
            }
            self.pairs.revoke(Some(peer), None);
            if let Some(submitted) = self.send_requested.get_mut(&peer) {
                submitted.reply = None;
            }
            if self.guard.pending.as_ref().is_some_and(|q| q.peer == peer) {
                self.guard.pending = None;
            }
        }
        dialog.group = Some(profile::keep_size(dialog.group.as_deref(), info));
        let changed = included != self.dialog_filter.includes(dialog)
            || (clear_preview && !self.filter_lower.is_empty());
        (dialog.archived == self.archived && changed).then_some(index)
    }
    fn revoke_unavailable(&mut self, dialog: &mut Dialog) {
        if matches!(
            dialog.group.as_deref(),
            Some(oblique_telegram::GroupInfo::Unavailable)
        ) {
            dialog.unread_mark = None;
            dialog.mute = oblique_telegram::dialog_mute::DialogMute::Unknown;
            self.replies.remove(&dialog.peer);
        }
    }
    fn append_dialogs(&mut self, archived: bool, dialogs: Vec<Dialog>, more: bool) {
        let mut found = self.lift_found(archived, &dialogs);
        let pins = dialogs.iter().filter(|dialog| dialog.pinned);
        self.folders
            .order
            .pins_listed(pins.map(|dialog| dialog.peer));
        let start = self.dialogs.len();
        let mut pinned = !found.is_empty() || dialogs.iter().any(|dialog| dialog.pinned);
        // The rows of the last connection stand between those of this page.
        let returning = !self.unpaged.is_empty();
        let listed = returning.then(|| dialogs.iter().map(|dialog| dialog.peer).collect());
        let listed: Vec<_> = listed.unwrap_or_default();
        let mut fresh = Vec::new();
        for dialog in dialogs {
            if self.untold.contains(&dialog.peer) && dialog.archived == archived {
                pinned |= self.renew_row(dialog);
                continue;
            }
            // A waiting row has its place already, even in a full list.
            if self.dialogs.len() + found.len() == MAX_DIALOGS
                && !found.iter().any(|row| row.peer == dialog.peer)
            {
                continue;
            }
            // Overlapping pages must not undo a later live pin, move or edit.
            if dialog.archived != archived || self.indices.contains_key(&dialog.peer) {
                continue;
            }
            let mut dialog = self.contacts.place(&mut found, dialog);
            if returning {
                fresh.push(dialog);
                continue;
            }
            self.revoke_unavailable(&mut dialog);
            self.watch_preview(dialog.head.expires);
            self.indices.insert(dialog.peer, self.dialogs.len());
            self.dialogs.push(dialog);
        }
        let page = self.dialogs[start..].iter();
        if let Some(newest) = page.filter_map(|d| self.folders.date(d.peer)).max() {
            self.folders.page_reaches(newest);
        }
        let full = self.dialogs.len() + found.len() == MAX_DIALOGS;
        // A row which no page of this connection had brought is news too.
        let mut news = self.dialogs.len() != start || !fresh.is_empty();
        for peer in &listed {
            news |= self.unpaged.remove(peer);
        }
        self.pages[usize::from(archived)] = if !more || full {
            DialogPage::End
        } else if !news {
            DialogPage::Manual
        } else {
            DialogPage::More
        };
        self.dialogs.extend(found);
        if pinned {
            self.arrange_pins();
        } else if returning {
            self.refilter_after_event();
        } else if self.folders.custom(self.scope) {
            self.folders.dirty = true;
        } else if archived == self.archived {
            self.extend_filter(start);
        }
        if returning {
            self.insert_listed(fresh, &listed);
            self.drop_vanished();
        }
    }
    fn reorder(&mut self) {
        self.dialogs.sort_by_key(|row| !row.pinned);
        for (i, dialog) in self.dialogs.iter().enumerate() {
            self.indices.insert(dialog.peer, i);
        }
        if self.folders.custom(self.scope) {
            self.filtered.clear();
        }
        self.refilter_after_event();
    }
    pub fn open(&mut self, peer: PeerId) {
        let Some(&index) = self.indices.get(&peer) else {
            return;
        };
        self.cloud_draft_bump();
        self.shared_history_cancel();
        self.folders.hold(&self.dialogs[index]);
        self.resume.cancel();
        self.global_search.leave(peer);
        if self.split_pick && self.primary.is_some() && self.primary != Some(peer) {
            self.secondary = Some(peer);
        } else {
            if self.secondary == Some(peer) {
                self.secondary = None;
            }
            self.primary = Some(peer);
        }
        self.split_pick = false;
        let unavailable = self.group_unavailable(peer);
        let t = self.timelines.entry(peer).or_insert_with(|| {
            // After a gap even an evicted pane may have a cached scroll offset.
            if self.next_history_epoch != 0 {
                self.next_history_epoch += 1;
            }
            Timeline {
                history_epoch: self.next_history_epoch,
                refreshing_head: self.live_heads.contains_key(&peer),
                restore_cursor: self.resume.view.cursor(peer),
                ..Default::default()
            }
        });
        t.activate_history();
        if !unavailable && (t.rows.is_empty() || t.refreshing_head) {
            self.request_history(peer);
        }
        self.timeline_order.retain(|&id| id != peer);
        self.timeline_order.push_back(peer);
        self.trim_timelines();
    }
    pub fn fail(&mut self, message: impl Into<String>) {
        for page in &mut self.pages {
            if *page == DialogPage::Loading {
                *page = DialogPage::Retry;
            }
        }
        self.fail_action(message);
    }
    fn fail_action(&mut self, message: impl Into<String>) {
        self.shared_history_cancel();
        self.connection_failure = None;
        crate::chats::shot::cancel(self);
        let mut message = message.into();
        if let Some(left) = crate::attachment::abandon(self) {
            message = format!("{message} {left}");
        }
        self.fail_notice(message);
    }
    /// The same failure often follows the event that has lost a copy.
    fn fail_notice(&mut self, message: impl Into<String>) {
        let mut message = message.into();
        let lost = crate::chats::shot::NOT_COPIED;
        if self.notice.as_deref().is_some_and(|s| s.contains(lost)) {
            message.push(' ');
            message.push_str(lost);
        }
        self.warn(message);
    }
    /// Worker loss can arrive as Offline followed by a generic failure. Keep
    /// the advice about an unknown result visible until the user dismisses it.
    pub(crate) fn warn(&mut self, message: impl Into<String>) {
        self.error = true;
        self.notice = Some(self.with_advice(message.into()));
    }
    /// Good news keeps the advice as well. It looks like an error only if
    /// something of it is still in doubt.
    pub(crate) fn say(&mut self, message: impl Into<String>) {
        let message = message.into();
        let notice = self.with_advice(message.clone());
        self.error = Self::doubtful(&notice);
        self.notice = Some(notice);
    }
    /// The result is known by now, so nothing is left to check.
    pub(crate) fn drop_advice(&mut self, advice: &str) {
        let Some(shown) = self
            .notice
            .as_deref()
            .filter(|shown| shown.contains(advice))
        else {
            return;
        };
        let rest: Vec<_> = shown.split(advice).map(str::trim).collect();
        let rest = rest.join(" ").trim().to_owned();
        self.error &= !rest.is_empty();
        self.notice = (!rest.is_empty()).then_some(rest);
    }
    /// The same doubt in other words, and only once.
    pub(crate) fn reword(&mut self, advice: &str, other: &str) {
        let Some(shown) = &mut self.notice else {
            return;
        };
        if shown.contains(other) {
            self.drop_advice(advice);
        } else {
            *shown = shown.replace(advice, other);
        }
    }
    /// Another attempt gets a notice of its own, so this one goes together with
    /// its reason. What is still in doubt stays.
    pub(crate) fn drop_notice(&mut self, text: &str) {
        if self.notice.as_deref().is_some_and(|s| s.contains(text)) {
            let rest = self.with_advice(String::new()).trim_start().to_owned();
            self.error = Self::doubtful(&rest);
            self.notice = (!rest.is_empty()).then_some(rest);
            self.drop_advice(text);
        }
    }
    const DOUBTS: [&str; 21] = [
        crate::chats::forward::UNCERTAIN,
        crate::chats::forward::WAITING,
        crate::chats::forward::EARLIER,
        crate::chats::forward::EARLIER_WAITING,
        crate::chats::removal::LEAVE_UNKNOWN,
        crate::chats::removal::DELETE_UNKNOWN,
        crate::chats::removal::REST_LEFT,
        crate::chats::removal::REST_UNKNOWN,
        crate::chats::removal::NOT_DELETED,
        crate::chats::removal::NOT_LEFT,
        crate::chats::deletion::UNKNOWN,
        crate::chats::deletion::COPY_LEFT,
        crate::chats::deletion::NOT_DELETED,
        new_group::UNCERTAIN,
        new_group::NOT_CREATED,
        new_channel::UNCERTAIN,
        new_channel::NOT_CREATED,
        invite::UNCERTAIN,
        contacts::people::UNCERTAIN,
        crate::attachment::DROPPED,
        crate::attachment::UNKNOWN,
    ];
    fn doubtful(notice: &str) -> bool {
        Self::DOUBTS.iter().any(|doubt| notice.contains(doubt))
    }
    fn with_advice(&self, mut message: String) -> String {
        let shown = self.notice.as_deref().unwrap_or_default();
        let settled = [
            new_group::CREATED,
            new_group::PARTLY,
            new_group::NO_ROOM,
            new_channel::CREATED,
            new_channel::NO_ROOM,
            invite::PARTIAL,
            invite::ADDED,
            invite::UNREAD,
            crate::actions::LOST,
            crate::actions::UNKNOWN,
            crate::actions::GONE,
            crate::paste_guard::LOST,
            crate::chats::poll::VOTE_UNKNOWN,
            chat_menu::MARK_UNKNOWN,
            held::CUT_OFF,
            MUTE_UNKNOWN,
        ];
        for advice in Self::DOUBTS.into_iter().chain(settled) {
            if shown.contains(advice) && !message.contains(advice) {
                message.push(' ');
                message.push_str(advice);
            }
        }
        message
    }
    pub(crate) fn change_mute(&mut self, peer: PeerId, change: oblique_telegram::MuteChange) {
        self.next_request += 1;
        let request = self.next_request;
        self.muting.insert(peer, request);
        self.commands.push(Command::Mute {
            request,
            peer,
            change,
        });
    }
    pub(crate) fn next_edit_request(&mut self) -> u64 {
        self.next_request += 1;
        self.next_request
    }
    pub(crate) fn enqueue_forward(
        &mut self,
        source: PeerId,
        rows: Vec<oblique_telegram::Seen>,
        destination: PeerId,
        options: oblique_telegram::ForwardOptions,
        ticket: std::sync::Weak<()>,
    ) -> u64 {
        self.next_request += 1;
        let request = self.next_request;
        self.commands.push(Command::Forward {
            request,
            source,
            rows,
            destination,
            options,
            ticket,
        });
        request
    }
    pub(crate) fn copy_link(
        &mut self,
        peer: PeerId,
        id: MessageId,
        ticket: std::sync::Weak<()>,
    ) -> u64 {
        self.next_request += 1;
        let request = self.next_request;
        self.commands.push(Command::CopyMessageLink {
            request,
            peer,
            id,
            ticket,
        });
        request
    }
    pub(crate) fn check_shot(&mut self, rows: Vec<Message>, ticket: std::sync::Weak<()>) -> u64 {
        self.next_request += 1;
        let request = self.next_request;
        self.commands.push(Command::CheckShot {
            request,
            rows,
            ticket,
        });
        request
    }

    pub(crate) fn download(
        &mut self,
        document: oblique_telegram::Document,
        ticket: std::sync::Weak<()>,
    ) -> u64 {
        self.next_request += 1;
        let request = self.next_request;
        self.commands.push(Command::Download {
            request,
            document,
            ticket,
        });
        request
    }

    pub fn send_options(&self, peer: PeerId) -> SendOptions {
        self.send_options.get(&peer).copied().unwrap_or_default()
    }

    pub fn set_send_options(&mut self, peer: PeerId, options: SendOptions) {
        if self.send_options(peer) == options {
            return;
        }
        self.cloud_draft_bump();
        self.cover_choices(peer);
        if self.guard.pending.as_ref().is_some_and(|p| p.peer == peer) {
            self.guard.pending = None;
        }
        if options == SendOptions::default() {
            self.send_options.remove(&peer);
        } else {
            self.send_options.insert(peer, options);
        }
    }

    /// Telegram's authoritative own peer for direct quote eligibility.
    pub(crate) fn owner_peer(&self) -> Option<PeerId> {
        self.notify_defaults.owner
    }

    pub fn request_send(&mut self, peer: PeerId) {
        self.begin_send(peer, false);
    }

    pub fn send_silently(&mut self, peer: PeerId) {
        self.begin_send(peer, true);
    }

    fn begin_send(&mut self, peer: PeerId, force_silent: bool) {
        self.cloud_draft_bump();
        if self.text_selection.blocked(peer) {
            self.warn(
                "Цитата отменена или ещё проверяется. Выберите цитату заново либо отмените её.",
            );
            return;
        }
        let quoting = self.text_selection.has_pending(peer);
        if quoting
            && (self.send_options(peer).schedule_date.is_some()
                || self.send_requested.contains_key(&peer)
                || self.pair_is_being_saved(peer))
        {
            self.warn("Для цитаты отключите отложенную отправку и дождитесь сохранения предыдущего сообщения.");
            return;
        }
        self.refuse_send(peer);
        if self.offline().is_some()
            || self.group_unavailable(peer)
            || !self.drafts_ready
            || self.change.is_some()
            || self.guard.pending.is_some()
            || (self.primary != Some(peer) && self.secondary != Some(peer))
            || self.composer(peer).trim().is_empty()
        {
            return;
        }
        if (!quoting && self.send_later(peer, force_silent))
            || !self.pair_allows_send(peer)
            || !self.check_restored_send(peer)
        {
            return;
        }
        if self.needs_warning(peer) {
            self.guard.pending = Some(crate::paste_guard::Prompt::new(self, peer, force_silent));
        } else {
            self.enqueue_send(peer, force_silent);
        }
    }
    pub fn confirm_send(&mut self) {
        if let Some(prompt) = self.guard.pending.take()
            && prompt.current(self)
            && self.pair_allows_send(prompt.peer)
            && self.check_restored_send(prompt.peer)
        {
            self.enqueue_send(prompt.peer, prompt.force_silent);
        }
    }
    fn enqueue_send(&mut self, peer: PeerId, force_silent: bool) {
        self.cloud_draft_bump();
        if self.text_selection.blocked(peer) {
            self.warn(
                "Цитата отменена или ещё проверяется. Выберите цитату заново либо отмените её.",
            );
            return;
        }
        // The message would open the chat again right after its deletion.
        if self.removing(peer) {
            self.warn("Дождитесь ответа о чате, прежде чем писать в него.");
            return;
        }
        let selected = self.send_options(peer);
        // Modal confirmation can arrive long after the time was selected.
        if let Err(error) = selected.check_schedule() {
            self.network_error(error);
            return;
        }
        let options = SendOptions {
            silent: force_silent || selected.silent,
            ..selected
        };
        let request = self.next_request + 1;
        let quote = if self.text_selection.has_pending(peer) {
            if options.schedule_date.is_some() || self.send_requested.contains_key(&peer) {
                self.warn(
                    "Для цитаты отключите отложенную отправку и дождитесь предыдущего сообщения.",
                );
                return;
            }
            let mut state = std::mem::take(&mut self.text_selection);
            let prepared = state.prepare(self, peer, request);
            if prepared.is_err() {
                state.invalidate_pending(peer);
            }
            self.text_selection = state;
            match prepared {
                Ok(quote) => Some(quote),
                Err(error) => {
                    self.network_error(error);
                    return;
                }
            }
        } else {
            None
        };
        let text = self.composer(peer).to_owned();
        self.next_sends.forget(peer);
        self.made_up(peer);
        self.next_request = request;
        // An unsuccessful quote must never restore a normal reply target.
        let reply_to = if quote.is_some() {
            None
        } else {
            self.replies.get(&peer).copied()
        };
        // A volatile edit can cover an unrelated safe draft. Only a
        // persistent submission can retire a durable draft and its cursor.
        let persistent = !self.guard.transient(peer);
        if selected != SendOptions::default() || reply_to.is_some() || quote.is_some() {
            self.cover_choices(peer);
        }
        let draft = persistent.then(|| {
            (
                self.mark_submission(peer, request),
                crate::profile::prune_drafts as oblique_store::PruneDrafts,
            )
        });
        self.send_requested.insert(
            peer,
            Sending {
                options,
                selected,
                request,
                text: text.clone(),
                reply: reply_to,
                was_reply: reply_to.is_some() || quote.is_some(),
                restored_reply: self.reconnect.take_review(peer),
                preedit: Default::default(),
                replaced: false,
                persistent,
            },
        );
        // The worker still needs the old draft generation for its durable
        // handoff. From this point on the editor owns a new composition.
        self.replies.remove(&peer);
        self.send_options.remove(&peer);
        self.commands.push(match quote {
            Some(quote) => Command::SendQuote {
                scope: self.scope,
                options,
                request,
                peer,
                text,
                quote: quote.quote,
                ticket: quote.ticket,
                draft,
            },
            None => Command::Send {
                options,
                request,
                peer,
                text,
                reply_to,
                draft,
            },
        });
    }
    pub(crate) fn awaiting_submission(&self, peer: PeerId) -> bool {
        self.send_requested.get(&peer).is_some_and(|s| {
            !s.replaced
                && s.persistent != self.guard.transient(peer)
                && self.stored_composer(peer) == s.text
        })
    }

    pub(crate) fn composer_edited(&mut self, peer: PeerId) {
        if let Some(submitted) = self.send_requested.get_mut(&peer) {
            // The first persistent text stays in drafts until staging. Its
            // identity is independent of the bytes typed into the next field.
            submitted.replaced = !submitted.persistent || self.resume.view.second(peer).is_some();
        }
        if self.composer(peer).trim().is_empty() {
            self.made_up(peer);
        }
    }
    pub(crate) fn discard_hidden_chat_reads(&mut self) {
        self.commands.retain(|c| {
            if let Command::Read { peer, request, .. } = c {
                if self.reads.get(peer).is_some_and(|r| r.request == *request) {
                    self.reads.remove(peer);
                }
                false
            } else {
                !matches!(c, Command::Typing(_))
            }
        });
        self.typing.clear();
    }
    pub fn read_failed(&self, peer: PeerId) -> bool {
        self.reads.get(&peer).is_some_and(|r| r.failed)
            && self.dialog(peer).is_some_and(|d| d.unread > 0)
    }

    // Only the focused view calls this, with its last visible incoming row.
    // A failure blocks automatic retries, even as the scroll position changes.
    pub fn request_read(&mut self, peer: PeerId, through: MessageId, retry: bool) {
        if self.waits(peer).is_some()
            || (self.primary != Some(peer) && self.secondary != Some(peer))
            // It would also cover the messages of a hole.
            || self
                .timelines
                .get(&peer)
                .is_none_or(|t| t.passive || t.covers_missed(through))
            || self.dialog(peer).is_none_or(|d| {
                // A stale cursor and changes to a manual mark cannot on
                // their own establish that any message needs a receipt.
                through.0 <= d.read_inbox_max_id.0 || d.unread == 0
            })
            || self.reads.get(&peer).is_some_and(|r| !r.failed || !retry)
        {
            return;
        }
        self.next_request += 1;
        let request = self.next_request;
        self.reads.insert(
            peer,
            Reading {
                request,
                through,
                failed: false,
                whole: false,
            },
        );
        self.commands.push(Command::Read {
            peer,
            request,
            through,
        });
    }

    fn inbox(&mut self, peer: PeerId, through: MessageId, unread: Option<u32>) {
        let Some(&index) = self.indices.get(&peer) else {
            return;
        };
        let dialog = &mut self.dialogs[index];
        let previous = dialog.read_inbox_max_id.0;
        if through.0 < previous {
            return;
        }
        let was_unread = has_unread(dialog);
        // The menu and the view come here without an event.
        self.folders.recount();
        dialog.read_inbox_max_id = through;
        if let Some(count) = unread {
            dialog.unread = count;
            self.recent.reconcile(peer, through, count);
        } else if through.0 >= dialog.top_message.0 {
            dialog.unread = 0;
        } else if dialog.unread != 0
            && let Some(t) = self.timelines.get(&peer)
        {
            // ReadHistory returns no count. A partial acknowledgement only
            // accounts for known incoming rows. Never subtract a difference
            // of message IDs, which have gaps and may include other chats.
            let start = t.rows.partition_point(|m| m.id.0 <= previous);
            let end = t.rows.partition_point(|m| m.id.0 <= through.0);
            let unread = dialog.unread as usize;
            let later = t
                .rows
                .range(end..)
                .filter(|m| self.recent.countable(m))
                .take(unread)
                .count();
            // The loaded rows reach the newest message. If they begin after
            // the old position, only the rows below can still be unread.
            // MawGram 005e8da8, History::countStillUnreadLocal.
            let beyond = start == 0 && end > 0 && !t.end && !t.refreshing_head;
            let read = t
                .rows
                .range(start..end)
                .filter(|m| self.recent.countable(m))
                .take(unread - later)
                .count();
            let known = beyond && t.before.is_some() && !self.recent.unassigned(peer);
            dialog.unread = if known {
                later as u32
            } else {
                dialog.unread - read as u32
            };
        }
        if self.folders.custom(self.scope)
            || (self.dialog_filter == DialogFilter::Unread && was_unread != has_unread(dialog))
        {
            self.refresh_filter_row(index);
        }
        if self
            .reads
            .get(&peer)
            .is_some_and(|r| r.through.0 <= through.0)
        {
            self.reads.remove(&peer);
        }
    }

    fn update_preview(&mut self, m: &Message) {
        let Some(&index) = self.indices.get(&m.peer) else {
            return;
        };
        let dialog = &mut self.dialogs[index];
        // The newest message has gone, and an earlier one stands in the list.
        let first = content::shown(dialog).0.min(dialog.top_message.0);
        if m.id.0 >= first {
            if m.outgoing
                && m.text_kind == oblique_telegram::TextKind::Acknowledged
                && m.id.0 > dialog.top_message.0
            {
                self.recent.sent(m.peer, m.id, dialog.top_message);
            }
            dialog.top_message.0 = dialog.top_message.0.max(m.id.0);
            if let Some(live) = self.live_heads.get_mut(&m.peer) {
                *live = true;
            }
            self.describe(index, m.preview(), m.head());
            if self.folders.custom(self.scope)
                || !self.filter_lower.is_empty()
                || self.dialog_filter == DialogFilter::Unread
            {
                self.refresh_filter_row(index);
            }
        }
    }

    fn staged(
        &mut self,
        peer: PeerId,
        request: Option<u64>,
        random_id: i64,
        text: String,
        reply_to: Option<MessageId>,
        options: SendOptions,
    ) {
        if self.pending.iter().any(|p| p.id == random_id) {
            return;
        }
        if let Some(request) = request {
            let Some(submitted) = self.send_requested.get(&peer) else {
                return;
            };
            if submitted.request != request
                || submitted.text != text
                || submitted.options != options
            {
                return;
            }
            if !self
                .text_selection
                .staged(peer, request, random_id, reply_to)
            {
                return;
            }
            if submitted.persistent {
                if self.drafts.get(&peer.0) == Some(&text) {
                    self.retire_sent_draft(peer);
                }
            } else if !submitted.replaced {
                let current = self.awaiting_submission(peer);
                if current {
                    self.guard.forget(peer);
                    if let Some(t) = self.timelines.get_mut(&peer) {
                        // The editor still holds the transient text's selection.
                        t.restore_cursor = self.resume.view.cursor(peer).or_else(|| {
                            self.drafts.get(&peer.0).map(|draft| draft.chars().count())
                        });
                    }
                }
            }
            self.send_requested.remove(&peer);
            self.next_sends.staged(peer, request);
            if options.schedule_date.is_none() {
                self.sending(peer);
            }
        }
        self.pending.push(Pending {
            options,
            request,
            peer,
            id: random_id,
            text,
            reply_to,
            forward: None,
        });
    }

    pub(crate) fn network_error(&mut self, error: oblique_telegram::Failure) {
        if self.line_says(error) {
            return;
        }
        self.connection_failure = None;
        self.warn(crate::errors::network(error));
    }

    /// Somebody else says how long to wait, and that nobody has to try again.
    pub(crate) fn drop_wait(&mut self) {
        if let Some(error @ oblique_telegram::Failure::FloodWait(_)) = self.connection_failure {
            self.drop_advice(&crate::errors::network(error));
        }
    }

    // Distinguish a worker outage from a failed user action with the same
    // error. Some independent UI notices replace the banner directly.
    fn showing_connection_failure(&self) -> bool {
        self.connection_failure
            .is_some_and(|error| self.notice.as_ref() == Some(&crate::errors::network(error)))
    }

    fn has_action_warning(&self) -> bool {
        self.error && self.notice.is_some() && !self.showing_connection_failure()
    }

    fn late_page_failure(&mut self, error: oblique_telegram::Failure) {
        use oblique_telegram::Failure;
        if self.has_action_warning() {
            return;
        }
        // A page which cannot be read says nothing about the connection.
        if matches!(error, Failure::Protocol | Failure::Vault(_)) {
            self.fail_action(crate::errors::network(error));
        } else {
            self.worker_failure(error);
        }
    }

    fn worker_failure(&mut self, error: oblique_telegram::Failure) {
        use oblique_telegram::Failure;
        if self.line_says(error) {
            return;
        }
        if self.auth == Auth::Offline
            && matches!(
                error,
                Failure::Offline
                    | Failure::FloodWait(_)
                    | Failure::Proxy
                    | Failure::Server
                    | Failure::Timeout
                    | Failure::Stopped
                    // The worker tries again after these two as well.
                    | Failure::Protocol
                    | Failure::Vault(oblique_telegram::VaultError::Unavailable)
            )
        {
            // A retry can fail after a local write error or an uncertain
            // send. Never replace that warning with a connection status.
            if self.has_action_warning() {
                return;
            }
            self.network_error(error);
            self.connection_failure = Some(error);
        } else {
            self.fail_action(crate::errors::network(error));
        }
    }

    /// What a worker tells only when it changes. Another worker begins anew.
    /// A chat which was closed for sharing stays so until it says otherwise.
    pub(crate) fn forget_facts(&mut self) {
        self.cloud_draft_bump();
        self.sounds.clear();
        self.faces.clear();
    }

    /// Another account begins, or nobody is signed in.
    pub(crate) fn forget_account_facts(&mut self) {
        self.forget_facts();
        self.closed_sharing.clear();
        self.reached.clear();
    }

    pub fn ingest(&mut self, scope: Scope, event: Event) {
        if self.scope != scope {
            return;
        }
        let draft_boundary = match &event {
            Event::Auth(_)
            | Event::Repairing
            | Event::HistoryReset { .. }
            | Event::SyncDelayed(true) => true,
            Event::Owner(owner) => self.owner_peer() != Some(*owner),
            Event::NotifyDefaults(defaults) => self.owner_peer() != defaults.owner,
            Event::IncomingCall(Some(hint)) => self
                .owner_peer()
                .is_some_and(|owner| cloud_draft::actionable_call(hint, scope, owner.0)),
            _ => false,
        };
        if draft_boundary {
            self.cloud_draft_bump();
        }
        self.text_selection.before_event(&event);
        self.folders.recount();
        crate::chats::forum_topics::before_event(self, &event);
        crate::chats::reaction_picker::before_event(self, &event);
        let recovered = matches!(&event, Event::RecoveredMessage(_));
        if let Event::Message(row) | Event::RecoveredMessage(row) = &event {
            crate::chats::poll::row_changed(self, row.peer, row.id);
            crate::chats::pinned_bar::changed(self, row.peer, row.id);
            crate::actions::told(self, row);
        }
        // Invalidate before applying any related live row/rights change,
        // including deletion of a row outside the currently loaded window.
        match &event {
            Event::Auth(auth) if *auth != Auth::Authorized => self.shared_history_cancel(),
            Event::Qr(_) | Event::Repairing | Event::SyncDelayed(true) => {
                self.shared_history_cancel()
            }
            Event::Message(row) | Event::RecoveredMessage(row) => {
                self.shared_history_cancel_peer(Some(row.peer))
            }
            Event::Deleted { peer, .. } | Event::HistoryReset { peer } => {
                self.shared_history_cancel_peer(*peer)
            }
            Event::Groups(changes) => {
                for (peer, _) in changes {
                    self.shared_history_cancel_peer(Some(*peer));
                }
            }
            Event::Sharing(changes) => {
                for (peer, _) in changes {
                    self.shared_history_cancel_peer(Some(*peer));
                }
            }
            _ => (),
        }
        if let Event::Dialogs { dialogs, .. } = &event {
            crate::chats::moderation::dialogs(self, dialogs);
        }
        match &event {
            Event::Auth(auth) if *auth != Auth::Authorized => {
                crate::chats::moderation::cancel(self)
            }
            Event::Qr(_) | Event::Repairing | Event::SyncDelayed(true) => {
                crate::chats::moderation::cancel(self)
            }
            Event::HistoryReset { peer } => crate::chats::moderation::changed(self, *peer),
            Event::Groups(changes) => {
                for (peer, _) in changes {
                    crate::chats::moderation::changed(self, Some(*peer));
                }
            }
            Event::Sharing(changes) => {
                for (peer, _) in changes {
                    crate::chats::moderation::changed(self, Some(*peer));
                }
            }
            _ => (),
        }
        self.global_search.follow(&event);
        match event {
            Event::ReactionOpened {
                request,
                peer,
                id,
                result,
            } => {
                crate::chats::reaction_picker::opened(self, request, peer, id, result);
            }
            Event::Reacted {
                request,
                peer,
                id,
                result,
            } => {
                crate::chats::reaction_picker::finished(self, request, peer, id, result);
            }
            Event::ModerationViewed { request, result } => {
                crate::chats::moderation::viewed(self, request, result)
            }
            Event::ModerationRemoved { request, result } => {
                crate::chats::moderation::removed(self, request, result)
            }
            Event::PollViewed { request, result } => {
                crate::chats::poll::finished(self, request, result)
            }
            Event::PollChanged { poll } => crate::chats::poll::changed(self, poll),
            Event::Repairing if self.held.is_some() => (),
            Event::Repairing if self.online() => self.freeze(),
            // There are no chats to keep.
            Event::Repairing => return self.ingest(scope, Event::Auth(Auth::Offline)),
            Event::Auth(auth) => {
                if auth == Auth::Login {
                    // The worker forgets them too. They outlive a connection.
                    self.forget_account_facts();
                }
                if auth != Auth::Authorized {
                    self.global_search.close();
                    let _ = self.pinned_bars.close_all();
                    self.sync_delayed = false;
                    self.muting.clear();
                    self.marking.clear();
                    let asked = crate::chats::forward::close(self);
                    crate::chats::forward::cancel(self);
                    crate::chats::question::cancel(self);
                    crate::chats::poll::cancel(self);
                    crate::chats::message_link::cancel(self);
                    crate::chats::shot::cancel(self);
                    if let Some(left) = crate::attachment::abandon(self)
                        && auth == Auth::Offline
                    {
                        self.fail_notice(left);
                    }
                    if asked && auth == Auth::Offline {
                        self.fail_notice(crate::chats::forward::CUT_OFF);
                    }
                    self.typing.clear();
                    if auth == Auth::Offline {
                        self.links.pause();
                    } else {
                        self.links.forget();
                    }
                    crate::chats::calls::hide(self);
                    crate::chats::calls::replace(self, None);
                    self.settle_consumed(None);
                    self.suspend_pairs(auth);
                    self.suspend_choices(auth);
                    self.suspend_view();
                } else if self.auth != Auth::Authorized {
                    if let Some(failure) = self.connection_failure {
                        let failure = crate::errors::network(failure);
                        let shown = self.notice.as_deref().unwrap_or_default();
                        if shown.is_empty() || shown.contains(&failure) {
                            // The news beside it is still true.
                            self.drop_advice(&failure);
                            let rest = self.notice.as_deref().unwrap_or_default();
                            self.error = Self::doubtful(rest);
                        }
                    }
                    self.connection_failure = None;
                    self.restore_choices();
                }
                let returns = self.held.is_some();
                self.set_auth(auth);
                self.qr = None;
                if auth == Auth::Authorized {
                    self.loads.connected();
                    self.folders.book.activate(self.scope);
                    if returns {
                        self.renew_list();
                    } else if self.page() == DialogPage::Initial {
                        self.request_dialogs();
                    }
                } else {
                    self.pages = Default::default();
                    self.reader = Default::default();
                    self.folders.clear(self.scope);
                    if auth != Auth::Offline {
                        // Perhaps another person signs in.
                        self.folders.book.forget_choice();
                        self.folders.plan = Default::default();
                    }
                    self.suspend_contacts();
                    self.contacts.paged_anew();
                    self.profile.suspend();
                    self.suspend_group(auth);
                    self.suspend_channel(auth);
                    self.suspend_invite(auth);
                    self.change = None;
                    self.details = None;
                    self.guard = Default::default();
                    // The account list can have 100,000 entries. Do not leave
                    // its empty buffers allocated on the login screen.
                    self.dialogs = Vec::new();
                    self.untold = HashSet::new();
                    self.unpaged = HashSet::new();
                    self.filter.zeroize();
                    self.filter_lower.zeroize();
                    self.dialog_filter = DialogFilter::All;
                    self.dialog_anchor = None;
                    self.filtered = Vec::new();
                    self.indices = HashMap::new();
                    self.live_heads = HashMap::new();
                    self.timelines = HashMap::new();
                    self.timeline_order = VecDeque::new();
                    self.pending = Vec::new();
                    self.primary = None;
                    self.secondary = None;
                    self.split_pick = false;
                    self.notify_defaults = Default::default();
                    self.notify_asked = false;
                    self.notify_retry = Default::default();
                    self.send_options = HashMap::new();
                    self.send_requested = HashMap::new();
                    self.reads = HashMap::new();
                    self.recent = Default::default();
                    self.replies = HashMap::new();
                    self.commands = Vec::new();
                }
            }
            Event::Qr(image) => {
                if self.held.is_some() {
                    self.ingest(scope, Event::Auth(Auth::Login));
                }
                self.folders.clear(self.scope);
                crate::chats::forward::cancel(self);
                self.shot = None;
                crate::chats::calls::hide(self);
                crate::chats::calls::replace(self, None);
                self.typing.clear();
                self.set_auth(Auth::Qr);
                self.qr = Some(image);
            }
            Event::Typing {
                peer,
                active,
                observed,
            } => {
                if self.auth == Auth::Authorized
                    && (self.primary == Some(peer) || self.secondary == Some(peer))
                    && self.dialog(peer).is_some_and(|d| d.group.is_none())
                {
                    self.typing
                        .apply(peer, active, observed, std::time::Instant::now());
                }
                return;
            }
            Event::IncomingCall(hint) => {
                if self.auth == Auth::Authorized {
                    crate::chats::calls::replace(self, hint.filter(|h| !h.remaining().is_zero()));
                }
                return;
            }
            Event::CallDeclined { request, result } => {
                if self.auth == Auth::Authorized {
                    crate::chats::calls::finished(self, request, result);
                }
                return;
            }
            Event::SyncDelayed(delayed) => {
                let next = delayed && self.auth == Auth::Authorized;
                self.folders.mention_badges_sync(self.sync_delayed, next);
                self.sync_delayed = next;
                if self.sync_delayed {
                    crate::chats::calls::withdraw_action(self);
                }
            }
            Event::Failed(err) => self.worker_failure(err),
            Event::ActionFailed(err) => self.fail_action(crate::errors::network(err)),
            Event::LoginFailed(err) => self.fail_action(format!(
                "{} Вход не подтверждён в Oblique. Проверьте «Устройства» в Telegram.",
                crate::errors::network(err)
            )),
            Event::Contacts { request, contacts } => {
                self.contacts_loaded(request, &contacts);
                self.refresh_group();
                self.refresh_invite();
            }
            Event::GroupCreation { request, outcome } => self.group_creation(request, outcome),
            Event::ChannelCreation { request, outcome } => self.channel_creation(request, outcome),
            Event::GroupInvitation { request, outcome } => self.group_invitation(request, outcome),
            Event::DialogsFailed { archived, error } => {
                let page = &mut self.pages[usize::from(archived)];
                if *page == DialogPage::Loading {
                    *page = DialogPage::Retry;
                }
                let unasked = self.folders.plan.page_failed(archived, error)
                    | self.reader.failed(archived, error);
                if self.auth == Auth::Offline {
                    self.late_page_failure(error);
                } else if !unasked {
                    self.network_error(error);
                }
            }
            // Offline has dropped the timelines. A late background page or
            // read receipt must not replace a failed action's warning.
            Event::HistoryFailed { error, .. }
            | Event::ReadFailed { error, .. }
            | Event::Profile {
                result: Err(error), ..
            } if self.auth == Auth::Offline => {
                self.late_page_failure(error);
            }
            // A fatal failure may follow the worker's offline transition.
            Event::SendFailed { error, .. }
            | Event::EditFailed { error, .. }
            | Event::PeerDialogFailed { error, .. }
            | Event::DownloadFailed { error, .. }
            | Event::ChatRemoved {
                result: Err(error), ..
            } if self.auth == Auth::Offline => self.network_error(error),
            Event::Muted {
                peer,
                result: Err(error),
                ..
            }
            | Event::UnreadMarked {
                peer,
                result: Err(error),
                ..
            } if self.auth == Auth::Offline => {
                // Nothing about it is on its way any more.
                self.muting.remove(&peer);
                self.marking.remove(&peer);
                self.network_error(error);
            }
            // What the break has cut off was told in that moment.
            Event::MessageLink {
                result: Err(error), ..
            }
            | Event::Person {
                result: Err(error), ..
            } if self.held.is_some() => self.network_error(error),
            Event::MessageLink {
                result: Err(error), ..
            } if self.auth == Auth::Offline => crate::chats::message_link::failed(self, error),
            Event::Person {
                result: Err(error), ..
            } if self.auth == Auth::Offline => self.fail_action(crate::errors::network(error)),
            Event::Person { request, result } => self.person_answered(request, result),
            // Without this the account would go offline and never say why.
            // A request which nobody has asked for can be the one which learns
            // that the session has ended.
            Event::NotifyDefaultsFailed(error)
            | Event::Folders {
                result: Err(error), ..
            }
            | Event::FolderChats {
                result: Err(error), ..
            }
            | Event::Answered {
                result: Err(error), ..
            }
            | Event::SearchFailed { error, .. }
            | Event::GlobalSearchFailed { error, .. }
                if self.auth == Auth::Offline
                    && matches!(
                        error,
                        Failure::Revoked
                            | Failure::ConflictingSession
                            | Failure::Credentials
                            | Failure::Vault(_)
                    ) =>
            {
                self.network_error(error)
            }
            Event::ContactsFailed { request, error } => {
                // The scoped contact projection still receives its result.
                // Offline suspension has already revoked old request keys.
                self.contacts.failed(request, error);
                if self.auth == Auth::Offline {
                    self.late_page_failure(error);
                }
            }
            Event::PeerDialog { request, dialog } => self.found_dialog(request, dialog),
            Event::PeerDialogFailed { request, error } => self.lookup_failed(request, error),
            // These are said once, so they must not be lost in any state.
            Event::Sharing(chats) => {
                for (peer, closed) in chats {
                    if closed {
                        self.closed_sharing.insert(peer);
                        crate::chats::pinned_bar::invalidate(self, Some(peer));
                    } else {
                        self.closed_sharing.remove(&peer);
                    }
                }
            }
            Event::Faces(news) => {
                let named: Vec<_> = news.iter().filter_map(|(_, face)| face.clone()).collect();
                self.faces.told(news);
                named.iter().for_each(|face| self.loads.named(face));
            }
            Event::Seen(news) => {
                for (peer, through) in news {
                    let reached = self.reached.entry(peer).or_insert(through);
                    reached.0 = reached.0.max(through.0);
                }
            }
            Event::Unsigned(news) => {
                for (channel, author) in news {
                    self.hide_authors(channel, &author);
                }
            }
            Event::Sounds(news) => {
                for (whose, sound) in news {
                    match sound {
                        Some(sound) => self.sounds.insert(whose, sound),
                        None => self.sounds.remove(&whose),
                    };
                }
            }
            // Only for the notifications.
            Event::Elsewhere(_) => (),
            // The worker also answers for what a break has left in its queue.
            Event::Forwarded { request, outcome } => {
                crate::chats::forward::finished(self, request, outcome)
            }
            Event::ForwardLine {
                random_id,
                left,
                outcome,
            } => self.forward_line(random_id, left, outcome),
            _ if self.auth != Auth::Authorized => (),
            Event::Presence(changes) => return self.profile.told(changes),
            Event::Profile {
                request,
                peer,
                result,
            } => return self.profile_answered(peer, request, result),
            Event::EditChecked { peer, id, request } => {
                crate::actions::edit_checked(self, peer, id, request)
            }
            Event::EditFailed {
                peer,
                id,
                request,
                error,
            } => crate::actions::edit_failed(self, peer, id, request, error),
            Event::Read {
                peer,
                request,
                through,
            } => {
                if let Some(whole) = self
                    .reads
                    .get(&peer)
                    .filter(|r| !r.failed && r.request == request && r.through == through)
                    .map(|r| r.whole)
                {
                    // The answer has no count, but what came later is known.
                    let later = self.dialog(peer).filter(|_| whole).map(|d| {
                        let known = self.recent.known_count(peer, through, d.unread as usize);
                        known as u32
                    });
                    self.inbox(peer, through, later);
                }
            }
            Event::Inbox {
                peer,
                through,
                unread,
            } => self.inbox(peer, through, Some(unread)),
            Event::ReadFailed {
                peer,
                request,
                through,
                error,
            } => {
                if let Some(r) = self.reads.get_mut(&peer)
                    && !r.failed
                    && r.request == request
                    && r.through == through
                {
                    r.failed = true;
                    self.network_error(error);
                }
            }
            Event::SendFailed {
                peer,
                request,
                error,
            } => {
                // Before staging, keep the draft available for an explicit
                // send. After staging, retry only the durable random_id.
                if self
                    .send_requested
                    .get(&peer)
                    .is_some_and(|s| s.request == request)
                {
                    self.settle_consumed(Some(peer));
                    if let Some(submitted) = self.send_requested.remove(&peer) {
                        self.restore_submission(peer, submitted);
                    }
                    self.network_error(error);
                } else if self
                    .pending
                    .iter()
                    .any(|p| p.peer == peer && p.request == Some(request))
                {
                    self.network_error(error);
                }
            }
            Event::Dialogs {
                archived,
                dialogs,
                more,
            } => {
                if !std::mem::replace(&mut self.first_page, true) {
                    // What was new before is in this page or below it.
                    self.folders.plan.wanted.clear();
                }
                self.append_dialogs(archived, dialogs, more);
                self.forwards_told();
                self.folder_page_read(archived);
                self.reader
                    .read(archived, self.pages[usize::from(archived)]);
            }
            // The profile form is a separate host-owned, non-persistent modal.
            Event::SelfProfileIdentityUnavailable
            | Event::SelfProfileRead { .. }
            | Event::SelfProfileSaved { .. }
            // App owns the exact comparison receipt, never Model history or
            // an automatic draft-sync snapshot.
            | Event::CloudDraftRead { .. }
            | Event::CloudDraftWritten { .. }
            | Event::CloudDraftHint(_) => (),
            Event::BotCallbackAnswered {request,key,result} => self.bot_callback.receipt(request,key,result),
            Event::Owner(peer) => {
                self.folders.mention_badges_owner(Some(peer));
                if self.notify_defaults.owner.is_some_and(|old| old != peer) {
                    crate::chats::calls::hide(self);
                    crate::chats::calls::replace(self, None);
                }
                self.notify_defaults.owner = Some(peer);
                self.folders.dirty |= self.folders.custom(self.scope);
            }
            Event::Folders {
                ticket,
                result,
                metadata,
            } => self.receive_folders(ticket, result, metadata),
            Event::FolderChats { ticket, result } => self.receive_folder_chats(ticket, result),
            Event::FolderMetadata(metadata) => self.learn_folder_facts(metadata),
            Event::FoldersInvalidated => self.folders.plan.outdated(),
            Event::Unlisted(peers) => {
                for peer in peers {
                    self.want_chat(peer, None);
                }
            }
            Event::NotifyDefaults(defaults) => {
                self.folders.mention_badges_owner(defaults.owner);
                let known = |d: NotifyDefaults| [d.users, d.groups, d.channels];
                // An update may only say that a value is no longer certain.
                let mut lost = known(self.notify_defaults).into_iter().zip(known(defaults));
                if lost.any(|(old, new)| old.is_some() && new.is_none()) {
                    self.notify_asked = false;
                }
                let changed = self.notify_defaults != defaults;
                if self.notify_defaults.owner != defaults.owner
                    && self
                        .incoming_call
                        .as_ref()
                        .is_some_and(|h| h.caller().is_some())
                {
                    crate::chats::calls::hide(self);
                    crate::chats::calls::replace(self, None);
                }
                self.notify_defaults = defaults;
                if changed && self.folders.custom(self.scope) {
                    self.folders.dirty = true;
                }
                self.notify_retry = Default::default();
            }
            // The marks stay as they are. Without these settings no chat which
            // follows them can call, so ask again, but ever less often.
            Event::NotifyDefaultsFailed(error) => {
                let refused = self.notify_retry.1;
                let pause = (60_u64 << refused.min(6)).min(3600);
                let wait = match error {
                    Failure::FloodWait(seconds) => pause.max(u64::from(seconds) + 1),
                    _ => pause,
                };
                let again = Instant::now().checked_add(Duration::from_secs(wait));
                self.notify_retry = (again, refused.saturating_add(1));
            }
            Event::Groups(changes) => {
                let single = changes.len() == 1;
                let mut refilter = false;
                for (peer, info) in changes {
                    // One row can be patched directly. For a batch, avoid
                    // shifting the filtered list once per changed peer.
                    match self.learn_group(peer, info) {
                        Some(index) if single => self.refresh_filter_row(index),
                        row => refilter |= row.is_some(),
                    }
                }
                if self.folders.custom(self.scope) || refilter {
                    self.refilter_after_event();
                }
            }
            Event::HistoryReset { peer } => {
                crate::chats::pinned_bar::invalidate(self, peer);
                if let Some(peer) = peer {
                    self.want_chat(peer, None);
                }
                self.folders.history_reset(self.scope, peer, &self.dialogs);
                self.recent.reset(peer);
                self.pairs.revoke(peer, None);
                for &p in self.replies.keys() {
                    if peer.is_none_or(|target| target == p) && self.resume.view.second(p).is_some()
                    {
                        self.reconnect.require_reply(p);
                    }
                }
                crate::chats::poll::history_reset(self, peer);
                self.reset_history(peer);
            }
            Event::History { peer, .. } | Event::Search { peer, .. }
                if self.group_unavailable(peer) => {}
            Event::Message(ref message) | Event::RecoveredMessage(ref message)
                if self.group_unavailable(message.peer) => {}
            Event::History {
                peer,
                request,
                head,
                next,
                messages,
            } => self.finish_history(peer, request, head, next, messages),
            Event::HistoryFailed {
                peer,
                request,
                error,
            } => self.history_failed(peer, request, error),
            Event::Search {
                peer,
                request,
                next,
                messages,
            } => {
                if let Some(t) = self.timelines.get_mut(&peer) {
                    let missing = t.search_page(peer, request, next, messages);
                    if let Some(id) = missing {
                        t.note_answered(id, Err(answered::Gone::Missing));
                    }
                    self.renew_preview(peer);
                    if let Some(id) = missing {
                        self.global_search.deleted(Some(peer), &[id]);
                        self.say(answered::GONE);
                    }
                }
            }
            Event::SearchFailed {
                peer,
                request,
                error,
            } => self.find_failed(peer, request, error),
            Event::GlobalSearch {
                redactions,
                request,
                rows,
                end,
                hidden,
                count,
            } => self.found_everywhere(request, rows, redactions, end, hidden, count),
            Event::GlobalSearchFailed { request, error } => {
                self.everywhere_failed(request, error);
            }
            Event::Pins {
                scope,
                pane,
                request,
                peer,
                ids,
                rows,
                complete,
                needs_refresh,
                deferred,
            } => crate::chats::pinned_bar::receive(
                self,
                crate::chats::pinned_bar::Reply {
                    scope,
                    pane,
                    request,
                    peer,
                    ids,
                    rows,
                    complete,
                    needs_refresh,
                    deferred,
                },
            ),
            Event::PinsFailed {
                scope,
                pane,
                request,
                peer,
                error,
            } => crate::chats::pinned_bar::failed(
                self,
                crate::chats::pinned_bar::Failed {
                    scope,
                    pane,
                    request,
                    peer,
                    error,
                },
            ),
            Event::Answered {
                request,
                peer,
                result,
            } => self.receive_answered(peer, request, result),
            Event::ForumUnavailable(peer) | Event::ForumTopicsInvalidated(peer) => {
                crate::chats::forum_topics::invalidate_peer(self, peer)
            }
            Event::ForumTopics { key, result } => {
                crate::chats::forum_topics::receive(self, key, result.ok())
            }
            Event::ForumHistory { key, result } => {
                crate::chats::forum_topics::receive_history(self, key, result.ok())
            }
            Event::DialogUnreadMark { peer, marked } => self.unread_marked(peer, marked),
            Event::UnreadMarked {
                request,
                peer,
                result,
            } => self.finish_marking(request, peer, result),
            Event::ChatRemoved {
                request,
                peer,
                result,
            } => crate::chats::removal::finished(self, request, peer, result),
            Event::DeletionOffer {
                request,
                peer,
                result,
            } => crate::chats::deletion::offered(self, request, peer, result),
            Event::MessagesDeleted {
                request,
                peer,
                result,
            } => crate::chats::deletion::finished(self, request, peer, result),
            Event::Muted {
                request,
                peer,
                result,
            } => {
                // An answer from an earlier connection means nothing now.
                if self.muting.get(&peer) != Some(&request) {
                    return;
                }
                self.muting.remove(&peer);
                let mute = match result {
                    Ok(mute) => mute,
                    Err(Failure::Unconfirmed) => {
                        self.warn(MUTE_UNKNOWN);
                        oblique_telegram::dialog_mute::DialogMute::Unknown
                    }
                    Err(error) => return self.network_error(error),
                };
                if let Some(&i) = self.indices.get(&peer) {
                    self.dialogs[i].mute = mute;
                    self.folders.dirty |= self.folders.custom(self.scope);
                }
            }
            // This may be another device, so a change under way stays so.
            Event::DialogMute { peer, mute } => {
                if let Some(&i) = self.indices.get(&peer)
                    && !self.group_unavailable(peer)
                {
                    self.dialogs[i].mute = mute;
                    if self.folders.custom(self.scope) {
                        self.folders.dirty = true;
                    }
                }
            }
            Event::DialogPinned { peer, pinned } => {
                if let Some(&i) = self.indices.get(&peer)
                    && (pinned || self.dialogs[i].pinned)
                {
                    self.hold_view(|moving| moving == peer);
                    self.dialogs[i].pinned = pinned;
                    self.dialogs[..=i].rotate_right(1);
                    self.folders.order.pin(peer, pinned);
                    self.reorder();
                } else if pinned {
                    self.folders.order.pin(peer, true);
                }
                self.want_chat(peer, None);
            }
            Event::PinnedOrder { archived, peers } => {
                self.pinned_in_order(archived, &peers);
                for peer in peers {
                    self.want_chat(peer, None);
                }
            }
            Event::Archived { peer, archived } => {
                self.want_chat(peer, None);
                if let Some(&i) = self.indices.get(&peer)
                    && self.dialogs[i].archived != archived
                {
                    self.folders.order.happened(peer, None);
                    self.dialogs[i].archived = archived;
                    self.dialogs[i].pinned = false;
                    self.reorder();
                }
            }
            Event::MessageLink { request, result } => {
                crate::chats::message_link::finished(self, request, result)
            }
            Event::ShotChecked { request, result } => {
                crate::chats::shot::checked(self, request, result)
            }
            Event::SharedHistory { id, result } => self.shared_history_page(id, result),
            Event::SharedHistoryContext { id, result } => self.shared_history_context(id, result),
            Event::Downloaded {
                document,
                ticket,
                bytes,
            } => crate::attachment::received(self, document, ticket, bytes),
            Event::Picture {
                photo,
                file,
                result,
            } => self.loads.told(photo, file, result),
            Event::DownloadFailed { request, error } => {
                crate::attachment::failed(self, request, error)
            }
            Event::Message(m) | Event::RecoveredMessage(m) => {
                if (recovered || !m.edited) && self.recent.removed(m.peer, m.id) {
                    return;
                }
                if !m.outgoing && !m.edited {
                    let now = std::time::Instant::now();
                    self.typing.apply(m.peer, false, now, now);
                }
                self.count_incoming(&m, recovered);
                if recovered || !m.edited {
                    self.arrived(m.peer, m.id, m.date);
                    self.want_chat(m.peer, Some(&m));
                }
                self.update_preview(&m);
                if let Some(t) = self.timelines.get_mut(&m.peer) {
                    t.renew_answered(&m);
                    t.renew_shown(&m);
                    t.remove_matches(|r| r.id == m.id && *r != m);
                    let named = m.extra.picture.clone();
                    t.live(m);
                    named.iter().for_each(|picture| self.loads.named(picture));
                }
            }
            Event::ReactionCounts { peer, id, counts } => {
                if let Some(t) = self.reaction_timeline(peer) {
                    t.set_reaction_counts(id, counts);
                }
            }
            Event::PageReactionCounts { peer, rows } => {
                if let Some(t) = self.reaction_timeline(peer) {
                    for (id, counts) in rows {
                        t.set_reaction_counts(id, counts);
                    }
                }
            }
            Event::Deleted { peer, ids } => return self.remove_messages(peer, ids),
            Event::Pending {
                options,
                request,
                peer,
                random_id,
                text,
                reply_to,
            } => {
                self.staged(peer, request, random_id, text, reply_to, options);
            }
            Event::ScheduleAccepted {
                peer,
                random_id,
                schedule_date,
            } => {
                if let Some(idx) = self.pending.iter().position(|p| {
                    p.id == random_id
                        && p.peer == peer
                        && p.options.schedule_date == Some(schedule_date)
                }) {
                    self.pending.remove(idx);
                    let time = crate::chats::schedule::label(schedule_date);
                    self.say(format!("Запрос на отправку {time} принят."));
                }
            }
            Event::Sent {
                peer,
                random_id,
                id,
            } => {
                if let Some(idx) = self.pending.iter().position(|p| {
                    p.id == random_id && p.peer == peer && p.options.schedule_date.is_none()
                }) {
                    let sent = self.pending.remove(idx);
                    // `SentAt` brings the rest of it.
                    let group = self.dialog(peer).and_then(|d| d.group.as_deref());
                    let post = matches!(group, Some(oblique_telegram::GroupInfo::Active(group))
                        if group.kind == oblique_telegram::GroupKind::Broadcast);
                    let message = Message {
                        document: None,
                        peer,
                        id,
                        text: sent.text,
                        outgoing: true,
                        date: 0,
                        text_kind: oblique_telegram::TextKind::Acknowledged,
                        edited: false,
                        byline: oblique_telegram::Byline {
                            own: post.then_some(false),
                            ..Default::default()
                        },
                        extra: oblique_telegram::Extra {
                            above: sent.reply_to.map(oblique_telegram::Headers::answer),
                            ..Default::default()
                        },
                    };
                    // A live projection at the same ID may already include an edit.
                    if self.dialog(peer).is_some_and(|d| d.top_message.0 < id.0) {
                        self.update_preview(&message);
                        self.sending(peer);
                    }
                    if !self.group_unavailable(peer)
                        && let Some(t) = self.timelines.get_mut(&peer)
                        && t.rows.binary_search_by_key(&id.0, |m| m.id.0).is_err()
                    {
                        t.live(message);
                    }
                }
            }
            Event::SentAt {
                peer,
                id,
                date,
                byline,
                marks,
            } => {
                // The chat may be ordered by it without a loaded timeline.
                if self.dialog(peer).is_some_and(|d| d.top_message == id) {
                    self.arrived(peer, id, date);
                }
                if let Some(&index) = self.indices.get(&peer)
                    && let head = &mut self.dialogs[index].head
                    && head.id == Some(id)
                    && head.date == 0
                {
                    head.date = date;
                    head.who = oblique_telegram::Who::of(&byline);
                }
                // Complete only the row that `Sent` created. A projection that
                // came first has its own date and may include an edit.
                if let Some(t) = self.timelines.get_mut(&peer)
                    && let Ok(index) = t.rows.binary_search_by_key(&id.0, |m| m.id.0)
                    && let row = &mut t.rows[index]
                    && row.text_kind == oblique_telegram::TextKind::Acknowledged
                    && row.date == 0
                {
                    row.date = date;
                    row.byline = byline;
                    if marks.fit(&row.text) {
                        let before = content::row_bytes(row);
                        row.extra.marks = marks;
                        t.text_bytes += content::row_bytes(row) - before;
                    }
                }
            }
            Event::Aborted(id) => {
                if let Some(i) = self.pending.iter().position(|p| p.id == id) {
                    let peer = self.pending.remove(i).peer;
                    // It had moved its chat up.
                    self.folders.order.outdated.insert(peer);
                    self.forward_settled();
                }
            }
            Event::ForwardPending {
                request,
                peer,
                random_id,
                left,
                options,
            } => self.forward_pending(request, peer, random_id, left, options),
        }
        self.revoke_stale();
    }

    /// Nothing may go on about a message or a chat which has just changed.
    fn revoke_stale(&mut self) {
        self.restore_view();
        self.trim_timelines();
        crate::actions::revoke(self);
        crate::attachment::revoke_if_stale(self);
        crate::chats::forum_topics::revoke_if_stale(self);
        crate::chats::shot::revoke(self);
        let mut selection = std::mem::take(&mut self.forward_selection);
        selection.reconcile_model(self);
        self.forward_selection = selection;
        crate::chats::forward::revoke(self);
        crate::chats::poll::revoke(self);
        crate::chats::moderation::revoke(self);
        crate::chats::question::revoke(self);
    }
}

#[cfg(any(test, feature = "lab"))]
pub mod fixture {
    use super::*;

    /// Small and good enough to mix the steps of a test.
    #[cfg(all(test, feature = "lab"))]
    pub(crate) struct Dice(pub(crate) u64);

    #[cfg(all(test, feature = "lab"))]
    impl Dice {
        pub(crate) fn roll(&mut self, sides: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % sides
        }
    }

    #[cfg(test)]
    pub fn load(model: &mut Model, dialogs: usize, messages: usize) {
        load_at(model, dialogs, messages, PeerId(1));
    }
    /// Three people with loaded chats and two without.
    #[cfg(any(test, feature = "lab"))]
    pub fn contacts(model: &Model) -> Vec<oblique_telegram::Contact> {
        let known = [2, 4, 8].into_iter().filter_map(|id| {
            let dialog = model.dialog(PeerId(id))?;
            Some((dialog.peer, dialog.title.clone()))
        });
        known
            .chain([
                (PeerId(900_001), "Анна Синтетическая".to_owned()),
                (PeerId(900_002), String::new()),
            ])
            .map(|(peer, name)| oblique_telegram::Contact { peer, name })
            .collect()
    }
    /// The chats of the two people above. The nameless one has no messages.
    #[cfg(any(test, feature = "lab"))]
    pub fn contact_dialog(peer: PeerId) -> Dialog {
        let written = peer == PeerId(900_001);
        Dialog {
            head: Default::default(),
            unread_mark: Some(false),
            mute: oblique_telegram::dialog_mute::DialogMute::Inherit,
            group: None,
            peer,
            title: if written {
                "Анна Синтетическая"
            } else {
                ""
            }
            .into(),
            preview: if written {
                "Договорились, до встречи."
            } else {
                ""
            }
            .into(),
            top_message: MessageId(if written { 35 } else { 0 }),
            read_inbox_max_id: MessageId(if written { 35 } else { 0 }),
            unread: 0,
            pinned: false,
            archived: false,
        }
    }
    /// A new group without messages. The nameless contact cannot be added.
    #[cfg(any(test, feature = "lab"))]
    pub fn group(request: u64, title: &str, people: &[PeerId]) -> oblique_telegram::GroupCreation {
        use oblique_telegram::*;
        let missing: Vec<_> = people
            .iter()
            .filter(|peer| peer.0 == 900_002)
            .map(|&peer| NotAdded {
                peer,
                premium: false,
            })
            .collect();
        let details = GroupDetails {
            kind: GroupKind::Group,
            // With the owner.
            members: u32::try_from(people.len() - missing.len() + 1).ok(),
            role: Some(GroupRole::Owner),
            protected: false,
            admin: Box::new([]),
            personal: None,
            defaults: None,
            community: false,
        };
        GroupCreation::Created(Box::new(NewGroup {
            dialog: Dialog {
                group: Some(std::sync::Arc::new(GroupInfo::Active(details))),
                peer: PeerId(-700_000 - request as i64),
                title: title.into(),
                ..contact_dialog(PeerId(900_002))
            },
            missing,
        }))
    }
    /// A new private channel of this account without posts.
    #[cfg(any(test, feature = "lab"))]
    pub fn channel(request: u64, title: &str) -> oblique_telegram::ChannelCreation {
        use oblique_telegram::*;
        let details = GroupDetails {
            kind: GroupKind::Broadcast,
            members: None,
            role: Some(GroupRole::Owner),
            protected: false,
            admin: Box::new([]),
            personal: None,
            defaults: None,
            community: false,
        };
        ChannelCreation::Created(Box::new(Dialog {
            group: Some(std::sync::Arc::new(GroupInfo::Active(details))),
            peer: PeerId(-1_000_000_700_000 - request as i64),
            title: title.into(),
            ..contact_dialog(PeerId(900_002))
        }))
    }
    /// Everyone joins but the nameless contact, whose settings forbid it.
    #[cfg(feature = "lab")]
    pub fn invitation(people: &[PeerId]) -> oblique_telegram::GroupInvitation {
        use oblique_telegram::{GroupInvitation, InviteRefusal, Invited};
        let told = |&peer: &PeerId| match peer.0 {
            900_002 => (peer, Invited::Missed(InviteRefusal::Privacy)),
            _ => (peer, Invited::Added),
        };
        GroupInvitation::Answered(people.iter().map(told).collect())
    }
    pub fn load_at(model: &mut Model, dialogs: usize, messages: usize, peer: PeerId) {
        load_rows(model, dialogs, messages, peer, false);
    }

    #[cfg(all(test, feature = "lab"))]
    pub fn face(peer: PeerId) -> Option<std::sync::Arc<oblique_telegram::Picture>> {
        content::stand::face(peer)
    }

    // Imported fixture views refer to numbered users. Only the standalone
    // lab can replace individual positions with group or channel peers.
    #[cfg(feature = "lab")]
    pub fn demo(model: &mut Model, dialogs: usize, messages: usize) {
        content::stand::start(&model.clock);
        load_rows(model, dialogs, messages, PeerId(1), true);
        // The authors in the groups come after the chats.
        let authors = (1000..1010).map(PeerId);
        let peers = model.dialogs.iter().map(|d| d.peer).chain(authors);
        let faces = peers.map(|peer| (peer, content::stand::face(peer)));
        let faces = faces.collect();
        model.ingest(model.scope, Event::Faces(faces));
        // Somebody has read all but the last lines of each chat.
        let peers = model.dialogs.iter().map(|d| (d.peer, d.top_message.0 - 3));
        let seen = peers.map(|(peer, id)| (peer, MessageId(id.max(0))));
        let seen = seen.collect();
        model.ingest(model.scope, Event::Seen(seen));
    }

    fn load_rows(model: &mut Model, dialogs: usize, messages: usize, peer: PeerId, demo: bool) {
        #[cfg(feature = "lab")]
        {
            model.offline_fixture = true;
        }
        let scope = model.scope;
        let names = [
            "Студия",
            "Елена",
            "Поход выходного дня",
            "Кирилл",
            "Фотоклуб",
            "Мастерская",
            "Дизайн-система",
            "Мария",
            "Книжный клуб",
            "Дежурная смена",
        ];
        let texts = [
            "Увидимся у северного входа?",
            "Да, в половине шестого.",
            "Я сохраню маршрут и карту.",
            "Захвачу термос. Какой чай взять?",
            "С чабрецом, спасибо!",
            "Мы рядом с парком.",
            "Отлично, скоро буду.",
            "Кто ещё идёт с нами?",
            "Саша и Лена тоже придут.",
            "Тогда до встречи!",
        ];
        #[cfg(feature = "lab")]
        let clock = model.clock.clone();
        let (archive, inbox): (Vec<_>, Vec<_>) = (0..dialogs)
            .map(|i| Dialog {
                head: Default::default(),
                unread_mark: None,
                mute: if i == 1 {
                    oblique_telegram::dialog_mute::DialogMute::Explicit(
                        oblique_telegram::dialog_mute::MuteSetting::Forever,
                    )
                } else {
                    oblique_telegram::dialog_mute::DialogMute::Unknown
                },
                group: None,
                peer: PeerId(i as i64 + 1),
                title: if i < names.len() {
                    names[i].into()
                } else {
                    format!("Группа №{}", i + 1)
                },
                preview: texts[i % texts.len()].into(),
                top_message: MessageId(messages as i32),
                read_inbox_max_id: MessageId(0),
                unread: if i % 3 == 2 { (i % 10 + 1) as u32 } else { 0 },
                pinned: i == 0,
                archived: i % 17 == 16,
            })
            .map(|mut row| {
                use oblique_telegram::{GroupDetails, GroupInfo, GroupKind, GroupRole};
                if demo {
                    #[cfg(feature = "lab")]
                    content::stand::written(&mut row, &clock);
                    let kind = match row.peer.0 {
                        3 => GroupKind::Group,
                        5 => GroupKind::Supergroup,
                        7 => GroupKind::Broadcast,
                        9 => GroupKind::Forum,
                        _ => return row,
                    };
                    row.peer = if kind == GroupKind::Group {
                        PeerId(-row.peer.0)
                    } else {
                        PeerId(-1_000_000_000_000 - row.peer.0)
                    };
                    row.group = Some(
                        GroupInfo::Active(GroupDetails {
                            kind,
                            members: None,
                            // Leaving has a different answer for an owner.
                            role: Some(match kind {
                                GroupKind::Supergroup => GroupRole::Owner,
                                _ => GroupRole::Member,
                            }),
                            protected: false,
                            admin: Box::new([]),
                            personal: None,
                            defaults: None,
                            community: false,
                        })
                        .into(),
                    );
                }
                row
            })
            .partition(|d| d.archived);
        model.auth = Auth::Authorized;
        model.drafts_ready = true;
        for (archived, dialogs) in [(false, inbox), (true, archive)] {
            model.ingest(
                scope,
                Event::Dialogs {
                    archived,
                    dialogs,
                    more: false,
                },
            );
        }
        if model.dialog(peer).is_some_and(|d| d.archived) {
            model.archived = true;
            model.refilter();
        }
        model.open(peer);
        model.commands.clear();
        populate(model, peer, messages);
    }
    pub fn history(
        model: &mut Model,
        peer: PeerId,
        next: Option<MessageId>,
        messages: Vec<Message>,
    ) {
        let Some(t) = model.timelines.get_mut(&peer) else {
            return;
        };
        if !t.loading {
            // Some fixtures inject a second page without drawing the button.
            let _ = t.begin_history(peer, &mut model.next_history_request);
        }
        let request = t.history_request;
        model.ingest(
            model.scope,
            Event::History {
                peer,
                request,
                head: None,
                next,
                messages,
            },
        );
    }
    pub fn populate(model: &mut Model, peer: PeerId, n: usize) {
        let words = [
            "Смена начинается в десять?",
            "Да, я уже собрал материалы.",
            "Утром посмотрим новые эскизы.",
            "Пришлёшь план встречи?",
            "Он в общем блокноте.",
            "Спасибо!",
            "Загляни в мастерскую после обеда.",
            "Буду в половине третьего.",
            "Забронировала переговорную на первом этаже.",
            "Договорились, до встречи.",
        ];
        let shift = peer.0.rem_euclid(words.len() as i64) as usize;
        #[cfg_attr(not(feature = "lab"), allow(unused_mut))]
        let mut messages: Vec<_> = (0..n)
            .map(|i| Message {
                document: None,
                peer,
                id: MessageId(i as i32 + 1),
                text: words[(i + shift) % words.len()].into(),
                date: 1_800_000_000 + (i as i32) * 45,
                outgoing: i % 5 == 1 || i % 5 == 2,
                text_kind: oblique_telegram::TextKind::Plain,
                edited: i % 17 == 5,
                byline: oblique_telegram::Byline {
                    group: 1 + u64::from(i % 5 == 1 || i % 5 == 2),
                    ..Default::default()
                },
                extra: Default::default(),
            })
            .collect();
        #[cfg(feature = "lab")]
        if peer == PeerId(-3) && n == 35 {
            content::stand::mix(&mut messages, &model.clock);
        }
        history(model, peer, None, messages);
        if let Some(t) = model.timelines.get_mut(&peer) {
            t.end = true;
            if let Some(last) = t.rows.back()
                && let Some(&index) = model.indices.get(&peer)
            {
                let dialog = &mut model.dialogs[index];
                dialog.preview = last.preview();
                dialog.head = last.head();
                dialog.top_message = last.id;
                if !model.filter_lower.is_empty() {
                    model.refresh_filter_row(index);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oblique_telegram::AccountId;
    fn scope() -> Scope {
        Scope {
            account: AccountId(3),
            generation: 8,
        }
    }
    fn setup() -> Model {
        let mut m = Model::new(scope());
        fixture::load(&mut m, 10, 100);
        m
    }
    #[test]
    fn background_auth_clears_only_the_current_connections_failure() {
        use oblique_telegram::Failure;
        for error in [
            Failure::Offline,
            Failure::FloodWait(2),
            Failure::Proxy,
            Failure::Server,
            Failure::Timeout,
            Failure::Stopped,
        ] {
            let mut m = setup();
            m.ingest(scope(), Event::Auth(Auth::Offline));
            m.ingest(scope(), Event::Failed(error));
            assert!(m.error && m.notice.is_some());
            m.ingest(
                Scope {
                    generation: 7,
                    ..scope()
                },
                Event::Auth(Auth::Authorized),
            );
            assert!(m.error && m.notice.is_some());
            m.ingest(scope(), Event::Auth(Auth::Authorized));
            assert!(!m.error && m.notice.is_none());
            assert!(matches!(m.commands.as_slice(), [Command::Dialogs { .. }]));
        }
    }

    #[test]
    fn background_auth_clears_transient_history_errors_only() {
        use oblique_telegram::Failure;
        for error in [Failure::Offline, Failure::Timeout, Failure::Protocol] {
            let mut m = setup();
            m.ingest(scope(), Event::Auth(Auth::Offline));
            m.ingest(
                scope(),
                Event::HistoryFailed {
                    peer: PeerId(1),
                    request: 1,
                    error,
                },
            );
            assert!(m.error && m.notice.is_some());
            m.ingest(scope(), Event::Auth(Auth::Authorized));
            let retained = error == Failure::Protocol;
            assert_eq!(m.error, retained);
            assert_eq!(m.notice, retained.then(|| crate::errors::network(error)));
        }
    }

    #[test]
    fn late_background_failures_do_not_replace_offline_action_warnings() {
        use oblique_telegram::Failure;
        for warning in [None, Some(Failure::Unconfirmed), Some(Failure::Timeout)] {
            let error = Failure::Protocol;
            for event in [
                Event::HistoryFailed {
                    peer: PeerId(1),
                    request: 1,
                    error,
                },
                Event::ReadFailed {
                    peer: PeerId(1),
                    request: 2,
                    through: MessageId(3),
                    error,
                },
                Event::Profile {
                    request: 4,
                    peer: PeerId(1),
                    result: Err(error),
                },
                Event::DialogsFailed {
                    archived: false,
                    error: Failure::Denied,
                },
            ] {
                let expected = warning.unwrap_or(match &event {
                    Event::DialogsFailed { error, .. } => *error,
                    _ => error,
                });
                let mut m = setup();
                m.ingest(scope(), Event::Auth(Auth::Offline));
                if let Some(failure) = warning {
                    let action = if failure == Failure::Unconfirmed {
                        Event::SendFailed {
                            peer: PeerId(1),
                            request: 1,
                            error: failure,
                        }
                    } else {
                        Command::Retry(17).failure_scope().failed(failure)
                    };
                    m.ingest(scope(), action);
                }
                m.ingest(scope(), event);
                assert_eq!(m.notice, Some(crate::errors::network(expected)));
                m.ingest(scope(), Event::Auth(Auth::Authorized));
                assert_eq!(m.notice, Some(crate::errors::network(expected)));
                assert!(m.error);
            }
        }
    }

    #[test]
    fn late_contact_failure_preserves_action_warning_and_fresh_scoped_failure() {
        use oblique_telegram::Failure;
        let mut m = setup();
        m.request_contacts();
        let Some(Command::Contacts { request: old }) = m.commands.pop() else {
            panic!("contact request missing");
        };
        m.ingest(scope(), Event::Auth(Auth::Offline));
        m.ingest(
            scope(),
            Event::SendFailed {
                peer: PeerId(1),
                request: 1,
                error: Failure::Unconfirmed,
            },
        );
        let warning = Some(crate::errors::network(Failure::Unconfirmed));
        m.ingest(
            scope(),
            Event::ContactsFailed {
                request: old,
                error: Failure::Protocol,
            },
        );
        assert_eq!(m.notice, warning);
        assert_eq!(m.contacts.state(), contacts::State::Idle);
        m.ingest(scope(), Event::Auth(Auth::Authorized));
        assert_eq!(m.notice, warning);
        m.open_contacts();
        let Some(Command::Contacts { request: fresh }) = m.commands.pop() else {
            panic!("fresh contact request missing");
        };
        assert_ne!(fresh, old);
        m.ingest(
            scope(),
            Event::ContactsFailed {
                request: old,
                error: Failure::Protocol,
            },
        );
        assert_eq!(m.contacts.state(), contacts::State::Loading);
        m.ingest(
            scope(),
            Event::ContactsFailed {
                request: fresh,
                error: Failure::Denied,
            },
        );
        assert_eq!(m.contacts.state(), contacts::State::Failed(Failure::Denied));
        assert_eq!(m.notice, warning);
        assert!(m.error);
    }

    #[test]
    fn background_auth_keeps_a_failed_retry_despite_later_history_and_reconnect() {
        use oblique_telegram::Failure;
        let mut m = setup();
        m.ingest(scope(), Event::Auth(Auth::Offline));
        m.ingest(
            scope(),
            Command::Retry(17).failure_scope().failed(Failure::Timeout),
        );
        let warning = Some(crate::errors::network(Failure::Timeout));
        assert_eq!(m.notice, warning);
        m.ingest(scope(), Event::Failed(Failure::FloodWait(2)));
        assert_eq!(m.notice, warning);
        m.ingest(
            scope(),
            Event::HistoryFailed {
                peer: PeerId(1),
                request: 1,
                error: Failure::Offline,
            },
        );
        assert_eq!(m.notice, warning);
        m.ingest(
            scope(),
            Event::ReadFailed {
                peer: PeerId(1),
                request: 2,
                through: MessageId(3),
                error: Failure::Offline,
            },
        );
        assert_eq!(m.notice, warning);
        m.ingest(scope(), Event::Auth(Auth::Authorized));
        assert_eq!(m.notice, warning);
        assert!(m.error);
        assert!(matches!(m.commands.as_slice(), [Command::Dialogs { .. }]));
    }

    #[test]
    fn background_auth_keeps_user_errors_even_when_text_matches_the_worker_failure() {
        use oblique_telegram::Failure;
        for same_text in [false, true] {
            let mut m = setup();
            m.ingest(scope(), Event::Auth(Auth::Offline));
            m.ingest(scope(), Event::Failed(Failure::Timeout));
            if same_text {
                m.ingest(
                    scope(),
                    Event::SendFailed {
                        peer: PeerId(1),
                        request: 1,
                        error: Failure::Timeout,
                    },
                );
            } else {
                m.fail("Не удалось записать профиль.");
            }
            let current = m.notice.clone();
            assert!(current.is_some());
            m.ingest(scope(), Event::Failed(Failure::Offline));
            m.ingest(scope(), Event::Auth(Auth::Authorized));
            assert_eq!(m.notice, current);
            assert!(m.error);
        }
    }

    #[test]
    fn background_auth_keeps_newer_notices_and_clears_a_dismissed_failure() {
        use oblique_telegram::Failure;
        for dismissed in [true, false] {
            let mut m = setup();
            m.ingest(scope(), Event::Auth(Auth::Offline));
            m.ingest(
                scope(),
                Event::DialogsFailed {
                    archived: false,
                    error: Failure::Offline,
                },
            );
            let latest = (!dismissed).then(|| crate::chats::forward::UNCERTAIN.to_owned());
            m.notice.clone_from(&latest);
            m.ingest(scope(), Event::Auth(Auth::Authorized));
            assert_eq!(m.notice, latest);
            assert_eq!(m.error, !dismissed);
        }
    }

    #[test]
    fn sync_warning_survives_other_notices_but_not_disconnection() {
        let mut m = setup();
        m.notice = Some("pending".into());
        m.ingest(scope(), Event::SyncDelayed(true));
        assert!(m.sync_delayed);
        assert_eq!(m.notice.as_deref(), Some("pending"));
        m.ingest(scope(), Event::SyncDelayed(false));
        assert!(!m.sync_delayed);
        assert_eq!(m.notice.as_deref(), Some("pending"));
        m.ingest(scope(), Event::SyncDelayed(true));
        m.ingest(scope(), Event::Auth(Auth::Offline));
        assert!(!m.sync_delayed);
        m.ingest(scope(), Event::SyncDelayed(true));
        m.ingest(scope(), Event::Auth(Auth::Authorized));
        assert!(!m.sync_delayed);
    }

    fn page(archived: bool, range: std::ops::RangeInclusive<i64>, more: bool) -> Event {
        Event::Dialogs {
            archived,
            dialogs: range
                .map(|id| Dialog {
                    head: Default::default(),
                    unread_mark: None,
                    mute: oblique_telegram::dialog_mute::DialogMute::Unknown,
                    group: None,
                    peer: PeerId(id),
                    title: format!("Dialog {id}"),
                    preview: String::new(),
                    top_message: MessageId(0),
                    read_inbox_max_id: MessageId(0),
                    unread: 0,
                    pinned: id == 2,
                    archived,
                })
                .collect(),
            more,
        }
    }

    #[test]
    fn restored_group_needs_new_notification_evidence_after_loss_of_access() {
        use oblique_telegram::{
            GroupInfo,
            dialog_mute::{DialogMute, MuteSetting},
        };
        let mut m = setup();
        let peer = PeerId(-8);
        let mut group = m.dialog(PeerId(1)).unwrap().clone();
        group.peer = peer;
        group.group = Some(GroupInfo::Unavailable.into());
        group.mute = DialogMute::Explicit(MuteSetting::Forever);
        let update = || Event::DialogMute {
            peer,
            mute: DialogMute::Explicit(MuteSetting::Forever),
        };
        let available = || Event::Groups(vec![(peer, GroupInfo::Partial.into())]);
        m.ingest(
            scope(),
            Event::Dialogs {
                archived: false,
                dialogs: vec![group],
                more: false,
            },
        );
        m.ingest(scope(), available());
        assert_eq!(m.dialog_muted_until(peer, 50), None);
        m.ingest(scope(), update());
        assert_eq!(m.dialog_muted_until(peer, 50), Some(i64::MAX));
        m.ingest(
            scope(),
            Event::Groups(vec![(peer, GroupInfo::Unavailable.into())]),
        );
        m.ingest(scope(), update());
        m.ingest(scope(), available());
        assert_eq!(m.dialog_muted_until(peer, 50), None);
    }

    #[test]
    fn mute_badge_follows_the_peer_and_deadline_without_affecting_unread_or_sending() {
        use oblique_telegram::dialog_mute::{DialogMute, MuteSetting};
        let mut m = setup();
        let peer = PeerId(3);
        let unread = m.dialog(peer).unwrap().unread;
        let update = |mute| Event::DialogMute { peer, mute };
        let until = DialogMute::Explicit(MuteSetting::from_protocol(1200).unwrap());
        assert_eq!(m.dialog_muted_until(PeerId(2), 1200), Some(i64::MAX));
        assert_eq!(m.dialog_muted_until(peer, 1199), None);
        for stale in [
            Scope {
                generation: 7,
                ..scope()
            },
            Scope {
                account: AccountId(1),
                ..scope()
            },
        ] {
            m.ingest(stale, update(until));
            assert_eq!(m.dialog_muted_until(peer, 1199), None);
        }
        m.ingest(scope(), update(until));
        m.ingest(scope(), Event::DialogPinned { peer, pinned: true });
        m.ingest(scope(), page(false, 1..=4, false));
        assert_eq!(m.dialog_muted_until(peer, -1), None);
        assert_eq!(m.dialog_muted_until(peer, 1199), Some(1200));
        assert_eq!(m.dialog_muted_until(peer, 1200), None);
        for muted in [
            DialogMute::Inherit,
            DialogMute::Unknown,
            DialogMute::Explicit(MuteSetting::Audible),
        ] {
            m.ingest(scope(), update(DialogMute::Explicit(MuteSetting::Forever)));
            assert_eq!(m.dialog_muted_until(peer, 1201), Some(i64::MAX));
            m.ingest(scope(), update(muted));
            assert_eq!(m.dialog_muted_until(peer, 1201), None);
        }
        assert_eq!(m.dialog(peer).unwrap().unread, unread);
        assert!(m.commands.is_empty() && m.send_options.is_empty());
        m.ingest(scope(), Event::Auth(Auth::Offline));
        m.ingest(scope(), update(until));
        assert!(m.dialogs.is_empty());
    }

    #[test]
    fn chats_without_their_own_setting_follow_the_account_wide_ones() {
        use oblique_telegram::dialog_mute::{DialogMute, MuteSetting};
        let mut m = Model::new(scope());
        m.ingest(scope(), Event::Auth(Auth::Authorized));
        m.commands.clear();
        let asked = |m: &mut Model| {
            m.request_notify_defaults();
            let commands = std::mem::take(&mut m.commands);
            let defaults = |c: &&Command| matches!(c, Command::NotifyDefaults);
            commands.iter().filter(defaults).count()
        };
        assert_eq!(asked(&mut m), 0, "the list comes first");
        m.ingest(scope(), page(false, 1..=4, true));
        assert_eq!(asked(&mut m), 1);
        m.ingest(scope(), page(false, 5..=8, false));
        m.ingest(scope(), page(true, 9..=10, false));
        assert_eq!(asked(&mut m), 0, "once per connection");

        let set = |mute| Event::DialogMute {
            peer: PeerId(3),
            mute,
        };
        let defaults = |users| {
            Event::NotifyDefaults(NotifyDefaults {
                users,
                ..Default::default()
            })
        };
        let marked = |m: &Model| m.dialog_muted_until(PeerId(3), 50).is_some();
        m.ingest(scope(), set(DialogMute::Inherit));
        assert!(!marked(&m), "nothing is guessed before the answer");
        m.ingest(scope(), defaults(Some(MuteSetting::Forever)));
        assert!(marked(&m));
        // The chat's own setting is stronger, an uncertain one says nothing.
        for mute in [
            DialogMute::Explicit(MuteSetting::Audible),
            DialogMute::Unknown,
        ] {
            m.ingest(scope(), set(mute));
            assert!(!marked(&m));
        }
        m.ingest(scope(), set(DialogMute::Inherit));
        m.ingest(scope(), Event::NotifyDefaultsFailed(Failure::Server));
        assert!(marked(&m), "a refused refresh keeps the last answer");
        // The owner's chat with themselves never carries the mark.
        let saved = NotifyDefaults {
            users: Some(MuteSetting::Forever),
            owner: Some(PeerId(3)),
            ..Default::default()
        };
        m.ingest(scope(), Event::NotifyDefaults(saved));
        assert!(!marked(&m));
        assert!(m.dialog_muted_until(PeerId(4), 50).is_none());
        m.ingest(
            scope(),
            Event::DialogMute {
                peer: PeerId(4),
                mute: DialogMute::Inherit,
            },
        );
        assert!(m.dialog_muted_until(PeerId(4), 50).is_some());
        let until = MuteSetting::from_protocol(1200).unwrap();
        m.ingest(scope(), defaults(Some(until)));
        assert_eq!(m.dialog_muted_until(PeerId(3), 1199), Some(1200));
        assert_eq!(m.dialog_muted_until(PeerId(3), 1200), None);
        assert_eq!(asked(&mut m), 0);

        // Contradicting updates: unmark now, ask once, never in a loop.
        m.ingest(scope(), defaults(None));
        assert!(!marked(&m));
        assert_eq!(asked(&mut m), 1);
        m.ingest(scope(), defaults(None));
        assert_eq!(asked(&mut m), 0);
        // Any of the three categories.
        for i in 0..3 {
            let known = |unknown| {
                let of = |n| (unknown != Some(n)).then_some(MuteSetting::Audible);
                Event::NotifyDefaults(NotifyDefaults {
                    users: of(0),
                    groups: of(1),
                    channels: of(2),
                    owner: None,
                })
            };
            m.ingest(scope(), known(None));
            assert_eq!(asked(&mut m), 0);
            m.ingest(scope(), known(Some(i)));
            assert_eq!(asked(&mut m), 1);
        }
        m.ingest(scope(), Event::NotifyDefaultsFailed(Failure::Busy));
        assert_eq!(asked(&mut m), 0);

        // Another account or connection knows nothing about it.
        m.ingest(scope(), defaults(Some(MuteSetting::Forever)));
        let other = Scope {
            generation: 7,
            ..scope()
        };
        m.ingest(other, defaults(Some(MuteSetting::Audible)));
        assert!(marked(&m));
        m.ingest(scope(), Event::Auth(Auth::Offline));
        m.ingest(scope(), Event::Auth(Auth::Authorized));
        assert_eq!(asked(&mut m), 0, "the list comes first");
        m.ingest(scope(), page(false, 1..=4, false));
        m.ingest(scope(), set(DialogMute::Inherit));
        assert!(!marked(&m));
        assert_eq!(asked(&mut m), 1);
    }

    #[test]
    fn a_refused_reading_of_the_settings_is_repeated_ever_less_often() {
        let mut m = Model::new(scope());
        m.ingest(scope(), Event::Auth(Auth::Authorized));
        m.ingest(scope(), page(false, 1..=4, false));
        let asked = |m: &mut Model| {
            m.commands.clear();
            m.request_notify_defaults();
            m.commands.len()
        };
        assert_eq!(asked(&mut m), 1);
        let minute = Duration::from_secs(60);
        for (refusal, wait) in [
            (Failure::Server, minute),
            (Failure::Server, minute * 2),
            (Failure::FloodWait(900), minute * 15),
            (Failure::Server, minute * 8),
        ] {
            let before = Instant::now();
            m.ingest(scope(), Event::NotifyDefaultsFailed(refusal));
            assert_eq!(asked(&mut m), 0, "not at once");
            let at = m.notify_retry.0.unwrap();
            assert!(at >= before + wait && at <= Instant::now() + wait + minute);
            m.notify_retry.0 = Some(before);
            assert_eq!(asked(&mut m), 1);
            assert_eq!(asked(&mut m), 0);
        }
        for _ in 0..300 {
            m.ingest(scope(), Event::NotifyDefaultsFailed(Failure::Server));
        }
        let at = m.notify_retry.0.unwrap();
        assert!(at <= Instant::now() + minute * 60);
        assert!(m.notice.is_none() && !m.error, "nobody asked for it");
        // The next connection starts again, without the wait of this one.
        m.notify_retry = (Some(Instant::now() + minute), 2);
        m.ingest(scope(), Event::Auth(Auth::Offline));
        m.ingest(scope(), Event::Auth(Auth::Authorized));
        m.ingest(scope(), page(false, 1..=4, false));
        assert_eq!(asked(&mut m), 1);
    }

    #[test]
    fn a_session_ended_by_the_background_request_says_why() {
        for (error, told) in [
            (Failure::Revoked, true),
            (Failure::ConflictingSession, true),
            (Failure::Offline, false),
            (Failure::Stale, false),
        ] {
            let mut m = Model::new(scope());
            m.ingest(scope(), Event::Auth(Auth::Authorized));
            m.ingest(scope(), Event::Auth(Auth::Offline));
            m.ingest(scope(), Event::NotifyDefaultsFailed(error));
            let expected = told.then(|| crate::errors::network(error));
            assert_eq!(m.notice, expected);
        }
    }

    #[test]
    fn disconnect_clears_search_and_selection_but_stages_only_the_safe_draft() {
        let mut m = setup();
        let ctx = eframe::egui::Context::default();
        let peer = PeerId(1);
        m.filter = "Synthetic Search".to_owned();
        m.edit_filter();
        m.split_pick = true;
        m.drafts.insert(peer.0, "local draft".to_owned());
        m.update_composer(&ctx, peer, "pin=0000".to_owned());
        assert!(m.guard.transient(peer));
        m.ingest(
            Scope {
                account: AccountId(5),
                ..scope()
            },
            Event::Auth(Auth::Offline),
        );
        assert!(!m.filter.is_empty() && !m.filter_lower.is_empty() && m.split_pick);
        m.ingest(scope(), Event::Auth(Auth::Offline));
        assert!(m.filter.is_empty() && m.filter_lower.is_empty() && !m.split_pick);
        assert!(m.composer(peer).is_empty() && !m.guard.transient(peer));
        m.ingest(scope(), Event::Auth(Auth::Authorized));
        m.ingest(scope(), page(false, 1..=3, false));
        assert_eq!(m.filtered.len(), 3);
        assert_eq!(m.composer(peer), "local draft");
    }

    #[test]
    fn folder_switch_and_generation_change_cannot_consume_the_wrong_page() {
        let scope = scope();
        let mut m = Model::new(scope);
        m.ingest(scope, Event::Auth(Auth::Authorized));
        m.select_folder(true);
        m.select_folder(false);
        m.select_folder(true);
        assert!(matches!(
            m.commands.as_slice(),
            [
                Command::Dialogs { archived: false },
                Command::Dialogs { archived: true }
            ]
        ));
        m.commands.clear();
        m.ingest(
            Scope {
                generation: 7,
                ..scope
            },
            page(true, 9..=10, false),
        );
        m.ingest(
            Scope {
                account: AccountId(1),
                ..scope
            },
            page(true, 9..=10, false),
        );
        assert!(m.dialogs.is_empty());
        m.ingest(
            scope,
            Event::DialogsFailed {
                archived: false,
                error: oblique_telegram::Failure::Denied,
            },
        );
        assert_eq!(m.pages, [DialogPage::Retry, DialogPage::Loading]);
        m.select_folder(false);
        m.request_dialogs();
        m.commands.clear();
        m.select_folder(true);
        m.ingest(scope, page(false, 1..=3, true));
        assert_eq!(m.page(), DialogPage::Loading);
        assert!(m.filtered.is_empty());
        m.ingest(scope, page(true, 4..=5, false));
        assert_eq!(m.filtered.len(), 2);
        assert_eq!(m.page(), DialogPage::End);
        m.request_dialogs();
        m.select_folder(false);
        assert_eq!(m.page(), DialogPage::More);
        assert_eq!(m.dialogs[m.filtered[0]].peer, PeerId(2));
        assert!(m.commands.is_empty());
        m.ingest(scope, Event::Auth(Auth::Offline));
        m.ingest(scope, page(false, 1..=3, true));
        assert!(m.dialogs.is_empty());
        assert_eq!(m.pages, [DialogPage::Initial; 2]);
    }

    #[test]
    fn filtered_or_repeated_pages_need_explicit_load_and_preserve_newer_updates() {
        let mut m = Model::new(scope());
        m.ingest(m.scope, Event::Auth(Auth::Authorized));
        m.commands.clear();
        m.ingest(m.scope, page(false, 1..=3, true));
        m.ingest(
            m.scope,
            Event::Archived {
                peer: PeerId(2),
                archived: true,
            },
        );
        m.ingest(
            m.scope,
            Event::DialogPinned {
                peer: PeerId(3),
                pinned: true,
            },
        );
        m.filter = "dialog 4".into();
        m.refilter();
        m.prefetch_dialogs(0..1);
        assert!(m.commands.is_empty());
        m.request_dialogs();
        m.request_dialogs();
        assert_eq!(m.commands.len(), 1);
        m.commands.clear();
        m.ingest(m.scope, page(false, 2..=4, true));
        assert_eq!(m.filtered, [m.indices[&PeerId(4)]]);
        assert_eq!(m.dialogs.len(), 4);
        assert!(m.dialog(PeerId(2)).unwrap().archived);
        assert_eq!(m.dialogs[0].peer, PeerId(3));
        m.filter.clear();
        m.refilter();
        m.prefetch_dialogs(0..3);
        assert_eq!(m.commands.len(), 1);
        m.commands.clear();
        m.ingest(m.scope, page(false, 2..=4, true));
        m.prefetch_dialogs(0..3);
        assert!(m.commands.is_empty());
        assert_eq!(m.page(), DialogPage::Manual);
    }

    #[test]
    fn dialog_filter_anchor_expires_with_the_query_folder_and_session() {
        let mut m = setup();
        m.capture_dialog_anchor(87.25, 71.);
        assert_eq!(m.dialog_anchor.as_ref().unwrap().within, 16.25);
        m.set_dialog_filter(DialogFilter::Unread);
        assert!(m.dialog_anchor.is_none());
        m.capture_dialog_anchor(12., 71.);
        m.filter = "поход".into();
        m.edit_filter();
        assert!(m.dialog_anchor.is_none());
        m.capture_dialog_anchor(12., 71.);
        m.filter.clear();
        m.refilter();
        assert!(m.dialog_anchor.is_none());
        m.capture_dialog_anchor(12., 71.);
        m.select_folder(true);
        assert!(m.dialog_anchor.is_none());
        m.select_folder(false);
        m.capture_dialog_anchor(87.25, 71.);
        assert!(m.dialog_anchor.is_some());
        m.ingest(m.scope, Event::Auth(Auth::Offline));
        assert!(m.dialog_anchor.is_none());
    }

    #[test]
    fn dialog_filter_combines_search_with_pins_folder_pages_and_scope() {
        let mut m = Model::new(scope());
        m.ingest(m.scope, Event::Auth(Auth::Authorized));
        m.commands.clear();
        m.ingest(m.scope, page(false, 1..=3, true));
        m.ingest(m.scope, page(true, 10..=11, true));
        let pin = |id, pinned| Event::DialogPinned {
            peer: PeerId(id),
            pinned,
        };
        m.ingest(m.scope, pin(10, true));
        m.set_dialog_filter(DialogFilter::Pinned);
        assert_eq!(m.filtered, [m.indices[&PeerId(2)]]);
        m.filter = " DiAlog 1 ".into();
        m.edit_filter();
        m.prefetch_dialogs(0..1);
        assert!(m.filtered.is_empty() && m.commands.is_empty());
        let stale = Scope {
            generation: 7,
            ..m.scope
        };
        m.ingest(stale, pin(1, true));
        assert!(m.filtered.is_empty());
        m.ingest(m.scope, pin(1, true));
        assert_eq!(m.filtered, [m.indices[&PeerId(1)]]);
        m.select_folder(true);
        assert_eq!(m.filtered, [m.indices[&PeerId(10)]]);
        m.ingest(m.scope, pin(10, false));
        m.filter.clear();
        m.edit_filter();
        m.prefetch_dialogs(0..1);
        assert!(m.filtered.is_empty() && m.commands.is_empty());
        m.request_dialogs();
        m.request_dialogs();
        assert!(matches!(
            m.commands.as_slice(),
            [Command::Dialogs { archived: true }]
        ));
        m.commands.clear();
        m.ingest(m.scope, page(true, 12..=13, true));
        m.prefetch_dialogs(0..1);
        assert!(m.filtered.is_empty() && m.commands.is_empty());
        m.ingest(m.scope, pin(12, true));
        assert_eq!(m.filtered, [m.indices[&PeerId(12)]]);
        m.ingest(
            m.scope,
            Event::Archived {
                peer: PeerId(12),
                archived: false,
            },
        );
        assert!(m.filtered.is_empty());
        m.select_folder(false);
        assert_eq!(m.filtered, [m.indices[&PeerId(1)], m.indices[&PeerId(2)]]);
        m.set_dialog_filter(DialogFilter::All);
        assert_eq!(m.filtered.len(), 4);
        assert!(m.commands.is_empty());
        m.set_dialog_filter(DialogFilter::Pinned);
        m.ingest(stale, Event::Auth(Auth::Offline));
        assert_eq!(m.dialog_filter(), DialogFilter::Pinned);
        m.ingest(m.scope, Event::Auth(Auth::Offline));
        assert_eq!(m.dialog_filter(), DialogFilter::All);
    }

    #[test]
    fn manual_mark_with_no_unread_messages_does_not_trigger_a_read_receipt() {
        let mut m = setup();
        let peer = PeerId(1);
        m.timelines.get_mut(&peer).unwrap().passive = false;
        m.ingest(
            scope(),
            Event::DialogUnreadMark {
                peer,
                marked: Some(true),
            },
        );
        for marked in [Some(true), None, Some(true), Some(false)] {
            m.ingest(scope(), Event::DialogUnreadMark { peer, marked });
            m.request_read(peer, MessageId(99), false);
            assert!(m.commands.is_empty());
        }
        m.ingest(
            scope(),
            Event::Inbox {
                peer,
                through: MessageId(98),
                unread: 1,
            },
        );
        m.request_read(peer, MessageId(99), false);
        assert!(matches!(
            m.commands.as_slice(),
            [Command::Read {
                through: MessageId(99),
                ..
            }]
        ));
    }

    #[test]
    fn no_retry_control_at_zero_and_no_automatic_retry_on_a_new_unread() {
        let mut m = setup();
        let peer = PeerId(1);
        let inbox = |id, unread| Event::Inbox {
            peer,
            through: MessageId(id),
            unread,
        };
        m.ingest(scope(), inbox(95, 1));
        m.request_read(peer, MessageId(100), false);
        let command = m.commands.pop().unwrap();
        m.ingest(
            scope(),
            command
                .failure_scope()
                .failed(oblique_telegram::Failure::Busy),
        );
        assert!(m.read_failed(peer));
        m.ingest(scope(), inbox(99, 0));
        m.ingest(
            scope(),
            Event::DialogUnreadMark {
                peer,
                marked: Some(true),
            },
        );
        assert!(!m.read_failed(peer));
        m.request_read(peer, MessageId(100), true);
        assert!(m.commands.is_empty());
        m.ingest(scope(), inbox(99, 1));
        assert!(m.read_failed(peer));
        m.request_read(peer, MessageId(100), false);
        assert!(m.commands.is_empty());
        m.request_read(peer, MessageId(100), true);
        assert_eq!(m.commands.len(), 1);
    }

    #[test]
    fn manual_mark_changes_only_the_local_badge_and_filter_for_the_matching_scope() {
        let mut m = setup();
        let peer = PeerId(4);
        let index = m.indices[&peer];
        let stamp = m.dialogs[index].read_inbox_max_id;
        let event = |marked| Event::DialogUnreadMark { peer, marked };
        m.set_dialog_filter(DialogFilter::Unread);
        let original = m.filtered.clone();
        let stale = Scope {
            generation: 7,
            ..scope()
        };
        m.ingest(stale, event(Some(true)));
        assert_eq!(m.filtered, original);
        for _ in 0..2 {
            m.ingest(scope(), event(Some(true)));
        }
        assert_eq!(m.filtered.len(), original.len() + 1);
        assert!(m.filtered.contains(&index));
        assert_eq!(m.dialogs[index].unread, 0);
        assert_eq!(m.dialogs[index].read_inbox_max_id, stamp);
        assert_eq!(unread_label(&m.dialogs[index], false).as_deref(), Some(""));
        m.filter = "КИРИЛЛ".into();
        m.edit_filter();
        assert_eq!(m.filtered, [index]);
        let inbox = |unread| Event::Inbox {
            peer,
            through: MessageId(1),
            unread,
        };
        m.ingest(scope(), inbox(1000));
        assert_eq!(
            unread_label(&m.dialogs[index], false).as_deref(),
            Some("999+")
        );
        assert_eq!(
            unread_label(&m.dialogs[index], true).as_deref(),
            Some("1000")
        );
        m.ingest(scope(), event(Some(false)));
        assert_eq!(m.filtered, [index]);
        m.ingest(scope(), event(Some(true)));
        m.ingest(scope(), inbox(0));
        assert_eq!(m.filtered, [index]);
        m.ingest(scope(), event(None));
        assert!(m.filtered.is_empty());
        assert_eq!(unread_label(&m.dialogs[index], false), None);
        m.filter = "нет совпадения".into();
        m.edit_filter();
        m.ingest(scope(), event(Some(true)));
        assert!(m.filtered.is_empty());
        assert!(m.commands.is_empty());
        m.ingest(scope(), Event::Auth(Auth::Offline));
        m.ingest(scope(), event(Some(true)));
        assert!(m.dialogs.is_empty());
    }

    #[test]
    fn unread_filter_tracks_live_previews_and_only_confirmed_read_changes() {
        let mut m = setup();
        let peer = PeerId(1);
        let i = m.indices[&peer];
        m.set_dialog_filter(DialogFilter::Unread);
        assert_eq!(m.filtered, [2, 5, 8]);
        let mut row = m.timelines[&peer].rows[0].clone();
        row.id = MessageId(101);
        row.text = "Отчёт за март".into();
        row.outgoing = true;
        m.ingest(m.scope, Event::Message(row.clone()));
        assert_eq!(m.filtered, [2, 5, 8]);
        row.id = MessageId(102);
        row.outgoing = false;
        m.ingest(m.scope, Event::Message(row.clone()));
        m.ingest(m.scope, Event::Message(row.clone()));
        assert_eq!(m.filtered, [i, 2, 5, 8]);
        m.filter = "ОТЧЁТ".into();
        m.edit_filter();
        assert_eq!(m.filtered, [i]);
        row.edited = true;
        row.text = "Другое".into();
        m.ingest(m.scope, Event::Message(row.clone()));
        assert!(m.filtered.is_empty());
        row.text = "Отчёт исправлен".into();
        m.ingest(m.scope, Event::Message(row));
        assert_eq!(m.filtered, [i]);
        assert_eq!(m.primary, Some(peer));
        assert!(m.commands.is_empty());

        let through = MessageId(102);
        m.request_read(peer, through, false);
        let Some(Command::Read { request, .. }) = m.commands.pop() else {
            panic!()
        };
        let ack = |request| Event::Read {
            peer,
            through,
            request,
        };
        m.ingest(m.scope, ack(request + 1));
        assert_eq!(m.filtered, [i]);
        m.ingest(m.scope, ack(request));
        assert!(m.filtered.is_empty());
        assert_eq!(m.primary, Some(peer));
        let update = |id, unread| Event::Inbox {
            peer,
            through: MessageId(id),
            unread,
        };
        m.ingest(m.scope, update(102, 2));
        m.ingest(m.scope, update(101, 0));
        assert_eq!(m.filtered, [i]);
        m.ingest(m.scope, update(103, 0));
        assert!(m.filtered.is_empty() && m.commands.is_empty());
    }

    #[test]
    fn pin_and_archive_apply_only_confirmed_matching_events() {
        let mut m = setup();
        let peer = PeerId(4);
        m.ingest(
            Scope {
                account: AccountId(2),
                ..m.scope
            },
            Event::Archived {
                peer,
                archived: true,
            },
        );
        assert!(!m.dialog(peer).unwrap().archived);
        m.ingest(m.scope, Event::DialogPinned { peer, pinned: true });
        assert!(m.dialog(peer).unwrap().pinned);
        assert_eq!(m.dialogs[0].peer, peer);
        m.ingest(
            m.scope,
            Event::Archived {
                peer,
                archived: true,
            },
        );
        assert!(!m.dialog(peer).unwrap().pinned);
        assert!(!m.filtered.contains(&m.indices[&peer]));
        m.archived = true;
        m.refilter();
        assert_eq!(m.filtered, vec![m.indices[&peer]]);
    }
    #[test]
    fn duplicate_switch_and_out_of_order() {
        let mut m = setup();
        let peer = PeerId(1);
        let mut msg = m.timelines[&peer].rows[0].clone();
        msg.text = "edited".into();
        let other = Scope {
            generation: 7,
            ..m.scope
        };
        m.ingest(other, Event::Message(msg.clone()));
        assert_ne!(m.timelines[&peer].rows[0].text, "edited");
        m.ingest(m.scope, Event::Message(msg));
        assert_eq!(m.timelines[&peer].rows.len(), 100);
        assert_eq!(m.timelines[&peer].rows[0].text, "edited");
        m.ingest(
            m.scope,
            Event::Deleted {
                peer: Some(peer),
                ids: vec![MessageId(1)],
            },
        );
        assert_eq!(m.timelines[&peer].rows.len(), 99);
        assert!(!m.dialog(peer).unwrap().preview.is_empty());
    }
    #[test]
    fn restored_schedule_accepts_only_its_own_receipt_and_never_appears_in_live_history() {
        let mut m = setup();
        let peer = PeerId(1);
        let rows = m.timelines[&peer].rows.len();
        let preview = m.dialog(peer).unwrap().preview.clone();
        let date = 1; // Even a late receipt belongs to the original schedule.
        m.ingest(
            m.scope,
            Event::Pending {
                reply_to: None,
                request: None,
                peer,
                random_id: 7,
                text: "scheduled".into(),
                options: SendOptions {
                    schedule_date: Some(date),
                    ..Default::default()
                },
            },
        );
        let receipt = |peer, random_id, schedule_date| Event::ScheduleAccepted {
            peer,
            random_id,
            schedule_date,
        };
        for unrelated in [
            Event::Sent {
                peer,
                random_id: 7,
                id: MessageId(9999),
            },
            receipt(PeerId(2), 7, date),
            receipt(peer, 8, date),
            receipt(peer, 7, date + 1),
        ] {
            m.ingest(m.scope, unrelated);
            assert_eq!(m.pending.len(), 1);
        }
        // The advice about something unknown is not over with this receipt.
        m.warn(new_group::UNCERTAIN);
        m.ingest(m.scope, receipt(peer, 7, date));
        assert!(m.error && m.notice.as_ref().unwrap().ends_with(new_group::UNCERTAIN));
        assert!(m.pending.is_empty());
        assert_eq!(m.timelines[&peer].rows.len(), rows);
        assert_eq!(m.dialog(peer).unwrap().preview, preview);
    }

    #[test]
    fn send_choices_survive_rejection_and_pending_keeps_the_submitted_copy() {
        let mut m = setup();
        let peer = PeerId(1);
        let selected = SendOptions {
            silent: true,
            no_webpage: true,
            schedule_date: None,
        };
        m.drafts.insert(1, "first".into());
        m.set_send_options(peer, selected);
        m.request_send(peer);
        m.ingest(
            m.scope,
            Event::SendFailed {
                peer,
                request: 1,
                error: oblique_telegram::Failure::Busy,
            },
        );
        assert_eq!(m.send_options(peer), selected);
        m.request_send(peer);
        let pending = |options| Event::Pending {
            reply_to: None,
            request: Some(2),
            peer,
            random_id: 7,
            text: "first".into(),
            options,
        };
        m.ingest(m.scope, pending(SendOptions::default()));
        assert!(m.pending.is_empty());
        assert!(m.composer(peer).is_empty());
        assert_eq!(m.drafts.get(&peer.0).unwrap(), "first");
        assert_eq!(m.send_requested[&peer].request, 2);
        let next = SendOptions {
            no_webpage: false,
            ..selected
        };
        m.set_send_options(peer, next);
        m.ingest(m.scope, pending(selected));
        assert_eq!(m.pending[0].options, selected);
        assert_eq!(m.send_options(peer), next);
        assert!(m.composer(peer).is_empty());
        m.ingest(m.scope, Event::Auth(Auth::Offline));
        assert_eq!(m.send_options(peer), SendOptions::default());
    }

    #[test]
    fn pending_never_clears_next_draft_and_no_double_send() {
        let mut m = setup();
        let peer = PeerId(1);
        m.drafts.insert(1, "first".into());
        m.request_send(peer);
        m.request_send(peer);
        assert_eq!(m.commands.len(), 1);
        m.drafts.insert(1, "second".into());
        m.ingest(
            m.scope,
            Event::Pending {
                reply_to: None,
                options: Default::default(),
                request: Some(1),
                peer,
                random_id: 1,
                text: "first".into(),
            },
        );
        assert_eq!(m.drafts[&1], "second");
        for _ in 0..2 {
            m.ingest(
                m.scope,
                Event::Sent {
                    peer,
                    random_id: 1,
                    id: MessageId(101),
                },
            );
        }
        assert_eq!(m.timelines[&peer].rows.len(), 101);
    }
    #[test]
    fn unrelated_failure_cannot_release_a_send_guard() {
        let mut m = setup();
        let peer = PeerId(1);
        m.drafts.insert(1, "first".into());
        m.request_send(peer);
        m.ingest(m.scope, Event::Failed(oblique_telegram::Failure::Denied));
        m.request_send(peer);
        assert_eq!(m.commands.len(), 1);
    }
    #[test]
    fn split_send_failures_and_duplicate_staging_are_bound_to_one_attempt() {
        use oblique_telegram::Failure;
        let mut m = setup();
        let a = PeerId(1);
        let b = PeerId(2);
        m.split_pick = true;
        m.open(b);
        m.commands.clear();
        for peer in [a, b] {
            m.drafts.insert(peer.0, "same".into());
            m.request_send(peer);
        }
        let first = m.commands[0].failure_scope();
        let other = m.commands[1].failure_scope();
        let pending = |request, random_id| Event::Pending {
            reply_to: None,
            options: Default::default(),
            peer: a,
            request,
            random_id,
            text: "same".into(),
        };
        let stale = Scope {
            generation: 7,
            ..m.scope
        };
        m.ingest(stale, first.failed(Failure::Busy));
        m.ingest(m.scope, other.failed(Failure::Denied));
        assert_eq!(m.send_requested.len(), 1);
        assert!(m.send_requested.contains_key(&a));
        assert_eq!(m.drafts[&2], "same");
        // A restored durable entry with the same text has no permission to consume a draft.
        m.ingest(m.scope, pending(None, 8));
        m.ingest(m.scope, pending(Some(2), 9));
        m.ingest(stale, pending(Some(1), 9));
        m.request_send(a);
        assert_eq!(m.commands.len(), 2);
        assert_eq!(m.drafts[&1], "same");
        m.replies.insert(a, MessageId(5));
        m.ingest(m.scope, pending(Some(1), 9));
        assert!(!m.drafts.contains_key(&1));
        assert_eq!(m.replies[&a], MessageId(5));
        assert_eq!(m.pending.len(), 2);
        m.drafts.insert(1, "same".into());
        m.request_send(a);
        m.request_send(b);
        m.ingest(m.scope, first.failed(Failure::Timeout));
        m.ingest(m.scope, other.failed(Failure::Busy));
        m.ingest(m.scope, pending(Some(1), 9));
        m.ingest(
            m.scope,
            Event::Sent {
                peer: a,
                random_id: 9,
                id: MessageId(101),
            },
        );
        m.ingest(m.scope, pending(Some(1), 9));
        m.request_send(a);
        m.request_send(b);
        assert_eq!(m.commands.len(), 4);
        assert_eq!(m.drafts.len(), 2);
        assert_eq!(m.pending.len(), 1);
        assert_eq!(m.pending[0].id, 8);
        assert_eq!(m.dialog(a).unwrap().top_message, MessageId(101));
        let rejected = m.commands[2].failure_scope();
        m.ingest(m.scope, rejected.failed(Failure::Busy));
        assert_eq!(m.send_requested.len(), 1);
        assert!(m.send_requested.contains_key(&b));
        assert_eq!(m.drafts[&1], "same");
    }

    #[test]
    fn read_requires_confirmation_and_explicit_retry_and_never_regresses() {
        use oblique_telegram::Failure;
        let mut m = setup();
        let peer = PeerId(1);
        let incoming = |through, unread| Event::Inbox {
            peer,
            through: MessageId(through),
            unread,
        };
        let ack = |request, through| Event::Read {
            peer,
            request,
            through: MessageId(through),
        };
        m.ingest(m.scope, incoming(95, 3));
        m.request_read(peer, MessageId(95), false);
        m.request_read(PeerId(2), MessageId(99), false);
        assert!(m.commands.is_empty());
        m.request_read(peer, MessageId(99), false);
        let failed = m.commands[0].failure_scope();
        m.request_read(peer, MessageId(100), false);
        m.ingest(m.scope, failed.failed(Failure::Busy));
        for _ in 0..20 {
            m.request_read(peer, MessageId(99), false);
            m.request_read(peer, MessageId(100), false);
        }
        assert!(m.read_failed(peer));
        assert_eq!(m.commands.len(), 1);
        assert_eq!(m.dialog(peer).unwrap().unread, 3);
        m.request_read(peer, MessageId(99), true);
        m.request_read(peer, MessageId(99), true);
        assert_eq!(m.commands.len(), 2);
        m.ingest(m.scope, failed.failed(Failure::Denied));
        m.ingest(m.scope, ack(1, 99));
        m.ingest(m.scope, ack(2, 100));
        m.ingest(
            Scope {
                generation: 7,
                ..m.scope
            },
            ack(2, 99),
        );
        assert!(!m.read_failed(peer));
        assert_eq!(m.dialog(peer).unwrap().read_inbox_max_id, MessageId(95));
        m.ingest(m.scope, ack(2, 99));
        m.ingest(m.scope, ack(2, 99));
        m.ingest(m.scope, incoming(97, 99));
        assert_eq!(m.dialog(peer).unwrap().unread, 1);
        assert_eq!(m.dialog(peer).unwrap().read_inbox_max_id, MessageId(99));
        m.request_read(peer, MessageId(100), false);
        m.ingest(m.scope, ack(3, 100));
        assert_eq!(m.dialog(peer).unwrap().unread, 0);
        m.request_read(peer, MessageId(100), false);
        assert_eq!(m.commands.len(), 3);
        m.ingest(m.scope, Event::Auth(Auth::Offline));
        m.request_read(peer, MessageId(101), true);
        m.ingest(m.scope, incoming(101, 1));
        assert!(m.commands.is_empty() && m.dialogs.is_empty());
    }

    #[test]
    fn latest_preview_and_unread_count_survive_edits_and_unrelated_deletions() {
        let mut m = setup();
        let peer = PeerId(1);
        let other = PeerId(2);
        let mut old = m.timelines[&peer].rows[0].clone();
        old.edited = true;
        old.text = "old edit".into();
        let mut new = old.clone();
        new.edited = false;
        new.id = MessageId(101);
        new.text = "new preview".into();
        m.filter = "new preview".into();
        m.refilter();
        for row in [new.clone(), new, old] {
            m.ingest(m.scope, Event::Message(row));
        }
        assert_eq!(m.dialog(peer).unwrap().unread, 1);
        assert_eq!(m.dialog(peer).unwrap().preview, "new preview");
        assert_eq!(m.filtered, [m.indices[&peer]]);
        m.request_read(peer, MessageId(101), false);
        m.ingest(
            m.scope,
            Event::Inbox {
                peer,
                through: MessageId(102),
                unread: 4,
            },
        );
        m.ingest(
            m.scope,
            m.commands[0]
                .failure_scope()
                .failed(oblique_telegram::Failure::Denied),
        );
        assert!(!m.read_failed(peer));
        assert_eq!(m.dialog(peer).unwrap().unread, 4);
        m.ingest(
            m.scope,
            Event::Deleted {
                peer: None,
                ids: vec![MessageId(101)],
            },
        );
        // The earlier message stands there now, and the filter does not find it.
        let last = m.timelines[&peer].rows.back().unwrap().preview();
        assert!(last != "new preview" && m.dialog(peer).unwrap().preview == last);
        assert!(!m.dialog(other).unwrap().preview.is_empty());
        assert!(m.filtered.is_empty());
    }

    #[test]
    fn large_fixture() {
        let mut m = setup();
        fixture::load(&mut m, 10_000, 100_000);
        assert_eq!(m.dialogs.len(), 10_000);
        assert_eq!(m.timelines[&PeerId(1)].rows.len(), 100_000);
        m.filter = "фоток".into();
        m.refilter();
        assert_eq!(m.filtered.len(), 1);
    }
}
