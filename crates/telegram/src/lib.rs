//! One account and generation per worker. Only an explicit `Command::Connect`
//! or `Command::Resume` can start the network. A dormant worker may be shut down without ever
//! accessing Telegram. Callers must supply a locked, authenticated vault.
#![forbid(unsafe_code)]

mod account;
mod actions;
mod auth;
mod authors;
// Incoming decline is the only registered operation. Keep the separately
// tested future call states/typed projections private until the native gate.
#[allow(
    dead_code,
    reason = "outgoing/accept/media state is still independently test-only"
)]
mod call_control;
// Typed shapes for accept/established are checked synthetically but not
// permission to call or activate a native media/crypto backend.
pub mod bot_callback;
#[allow(dead_code, reason = "only incoming decline is registered")]
#[path = "call_control/wire.rs"]
mod call_control_wire;
mod calls;
mod channel_create;
mod chats;
pub mod contact_edit;
pub mod contact_projection;
mod contacts;
mod content;
mod delivery;
pub mod dialog_mute;
mod documents;
mod entities;
mod faces;
pub mod folder_projection;
pub mod forum_history;
#[path = "forum_history/wire.rs"]
mod forum_history_wire;
pub mod forum_topics;
#[path = "forum_topics/wire.rs"]
mod forum_topics_wire;
mod forward;
mod global_search;
mod group_create;
mod group_invite;
mod groups;
mod guest;
mod headers;
pub mod inline_buttons;
mod link;
pub mod moderation;
mod mute;
mod mute_change;
mod notify_defaults;
mod pinned_state;
pub use calls::{DeclineConsent, DeclineIntent, DeclineOutcome, IncomingCall};
pub use channel_create::{ChannelCreation, ChannelRefusal, MAX_CHANNEL_ABOUT, channel_about};
pub use contacts::Contact;
pub use content::{Extra, Head, Kind, Once, Who};
pub use delivery::{Delivery, News};
pub use documents::{Document, DocumentKind};
pub use entities::{Mark, Marks, Style};
pub use forward::{
    ForwardOptions, ForwardOutcome, ForwardRefusal, ForwardStop, Hide, Seen, SourceBar, TargetBar,
};
pub use group_create::{
    GroupCreation, MAX_GROUP_PEOPLE, MAX_GROUP_TITLE, NewGroup, NotAdded, group_title,
};
pub use group_invite::{GroupInvitation, InviteRefusal, Invited, SHOWN_MESSAGES, invite_portion};
pub use groups::{GroupAction, GroupDetails, GroupInfo, GroupKind, GroupRole, Limits};
mod message_delete;
mod message_link;
pub use headers::{Answered, Headers, Reply, Target};
pub use link::Link;
pub use message_delete::{Deletion, DeletionOffer, Reach};
pub use message_link::MessageLink;
pub use mute_change::MuteChange;
pub use notify_defaults::NotifyDefaults;
mod outbox;
mod peer_dialog;
mod picture;
pub use picture::{
    LoadedPicture, MAX_PICTURE_SIDE, PhotoId, Picture, PictureFailure, PictureFile, WantedPicture,
};
pub mod people_search;
// The independently tested contract includes unsupported types and future
// adapters; this first vertical deliberately admits only ordinary polls.
#[allow(dead_code)]
mod poll_state;
mod polls;
pub use polls::PollView;
pub mod cloud_drafts;
pub mod profile;
pub mod quote_reply_state;
pub use account::cloud_drafts::Request as CloudDraftRequest;
mod reaction_counts;
mod reaction_presence;
pub mod self_profile_edit;
pub use reaction_presence::ReactionView;
mod reaction_send;
pub use reaction_counts::{ORDINARY_REACTIONS, ReactionCounts};
pub use reaction_send::{
    Intent as ReactionIntent, Outcome as ReactionOutcome, Snapshot as ReactionSnapshot,
};
pub use server_clock::ServerClock;
mod seen;
mod server_clock;
mod session;
pub mod shared_history;
#[path = "shared_history/wire.rs"]
mod shared_history_wire;
mod sharing;
mod shot;
mod signed;
mod sounds;
pub use sounds::Whose;
mod transfer_plan;
mod typing;
mod unread_change;
mod unread_mark;
mod vault;
mod wire;

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError};
use std::thread::JoinHandle;
use std::time::SystemTime;

// Feature unification for the desktop SOCKS5 dependency, see Cargo.toml.
use once_cell as _;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{mpsc, oneshot, watch};
use zeroize::{Zeroize, Zeroizing};

/// Oblique-local slot, 1 through 100. Never a Telegram user identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AccountId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Scope {
    pub account: AccountId,
    pub generation: u64,
}

/// Telegram's signed Bot API dialog identifier, preserving the peer kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PeerId(pub i64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MessageId(pub i32);

/// Per-message delivery choices. An explicit retry uses the original pair.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendOptions {
    /// Ask Telegram to deliver without notification sound.
    pub silent: bool,
    /// Suppress the web page preview while preserving the original text.
    pub no_webpage: bool,
    /// Exact Unix second (UTC). None means send immediately.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "scheduled_second"
    )]
    pub schedule_date: Option<i32>,
}

// Only an absent field means immediate. Reject explicit null in the journal.
fn scheduled_second<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<i32>, D::Error> {
    i32::deserialize(d).map(Some)
}

impl SendOptions {
    /// Local safety margin, including retries. Never ask for a near-past
    /// timestamp that could be interpreted as immediate delivery.
    pub fn check_schedule(self) -> Result<(), Failure> {
        let Some(date) = self.schedule_date else {
            return Ok(());
        };
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|_| Failure::Schedule)?
            .as_secs();
        let delay = u64::try_from(date).unwrap_or_default().saturating_sub(now);
        if date == i32::MAX || !(60..=30 * 86_400).contains(&delay) {
            return Err(Failure::Schedule);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Record {
    Session,
    Outbox,
    /// Encrypted slot binding retained across logout while local drafts exist.
    Owner,
}

#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum VaultError {
    #[error("Profile locked")]
    Locked,
    #[error("Profile data could not be verified")]
    Corrupt,
    #[error("Profile storage unavailable")]
    Unavailable,
}

/// Implementations must exclusively lease this profile until all references
/// are dropped, bind both labels to the ciphertext, and replace atomically.
/// No unencrypted default implementation is provided.
pub trait Vault: Send + Sync + 'static {
    /// Read-only preflight under the slot lease. Require the stored binding
    /// to match a restored session and be unique throughout this vault.
    /// A signed-out slot may retain an owner. An orphaned session or draft
    /// must fail closed. Never repair a missing binding while connecting.
    fn verify_owner(
        &self,
        account: AccountId,
        session_owner: Option<i64>,
    ) -> Result<bool, VaultError>;
    /// In one transaction, verify uniqueness, retain or claim the owner and
    /// install their validated session. A conflict returns false without
    /// changing either record. Never return other users' IDs to this worker.
    fn publish_session(
        &self,
        account: AccountId,
        owner: i64,
        session: &[u8],
    ) -> Result<bool, VaultError>;
    /// Atomically stage a fresh send and consume its matching local draft.
    /// Never fall back to publishing the outbox alone on an unsupported vault.
    fn publish_intent(
        &self,
        _account: AccountId,
        _owner: i64,
        _peer: PeerId,
        _request: u64,
        _outbox: &[u8],
        _draft: &(oblique_store::DraftMark, oblique_store::PruneDrafts),
    ) -> Result<(), VaultError> {
        Err(VaultError::Unavailable)
    }
    fn load(
        &self,
        account: AccountId,
        record: Record,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError>;
    fn commit(&self, account: AccountId, record: Record, data: &[u8]) -> Result<(), VaultError>;
    fn erase(&self, account: AccountId, record: Record) -> Result<(), VaultError>;
}

/// Construct only with Oblique's own protected configuration. Not serializable
/// or printable. Never store its contents in a settings export or a URL.
pub struct Credentials {
    id: i32,
    hash: Zeroizing<String>,
}

impl Credentials {
    pub fn new(api_id: i32, api_hash: String) -> Result<Self, Failure> {
        let hash = Zeroizing::new(api_hash);
        if api_id <= 0 || hash.len() != 32 || !hash.as_bytes().iter().all(u8::is_ascii_hexdigit) {
            return Err(Failure::Credentials);
        }
        Ok(Self { id: api_id, hash })
    }
}

/// The proxy, when selected by the owner, is mandatory. The worker never
/// selects a public proxy or silently falls back to a direct connection.
#[derive(Default, Clone, Copy)]
pub struct Network {
    pub ipv6: bool,
    pub socks5: Option<SocketAddr>,
}

/// The most chats of one `messages.getPeerDialogs`, as in MawGram.
pub const FOLDER_CHATS: usize = 100;

/// The most messages of one `Command::Answered`.
pub const ANSWERED: usize = 100;

/// The most bytes of the words which the search over all chats takes.
pub const GLOBAL_QUERY: usize = 512;

/// The most messages of one `Command::CheckDeletion`, as in MawGram.
pub const DELETED_AT_ONCE: usize = 100;

/// This interface is for trusted native UI actions. Do not deserialize untrusted
/// links, plugin input, or chat contents as commands.
pub enum Command {
    /// One attempt, whose failure is told at once.
    Connect,
    /// The same without anybody waiting for the answer. A lost network or a
    /// demanded pause before the first success only puts it off.
    Resume,
    /// A separate, user-confirmed login for the same owner after rejection.
    Reauthorize,
    Disconnect,
    LoginQr,
    RequestCode(String),
    SubmitCode(String),
    SubmitPassword(String),
    /// Cancel this worker's pending login even when the command queue is full.
    /// Discard the temporary connection and wait for Offline before retrying.
    CancelLogin,
    /// Explicit one-shot decline of the currently displayed ordinary voice request.
    DeclineIncoming {
        request: u64,
        intent: DeclineIntent,
    },
    /// Request one page in this folder. Each authorization starts new cursors.
    Dialogs {
        archived: bool,
    },
    /// The next page for an open folder. It is larger, nobody waits for it, and
    /// its trouble does not take the account offline.
    FolderPage {
        archived: bool,
    },
    /// Read-only custom folders for the active authenticated scope.
    Folders {
        ticket: folder_projection::Ticket,
    },
    /// Read some chats by themselves: those which have news and no row, which
    /// the open folder names, or whose facts are in doubt. At most
    /// `FOLDER_CHATS`.
    FolderChats {
        ticket: folder_projection::Ticket,
        peers: Vec<PeerId>,
    },
    /// Read what chats without their own mute setting inherit.
    NotifyDefaults,
    /// Read the account's own contact list once. Changes nothing on the server.
    Contacts {
        request: u64,
    },
    /// Read the details of one chat once, while its details are on the screen.
    Profile {
        request: u64,
        peer: PeerId,
        ticket: std::sync::Weak<()>,
    },
    /// Obtain the actual current worker's self identity even in an empty account.
    SelfProfileIdentity {
        scope: Scope,
    },
    /// A visible, explicitly opened own profile. The UI holds the only lease.
    ReadSelfProfile {
        request: u64,
        current: self_profile_edit::Current,
        owner: i64,
        ticket: std::sync::Weak<()>,
    },
    /// An explicit one-shot edit of the observed self name/bio, never an outbox item.
    SaveSelfProfile {
        request: u64,
        current: self_profile_edit::Current,
        owner: i64,
        ticket: std::sync::Weak<()>,
        serial: u64,
        edit: Option<self_profile_edit::Edit>,
    },
    /// Find somebody by an exact public name, or add or remove one contact.
    Person {
        request: u64,
        ask: people_search::Ask,
    },
    /// Find one private chat which no loaded page contains.
    PeerDialog {
        request: u64,
        peer: PeerId,
    },
    /// One explicitly confirmed ordinary group with exactly these people and
    /// this cleaned name. A revoked ticket prevents submission, but cannot
    /// retract an RPC already sent to Telegram.
    CreateGroup {
        request: u64,
        scope: Scope,
        people: Vec<PeerId>,
        title: String,
        ticket: std::sync::Weak<()>,
    },
    /// One explicitly confirmed private channel with these cleaned texts. The
    /// ticket works as for a group.
    CreateChannel {
        request: u64,
        scope: Scope,
        title: String,
        /// Empty without a description.
        about: String,
        ticket: std::sync::Weak<()>,
    },
    /// One request of an explicitly confirmed addition: one person for an
    /// ordinary group, up to 100 for a supergroup. The same ticket covers every
    /// request of one confirmation, and revoking it stops those not sent yet.
    InviteToGroup {
        request: u64,
        scope: Scope,
        group: PeerId,
        people: Vec<PeerId>,
        /// Show the last messages of an ordinary group to the new member.
        history: bool,
        ticket: std::sync::Weak<()>,
    },
    History {
        peer: PeerId,
        request: u64,
        before: Option<MessageId>,
    },
    Search {
        peer: PeerId,
        request: u64,
        before: Option<MessageId>,
        query: String,
    },
    /// One page of the search over all chats, asked for with Enter or a button.
    /// Dropping the lease ends the wait for its answer.
    GlobalSearch {
        request: u64,
        query: String,
        after: Option<GlobalSearchCursor>,
        /// Only the chats of the archive instead of all.
        archive: bool,
        ticket: std::sync::Weak<()>,
    },
    /// Explicit read of a visible pinned bar. Each pane owns one strong lease.
    ReadPins {
        scope: Scope,
        pane: u8,
        request: u64,
        peer: PeerId,
        ticket: std::sync::Weak<()>,
    },
    ClosePins {
        scope: Scope,
        pane: u8,
        request: u64,
        peer: PeerId,
        ticket: std::sync::Weak<()>,
    },
    /// Explicit read-only topic directory.
    ForumTopics {
        key: forum_topics::PageKey,
        ticket: std::sync::Weak<()>,
    },
    ForumHistory {
        key: forum_history::PageKey,
        ticket: std::sync::Weak<()>,
    },
    /// A bounded, read-only window. Its rows must not advance the history cursor.
    SearchContext {
        peer: PeerId,
        request: u64,
        around: MessageId,
    },
    /// Read messages of one chat which rows on the screen answer and the window
    /// does not have. At most `ANSWERED`.
    Answered {
        request: u64,
        peer: PeerId,
        ids: Vec<MessageId>,
    },
    /// Explicit read of a currently selected poll row.
    OpenModeration {
        request: u64,
        target: moderation::Target,
        ticket: moderation::ModerationTicket,
    },
    RemoveBasicMember {
        intent: moderation::RemovalIntent<moderation::Target>,
    },
    OpenPoll {
        request: u64,
        scope: Scope,
        // The current verified owner displayed by the native UI.
        owner: i64,
        peer: PeerId,
        id: MessageId,
        ticket: std::sync::Weak<()>,
    },
    /// Explicit vote/retract against the exact displayed opaque snapshot.
    VotePoll {
        request: u64,
        view: PollView,
        indices: Vec<usize>,
        ticket: std::sync::Weak<()>,
    },
    /// One explicitly pressed verified direct bot callback. The opaque
    /// intent contains no raw callback data and the weak UI lease is revocable.
    PressBotCallback {
        request: u64,
        intent: bot_callback::Intent,
        ticket: std::sync::Weak<()>,
    },
    /// Explicit ordinary private draft comparison or readback. No local
    /// composer text crosses the worker boundary during this inspection.
    InspectCloudDraft {
        request: CloudDraftRequest,
        ticket: std::sync::Weak<()>,
    },
    /// A single confirmed cloud replacement, sealed against the exact
    /// inspected owner/peer/revision and remote witness.
    SaveCloudDraft {
        request: CloudDraftRequest,
        ticket: std::sync::Weak<()>,
        upload: Option<cloud_drafts::Upload>,
    },
    /// Explicit shared history for the current ordinary direct dialog.
    SharedHistory {
        id: u64,
        request: shared_history::Request,
        ticket: std::sync::Weak<()>,
    },
    SharedHistoryOpen {
        id: u64,
        jump: shared_history::Jump,
        ticket: std::sync::Weak<()>,
    },
    /// Explicit read of a currently visible ordinary direct message.
    InspectReaction {
        request: u64,
        scope: Scope,
        peer: PeerId,
        id: MessageId,
        ticket: std::sync::Weak<()>,
    },
    /// One absolute reaction change against a consumed exact inspection lease.
    React {
        request: u64,
        scope: Scope,
        peer: PeerId,
        id: MessageId,
        intent: ReactionIntent,
        ticket: std::sync::Weak<()>,
    },
    /// The native view holds the only strong ticket until cancellation or completion.
    Download {
        request: u64,
        document: Document,
        ticket: std::sync::Weak<()>,
    },
    /// One explicitly confirmed forward of messages from one chat, in ascending
    /// order. Revoking the ticket prevents submission while checks run, but
    /// cannot retract an RPC already sent to Telegram.
    Forward {
        request: u64,
        source: PeerId,
        rows: Vec<Seen>,
        destination: PeerId,
        options: ForwardOptions,
        ticket: std::sync::Weak<()>,
    },
    /// Ask once for the link to this message. A dropped ticket stops a command
    /// which is still waiting.
    CopyMessageLink {
        request: u64,
        peer: PeerId,
        id: MessageId,
        ticket: std::sync::Weak<()>,
    },
    /// Validate the complete, explicitly requested plain-text selection.
    CheckShot {
        request: u64,
        rows: Vec<Message>,
        ticket: std::sync::Weak<()>,
    },
    Send {
        request: u64,
        peer: PeerId,
        text: String,
        reply_to: Option<MessageId>,
        options: SendOptions,
        /// Supplied by the native composer only. Never persisted in the journal.
        draft: Option<(oblique_store::DraftMark, oblique_store::PruneDrafts)>,
    },
    /// One explicit same-chat ordinary quote send. The source witness is
    /// ephemeral; only a salted metadata guard may enter the outbox.
    SendQuote {
        scope: Scope,
        request: u64,
        peer: PeerId,
        text: String,
        quote: quote_reply_state::Request,
        options: SendOptions,
        draft: Option<(oblique_store::DraftMark, oblique_store::PruneDrafts)>,
        ticket: std::sync::Weak<()>,
    },
    /// Read the original revision after an unsuccessful edit. No replacement
    /// text or write is part of this request.
    CheckEdit {
        request: u64,
        peer: PeerId,
        id: MessageId,
        expected: String,
        ticket: std::sync::Weak<()>,
    },
    /// Edit one own plain-text message. Capture the original at edit start.
    Edit {
        request: u64,
        peer: PeerId,
        id: MessageId,
        expected: String,
        text: String,
    },
    /// Read these messages of one chat and tell for whom they can go. Nothing is
    /// deleted. At most `DELETED_AT_ONCE`, each of them once. A dropped ticket
    /// stops a command which is still waiting.
    CheckDeletion {
        request: u64,
        peer: PeerId,
        ids: Box<[MessageId]>,
        ticket: std::sync::Weak<()>,
    },
    /// Delete exactly the messages of the last `DeletionOffer`, which has to be
    /// the answer to this `request`. `others` only for a `Reach::Choice` whose
    /// `others` is not zero. A dropped ticket stops it until it is sent. One
    /// offer is good for one write.
    DeleteMessages {
        request: u64,
        peer: PeerId,
        others: bool,
        ticket: std::sync::Weak<()>,
    },
    PinDialog {
        peer: PeerId,
        pinned: bool,
    },
    /// Changes when one chat notifies and nothing else in its settings.
    Mute {
        request: u64,
        peer: PeerId,
        change: MuteChange,
    },
    /// Set or clear the manual unread mark. Never moves the read position.
    MarkUnread {
        request: u64,
        peer: PeerId,
        unread: bool,
    },
    /// One action that the user has confirmed for exactly this chat. Dropping
    /// the ticket stops it until the request is sent, but not after that.
    RemoveChat {
        request: u64,
        peer: PeerId,
        removal: ChatRemoval,
        ticket: std::sync::Weak<()>,
    },
    Archive {
        peer: PeerId,
        archived: bool,
    },
    Retry(i64),
    /// Drops a pending local retry. Cannot unsend a message already accepted.
    Abort(i64),
    Read {
        request: u64,
        peer: PeerId,
        through: MessageId,
    },
    Typing(PeerId),
    /// Revokes only this session. Requires explicit user confirmation in UI.
    Logout,
    /// Another attempt for a stored forward, as `Retry` for a text.
    RetryForward(i64),
}

/// What the user agreed to, so that a command can never do the other thing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatRemoval {
    /// End the membership in a group or a channel. An owner cannot do this here.
    Leave,
    /// Delete a private chat for this account only. The other person keeps it.
    Delete,
}

/// Where a page of the search over all chats has ended. Telegram wants all of
/// it back for the next one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlobalSearchCursor {
    pub rate: i32,
    pub peer: PeerId,
    pub id: MessageId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlobalSearchEnd {
    /// An unaddressable hit may erase a result from any earlier page.
    /// No rows or positional boundary from this search remain trustworthy.
    Invalidated,
    More(GlobalSearchCursor),
    Complete,
    /// There may be more messages, but no way leads to them.
    Partial,
}

/// Negative evidence from this page, scoped to this one search. Message IDs
/// alone are ambiguous across channels. A denied continuation revokes its peer.
#[derive(Default, Debug, PartialEq, Eq)]
pub struct SearchRedactions {
    pub messages: Vec<(PeerId, MessageId)>,
    pub peers: Vec<PeerId>,
}

/// A message of that search. Its chat need not be in the list.
#[derive(Clone, PartialEq, Eq)]
pub struct FoundMessage {
    pub title: String,
    pub message: Message,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Auth {
    Offline,
    RestoreRejected,
    Login,
    Code,
    Qr,
    Password,
    Authorized,
}

/// Text-only, bounded presentation for an admitted pinned ID. No sender, media,
/// entities, actions or peer metadata cross this separate read-only boundary.
#[derive(Clone, PartialEq, Eq)]
pub struct PinPreview {
    pub id: MessageId,
    pub text: String,
}
impl std::fmt::Debug for PinPreview {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("PinPreview")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

pub enum Event {
    /// A delayed common difference is independent of foreground actions.
    SyncDelayed(bool),
    Auth(Auth),
    /// The connection of an authorized account is lost. The worker will try
    /// again without the person. `Authorized` ends it, or any other `Auth`.
    Repairing,
    /// A fresh login was accepted remotely but failed local verification.
    /// This attempt must not be reused, and may appear in Telegram Devices.
    LoginFailed(Failure),
    Qr(QrImage),
    /// Replace the transient notice. None clears it without implying a call outcome.
    IncomingCall(Option<IncomingCall>),
    CallDeclined {
        request: u64,
        result: Result<DeclineOutcome, Failure>,
    },
    /// The folder and completion flag belong to the request, including empty pages.
    Dialogs {
        archived: bool,
        dialogs: Vec<Dialog>,
        more: bool,
    },
    ForumTopics {
        key: forum_topics::PageKey,
        result: Result<forum_topics::TopicPage, Failure>,
    },
    ForumHistory {
        key: forum_history::PageKey,
        result: Result<forum_history::Page, Failure>,
    },
    ForumUnavailable(PeerId),
    ForumTopicsInvalidated(PeerId),
    Folders {
        ticket: folder_projection::Ticket,
        result: Result<folder_projection::FolderSet, Failure>,
        metadata: Vec<folder_projection::DialogMetadata>,
    },
    /// Telegram's own answer. Chats which it leaves out are missing.
    FolderChats {
        ticket: folder_projection::Ticket,
        result: Result<(Vec<Dialog>, Vec<folder_projection::DialogMetadata>), Failure>,
    },
    FolderMetadata(Vec<folder_projection::DialogMetadata>),
    FoldersInvalidated,
    /// Something is new in these chats, and no list has brought them yet.
    Unlisted(Vec<PeerId>),
    /// Membership and permissions for dialogs already loaded by this generation.
    Groups(Vec<(PeerId, Arc<GroupInfo>)>),
    DialogsFailed {
        archived: bool,
        error: Failure,
    },
    /// The person who signed in, whose own chat is Saved Messages. Sent before
    /// the answer to `Command::NotifyDefaults`, even when that one fails.
    Owner(PeerId),
    /// Presentation only, like `DialogMute`. Replaces all three categories.
    NotifyDefaults(NotifyDefaults),
    /// The user did not ask for them. Only the end of a session needs a message.
    NotifyDefaultsFailed(Failure),
    /// The complete confirmed list, only in answer to this request.
    Contacts {
        request: u64,
        contacts: Vec<Contact>,
    },
    ContactsFailed {
        request: u64,
        error: Failure,
    },
    Profile {
        request: u64,
        peer: PeerId,
        result: Result<Box<profile::Profile>, Failure>,
    },
    SelfProfileIdentityUnavailable,
    SelfProfileRead {
        request: u64,
        result: Result<self_profile_edit::presentation::Snapshot, self_profile_edit::Error>,
    },
    SelfProfileSaved {
        request: u64,
        result: Result<self_profile_edit::presentation::Verified, self_profile_edit::Error>,
    },
    /// Latest visits of people in the private chats on the screen, see
    /// `Telegram::show`. Presentation only.
    Presence(Vec<(PeerId, profile::Presence)>),
    /// People whose private chat forbids to take its messages out, or no
    /// longer does. A chat which was never named here allows it.
    Sharing(Vec<(PeerId, bool)>),
    /// Another photograph of a person or a chat, or none any more.
    /// Presentation only.
    Faces(Vec<(PeerId, Option<std::sync::Arc<Picture>>)>),
    /// Whose notifications may sound. None stands for the choice of the
    /// category, and there for a sound. What was never named here is None.
    Sounds(Vec<(Whose, Option<bool>)>),
    /// Until this second by Telegram's clock the person is active in another
    /// program of the account, or was.
    Elsewhere(i32),
    /// The only answer to this request about a person.
    Person {
        request: u64,
        result: Result<people_search::Answer, Failure>,
    },
    /// One row outside the pages. It never moves their continuation points.
    PeerDialog {
        request: u64,
        dialog: Dialog,
    },
    PeerDialogFailed {
        request: u64,
        error: Failure,
    },
    /// The only answer to an explicit request for a new group.
    GroupCreation {
        request: u64,
        outcome: GroupCreation,
    },
    /// The only answer to an explicit request for a new channel.
    ChannelCreation {
        request: u64,
        outcome: ChannelCreation,
    },
    /// The only answer to one request which adds people to a group.
    GroupInvitation {
        request: u64,
        outcome: GroupInvitation,
    },
    /// Presentation only. Never changes notification delivery or send options.
    DialogMute {
        peer: PeerId,
        mute: dialog_mute::DialogMute,
    },
    /// The answer to one `Command::Mute`. With `Failure::Unconfirmed` the
    /// server may have made the change, so the setting is not known any more.
    Muted {
        request: u64,
        peer: PeerId,
        result: Result<dialog_mute::DialogMute, Failure>,
    },
    /// Manual server mark for an existing dialog. None removes an
    /// unconfirmed hint. This never changes counters or read receipts.
    DialogUnreadMark {
        peer: PeerId,
        marked: Option<bool>,
    },
    /// The answer to one `Command::MarkUnread`, with the mark as it is now.
    /// After `Failure::Unconfirmed` it is not known any more.
    UnreadMarked {
        request: u64,
        peer: PeerId,
        result: Result<bool, Failure>,
    },
    /// The answer to one `Command::RemoveChat`. True means that the chat is gone from
    /// the account's list. False means an ordinary group that the account has
    /// left, which stays in the list with its history.
    ChatRemoved {
        request: u64,
        peer: PeerId,
        result: Result<bool, Failure>,
    },
    /// The answer to one `Command::CheckDeletion`. `Failure::Changed` means that
    /// none of these messages is there any more, or that they belong elsewhere.
    /// Those which are gone have already come with `Deleted`.
    DeletionOffer {
        request: u64,
        peer: PeerId,
        result: Result<DeletionOffer, Failure>,
    },
    /// The answer to one `Command::DeleteMessages`. What is gone has already
    /// come with `Deleted`. After `Stale`, `Changed`, `Input`, `Unsupported`,
    /// `UnknownPeer`, `Denied` and `FloodWait` nothing was deleted. Every other
    /// error can also come after the request was sent and leaves the outcome open.
    MessagesDeleted {
        request: u64,
        peer: PeerId,
        result: Result<Deletion, Failure>,
    },
    DialogPinned {
        peer: PeerId,
        pinned: bool,
    },
    /// All pins of one list, the first one on top.
    PinnedOrder {
        archived: bool,
        peers: Vec<PeerId>,
    },
    Archived {
        peer: PeerId,
        archived: bool,
    },
    History {
        peer: PeerId,
        request: u64,
        /// Newest raw ID before projecting displayable rows. Zero confirms
        /// an empty dialog. Older pages and ambiguous responses carry None.
        head: Option<MessageId>,
        /// Exclusive offset from the raw page. A filtered page can have
        /// no visible messages and still lead to older history.
        next: Option<MessageId>,
        messages: Vec<Message>,
    },
    /// The server skipped updates. The affected timelines are no longer
    /// continuous. None covers the account, Some names one channel.
    HistoryReset {
        peer: Option<PeerId>,
    },
    HistoryFailed {
        peer: PeerId,
        request: u64,
        error: Failure,
    },
    EditChecked {
        peer: PeerId,
        id: MessageId,
        request: u64,
    },
    EditFailed {
        peer: PeerId,
        id: MessageId,
        request: u64,
        error: Failure,
    },
    Search {
        peer: PeerId,
        request: u64,
        next: Option<MessageId>,
        messages: Vec<Message>,
    },
    SearchFailed {
        peer: PeerId,
        request: u64,
        error: Failure,
    },
    /// The rows stand in the order of the answer. They are for reading only.
    GlobalSearch {
        request: u64,
        rows: Vec<FoundMessage>,
        redactions: SearchRedactions,
        end: GlobalSearchEnd,
        /// Telegram has found more on this page than the rows show.
        hidden: bool,
        /// How many messages there are on all pages, if Telegram knows it.
        count: Option<usize>,
    },
    GlobalSearchFailed {
        request: u64,
        error: Failure,
    },
    /// Read-only pin IDs with bounded admitted text previews. Unknown differs from empty.
    /// Ordered invalidations carry the last request ID, not a new request.
    Pins {
        scope: Scope,
        pane: u8,
        request: u64,
        peer: PeerId,
        ids: Option<Vec<MessageId>>,
        rows: Vec<PinPreview>,
        complete: bool,
        needs_refresh: bool,
        /// True only while a bounded same-request revalidation is queued. No IDs or text.
        deferred: bool,
    },
    PinsFailed {
        scope: Scope,
        pane: u8,
        request: u64,
        peer: PeerId,
        error: Failure,
    },
    /// The answer to one `Command::Answered`, with every message it asked for.
    /// None for one which is deleted or cannot be reached.
    Answered {
        request: u64,
        peer: PeerId,
        result: Result<Vec<(MessageId, Option<Answered>)>, Failure>,
    },
    SharedHistory {
        id: u64,
        result: Result<shared_history::RawPage, Failure>,
    },
    SharedHistoryContext {
        id: u64,
        result: Result<shared_history::Context, Failure>,
    },
    Message(Message),
    /// The same difference also establishes a new incoming delivery. Keep
    /// the final edited projection without displaying the original first.
    RecoveredMessage(Message),
    ModerationViewed {
        request: u64,
        result: Result<moderation::ModerationView, Failure>,
    },
    ModerationRemoved {
        request: u64,
        result: Result<moderation::ModerationOutcome, Failure>,
    },
    PollViewed {
        request: u64,
        result: Result<PollView, Failure>,
    },
    BotCallbackAnswered {
        request: u64,
        key: bot_callback::Key,
        result: Result<bot_callback::Answer, Failure>,
    },
    CloudDraftRead {
        request: CloudDraftRequest,
        result: Result<cloud_drafts::Remote, Failure>,
    },
    CloudDraftWritten {
        request: CloudDraftRequest,
        result: Result<cloud_drafts::Outcome, Failure>,
    },
    /// The socket update is metadata-only invalidation, never draft content.
    CloudDraftHint(cloud_drafts::Key),
    ReactionOpened {
        request: u64,
        peer: PeerId,
        id: MessageId,
        result: Result<ReactionSnapshot, Failure>,
    },
    Reacted {
        request: u64,
        peer: PeerId,
        id: MessageId,
        result: Result<ReactionOutcome, Failure>,
    },
    /// A live independent update invalidates an open poll snapshot only.
    PollChanged {
        poll: i64,
    },
    /// Display only, scoped to a previously projected ordinary direct text.
    /// Empty counts revoke the display. They never authorize a reaction.
    ReactionCounts {
        peer: PeerId,
        id: MessageId,
        counts: ReactionCounts,
    },
    /// Replacements after a history page or a batch, including evictions.
    PageReactionCounts {
        peer: PeerId,
        rows: Vec<(MessageId, ReactionCounts)>,
    },
    /// Transient private-chat activity, in queue order. Observed already
    /// accounts for the outer packet's age. A cancel wins time ties.
    /// Expire after six seconds from this instant even if Cancel is lost.
    Typing {
        peer: PeerId,
        active: bool,
        observed: std::time::Instant,
    },
    /// The first one for a request counts. The error of the command follows as
    /// a second one, and by then the connection may have ended.
    Forwarded {
        request: u64,
        outcome: ForwardOutcome,
    },
    MessageLink {
        request: u64,
        result: Result<MessageLink, Failure>,
    },
    ShotChecked {
        request: u64,
        result: Result<(), Failure>,
    },
    Downloaded {
        document: Document,
        ticket: std::sync::Weak<()>,
        bytes: Zeroizing<Vec<u8>>,
    },
    /// The end of one of the pictures asked for with `Telegram::want`.
    Picture {
        photo: PhotoId,
        file: PictureFile,
        result: Result<LoadedPicture, PictureFailure>,
    },
    /// Only this file. Another command may have started in the meantime.
    DownloadFailed {
        request: u64,
        error: Failure,
    },
    /// Evict deleted rows and rows that an edit has emptied.
    /// A missing peer denotes account-global non-channel message IDs.
    Deleted {
        peer: Option<PeerId>,
        ids: Vec<MessageId>,
    },
    /// A durable intent. Restored entries have no current composer request.
    Pending {
        request: Option<u64>,
        peer: PeerId,
        random_id: i64,
        text: String,
        reply_to: Option<MessageId>,
        options: SendOptions,
    },
    SendFailed {
        peer: PeerId,
        request: u64,
        error: Failure,
    },
    Read {
        peer: PeerId,
        request: u64,
        through: MessageId,
    },
    ReadFailed {
        peer: PeerId,
        request: u64,
        through: MessageId,
        error: Failure,
    },
    /// How far others have read the own messages. It never goes back, whatever
    /// the order in which these arrive.
    Seen(Vec<(PeerId, MessageId)>),
    /// These channels have stopped showing who writes. The posts which are
    /// loaded with their authors lose them, and the channel stands there.
    Unsigned(Vec<(PeerId, Author)>),
    /// Authoritative inbox update, including reads on another device.
    Inbox {
        peer: PeerId,
        through: MessageId,
        unread: u32,
    },
    /// Only the request was acknowledged. No ordinary timeline ID is available.
    ScheduleAccepted {
        peer: PeerId,
        random_id: i64,
        schedule_date: i32,
    },
    Sent {
        peer: PeerId,
        random_id: i64,
        id: MessageId,
    },
    /// The server's date for a message that `Sent` announced. It arrives only
    /// if the reply contained it. Never overwrite a complete row with this.
    SentAt {
        peer: PeerId,
        id: MessageId,
        date: i32,
        byline: Byline,
        marks: Marks,
    },
    Aborted(i64),
    /// An explicit mutation failed. Reconnecting does not retry the action.
    ActionFailed(Failure),
    Failed(Failure),
    /// A durable forward, as `Pending` for a text. `left` messages have no
    /// receipt yet.
    ForwardPending {
        request: Option<u64>,
        peer: PeerId,
        random_id: i64,
        left: usize,
        options: SendOptions,
    },
    /// What has become of a stored forward, after an attempt or a late receipt.
    /// With nothing left it is over. None for as many as before.
    ForwardLine {
        random_id: i64,
        left: Option<usize>,
        outcome: ForwardOutcome,
    },
}

/// For immediate rendering on the active login screen only. Contains no
/// plaintext login URI. Release on expiry, switch, lock, or any state change.
pub struct QrImage {
    side: usize,
    pixels: Zeroizing<Vec<u8>>,
    expires: SystemTime,
    deadline: std::time::Instant,
}

impl QrImage {
    pub fn size(&self) -> usize {
        self.side
    }

    pub fn expired(&self) -> bool {
        std::time::Instant::now() >= self.deadline || SystemTime::now() >= self.expires
    }

    pub fn dark(&self, x: usize, y: usize) -> bool {
        x < self.side && y < self.side && !self.expired() && self.pixels[y * self.side + x] != 0
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Dialog {
    pub group: Option<Arc<GroupInfo>>,
    pub peer: PeerId,
    pub title: String,
    pub preview: String,
    pub head: Head,
    pub top_message: MessageId,
    pub read_inbox_max_id: MessageId,
    pub unread: u32,
    /// Manual server mark, independent of unread count and inbox position.
    pub unread_mark: Option<bool>,
    pub pinned: bool,
    pub mute: dialog_mute::DialogMute,
    pub archived: bool,
}

/// What is known about the text attached to a timeline row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextKind {
    /// Projected from an ordinary and unprotected message. The links in it are
    /// those which Telegram finds by itself.
    Plain,
    /// The same with a look from its author. An edit would lose it.
    Formatted,
    /// The outbox received an ID but no authoritative message projection.
    /// Explicit mutations need server preflight. Shortcuts stay disabled.
    Acknowledged,
    /// Explicitly opened ordinary poll, not plain text or a mutation target.
    Poll,
    /// For example, a caption or a forwarded post.
    Other,
}

impl TextKind {
    /// Telegram has shown an ordinary message, whatever its look is.
    #[must_use]
    pub fn ordinary(self) -> bool {
        matches!(self, Self::Plain | Self::Formatted)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Message {
    pub peer: PeerId,
    pub id: MessageId,
    pub text: String,
    pub text_kind: TextKind,
    pub outgoing: bool,
    pub date: i32,
    pub edited: bool,
    pub document: Option<Document>,
    pub byline: Byline,
    pub extra: Extra,
}

/// The name to show above a group of rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Author {
    /// Empty if the server did not describe this author.
    pub name: Arc<str>,
    /// One of the seven standard name colors.
    pub color: u8,
}

/// Whose photograph stands beside a row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Portrait {
    /// The row is an own one, or the chat itself says who writes.
    #[default]
    None,
    Of(PeerId),
    /// The speaker hides the account.
    Hidden,
}

/// What ends a bubble. Only text leaves room for its tail.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RowEnd {
    #[default]
    Text,
    /// A picture or a video below its caption.
    Media,
    /// Inline buttons of a bot, which also end a group.
    Buttons,
}

/// Who a row belongs to. For drawing only, never an address for a request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Byline {
    /// Neighbours with the same key form one group. Zero never joins.
    pub group: u64,
    /// Absent where MawGram shows no name, such as in a direct chat.
    pub author: Option<Author>,
    /// The same author for the header of an answer, which names everybody.
    /// None if Telegram has not described the message.
    pub speaker: Option<Author>,
    /// The speaker's too.
    pub portrait: Portrait,
    /// Whether it stands among the own messages, if [`Message::outgoing`] is
    /// wrong about that. A post and the saved message of somebody else do not.
    /// A note in Saved Messages does, and Telegram does not call it outgoing.
    pub own: Option<bool>,
    pub brief: Brief,
    pub end: RowEnd,
}

/// Who stands before the line of a message in the chat list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Brief {
    /// The chat itself says who writes, or the post hides it.
    #[default]
    Nobody,
    You,
    /// The speaker, with so many bytes of the name. That is the first name of
    /// a person.
    Speaker(u16),
}

/// Closed set of errors. Raw RPC messages, OS errors and exception contents
/// never cross the worker boundary.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum Failure {
    #[error("A different account or screen is active")]
    Stale,
    #[error("Scheduled send must be between one minute and 30 days ahead")]
    Schedule,
    #[error("Request queue full")]
    Busy,
    #[error("Network worker stopped")]
    Stopped,
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error("Check the project's API credentials")]
    Credentials,
    #[error("Invalid input")]
    Input,
    #[error("This operation is unavailable in the current state")]
    State,
    #[error("Check the connection and reconnect")]
    Offline,
    #[error("The selected proxy could not be reached")]
    Proxy,
    #[error("The request timed out. Check for a result before retrying")]
    Timeout,
    /// Several reads in a row took too long, although some were answered.
    /// Nothing was changed, and the connection still works.
    #[error("The server answers too slowly. Try again")]
    Slow,
    #[error("Wait {0} seconds before trying again")]
    FloodWait(u32),
    #[error("The login code is incorrect")]
    InvalidCode,
    #[error("Login expired. Request a new code")]
    Expired,
    #[error("The password is incorrect")]
    InvalidPassword,
    #[error("Login cancelled locally. Check Devices in Telegram for a possible new session")]
    LoginUnconfirmed,
    #[error("This session is no longer authorized")]
    Revoked,
    #[error("Telegram detected concurrent session use")]
    ConflictingSession,
    #[error("Another account owns this profile")]
    Identity,
    #[error("The server denied this action")]
    Denied,
    #[error("This action or server response is unsupported")]
    Unsupported,
    #[error("The conversation is unavailable. Refresh the chat list")]
    UnknownPeer,
    #[error("This message changed or is unavailable. Refresh the conversation")]
    Changed,
    #[error("The response could not be verified")]
    Protocol,
    #[error("The action could not be confirmed. Check the conversation")]
    Unconfirmed,
    /// A part of a long history is deleted for certain. True if the rest of it
    /// certainly is not, false if nobody knows.
    #[error("Only a part of the history is known to be deleted")]
    Partly(bool),
    #[error("Resolve pending messages before signing out")]
    Pending,
    #[error("The server could not complete this request")]
    Server,
}

/// The UI and actor see Authorized in identical FIFO order. Stamp commands
/// at submission, before the queue, so even a stalled frame or a reconnect
/// with an unchanged account and worker scope cannot rebind an old action.
struct Dispatch {
    observed: u64,
    history_seen: u64,
    command: Command,
}

pub struct Telegram {
    scope: Scope,
    commands: mpsc::Sender<Dispatch>,
    observed: u64,
    history_seen: u64,
    login: account::LoginControl,
    shown: Arc<watch::Sender<profile::Shown>>,
    reaction_view: reaction_presence::Foreground,
    moderation_view: Arc<watch::Sender<Option<moderation::Foreground>>>,
    wanted: Arc<watch::Sender<Vec<WantedPicture>>>,
    link: Arc<watch::Sender<Link>>,
    closed: sharing::Earlier,
    clock: ServerClock,
    cancelling: AtomicUsize,
    events: mpsc::Receiver<Event>,
    stop: Option<oneshot::Sender<()>>,
    worker: Option<JoinHandle<Result<(), Failure>>>,
}

impl Telegram {
    /// Acquire an exclusive slot in an unlocked Oblique vault. The worker
    /// starts disconnected. Only an explicit Connect may create a transport.
    pub fn with_profile(
        scope: Scope,
        store: Arc<oblique_store::Store>,
        credentials: Credentials,
        network: Network,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self, Failure> {
        let lease = Arc::new(vault::Lease::new(store, scope.account)?);
        Self::with_wakeup(scope, lease, credentials, network, wake)
    }

    pub fn new(
        scope: Scope,
        vault: Arc<dyn Vault>,
        credentials: Credentials,
    ) -> Result<Self, Failure> {
        Self::with_network(scope, vault, credentials, Network::default())
    }

    pub fn with_network(
        scope: Scope,
        vault: Arc<dyn Vault>,
        credentials: Credentials,
        network: Network,
    ) -> Result<Self, Failure> {
        Self::with_wakeup(scope, vault, credentials, network, Arc::new(|| {}))
    }

    /// Request an event-loop wakeup only after a result is available.
    pub fn with_wakeup(
        scope: Scope,
        vault: Arc<dyn Vault>,
        credentials: Credentials,
        network: Network,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self, Failure> {
        if !(1..=100).contains(&scope.account.0) {
            return Err(Failure::Input);
        }
        if network.socks5.is_some_and(|addr| {
            addr.port() == 0 || addr.ip().is_unspecified() || addr.ip().is_multicast()
        }) {
            return Err(Failure::Input);
        }
        let (commands, incoming) = mpsc::channel(32);
        let (outgoing, events) = mpsc::channel(64);
        let (stop, stopped) = oneshot::channel();
        let mut actor = account::Account::new(scope.account, vault, credentials, network, outgoing);
        actor.generation = Some(scope.generation);
        actor.wake = Some(wake.clone());
        let login = actor.login.clone();
        let shown = actor.shown.clone();
        let reaction_view = actor.reaction_view.clone();
        let moderation_view = actor.moderation_view.clone();
        let wanted = actor.wanted.clone();
        let link = actor.link.clone();
        let closed = actor.sharing.earlier.clone();
        let clock = actor.clock.clone();
        let worker = std::thread::Builder::new()
            .name("oblique-telegram".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                // Grammers can trace raw RPCs. Never forward those to the app logger.
                let _silent =
                    tracing::subscriber::set_default(tracing::subscriber::NoSubscriber::default());
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| Failure::Stopped)?;
                let result = runtime.block_on(async move {
                    tokio::select! {
                        biased;
                        _ = stopped => Ok(()),
                        result = actor.run(incoming) => result,
                    }
                });
                wake();
                result
            })
            .map_err(|_| Failure::Stopped)?;
        Ok(Self {
            scope,
            commands,
            observed: 0,
            history_seen: 0,
            login,
            shown,
            reaction_view,
            moderation_view,
            wanted,
            link,
            closed,
            clock,
            cancelling: AtomicUsize::new(0),
            events,
            stop: Some(stop),
            worker: Some(worker),
        })
    }

    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// The chats on the screen. Only their visits are reported from now on.
    pub fn show(&self, scope: Scope, chats: [Option<PeerId>; 2]) {
        if scope == self.scope {
            self.shown
                .send_if_modified(|shown| std::mem::replace(shown, chats) != chats);
        }
    }

    /// Only this foreground picker may inspect/change its exact ordinary row.
    /// It never makes the chat visible for unrelated worker requests.
    pub fn show_reaction(&self, scope: Scope, view: Option<ReactionView>) {
        if scope == self.scope {
            self.reaction_view.set(scope, view);
        }
    }

    pub fn show_moderation(&self, scope: Scope, view: Option<moderation::Foreground>) {
        if scope == self.scope {
            self.moderation_view
                .send_replace(view.filter(|v| v.target().scope == scope));
        }
    }
    #[cfg(feature = "lab")]
    pub fn shown_moderation(&self) -> Option<moderation::Target> {
        self.moderation_view
            .borrow()
            .as_ref()
            .map(moderation::Foreground::target)
    }
    /// The private chats which an earlier worker of this account has named in
    /// `Event::Sharing` as closed. This one says it when they are open.
    pub fn closed(&self, scope: Scope, chats: impl IntoIterator<Item = PeerId>) {
        if scope == self.scope {
            let mut closed = self.closed.lock().unwrap_or_else(PoisonError::into_inner);
            *closed = chats.into_iter().collect();
        }
    }

    /// The pictures on the screen which are not sharp yet, the most important
    /// first. The list takes the place of the last one: whatever is no longer
    /// in it is not loaded any more.
    pub fn want(&self, scope: Scope, pictures: Vec<WantedPicture>) {
        if scope == self.scope {
            self.wanted
                .send_if_modified(|wanted| std::mem::replace(wanted, pictures) != *wanted);
        }
    }

    /// Synthetic Lab observation of the foreground projection only.
    #[cfg(feature = "lab")]
    pub fn shown_reaction(&self) -> Option<(Scope, PeerId, MessageId)> {
        self.reaction_view.target()
    }

    #[cfg(feature = "lab")]
    pub fn shown(&self) -> [Option<PeerId>; 2] {
        *self.shown.borrow()
    }

    pub fn submit(&self, scope: Scope, command: Command) -> Result<(), Failure> {
        if scope != self.scope
            || matches!(&command, Command::ForumTopics { key, .. } if key.scope != self.scope)
            || matches!(&command, Command::ForumHistory { key, .. } if key.target.scope != self.scope)
        {
            return Err(Failure::Stale);
        }
        if matches!(&command, Command::SelfProfileIdentity { scope: sent } if *sent != scope)
            || matches!(&command, Command::ReadSelfProfile { current, .. } | Command::SaveSelfProfile { current, .. } if current.scope != scope)
        {
            return Err(Failure::Stale);
        }
        if matches!(&command,Command::OpenModeration {target,..} if target.scope != scope)
            || matches!(&command,Command::RemoveBasicMember {intent} if intent.target().scope != scope)
        {
            return Err(Failure::Stale);
        }
        if matches!(&command, Command::SendQuote { scope: sent, .. } if *sent != scope)
            || matches!(&command, Command::OpenPoll { scope: sent, .. } if *sent != scope)
            || matches!(&command, Command::VotePoll { view, .. } if view.scope() != scope)
            || matches!(&command, Command::PressBotCallback { intent, .. } if intent.key().scope != scope)
            || matches!(&command, Command::InspectCloudDraft { request, .. } | Command::SaveCloudDraft { request, .. } if request.current.key.scope != scope)
            || matches!(&command, Command::InspectReaction { scope: sent, .. } | Command::React { scope: sent, .. } if *sent != scope)
            || matches!(&command, Command::CreateGroup { scope: sent, .. } if *sent != scope)
            || matches!(&command, Command::CreateChannel { scope: sent, .. } if *sent != scope)
            || matches!(&command, Command::InviteToGroup { scope: sent, .. } if *sent != scope)
            || matches!(&command, Command::ReadPins { scope: sent, .. } | Command::ClosePins { scope: sent, .. } if *sent != scope)
        {
            return Err(Failure::Stale);
        }
        command.validate()?;
        let shared_key = match &command {
            Command::SharedHistory { request, .. } => Some(request.key()),
            Command::SharedHistoryOpen { jump, .. } => Some(jump.key()),
            _ => None,
        };
        if shared_key
            .is_some_and(|key| key.slot != scope.account.0 || key.generation != scope.generation)
        {
            return Err(Failure::Stale);
        }
        if matches!(&command, Command::Folders { ticket } | Command::FolderChats { ticket, .. }
            if ticket.scope() != scope)
        {
            return Err(Failure::Stale);
        }
        if self.commands.is_closed() {
            return Err(Failure::Stopped);
        }
        if matches!(command, Command::CancelLogin) {
            return self.login.cancel_with(|| {
                // The worker cannot acknowledge this cancellation until the
                // watch lock is released. Earlier Offline events (e.g. before
                // reauthorization) must not unhide a queued QR challenge.
                self.cancelling
                    .store(self.events.len() + 1, Ordering::Release);
            });
        }
        if matches!(
            command,
            Command::Connect | Command::Resume | Command::Reauthorize
        ) {
            // The next frame may come before the worker has seen the command.
            self.link.send_replace(Link::Working);
        }
        self.login.enqueue(
            &self.commands,
            Dispatch {
                observed: self.observed,
                history_seen: self.history_seen,
                command,
            },
        )
    }

    /// Whether the worker is at work on a connection by itself.
    pub fn link(&self) -> Link {
        *self.link.borrow()
    }

    /// Dates from the server need the server's time.
    pub fn clock(&self) -> ServerClock {
        self.clock.clone()
    }

    /// Check dispatch and completion against the same account generation.
    pub fn poll_scoped(&mut self, active: Scope) -> Result<Option<Event>, Failure> {
        if active != self.scope {
            return Err(Failure::Stale);
        }
        self.poll()
    }

    /// For a handle whose entire lifetime is scoped to a single active view.
    /// Shared routers should use `poll_scoped` instead.
    pub fn poll(&mut self) -> Result<Option<Event>, Failure> {
        loop {
            let event = match self.events.try_recv() {
                Ok(event) => event,
                Err(mpsc::error::TryRecvError::Empty) => return Ok(None),
                Err(mpsc::error::TryRecvError::Disconnected) => return Err(Failure::Stopped),
            };
            // A QR image or a challenge may already be in the output queue.
            let remaining = self.cancelling.get_mut();
            if *remaining > 0 {
                let queued = *remaining > 1;
                if queued {
                    *remaining -= 1;
                }
                match event {
                    Event::Auth(Auth::Login | Auth::Code | Auth::Password | Auth::Qr)
                    | Event::Qr(_) => continue,
                    Event::Auth(Auth::Offline | Auth::RestoreRejected) if queued => continue,
                    Event::Auth(Auth::Offline) => *remaining = 0,
                    _ => {}
                }
            }
            if matches!(event, Event::Auth(Auth::Authorized)) {
                self.observed = self.observed.checked_add(1).ok_or(Failure::Stopped)?;
                self.history_seen = 0;
            } else if matches!(
                event,
                Event::HistoryReset { .. }
                    | Event::ForumTopicsInvalidated(_)
                    | Event::ForumUnavailable(_)
            ) {
                self.history_seen = self.history_seen.checked_add(1).ok_or(Failure::Stopped)?;
            }
            return Ok(Some(event));
        }
    }

    /// Cancel work even if the outputs are backpressured. Join before reusing
    /// a profile. Run outside the frame loop, since vault I/O may be pending.
    pub fn shutdown(mut self) -> Result<(), Failure> {
        self.cancel();
        self.worker
            .take()
            .ok_or(Failure::Stopped)?
            .join()
            .map_err(|_| Failure::Stopped)?
    }

    fn cancel(&mut self) {
        if let Some(stop) = self.stop.take() {
            // A ready verification can reach the synchronous vault commit
            // before the worker polls its outer shutdown branch again.
            let _ = self.login.cancel();
            let _ = stop.send(());
        }
    }
}

impl Drop for Telegram {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn valid_text(text: &str) -> bool {
    text.len() <= 16_384 && !text.trim().is_empty() && text.encode_utf16().count() <= 4096
}

/// Capture only routing metadata before handing off a command. Queue rejection
/// and asynchronous RPC failure must identify the very same UI request.
#[derive(Clone, Copy)]
pub enum FailureScope {
    General,
    Action,
    Forward(u64),
    CallDecline(u64),
    ForumTopics(forum_topics::PageKey),
    ForumHistory(forum_history::PageKey),
    MessageLink(u64),
    Shot(u64),
    Download(u64),
    Poll(u64),
    BotCallback(u64, bot_callback::Key),
    CloudDraftRead(CloudDraftRequest),
    CloudDraftWrite(CloudDraftRequest),
    ReactionOpen(u64, PeerId, MessageId),
    Reaction(u64, PeerId, MessageId),
    ModerationView(u64),
    ModerationRemove(u64),
    Dialogs(bool),
    Folders(folder_projection::Ticket),
    FolderChats(folder_projection::Ticket),
    NotifyDefaults,
    Mute(u64, PeerId),
    UnreadMark(u64, PeerId),
    Removal(u64, PeerId),
    DeletionOffer(u64, PeerId),
    Deletion(u64, PeerId),
    Contacts(u64),
    Profile(PeerId, u64),
    SelfProfileIdentity,
    SelfProfileRead(u64),
    SelfProfileSave(u64),
    PeerDialog(u64),
    GroupCreation(u64),
    ChannelCreation(u64),
    GroupInvitation(u64),
    Person(u64),
    History(PeerId, u64),
    Edit(PeerId, MessageId, u64),
    Search(PeerId, u64),
    SharedHistory(u64),
    SharedHistoryOpen(u64),
    GlobalSearch(u64),
    Pins(Scope, u8, u64, PeerId),
    Answered(PeerId, u64),
    Send(PeerId, u64),
    Read(PeerId, u64, MessageId),
    ForwardLine(i64),
}

impl FailureScope {
    pub fn failed(self, error: Failure) -> Event {
        match self {
            Self::General => Event::Failed(error),
            Self::Action => Event::ActionFailed(error),
            Self::CallDecline(request) => Event::CallDeclined {
                request,
                result: Err(error),
            },
            Self::Forward(request) => Event::Forwarded {
                request,
                outcome: ForwardOutcome::NotSent(ForwardStop::Failed(error)),
            },
            Self::ReactionOpen(request, peer, id) => Event::ReactionOpened {
                request,
                peer,
                id,
                result: Err(error),
            },
            Self::Reaction(request, peer, id) => Event::Reacted {
                request,
                peer,
                id,
                result: Err(error),
            },
            Self::ModerationView(request) => Event::ModerationViewed {
                request,
                result: Err(error),
            },
            Self::ModerationRemove(request) => Event::ModerationRemoved {
                request,
                result: Err(error),
            },
            Self::Poll(request) => Event::PollViewed {
                request,
                result: Err(error),
            },
            Self::BotCallback(request, key) => Event::BotCallbackAnswered {
                request,
                key,
                result: Err(error),
            },
            Self::CloudDraftRead(request) => Event::CloudDraftRead {
                request,
                result: Err(error),
            },
            Self::CloudDraftWrite(request) => Event::CloudDraftWritten {
                request,
                result: Err(error),
            },
            Self::MessageLink(request) => Event::MessageLink {
                request,
                result: Err(error),
            },
            Self::ForumTopics(key) => Event::ForumTopics {
                key,
                result: Err(error),
            },
            Self::ForumHistory(key) => Event::ForumHistory {
                key,
                result: Err(error),
            },
            Self::Shot(request) => Event::ShotChecked {
                request,
                result: Err(error),
            },
            Self::Download(request) => Event::DownloadFailed { request, error },
            Self::History(peer, request) => Event::HistoryFailed {
                peer,
                request,
                error,
            },
            Self::Edit(peer, id, request) => Event::EditFailed {
                peer,
                id,
                request,
                error,
            },
            Self::Search(peer, request) => Event::SearchFailed {
                peer,
                request,
                error,
            },
            Self::GlobalSearch(request) => Event::GlobalSearchFailed { request, error },
            Self::Pins(scope, pane, request, peer) => Event::PinsFailed {
                scope,
                pane,
                request,
                peer,
                error,
            },
            Self::Answered(peer, request) => Event::Answered {
                request,
                peer,
                result: Err(error),
            },
            Self::SharedHistory(id) => Event::SharedHistory {
                id,
                result: Err(error),
            },
            Self::SharedHistoryOpen(id) => Event::SharedHistoryContext {
                id,
                result: Err(error),
            },
            Self::Dialogs(archived) => Event::DialogsFailed { archived, error },
            Self::Folders(ticket) => Event::Folders {
                ticket,
                result: Err(error),
                metadata: vec![],
            },
            Self::FolderChats(ticket) => Event::FolderChats {
                ticket,
                result: Err(error),
            },
            Self::NotifyDefaults => Event::NotifyDefaultsFailed(error),
            Self::Mute(request, peer) => Event::Muted {
                request,
                peer,
                result: Err(error),
            },
            Self::UnreadMark(request, peer) => Event::UnreadMarked {
                request,
                peer,
                result: Err(error),
            },
            Self::Removal(request, peer) => Event::ChatRemoved {
                request,
                peer,
                result: Err(error),
            },
            Self::DeletionOffer(request, peer) => Event::DeletionOffer {
                request,
                peer,
                result: Err(error),
            },
            Self::Deletion(request, peer) => Event::MessagesDeleted {
                request,
                peer,
                result: Err(error),
            },
            Self::Contacts(request) => Event::ContactsFailed { request, error },
            Self::Profile(peer, request) => Event::Profile {
                request,
                peer,
                result: Err(error),
            },
            Self::SelfProfileIdentity => Event::SelfProfileIdentityUnavailable,
            Self::SelfProfileRead(request) => Event::SelfProfileRead {
                request,
                result: Err(self_profile_edit::Error::Stale),
            },
            Self::SelfProfileSave(request) => Event::SelfProfileSaved {
                request,
                result: Err(self_profile_edit::Error::Uncertain),
            },
            Self::PeerDialog(request) => Event::PeerDialogFailed { request, error },
            Self::GroupCreation(request) => Event::GroupCreation {
                request,
                outcome: GroupCreation::failed(error),
            },
            Self::ChannelCreation(request) => Event::ChannelCreation {
                request,
                outcome: ChannelCreation::failed(error),
            },
            Self::GroupInvitation(request) => Event::GroupInvitation {
                request,
                outcome: GroupInvitation::failed(error),
            },
            Self::Person(request) => Event::Person {
                request,
                result: Err(error),
            },
            Self::Send(peer, request) => Event::SendFailed {
                peer,
                request,
                error,
            },
            Self::Read(peer, request, through) => Event::ReadFailed {
                peer,
                request,
                through,
                error,
            },
            Self::ForwardLine(random_id) => Event::ForwardLine {
                random_id,
                left: None,
                outcome: ForwardOutcome::NotSent(ForwardStop::Failed(error)),
            },
        }
    }
}

impl Event {
    /// The error of a request, or of the connection as a whole. The reverse of
    /// `FailureScope::failed`.
    pub fn failure(&self) -> Option<Failure> {
        match self {
            Self::Failed(error)
            | Self::ActionFailed(error)
            | Self::NotifyDefaultsFailed(error)
            | Self::DownloadFailed { error, .. }
            | Self::HistoryFailed { error, .. }
            | Self::EditFailed { error, .. }
            | Self::SearchFailed { error, .. }
            | Self::GlobalSearchFailed { error, .. }
            | Self::PinsFailed { error, .. }
            | Self::DialogsFailed { error, .. }
            | Self::ContactsFailed { error, .. }
            | Self::PeerDialogFailed { error, .. }
            | Self::SendFailed { error, .. }
            | Self::ReadFailed { error, .. }
            | Self::Forwarded {
                outcome: ForwardOutcome::NotSent(ForwardStop::Failed(error)),
                ..
            }
            | Self::ForwardLine {
                outcome: ForwardOutcome::NotSent(ForwardStop::Failed(error)),
                ..
            }
            | Self::ModerationViewed {
                result: Err(error), ..
            }
            | Self::ModerationRemoved {
                result: Err(error), ..
            }
            | Self::PollViewed {
                result: Err(error), ..
            }
            | Self::BotCallbackAnswered {
                result: Err(error), ..
            }
            | Self::CloudDraftRead {
                result: Err(error), ..
            }
            | Self::CloudDraftWritten {
                result: Err(error), ..
            }
            | Self::ForumTopics {
                result: Err(error), ..
            }
            | Self::ForumHistory {
                result: Err(error), ..
            }
            | Self::ReactionOpened {
                result: Err(error), ..
            }
            | Self::Reacted {
                result: Err(error), ..
            }
            | Self::MessageLink {
                result: Err(error), ..
            }
            | Self::ShotChecked {
                result: Err(error), ..
            }
            | Self::SharedHistory {
                result: Err(error), ..
            }
            | Self::SharedHistoryContext {
                result: Err(error), ..
            }
            | Self::Folders {
                result: Err(error), ..
            }
            | Self::FolderChats {
                result: Err(error), ..
            }
            | Self::Muted {
                result: Err(error), ..
            }
            | Self::UnreadMarked {
                result: Err(error), ..
            }
            | Self::ChatRemoved {
                result: Err(error), ..
            }
            | Self::DeletionOffer {
                result: Err(error), ..
            }
            | Self::MessagesDeleted {
                result: Err(error), ..
            }
            | Self::Profile {
                result: Err(error), ..
            }
            | Self::Person {
                result: Err(error), ..
            }
            | Self::GroupCreation {
                outcome: GroupCreation::Refused(error),
                ..
            }
            | Self::ChannelCreation {
                outcome: ChannelCreation::Refused(error),
                ..
            }
            | Self::GroupInvitation {
                outcome: GroupInvitation::Refused(error),
                ..
            } => Some(*error),
            _ => None,
        }
    }
}

impl Command {
    pub fn failure_scope(&self) -> FailureScope {
        match *self {
            Self::DeclineIncoming { request, .. } => FailureScope::CallDecline(request),
            Self::Dialogs { archived } | Self::FolderPage { archived } => {
                FailureScope::Dialogs(archived)
            }
            Self::Folders { ticket } => FailureScope::Folders(ticket),
            Self::FolderChats { ticket, .. } => FailureScope::FolderChats(ticket),
            Self::NotifyDefaults => FailureScope::NotifyDefaults,
            Self::Mute { request, peer, .. } => FailureScope::Mute(request, peer),
            Self::MarkUnread { request, peer, .. } => FailureScope::UnreadMark(request, peer),
            Self::RemoveChat { request, peer, .. } => FailureScope::Removal(request, peer),
            Self::CheckDeletion { request, peer, .. } => FailureScope::DeletionOffer(request, peer),
            Self::DeleteMessages { request, peer, .. } => FailureScope::Deletion(request, peer),
            Self::Contacts { request } => FailureScope::Contacts(request),
            Self::Profile { peer, request, .. } => FailureScope::Profile(peer, request),
            Self::SelfProfileIdentity { .. } => FailureScope::SelfProfileIdentity,
            Self::ReadSelfProfile { request, .. } => FailureScope::SelfProfileRead(request),
            Self::SaveSelfProfile { request, .. } => FailureScope::SelfProfileSave(request),
            Self::PeerDialog { request, .. } => FailureScope::PeerDialog(request),
            Self::CreateGroup { request, .. } => FailureScope::GroupCreation(request),
            Self::CreateChannel { request, .. } => FailureScope::ChannelCreation(request),
            Self::InviteToGroup { request, .. } => FailureScope::GroupInvitation(request),
            Self::Person { request, .. } => FailureScope::Person(request),
            Self::Retry(_) | Self::Abort(_) | Self::Archive { .. } | Self::PinDialog { .. } => {
                FailureScope::Action
            }
            Self::History { peer, request, .. } => FailureScope::History(peer, request),
            Self::Edit {
                peer, id, request, ..
            }
            | Self::CheckEdit {
                peer, id, request, ..
            } => FailureScope::Edit(peer, id, request),
            Self::Forward { request, .. } => FailureScope::Forward(request),
            Self::CopyMessageLink { request, .. } => FailureScope::MessageLink(request),
            Self::CheckShot { request, .. } => FailureScope::Shot(request),
            Self::Download { request, .. } => FailureScope::Download(request),
            Self::InspectReaction {
                request, peer, id, ..
            } => FailureScope::ReactionOpen(request, peer, id),
            Self::React {
                request, peer, id, ..
            } => FailureScope::Reaction(request, peer, id),
            Self::OpenModeration { request, .. } => FailureScope::ModerationView(request),
            Self::RemoveBasicMember { ref intent } => {
                FailureScope::ModerationRemove(intent.request())
            }
            Self::OpenPoll { request, .. } | Self::VotePoll { request, .. } => {
                FailureScope::Poll(request)
            }
            Self::PressBotCallback {
                request,
                ref intent,
                ..
            } => FailureScope::BotCallback(request, intent.key()),
            Self::InspectCloudDraft { request, .. } => FailureScope::CloudDraftRead(request),
            Self::SaveCloudDraft { request, .. } => FailureScope::CloudDraftWrite(request),
            Self::ForumTopics { key, .. } => FailureScope::ForumTopics(key),
            Self::ForumHistory { key, .. } => FailureScope::ForumHistory(key),
            Self::Search { peer, request, .. } | Self::SearchContext { peer, request, .. } => {
                FailureScope::Search(peer, request)
            }
            Self::SharedHistory { id, .. } => FailureScope::SharedHistory(id),
            Self::SharedHistoryOpen { id, .. } => FailureScope::SharedHistoryOpen(id),
            Self::GlobalSearch { request, .. } => FailureScope::GlobalSearch(request),
            Self::ReadPins {
                scope,
                pane,
                request,
                peer,
                ..
            }
            | Self::ClosePins {
                scope,
                pane,
                request,
                peer,
                ..
            } => FailureScope::Pins(scope, pane, request, peer),
            Self::Answered { peer, request, .. } => FailureScope::Answered(peer, request),
            Self::Send { peer, request, .. } | Self::SendQuote { peer, request, .. } => {
                FailureScope::Send(peer, request)
            }
            Self::Read {
                peer,
                request,
                through,
            } => FailureScope::Read(peer, request, through),
            Self::RetryForward(line) => FailureScope::ForwardLine(line),
            _ => FailureScope::General,
        }
    }

    fn validate(&self) -> Result<(), Failure> {
        let valid = match self {
            Self::DeclineIncoming { request, .. } => *request > 0,
            Self::RequestCode(phone) => {
                let number = phone.strip_prefix('+').unwrap_or(phone);
                (5..=15).contains(&number.len()) && number.as_bytes().iter().all(u8::is_ascii_digit)
            }
            Self::SubmitCode(code) => (1..=128).contains(&code.len()) && !code.trim().is_empty(),
            Self::PeerDialog { request, peer } => *request > 0 && peer.0 > 0,
            Self::CreateGroup {
                request,
                people,
                title,
                ..
            } => *request > 0 && group_create::valid(people, title),
            Self::CreateChannel {
                request,
                title,
                about,
                ..
            } => *request > 0 && channel_create::valid(title, about),
            Self::InviteToGroup {
                request,
                group,
                people,
                history,
                ..
            } => *request > 0 && group_invite::valid(*group, people, *history),
            Self::Person { request, ask } => *request > 0 && ask.valid(),
            Self::SubmitPassword(pass) => (1..=1024).contains(&pass.len()),
            Self::Search { query, before, .. } => {
                before.is_none_or(|id| id.0 > 0) && query.len() <= 1024 && !query.trim().is_empty()
            }
            Self::GlobalSearch {
                request,
                query,
                after,
                ..
            } => {
                *request > 0
                    && after.is_none_or(|after| after.id.0 > 0)
                    && query.len() <= GLOBAL_QUERY
                    && !query.trim().is_empty()
                    && !query.chars().any(char::is_control)
            }
            Self::ReadPins {
                scope,
                pane,
                request,
                peer,
                ..
            }
            | Self::ClosePins {
                scope,
                pane,
                request,
                peer,
                ..
            } => *pane < 2 && *request > 0 && pinned_state::actor::key(*scope, *peer).is_some(),
            Self::SearchContext { around, .. } => around.0 > 0,
            Self::ForumHistory { key, .. } => key.valid(),
            Self::ForumTopics { key, .. } => {
                forum_topics::valid_target(key.scope, key.peer)
                    && key.request != 0
                    && (key.cursor == forum_topics::TopicCursor::default()
                        || key.cursor.valid_after())
            }
            Self::SharedHistory { id, request, .. } => *id > 0 && request.offset() >= 0,
            Self::SharedHistoryOpen { id, jump, .. } => *id > 0 && jump.id() > 0,
            Self::Answered { request, peer, ids } => {
                *request > 0
                    && peer.0 != 0
                    && (1..=ANSWERED).contains(&ids.len())
                    && ids.iter().all(|id| id.0 > 0)
            }
            Self::Mute { change, .. } => change.valid(),
            Self::Folders { ticket } => ticket.request_id() > 0,
            Self::FolderChats { ticket, peers } => {
                ticket.request_id() > 0 && (1..=FOLDER_CHATS).contains(&peers.len())
            }
            Self::RemoveChat {
                request,
                peer,
                removal,
                ..
            } => {
                *request > 0
                    && match removal {
                        ChatRemoval::Leave => peer.0 < 0,
                        ChatRemoval::Delete => peer.0 > 0,
                    }
            }
            Self::Forward {
                request,
                source,
                rows,
                destination,
                ..
            } => {
                *request > 0
                    && source.0 != 0
                    && destination.0 != 0
                    && forward::valid(rows.iter().map(|r| r.id))
            }
            Self::CopyMessageLink {
                request, peer, id, ..
            } => *request > 0 && MessageLink::private(*peer, *id).is_some(),
            Self::Profile { request, peer, .. } => *request > 0 && peer.0 != 0,
            Self::SelfProfileIdentity { scope } => {
                (1..=100).contains(&scope.account.0) && scope.generation > 0
            }
            Self::ReadSelfProfile {
                request,
                current,
                owner,
                ticket,
            } => *request > 0 && current.valid() && *owner > 0 && ticket.strong_count() > 0,
            Self::SaveSelfProfile {
                request,
                current,
                owner,
                ticket,
                serial,
                edit,
            } => {
                *request > 0
                    && current.valid()
                    && *owner > 0
                    && ticket.strong_count() > 0
                    && *serial > 0
                    && edit.is_some()
            }
            // A picture of the messages shows their words only.
            Self::CheckShot { rows, request, .. } => {
                *request > 0
                    && shot::valid(rows)
                    && rows.iter().all(|row| row.text_kind == TextKind::Plain)
            }
            Self::InspectReaction {
                request, peer, id, ..
            }
            | Self::React {
                request, peer, id, ..
            } => *request > 0 && peer.0 > 0 && id.0 > 0,
            Self::OpenModeration {
                request, target, ..
            } => *request > 0 && target.valid(),
            Self::RemoveBasicMember { intent } => intent.valid(),
            Self::OpenPoll {
                request,
                owner,
                peer,
                id,
                ..
            } => *request > 0 && *owner > 0 && peer.0 != 0 && id.0 > 0,
            Self::VotePoll {
                request,
                view,
                indices,
                ..
            } => *request > 0 && view.valid_selection(indices),
            Self::PressBotCallback {
                request, intent, ..
            } => *request > 0 && intent.key().valid(),
            Self::InspectCloudDraft { request, .. } => {
                request.serial > 0
                    && request.current.key.valid()
                    && request.current.revision > 0
                    && request.current.ordinary
            }
            Self::SaveCloudDraft {
                request, upload, ..
            } => {
                request.serial > 0
                    && request.current.key.valid()
                    && request.current.revision > 0
                    && request.current.ordinary
                    && upload
                        .as_ref()
                        .is_some_and(|upload| upload.current() == request.current)
            }
            Self::SendQuote {
                scope,
                request,
                peer,
                text,
                quote,
                options,
                ticket,
                ..
            } => {
                options.check_schedule()?;
                *request > 0
                    && options.schedule_date.is_none()
                    && valid_text(text)
                    && ticket.strong_count() > 0
                    && quote.valid_for(*scope, *peer)
            }
            Self::Send {
                text,
                reply_to,
                options,
                ..
            } => {
                options.check_schedule()?;
                valid_text(text) && reply_to.is_none_or(|id| id.0 > 0)
            }
            Self::Edit {
                request,
                id,
                expected,
                text,
                ..
            } => {
                *request > 0
                    && id.0 > 0
                    && valid_text(expected)
                    && valid_text(text)
                    && text != expected
            }
            Self::CheckEdit {
                request,
                id,
                expected,
                ..
            } => *request > 0 && id.0 > 0 && valid_text(expected),
            Self::DeleteMessages { request, peer, .. } => *request > 0 && peer.0 != 0,
            Self::CheckDeletion {
                request, peer, ids, ..
            } => {
                *request > 0
                    && peer.0 != 0
                    && (1..=DELETED_AT_ONCE).contains(&ids.len())
                    && ids.iter().all(|id| id.0 > 0)
                    && ids.iter().collect::<HashSet<_>>().len() == ids.len()
            }
            Self::History {
                request, before, ..
            } => *request > 0 && before.is_none_or(|id| id.0 > 0),
            Self::Read { through, .. } => through.0 > 0,
            Self::Retry(id) | Self::Abort(id) | Self::RetryForward(id) => *id != 0,
            _ => true,
        };
        if valid { Ok(()) } else { Err(Failure::Input) }
    }
}

// Applies to rejected commands, a disconnected queue and cancelled futures too.
impl Drop for Command {
    fn drop(&mut self) {
        match self {
            Self::CheckShot { rows, .. } => {
                for row in rows {
                    row.text.zeroize();
                }
            }
            Self::RequestCode(value)
            | Self::SubmitCode(value)
            | Self::SubmitPassword(value)
            | Self::Search { query: value, .. }
            | Self::GlobalSearch { query: value, .. }
            | Self::CheckEdit {
                expected: value, ..
            }
            | Self::CreateGroup { title: value, .. }
            | Self::Send { text: value, .. }
            | Self::SendQuote { text: value, .. } => value.zeroize(),
            Self::Edit { expected, text, .. } => {
                expected.zeroize();
                text.zeroize();
            }
            Self::CreateChannel { title, about, .. } => {
                title.zeroize();
                about.zeroize();
            }
            _ => {}
        }
    }
}
