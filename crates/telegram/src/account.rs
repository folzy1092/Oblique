use std::collections::VecDeque;
use std::future::pending;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use grammers_client::tl::{Identifiable, enums as e, functions as f};
use grammers_session::Session;
use grammers_session::types::{PeerId as Id, UpdateState};
use grammers_session::updates::{MessageBoxes, PrematureEndReason, UpdateAndPeers, UpdatesLike};
use tokio::sync::{mpsc, watch};
use zeroize::Zeroizing;

use crate::actions::{self, Targets};
use crate::auth::{self, PhoneChallenge, Proof, Step};
use crate::chats::{self, Cursor};
use crate::folder_projection::{self, FolderSet};
use crate::forward::source::Known;
use crate::guest::Guests;
use crate::link::{self, Link, Repairs};
use crate::outbox::Outbox;
use crate::picture::lane::Lane;
use crate::session::{AccountSession, channel_id};
use crate::wire::{RpcFailure, Wire};
use crate::{
    AccountId, Auth, Command, Credentials, Dispatch, Event, Failure, MessageId, Network, PeerId,
    Record, Vault,
};

mod bot_callback;
mod call_decline;
mod channel_updates;
mod chat_removal;
pub(crate) mod cloud_drafts;
mod common_updates;
mod forward;
mod global_search;
mod login;
mod message_delete;
mod pins;
mod recovery;
mod self_profile_edit;
pub(crate) use login::LoginControl;

pub(crate) struct Account {
    id: AccountId,
    // Bound by the Telegram handle, never by a forum command. An unbound
    // worker must not project directory results for any generation.
    pub(crate) generation: Option<u64>,
    vault: Arc<dyn Vault>,
    credentials: Credentials,
    network: Network,
    events: mpsc::Sender<Event>,
    // Restoring a socket for the same session preserves its unresolved gap.
    common_retry: std::cell::Cell<Option<CommonRetry>>,
    pub(crate) login: LoginControl,
    pub(crate) shown: Arc<watch::Sender<crate::profile::Shown>>,
    pub(crate) reaction_view: crate::reaction_presence::Foreground,
    pub(crate) moderation_view: Arc<watch::Sender<Option<crate::moderation::Foreground>>>,
    pub(crate) wanted: Arc<watch::Sender<Vec<crate::WantedPicture>>>,
    pub(crate) link: Arc<watch::Sender<Link>>,
    pub(crate) clock: crate::ServerClock,
    pub(crate) sharing: crate::sharing::Loaded,
    faces: crate::faces::Loaded,
    sounds: crate::sounds::Loaded,
    signed: crate::signed::Loaded,
    pub(crate) wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

#[derive(Clone, Copy)]
struct CommonRetry {
    failures: u32,
    at: Instant,
}

// Reset events and commands cross two independent FIFOs. A read may
// already be on the worker side when a recovery invalidates its interval.
// The UI advances its cursor only as it consumes the reset events.
#[derive(Default)]
struct ReadBarrier {
    issued: u64,
    all: u64,
    channels: std::collections::HashMap<PeerId, u64>,
    // Topic edits invalidate forum views without invalidating generic Read.
    forum_all: u64,
    forum_channels: std::collections::HashMap<PeerId, u64>,
}

impl ReadBarrier {
    fn reset(&mut self, peer: Option<PeerId>) -> Result<(), Failure> {
        self.issued = self.issued.checked_add(1).ok_or(Failure::Stopped)?;
        if let Some(peer) = peer
            && (self.channels.len() < 40_000 || self.channels.contains_key(&peer))
        {
            self.channels.insert(peer, self.issued);
        } else {
            // At the peer budget prefer refusing pre-reset reads to forgetting
            // any outstanding invalidation. Fresh reads are still admitted.
            self.channels.clear();
            self.all = self.issued;
        }
        Ok(())
    }

    fn invalidate_forum(&mut self, peer: PeerId) -> Result<(), Failure> {
        self.issued = self.issued.checked_add(1).ok_or(Failure::Stopped)?;
        if self.forum_channels.len() < 40_000 || self.forum_channels.contains_key(&peer) {
            self.forum_channels.insert(peer, self.issued);
        } else {
            self.forum_channels.clear();
            self.forum_all = self.issued;
        }
        Ok(())
    }

    fn stale(&self, d: &Dispatch) -> bool {
        let target = match &d.command {
            Command::Read { peer, .. } | Command::SendQuote { peer, .. } => Some((*peer, false)),
            Command::InspectReaction { peer, .. } | Command::React { peer, .. } => {
                Some((*peer, false))
            }
            Command::PressBotCallback { intent, .. } => Some((intent.key().peer, false)),
            Command::InspectCloudDraft { request, .. }
            | Command::SaveCloudDraft { request, .. } => Some((request.current.key.peer, false)),
            Command::OpenModeration { target, .. } => Some((target.peer, false)),
            Command::RemoveBasicMember { intent } => Some((intent.target().peer, false)),
            Command::ForumTopics { key, .. } => Some((key.peer, true)),
            Command::ForumHistory { key, .. } => Some((key.target.peer, true)),
            Command::SharedHistory { request, .. } => Some((PeerId(request.key().peer), false)),
            Command::SharedHistoryOpen { jump, .. } => Some((PeerId(jump.key().peer), false)),
            _ => None,
        };
        target.is_some_and(|(peer, forum)| {
            d.history_seen < self.channels.get(&peer).copied().unwrap_or(self.all)
                || (forum
                    && d.history_seen
                        < self
                            .forum_channels
                            .get(&peer)
                            .copied()
                            .unwrap_or(self.forum_all))
                || d.history_seen > self.issued
        })
    }
}

struct Connected<'a> {
    account: &'a Account,
    wire: Wire,
    auth: Auth,
    replacement_owner: Option<i64>,
    verifying_login: bool,
    challenge: Option<PhoneChallenge>,
    refresh: Option<Instant>,
    outbox: Outbox,
    boxes: MessageBoxes,
    inboxes: channel_updates::Inboxes,
    cursors: [Cursor; 2],
    contacts: crate::contacts::References,
    groups: crate::groups::Loaded,
    mutes: crate::mute::Loaded,
    notify_defaults: crate::notify_defaults::Loaded,
    unread_marks: crate::unread_mark::Loaded,
    folder_metadata: crate::folder_projection::MetadataCache,
    folder_references: crate::folder_projection::References,
    folders_requested: bool,
    premium: bool,
    /// Commands which nobody waits for, held back for those of the user.
    later: VecDeque<Dispatch>,
    typing: crate::typing::Ingress,
    presence: crate::profile::Loaded,
    self_profile_editor: self_profile_edit::Editor,
    cloud_draft_sequence: cloud_drafts::Sequence,
    bot_callback_sequence: crate::bot_callback::Sequence,
    reactions: crate::reaction_counts::Watches,
    poll_watch: Option<(i64, std::sync::Weak<()>)>,
    pins: [Option<pins::ActivePins>; 2],
    pins_pending: [Option<pins::PinIntent>; 2],
    pins_serial: [Option<(crate::Scope, u64)>; 2],
    restrictions: chats::PrivateRestrictions,
    calls: crate::calls::Monitor,
    targets: Targets,
    deletions: message_delete::Deletions,
    reads: ReadBarrier,
    last_sync: tokio::time::Instant,
    dirty: bool,
    next_difference: Instant,
    recovery: recovery::Recovery,
}

/// A wait is still owed after the connection is gone.
impl Drop for Connected<'_> {
    fn drop(&mut self) {
        self.late_waits();
    }
}

enum Input {
    Command(Command),
    Stale(crate::FailureScope),
    Update(Box<UpdatesLike>),
    /// Other chats are on the screen now.
    Shown,
    /// Time to read the full record of this person.
    Record(PeerId),
    PinsReady,
    Deadline,
}

impl Account {
    pub(crate) fn new(
        id: AccountId,
        vault: Arc<dyn Vault>,
        credentials: Credentials,
        network: Network,
        events: mpsc::Sender<Event>,
    ) -> Self {
        Self {
            id,
            generation: None,
            vault,
            credentials,
            network,
            events,
            common_retry: Default::default(),
            login: LoginControl::new(),
            shown: Default::default(),
            reaction_view: Default::default(),
            moderation_view: Default::default(),
            wanted: Default::default(),
            link: Default::default(),
            clock: Default::default(),
            sharing: Default::default(),
            faces: Default::default(),
            sounds: Default::default(),
            signed: Default::default(),
            wake: None,
        }
    }

    async fn emit(&self, event: Event) -> Result<(), Failure> {
        self.events
            .send(event)
            .await
            .map_err(|_| Failure::Stopped)?;
        self.notify();
        Ok(())
    }

    fn notify(&self) {
        if let Some(wake) = &self.wake {
            wake();
        }
    }

    fn tell(&self, link: Link) {
        if self
            .link
            .send_if_modified(|told| std::mem::replace(told, link) != link)
        {
            self.notify();
        }
    }

    async fn connect(
        &self,
        start_transport: impl FnOnce(Arc<AccountSession>, i32, Network) -> Wire,
    ) -> Result<Connected<'_>, Failure> {
        self.open(false, start_transport).await
    }

    async fn open(
        &self,
        reauthorize: bool,
        start_transport: impl FnOnce(Arc<AccountSession>, i32, Network) -> Wire,
    ) -> Result<Connected<'_>, Failure> {
        let session = Arc::new(AccountSession::open(
            self.vault.as_ref(),
            self.id,
            self.credentials.id,
        )?);
        let owner = session.owner()?;
        // Starting the sender pool can open a connection immediately. Check
        // every local prerequisite before constructing even an idle pool.
        if !self.vault.verify_owner(self.id, owner)? {
            return Err(Failure::Identity);
        }
        if owner.is_some() && session.updates_state().await?.pts <= 0 {
            return Err(crate::VaultError::Corrupt.into());
        }
        let mut outbox = Outbox::open(self.vault.clone(), self.id)?;
        outbox.bind(owner)?;
        outbox.check_wait()?;
        let session = if reauthorize {
            if owner.is_none() {
                return Err(Failure::State);
            }
            drop(session);
            Arc::new(AccountSession::fresh(self.id, self.credentials.id))
        } else {
            session
        };
        session.protect_pending(outbox.peers())?;
        let wire = start_transport(session, self.credentials.id, self.network);
        let mut connection = Connected::new(self, wire, outbox);
        if owner.is_some() && !reauthorize {
            connection.restore().await?;
        } else {
            connection.replacement_owner = owner;
            self.login.begin();
            connection.transition(Auth::Login).await?;
        }
        Ok(connection)
    }

    pub(crate) async fn run(self, commands: mpsc::Receiver<Dispatch>) -> Result<(), Failure> {
        self.run_with_transport(commands, Wire::open).await
    }

    /// The caller/test harness must hold a pointer to the worker, not a
    /// second inline copy of its largest transport/command suspension state.
    fn run_with_transport(
        self,
        commands: mpsc::Receiver<Dispatch>,
        start: impl FnMut(Arc<AccountSession>, i32, Network) -> Wire,
    ) -> impl Future<Output = Result<(), Failure>> {
        Box::pin(self.run_transport_loop(commands, start))
    }

    async fn run_transport_loop(
        self,
        mut commands: mpsc::Receiver<Dispatch>,
        mut start: impl FnMut(Arc<AccountSession>, i32, Network) -> Wire,
    ) -> Result<(), Failure> {
        let mut live: Option<Connected<'_>> = None;
        let mut rejected = false;
        let mut refused = false;
        let mut repairs = Repairs::default();
        let mut left = None;
        let mut reconnect = None;
        let mut restore_wait: Option<Instant> = None;
        let mut attempts = 0u32;
        // Connections in a row which have broken soon.
        let mut broken = 0u32;
        let mut issued = 0u64;
        // The window was told that the connection comes back by itself.
        let mut repairing = false;
        let guests = Rc::new(Guests::new(self.vault.clone()));
        let (events, wake) = (self.events.clone(), self.wake.clone());
        let mut lane = Lane::new(&self.wanted, events, wake, guests.clone());
        self.emit(Event::Auth(Auth::Offline)).await?;
        loop {
            // Let the outer biased shutdown branch preempt queued commands.
            tokio::task::yield_now().await;
            self.tell(match &live {
                Some(_) => Link::Working,
                None => Link::offline(reconnect, restore_wait, left, refused),
            });
            let was_authorized = live.as_ref().is_some_and(|c| c.auth == Auth::Authorized);
            let online = live.as_ref().filter(|_| was_authorized);
            let courier = online.map(|c| c.wire.courier());
            lane.attach(courier.clone());
            guests.attach(courier);
            if let Some(c) = online {
                c.wire.share_waits(&crate::picture::lane::METHODS);
                c.wire.share_waits(&guests.waits());
            }
            let mut due = false;
            let input = match live.as_mut() {
                Some(c) if c.auth != Auth::Authorized => {
                    self.login
                        .interruptible(c.next(&mut commands, issued))
                        .await
                }
                Some(connection) => lane.beside(connection.next(&mut commands, issued)).await,
                None => tokio::select! {
                    // A queued disconnect takes precedence over a due timer.
                    biased;
                    command = commands.recv() => command.map(|d| Input::Command(d.command)).ok_or(Failure::Stopped),
                    _ = wait_until(reconnect) => {
                        due = true;
                        Ok(Input::Command(Command::Resume))
                    },
                },
            };
            let scope = match &input {
                Ok(Input::Command(command)) => command.failure_scope(),
                _ => crate::FailureScope::General,
            };
            let background = matches!(input, Ok(Input::Deadline | Input::Update(_)));
            let authorized_command = was_authorized && matches!(input, Ok(Input::Command(_)));
            let mut in_flight = false;
            let mut restoring = false;
            let result = match input {
                Ok(Input::Command(command @ (Command::Connect | Command::Resume)))
                    if live.is_none() =>
                {
                    // A manual Connect cannot shorten a live server wait by
                    // reopening the outbox after a wall-clock correction.
                    if let Some(until) = restore_wait {
                        let left = until.saturating_duration_since(Instant::now());
                        if !left.is_zero() {
                            let seconds = left.as_secs() + u64::from(left.subsec_nanos() != 0);
                            let wait = Failure::FloodWait(seconds.try_into().unwrap_or(u32::MAX));
                            self.emit(scope.failed(wait)).await?;
                            continue;
                        }
                        restore_wait = None;
                    }
                    restoring = reconnect.take().is_some() || matches!(command, Command::Resume);
                    refused = false;
                    if !due {
                        repairs = Repairs::default();
                    }
                    self.tell(Link::Working);
                    if std::mem::take(&mut rejected) {
                        self.emit(Event::Auth(Auth::Offline)).await?;
                    }
                    match Box::pin(self.connect(&mut start)).await {
                        Ok(connection) => {
                            live = Some(connection);
                            Ok(())
                        }
                        Err(Failure::Revoked) => {
                            rejected = true;
                            repairing = false;
                            self.emit(Event::Auth(Auth::RestoreRejected)).await?;
                            Err(Failure::Revoked)
                        }
                        Err(err) => Err(err),
                    }
                }
                Ok(Input::Command(Command::Reauthorize)) if live.is_none() && rejected => {
                    rejected = false;
                    refused = false;
                    repairing = false;
                    attempts = 0;
                    repairs = Repairs::default();
                    reconnect = None;
                    self.tell(Link::Working);
                    self.emit(Event::Auth(Auth::Offline)).await?;
                    match Box::pin(self.open(true, &mut start)).await {
                        Ok(connection) => {
                            live = Some(connection);
                            Ok(())
                        }
                        Err(err) => Err(err),
                    }
                }
                Ok(Input::Command(Command::Reauthorize)) => Err(Failure::State),
                Ok(Input::Command(Command::Disconnect)) if self.login.finish().is_ok() => {
                    rejected = false;
                    refused = false;
                    repairing = false;
                    reconnect = None;
                    attempts = 0;
                    repairs = Repairs::default();
                    let result = if let Some(mut connection) = live.take() {
                        connection.flush().await
                    } else {
                        Ok(())
                    };
                    self.tell(Link::Idle);
                    self.emit(Event::Auth(Auth::Offline)).await?;
                    result
                }
                Ok(Input::Command(Command::Logout))
                    if live.as_ref().is_some_and(|c| c.auth == Auth::Authorized) =>
                {
                    if live
                        .as_ref()
                        .is_some_and(|c| !c.outbox.pending().is_empty())
                    {
                        Err(Failure::Pending)
                    } else if let Some(connection) = live.as_mut() {
                        // A picture on its way would hold its data centre. If
                        // home demands a wait, the next round goes on.
                        lane.attach(None);
                        let result = connection.logout(&guests).await;
                        if matches!(result, Err(Failure::FloodWait(_))) {
                            // One can be half open, and without a picture
                            // nobody would close it.
                            guests.attach(None);
                        } else {
                            live = None;
                            self.tell(Link::Idle);
                            self.emit(Event::Auth(Auth::Offline)).await?;
                        }
                        result
                    } else {
                        Err(Failure::State)
                    }
                }
                // Whatever a request holds is boxed. Unoptimised code copies the
                // future of this loop from frame to frame.
                Ok(input) => match live.as_mut() {
                    Some(c) if c.auth != Auth::Authorized => {
                        in_flight = matches!(
                            input,
                            Input::Command(
                                Command::LoginQr
                                    | Command::RequestCode(_)
                                    | Command::SubmitCode(_)
                                    | Command::SubmitPassword(_)
                            )
                        ) || c.auth == Auth::Qr;
                        // Both generic racing helpers otherwise keep the entire
                        // process future inline while polling their other branch.
                        self.login.interruptible(Box::pin(c.process(input))).await
                    }
                    Some(c) => lane.beside(Box::pin(c.process(input))).await,
                    None => {
                        // This was rejected locally, without a connection
                        // attempt. Keep the existing retry deadline.
                        self.emit(scope.failed(Failure::Offline)).await?;
                        continue;
                    }
                },
                Err(Failure::Stopped) => return Ok(()),
                Err(err) => Err(err),
            };
            // Successful restore and successful login both publish exactly
            // one Authorized before processing the next queued command.
            if !was_authorized && live.as_ref().is_some_and(|c| c.auth == Auth::Authorized) {
                issued = issued.checked_add(1).ok_or(Failure::Stopped)?;
                repairing = false;
                repairs.online(Instant::now());
            }
            if self.login.cancelled()
                && let Some(connection) = live.take()
            {
                let response = result.err();
                let wait = self
                    .cancel_login(connection, &mut commands, in_flight, response)
                    .await?;
                restore_wait = wait.and_then(wait_over).or(restore_wait);
                attempts = 0;
                reconnect = None;
                repairing = false;
                continue;
            }
            if let Err(failure) = result {
                if failure == Failure::Stopped {
                    return Err(failure);
                }
                let authorized = live.as_ref().is_some_and(|c| c.auth == Auth::Authorized);
                let unconfirmed = live.as_ref().is_some_and(|c| c.verifying_login);
                if let Some(connection) = live.as_mut() {
                    // Login, restore and legacy waits are intentionally stricter.
                    // Authorized RPCs have already recorded a scoped deadline.
                    if let Failure::FloodWait(seconds) = failure
                        && !authorized
                    {
                        // As after a refused start: the disk may not keep it.
                        let _ = connection.outbox.defer(seconds);
                        restore_wait = wait_over(seconds);
                    } else if failure == Failure::Expired && !unconfirmed {
                        connection.transition(Auth::Login).await?;
                    }
                }
                // A single edit RPC deadline says nothing about whether the
                // write landed. Keep the editor until the user can check it.
                // An actual disconnect or session error still revokes it.
                let edit_timeout = authorized
                    && matches!(scope, crate::FailureScope::Edit(..))
                    && failure == Failure::Timeout;
                // An RPC error reply for one request is not a broken socket.
                // Keep the scoped failure (and any already staged intent).
                // Restore, sign-in and background failures retain their policy.
                let command_refused =
                    authorized_command && authorized && !unconfirmed && failure == Failure::Server;
                let transient = !edit_timeout
                    && !command_refused
                    && matches!(
                        failure,
                        Failure::Offline | Failure::Timeout | Failure::Proxy | Failure::Server
                    );
                // Telegram may already have accepted a new sign-in. Even a
                // normally retryable error cannot reuse the old challenge.
                let fatal = unconfirmed
                    || background
                    || transient
                    || matches!(
                        failure,
                        Failure::Identity
                            | Failure::Protocol
                            | Failure::Vault(_)
                            | Failure::Revoked
                            | Failure::ConflictingSession
                            | Failure::Credentials
                    );
                let lost = fatal && self.login.finish().is_ok() && live.take().is_some();
                refused |= live.is_none() && link::hopeless(failure);
                if live.is_none() {
                    // An answer alone proves little. A connection which breaks
                    // right after it must not be repeated at full speed.
                    // The attempts of an outage before it say nothing here.
                    match repairs.offline(Instant::now()) {
                        Some(held) if held >= link::HELD => (attempts, broken) = (0, 1),
                        Some(_) => (attempts, broken) = (broken, broken.saturating_add(1)),
                        None => (),
                    }
                    left = None;
                }
                // Only a previously authorized session can have a pending
                // reconnect. Restore has already persisted the server wait.
                // Keep it separate from the capped transport backoff.
                if live.is_none()
                    && let Failure::FloodWait(seconds) = failure
                {
                    let due = wait_over(seconds).ok_or(Failure::Protocol)?;
                    restore_wait = Some(due);
                    if restoring {
                        reconnect = Some(due);
                    }
                } else if transient && !unconfirmed && (authorized || restoring || attempts > 0) {
                    reconnect = Some(Instant::now() + reconnect_delay(attempts));
                    attempts = attempts.saturating_add(1);
                } else if !transient {
                    attempts = 0;
                    if link::repairable(failure)
                        && (lost && authorized || restoring)
                        && let Some((pause, tries)) = repairs.next()
                    {
                        reconnect = Some(Instant::now() + pause);
                        left = Some(tries);
                    }
                }
                if live.is_none() {
                    // The window learns what follows together with the failure.
                    self.tell(Link::offline(reconnect, restore_wait, left, refused));
                }
                if lost && authorized && reconnect.is_some() {
                    repairing = true;
                    self.emit(Event::Repairing).await?;
                } else if lost || repairing && live.is_none() && reconnect.is_none() {
                    // Nothing more happens by itself.
                    repairing = false;
                    self.emit(Event::Auth(Auth::Offline)).await?;
                }
                if unconfirmed {
                    self.emit(Event::LoginFailed(failure)).await?;
                } else {
                    self.emit(scope.failed(failure)).await?;
                }
            }
        }
    }
}

/// When a wait which Telegram has demanded ends.
fn wait_over(seconds: u32) -> Option<Instant> {
    Instant::now().checked_add(Duration::from_secs(u64::from(seconds.max(1))))
}

// Keep recovery alive through long outages. Cap the interval, not the
// number of attempts. Manual disconnect cancels the outstanding timer.
fn reconnect_delay(attempts: u32) -> Duration {
    let seconds = (1_u64 << attempts.min(6)).min(59);
    let jitter = getrandom::u32().unwrap_or_default() % 1000;
    Duration::from_secs(seconds) + Duration::from_millis(jitter.into())
}

async fn wait_until(deadline: Option<Instant>) {
    match deadline {
        Some(time) => tokio::time::sleep_until(time.into()).await,
        None => pending::<()>().await,
    }
}

/// These are read by themselves, so the commands of the user go first.
fn unasked(command: &Command) -> bool {
    matches!(
        command,
        Command::Folders { .. }
            | Command::FolderChats { .. }
            | Command::FolderPage { .. }
            | Command::Answered { .. }
    )
}

/// The trouble of a request which nobody has asked for. It must not take the
/// account offline: a later command finds a dead connection.
fn passing(error: Failure) -> bool {
    matches!(
        error,
        Failure::Server
            | Failure::Timeout
            | Failure::Protocol
            | Failure::Unsupported
            | Failure::Offline
            | Failure::Proxy
    )
}

impl<'a> Connected<'a> {
    fn new(account: &'a Account, mut wire: Wire, outbox: Outbox) -> Self {
        wire.limits = outbox.limits().clone();
        account.sharing.invalidate_search_freshness();
        Self {
            account,
            wire,
            auth: Auth::Offline,
            replacement_owner: None,
            verifying_login: false,
            challenge: None,
            refresh: None,
            outbox,
            boxes: MessageBoxes::new(),
            inboxes: Default::default(),
            cursors: Default::default(),
            contacts: Default::default(),
            groups: Default::default(),
            mutes: crate::mute::Loaded::new(account.clock.clone()),
            notify_defaults: Default::default(),
            unread_marks: Default::default(),
            folder_metadata: Default::default(),
            folder_references: Default::default(),
            folders_requested: false,
            premium: false,
            later: Default::default(),
            typing: Default::default(),
            presence: crate::profile::Loaded::new(&account.shown),
            self_profile_editor: Default::default(),
            cloud_draft_sequence: Default::default(),
            bot_callback_sequence: Default::default(),
            reactions: Default::default(),
            poll_watch: None,
            pins: Default::default(),
            pins_pending: Default::default(),
            pins_serial: Default::default(),
            restrictions: Default::default(),
            calls: Default::default(),
            targets: Targets::default(),
            deletions: Default::default(),
            reads: ReadBarrier::default(),
            last_sync: tokio::time::Instant::now(),
            dirty: false,
            next_difference: Instant::now(),
            recovery: Default::default(),
        }
    }

    fn common_ready_at(&self) -> Option<Instant> {
        self.wire
            .limits
            .ready_at(f::updates::GetDifference::CONSTRUCTOR_ID)
            .max(self.account.common_retry.get().map(|retry| retry.at))
    }

    fn difference_deadline(&mut self) -> Instant {
        // Grammers 0.12 can return its ordinary idle deadline even when
        // restore or a socket gap has already made a request available.
        let gap = self.recovery.promote(&mut self.boxes, Instant::now());
        let idle = self.boxes.check_deadlines();
        let now = Instant::now();
        self.recovery.defer_early(&mut self.boxes, now);
        let due = |method| self.wire.limits.ready_at(method).unwrap_or(now).max(now);
        let common = self
            .boxes
            .get_difference()
            .map(|_| self.common_ready_at().unwrap_or(now).max(now));
        let channel = self
            .boxes
            .get_channel_difference()
            .map(|_| due(f::updates::GetChannelDifference::CONSTRUCTOR_ID));
        common
            .into_iter()
            .chain(channel)
            .chain(gap)
            .chain((common.is_none() && channel.is_none() && idle > now).then_some(idle))
            .min()
            .unwrap_or(idle)
            .max(self.next_difference)
    }

    async fn next(
        &mut self,
        commands: &mut mpsc::Receiver<Dispatch>,
        issued: u64,
    ) -> Result<Input, Failure> {
        let deadline = if self.auth == Auth::Authorized {
            let due = self.difference_deadline();
            Some(if self.dirty {
                due.min((self.last_sync + Duration::from_secs(3)).into())
            } else {
                due
            })
        } else {
            self.refresh
        };
        let pin_deadline = self.pins_ready_at();
        let record = self.unread_record().filter(|_| commands.is_empty());
        let record = async {
            wait_until(record.map(|(_, at)| at)).await;
            record.map(|(peer, _)| peer)
        };
        let later = &mut self.later;
        let command = async {
            loop {
                if commands.is_empty()
                    && let Some(d) = later.pop_front()
                {
                    return Some(d);
                }
                match commands.recv().await {
                    Some(d) if unasked(&d.command) && !commands.is_empty() => later.push_back(d),
                    d => return d,
                }
            }
        };
        tokio::select! {
            command = command => command.map(|d| {
                // Disconnect is always allowed, including while restore is
                // finishing. A stale Logout must never revoke a newer login.
                if self.auth == Auth::Authorized
                    && (d.observed != issued || self.reads.stale(&d))
                    && !matches!(d.command, Command::Disconnect) {
                    Input::Stale(d.command.failure_scope())
                } else {
                    Input::Command(d.command)
                }
            }).ok_or(Failure::Stopped),
            received = self.wire.next() => received.map(|x| Input::Update(Box::new(x))),
            Ok(()) = self.presence.shown.changed() => Ok(Input::Shown),
            Some(peer) = record => Ok(Input::Record(peer)),
            _ = wait_until(pin_deadline) => Ok(Input::PinsReady),
            _ = wait_until(deadline) => Ok(Input::Deadline),
        }
    }

    async fn transition(&mut self, state: Auth) -> Result<(), Failure> {
        if state != Auth::Authorized {
            self.pins = Default::default();
            self.pins_pending = Default::default();
            self.pins_serial = Default::default();
            self.reads = ReadBarrier::default();
            self.targets = Targets::default();
            self.deletions = Default::default();
            self.cursors = Default::default();
            self.contacts = Default::default();
            self.groups = Default::default();
            self.mutes = crate::mute::Loaded::new(self.account.clock.clone());
            self.notify_defaults = Default::default();
            self.unread_marks = Default::default();
            self.folder_metadata = Default::default();
            self.folder_references = Default::default();
            self.folders_requested = false;
            self.later = Default::default();
            self.typing = Default::default();
            self.presence = crate::profile::Loaded::new(&self.account.shown);
            self.self_profile_editor.clear();
            self.cloud_draft_sequence.retire(None);
            self.reactions = Default::default();
            self.restrictions = Default::default();
            self.calls = Default::default();
        }
        if state == Auth::Login {
            // Another person can sign in now.
            self.account.sharing.clear();
            self.account.faces.clear();
            self.account.sounds.clear();
            self.account.signed.clear();
        }
        if state != Auth::Code {
            self.challenge = None;
        }
        if state != Auth::Qr {
            self.refresh = None;
        }
        self.auth = state;
        self.account.emit(Event::Auth(state)).await
    }

    async fn restore(&mut self) -> Result<(), Failure> {
        let result = self.authorize(Proof::Restore).await;
        if let Err(Failure::FloodWait(seconds)) = result {
            // The worker keeps this wait even if the disk cannot. A failure
            // of the storage would be tried again after a few seconds.
            let _ = self.outbox.defer(seconds);
        }
        result
    }

    async fn authorize(&mut self, proof: Proof) -> Result<(), Failure> {
        self.account.sharing.invalidate_search_freshness();
        self.verifying_login = !matches!(proof, Proof::Restore);
        self.account.login.check()?;
        let (owner, premium) = auth::verify(&self.wire, proof, &self.account.login).await?;
        self.premium = premium;
        if self
            .replacement_owner
            .is_some_and(|previous| previous != owner)
        {
            return Err(Failure::Identity);
        }
        let state = self.wire.session.updates_state().await?;
        if state.pts <= 0 {
            return Err(Failure::Protocol);
        }
        self.outbox.bind(Some(owner))?;
        self.account.login.finish()?;
        self.wire
            .session
            .publish(self.account.vault.as_ref(), owner)?;
        if self.verifying_login {
            // A new login starts from its own getState cursor. Only the local
            // retry belongs to the old gap. Server waits still apply.
            self.account.common_retry.set(None);
            self.mutes.observe_server(state.date, Instant::now());
        }
        self.verifying_login = false;
        self.recovery = Default::default();
        self.boxes = MessageBoxes::load(state);
        self.transition(Auth::Authorized).await?;
        for item in self.outbox.pending() {
            self.account.emit(item.pending(None)).await?;
        }
        Ok(())
    }

    async fn advance(&mut self, step: Step) -> Result<(), Failure> {
        self.account.login.check()?;
        match step {
            Step::Accepted(owner) => self.authorize(Proof::SignedIn(owner)).await,
            Step::Password => self.transition(Auth::Password).await,
            Step::Code(challenge) => {
                self.challenge = Some(challenge);
                self.transition(Auth::Code).await
            }
            Step::Qr(image) => {
                if image.expired() {
                    return Err(Failure::Expired);
                }
                self.refresh = Some(image.deadline.max(Instant::now() + Duration::from_secs(1)));
                self.transition(Auth::Qr).await?;
                self.account.emit(Event::Qr(image)).await
            }
        }
    }

    async fn process(&mut self, input: Input) -> Result<(), Failure> {
        self.late_waits();
        match input {
            Input::Command(cmd) => self.command(cmd).await,
            Input::Stale(scope) => {
                // Only scoped receipts identify a particular old request.
                // A generic error could dismiss an unrelated new dialog.
                match scope {
                    crate::FailureScope::Send(..)
                    | crate::FailureScope::CallDecline(..)
                    | crate::FailureScope::Forward(..)
                    | crate::FailureScope::MessageLink(..)
                    | crate::FailureScope::Shot(..)
                    | crate::FailureScope::Download(..)
                    | crate::FailureScope::Poll(..)
                    | crate::FailureScope::BotCallback(..)
                    | crate::FailureScope::CloudDraftRead(..)
                    | crate::FailureScope::CloudDraftWrite(..)
                    | crate::FailureScope::ModerationView(..)
                    | crate::FailureScope::ModerationRemove(..)
                    | crate::FailureScope::ForumTopics(..)
                    | crate::FailureScope::ForumHistory(..)
                    | crate::FailureScope::ReactionOpen(..)
                    | crate::FailureScope::Reaction(..)
                    | crate::FailureScope::Read(..)
                    | crate::FailureScope::Edit(..)
                    | crate::FailureScope::History(..)
                    | crate::FailureScope::Contacts(..)
                    | crate::FailureScope::Profile(..)
                    | crate::FailureScope::SelfProfileIdentity
                    | crate::FailureScope::SelfProfileRead(..)
                    | crate::FailureScope::SelfProfileSave(..)
                    | crate::FailureScope::Mute(..)
                    | crate::FailureScope::UnreadMark(..)
                    | crate::FailureScope::Removal(..)
                    | crate::FailureScope::DeletionOffer(..)
                    | crate::FailureScope::Deletion(..)
                    | crate::FailureScope::PeerDialog(..)
                    | crate::FailureScope::GroupCreation(..)
                    | crate::FailureScope::ChannelCreation(..)
                    | crate::FailureScope::GroupInvitation(..)
                    | crate::FailureScope::Person(..)
                    | crate::FailureScope::Search(..)
                    | crate::FailureScope::SharedHistory(..)
                    | crate::FailureScope::SharedHistoryOpen(..)
                    | crate::FailureScope::GlobalSearch(..)
                    | crate::FailureScope::Pins(..)
                    | crate::FailureScope::Answered(..)
                    | crate::FailureScope::Folders(..)
                    | crate::FailureScope::FolderChats(..) => {
                        self.account.emit(scope.failed(Failure::Stale)).await
                    }
                    _ => Ok(()),
                }
            }
            Input::Update(update) if self.auth == Auth::Authorized => {
                self.presence.live = self.presence.arrived(&update);
                let done = self.update(update).await;
                self.presence.live = None;
                done
            }
            Input::Update(update) if self.auth == Auth::Qr && auth::refresh_requested(&update) => {
                self.renew_qr().await
            }
            Input::Update(_) => Ok(()),
            Input::Shown => {
                // A modal hides history but not its own explicitly opened row.
                self.reactions.revoke_unless(&self.account.reaction_view);
                match self.presence.unseen() {
                    Some(event) => self.account.emit(event).await,
                    None => Ok(()),
                }
            }
            Input::Record(peer) => self.record(peer).await,
            Input::PinsReady => Box::pin(self.resume_pins()).await,
            Input::Deadline if self.auth == Auth::Qr => self.renew_qr().await,
            Input::Deadline => self.sync().await,
        }
    }

    /// Whether an open private chat may be copied stands only in the full
    /// record of the person, and nobody has read that yet.
    fn unread_record(&self) -> Option<(PeerId, Instant)> {
        if self.auth != Auth::Authorized || self.outbox.check_wait().is_err() {
            return None;
        }
        let owner = self.wire.session.owner().ok()?;
        let known = |peer: PeerId| Some(peer.0) == owner || self.account.sharing.knows(peer);
        self.presence.unread(known)
    }

    /// As the reference does with every chat which is opened. Nobody has asked
    /// for it, so a refusal is not told.
    async fn record(&mut self, peer: PeerId) -> Result<(), Failure> {
        self.presence.asked.insert(peer);
        let open = Arc::new(());
        let ticket = Arc::downgrade(&open);
        let read = crate::profile::read(&self.wire, peer, 0, &ticket);
        let read = tokio::time::timeout(crate::profile::QUIET_LIMIT, read).await;
        let answer = read.unwrap_or(Err(Failure::Timeout));
        self.visits().await?;
        match answer {
            Err(Failure::FloodWait(seconds)) => {
                // The limit in memory holds anyway.
                let _ = self.scoped_wait(seconds, None);
                Ok(())
            }
            Err(Failure::UnknownPeer | Failure::Denied) => Ok(()),
            Err(error) if !passing(error) => Err(error),
            _ => Ok(()),
        }
    }

    /// Boxed here to keep the futures of its two callers small.
    fn update(
        &mut self,
        update: Box<UpdatesLike>,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<(), Failure>> + '_>> {
        Box::pin(self.receive(update))
    }

    async fn receive(&mut self, mut update: Box<UpdatesLike>) -> Result<(), Failure> {
        // Stamp live activity before sorting, caching or waiting for the UI.
        let now = Instant::now();
        let wall = SystemTime::now();
        let observed = self.typing.observed(&update, now, wall);
        let stamp = self.mutes.stamp(wall, now).live(&update);
        self.targets.names.arrived(&update);
        if self.targets.names.strange(&update) {
            *update = UpdatesLike::Updates(e::Updates::TooLong);
        }
        chats::check_socket_update(&update, &mut self.restrictions)?;
        channel_updates::socket(&self.boxes, &mut update, &mut self.inboxes)?;
        let batch = self.recovery.process(&mut self.boxes, *update)?;
        if self.search_sync_uncertain() {
            self.cloud_draft_recovery().await?;
        }
        self.pins_sync_barrier().await?;
        if let Some(batch) = batch {
            self.batch(batch, observed, stamp, None, Default::default())
                .await?;
        }
        Ok(())
    }

    async fn renew_qr(&mut self) -> Result<(), Failure> {
        self.outbox.check_wait()?;
        let step = auth::qr(&self.wire, &self.account.credentials, &self.account.login).await?;
        self.advance(step).await
    }

    fn scoped_wait(&mut self, seconds: u32, destination: Option<PeerId>) -> Result<(), Failure> {
        match self.wire.take_wait(destination) {
            Some((method, peer)) => self.defer_rpc(method, peer, seconds),
            None => Ok(()),
        }
    }

    /// Nobody waits for these answers any more, so a full disk must not take
    /// the account offline here. The limit in memory holds anyway.
    fn late_waits(&mut self) {
        while let Some((method, seconds)) = self.wire.late_wait() {
            if seconds > 0 {
                let _ = self.defer_rpc(method, None, seconds);
            }
        }
    }

    fn defer_rpc(
        &mut self,
        method: u32,
        peer: Option<PeerId>,
        seconds: u32,
    ) -> Result<(), Failure> {
        let persisted = self.outbox.defer_rpc(method, peer, seconds);
        self.wire.limits = self.outbox.limits().clone();
        persisted
    }

    fn reaction_current(
        &self,
        scope: crate::Scope,
        peer: PeerId,
        id: MessageId,
        ticket: &std::sync::Weak<()>,
    ) -> bool {
        self.auth == Auth::Authorized
            && scope.account == self.account.id
            && ticket.strong_count() > 0
            && !self.search_sync_uncertain()
            && self.wire.mutation_clear()
            && self.account.moderation_view.borrow().is_none()
            && self.account.reaction_view.admits(scope, peer, id, ticket)
            && self.account.sharing.search_allowed(peer)
            && self.typing.allows(peer.0)
            && !self
                .restrictions
                .get(&(peer.0, id.0))
                .is_some_and(|(_, r)| r.any())
            && self.reactions.target(peer, id)
    }

    async fn command(&mut self, command: Command) -> Result<(), Failure> {
        command.validate()?;
        if !matches!(command, Command::Abort(_)) {
            self.outbox.check_wait()?;
        }
        if self.auth != Auth::Authorized {
            return Box::pin(self.execute(command)).await;
        }
        // Reject locally before staging a new draft or resolving a forward.
        let send = f::messages::SendMessage::CONSTRUCTOR_ID;
        let outbound = match &command {
            Command::Send { peer, .. } | Command::SendQuote { peer, .. } => Some((send, *peer)),
            Command::Retry(id) | Command::RetryForward(id) => {
                let item = self.outbox.lookup(*id);
                item.map(|item| (item.method(), item.peer))
            }
            Command::RemoveBasicMember { intent } => Some((
                f::messages::DeleteChatUser::CONSTRUCTOR_ID,
                intent.target().peer,
            )),
            Command::VotePoll { view, .. } => {
                Some((f::messages::SendVote::CONSTRUCTOR_ID, view.peer()))
            }
            Command::PressBotCallback { intent, .. } => Some((
                f::messages::GetBotCallbackAnswer::CONSTRUCTOR_ID,
                intent.key().peer,
            )),
            Command::SaveCloudDraft { request, .. } => Some((
                f::messages::SaveDraft::CONSTRUCTOR_ID,
                request.current.key.peer,
            )),
            Command::Forward { destination, .. } => {
                Some((f::messages::ForwardMessages::CONSTRUCTOR_ID, *destination))
            }
            _ => None,
        };
        if let Some((method, peer)) = outbound {
            self.wire.limits.check(method, Some(peer))?;
        }
        // A command's largest branch must not enlarge the common actor
        // frame and each caller which races that frame against another future.
        let result = Box::pin(self.execute(command)).await;
        // A refusal is what the caller has to hear first.
        let told = self.sharing().await;
        let result = result.and(told);
        if let Err(Failure::FloodWait(seconds)) = result {
            self.scoped_wait(seconds, outbound.map(|(_, peer)| peer))?;
        }
        result
    }

    /// Later updates apply to this row as to one from a page. The record is
    /// saved by the next flush: no error may follow a confirmed creation and
    /// hide it.
    async fn watch_created(
        &mut self,
        dialog: &mut crate::Dialog,
        facts: Vec<crate::folder_projection::DialogMetadata>,
    ) -> Result<(), Failure> {
        self.dirty = true;
        let stamp = self.mutes.stamp(SystemTime::now(), Instant::now());
        let row = std::slice::from_mut(dialog);
        self.groups.watch(row);
        self.mutes.watch(row, stamp);
        self.unread_marks.watch(row, stamp);
        self.folder_facts(facts).await
    }

    /// The folders and the order of the list learn about new rows before these
    /// arrive.
    async fn folder_facts(
        &mut self,
        facts: Vec<crate::folder_projection::DialogMetadata>,
    ) -> Result<(), Failure> {
        let facts = self.folder_metadata.page(facts);
        if self.folders_requested && !facts.is_empty() {
            self.account.emit(Event::FolderMetadata(facts)).await?;
        }
        Ok(())
    }

    fn shared_history_current(
        &self,
        key: crate::shared_history::Key,
        owner: i64,
        ticket: &std::sync::Weak<()>,
    ) -> Result<bool, Failure> {
        let peer = PeerId(key.peer);
        Ok(key.slot == self.account.id.0
            && peer.0 > 0
            && owner > 0
            && ticket.strong_count() != 0
            && self.auth == Auth::Authorized
            && self.wire.session.owner()? == Some(owner)
            && self.wire.mutation_clear()
            && !self.search_sync_uncertain()
            && self.typing.allows(peer.0)
            && self.account.sharing.search_allowed(peer))
    }

    fn moderation_admission(
        &self,
        target: crate::moderation::Target,
        removal: bool,
    ) -> Result<crate::moderation::Admission, Failure> {
        let active = crate::Scope {
            account: self.account.id,
            generation: self.account.generation.ok_or(Failure::Stale)?,
        };
        if active != target.scope {
            return Err(Failure::Stale);
        }
        let allowed=self.auth==Auth::Authorized
            && self.account.reaction_view.vacant()
            && self.account.moderation_view.borrow().as_ref().is_some_and(|v|v.target()==target)
            && self.groups.get(target.peer).is_some_and(|group| matches!(group,crate::GroupInfo::Active(g)
                if g.kind==crate::GroupKind::Group && !g.protected && !g.community && g.role.is_some()
                    && (!removal || g.role==Some(crate::GroupRole::Owner))
                    && [&g.personal,&g.defaults].into_iter().flatten().all(|l| !l.actions.contains(&crate::GroupAction::ViewMessages))));
        Ok(crate::moderation::Admission {
            scope: active,
            peer: target.peer,
            allowed,
            ordered: !self.search_sync_uncertain() && self.wire.mutation_clear(),
        })
    }

    fn moderation_current(
        &self,
        target: crate::moderation::Target,
        removal: bool,
        owner: i64,
    ) -> bool {
        self.moderation_admission(target, removal)
            .is_ok_and(|current| current.allowed && current.ordered)
            && self
                .wire
                .session
                .owner()
                .is_ok_and(|current| current == Some(owner))
    }

    fn poll_scope_current(&self, scope: crate::Scope) -> bool {
        self.auth == Auth::Authorized
            && scope.account == self.account.id
            && (1..=100).contains(&scope.account.0)
            && scope.generation > 0
            && self.account.generation == Some(scope.generation)
            && !self.search_sync_uncertain()
    }

    /// The result queue may suspend a completed read. A positive view must
    /// still belong to this actor, authenticated owner and live lease after
    /// backpressure, before the result (including a quiz solution) is exposed.
    async fn publish_poll(
        &mut self,
        request: u64,
        scope: crate::Scope,
        ticket: &std::sync::Weak<()>,
        result: Result<crate::PollView, Failure>,
        watch: bool,
    ) -> Result<(), Failure> {
        let permit = self
            .account
            .events
            .reserve()
            .await
            .map_err(|_| Failure::Stopped)?;
        tokio::task::yield_now().await;
        // Never replace a genuine existing failure with a synthetic one.
        let result = result.and_then(|view| {
            if !self.poll_scope_current(scope) {
                return Err(Failure::Stale);
            }
            view.delivery_current(&self.wire, scope, ticket)?;
            Ok(view)
        });
        if watch {
            self.poll_watch = result
                .as_ref()
                .ok()
                .map(|view| (view.poll_id(), ticket.clone()));
        } else if result.is_err()
            && self
                .poll_watch
                .as_ref()
                .is_some_and(|(_, old)| old.ptr_eq(ticket))
        {
            self.poll_watch = None;
        }
        permit.send(Event::PollViewed { request, result });
        self.account.notify();
        Ok(())
    }

    async fn execute(&mut self, mut command: Command) -> Result<(), Failure> {
        let event = match command {
            Command::LoginQr if matches!(self.auth, Auth::Login | Auth::Qr) => {
                return self.renew_qr().await;
            }
            Command::RequestCode(ref mut phone) if self.auth == Auth::Login => {
                let step = auth::request_code(
                    &self.wire,
                    &self.account.credentials,
                    Zeroizing::new(std::mem::take(phone)),
                    &self.account.login,
                )
                .await?;
                return self.advance(step).await;
            }
            Command::SubmitCode(ref mut code) if self.auth == Auth::Code => {
                let challenge = self.challenge.as_ref().ok_or(Failure::State)?;
                let step = challenge.submit(&self.wire, std::mem::take(code)).await?;
                return self.advance(step).await;
            }
            Command::SubmitPassword(ref mut password) if self.auth == Auth::Password => {
                self.wire
                    .password(
                        Zeroizing::new(std::mem::take(password)),
                        &self.account.login,
                    )
                    .await?;
                return self.authorize(Proof::Password).await;
            }
            _ if self.auth != Auth::Authorized => return Err(Failure::State),
            Command::DeclineIncoming {
                request,
                ref intent,
            } => {
                let (mut result, followup_error) = match Box::pin(self.decline_incoming(intent))
                    .await
                {
                    Ok((outcome, error)) => (Ok(outcome), error),
                    Err(error) if call_decline::fatal_decline_error(&error) => return Err(error),
                    Err(error) => (Err(error), None),
                };
                let mut slots = self
                    .account
                    .events
                    .reserve_many(2)
                    .await
                    .map_err(|_| Failure::Stopped)?;
                tokio::task::yield_now().await;
                let (live, publication_error) = self.decline_publication(intent);
                if matches!(result, Ok(crate::DeclineOutcome::Confirmed)) && !live {
                    result = Ok(crate::DeclineOutcome::Unconfirmed);
                }
                // The exact receipt precedes the updated notice. Nothing
                // awaits between final fence and synchronous publication.
                slots
                    .next()
                    .ok_or(Failure::Stopped)?
                    .send(Event::CallDeclined { request, result });
                slots
                    .next()
                    .ok_or(Failure::Stopped)?
                    .send(Event::IncomingCall(self.calls.hint()));
                self.account.notify();
                return followup_error.or(publication_error).map_or(Ok(()), Err);
            }
            Command::InspectReaction {
                request,
                scope,
                peer,
                id,
                ref ticket,
            } => {
                self.reactions.revoke();
                let current = || self.reaction_current(scope, peer, id, ticket);
                let mut result = if current() {
                    Box::pin(crate::reaction_send::inspect(
                        &self.wire, peer, id, ticket, current,
                    ))
                    .await
                } else {
                    Err(Failure::Stale)
                };
                if matches!(
                    result,
                    Err(Failure::Revoked
                        | Failure::ConflictingSession
                        | Failure::Identity
                        | Failure::Protocol)
                ) {
                    return result.map(|_| ());
                }
                if let Err(Failure::FloodWait(seconds)) = result {
                    self.scoped_wait(seconds, None)?;
                }
                // Reserve before publication, not before network I/O. During
                // backpressure a rights packet or dropped view may arrive.
                let slot = self
                    .account
                    .events
                    .reserve()
                    .await
                    .map_err(|_| Failure::Stopped)?;
                tokio::task::yield_now().await;
                if result.is_ok() && !self.reaction_current(scope, peer, id, ticket) {
                    result = Err(Failure::Stale);
                }
                if let Ok(ref snapshot) = result {
                    self.reactions
                        .grant(scope, peer, id, ticket.clone(), snapshot.clone());
                }
                slot.send(Event::ReactionOpened {
                    request,
                    peer,
                    id,
                    result,
                });
                self.account.notify();
                return Ok(());
            }
            Command::React {
                request,
                scope,
                peer,
                id,
                ref intent,
                ref ticket,
            } => {
                let allowed = self.reactions.consume(scope, peer, id, ticket, intent);
                let current = || self.reaction_current(scope, peer, id, ticket);
                let mut result = if allowed && current() {
                    Box::pin(crate::reaction_send::send(
                        &self.wire, peer, id, intent, ticket, current,
                    ))
                    .await
                } else {
                    Err(Failure::Stale)
                };
                if matches!(
                    result,
                    Err(Failure::Revoked
                        | Failure::ConflictingSession
                        | Failure::Identity
                        | Failure::Protocol)
                ) {
                    return result.map(|_| ());
                }
                if let Err(Failure::FloodWait(seconds)) = result {
                    self.scoped_wait(seconds, None)?;
                }
                // For confirmed counts and scoped receipt, reserve both
                // queue slots together; nothing awaits between final fence
                // and either publication.
                let count = if matches!(result, Ok(crate::ReactionOutcome::Confirmed { .. })) {
                    2
                } else {
                    1
                };
                let mut slots = self
                    .account
                    .events
                    .reserve_many(count)
                    .await
                    .map_err(|_| Failure::Stopped)?;
                tokio::task::yield_now().await;
                if result.is_ok() && !self.reaction_current(scope, peer, id, ticket) {
                    result = Ok(crate::ReactionOutcome::Unconfirmed);
                }
                if let Ok(crate::ReactionOutcome::Confirmed { ref snapshot, date }) = result {
                    let values = snapshot
                        .chips
                        .iter()
                        .map(|&(emoji, count, _)| (emoji, count))
                        .collect();
                    if let Some(changes) = self.reactions.confirm(peer, id, date, values) {
                        for event in changes.events(false) {
                            slots.next().ok_or(Failure::Stopped)?.send(event);
                        }
                    } else {
                        result = Ok(crate::ReactionOutcome::Unconfirmed);
                    }
                }
                slots.next().ok_or(Failure::Stopped)?.send(Event::Reacted {
                    request,
                    peer,
                    id,
                    result,
                });
                self.account.notify();
                return Ok(());
            }
            Command::OpenModeration {
                request,
                target,
                ref ticket,
            } => {
                let admission = self.moderation_admission(target, false)?;
                if !self
                    .account
                    .moderation_view
                    .borrow()
                    .as_ref()
                    .is_some_and(|v| v.admits_open(target, request, ticket))
                {
                    return Err(Failure::Stale);
                }
                let owner = self.wire.session.owner()?.ok_or(Failure::Denied)?;
                let mut result =
                    Box::pin(crate::moderation::open(&self.wire, admission, ticket)).await;
                if matches!(
                    result,
                    Err(Failure::Revoked
                        | Failure::ConflictingSession
                        | Failure::Identity
                        | Failure::Protocol
                        | Failure::Vault(_))
                ) {
                    return result.map(|_| ());
                }
                if let Err(Failure::FloodWait(seconds)) = result {
                    self.scoped_wait(seconds, Some(target.peer))?;
                }
                // A full UI event queue can delay the receipt while raw rights
                // updates, a side-lane refusal or a closed view revoke it.
                let slot = self
                    .account
                    .events
                    .reserve()
                    .await
                    .map_err(|_| Failure::Stopped)?;
                tokio::task::yield_now().await;
                if result.is_ok()
                    && !(self.moderation_current(target, false, owner)
                        && self
                            .account
                            .moderation_view
                            .borrow()
                            .as_ref()
                            .is_some_and(|v| v.admits_open(target, request, ticket)))
                {
                    result = Err(Failure::Stale);
                }
                slot.send(Event::ModerationViewed { request, result });
                self.account.notify();
                return Ok(());
            }
            Command::RemoveBasicMember { ref intent } => {
                let target = *intent.target();
                let request = intent.request();
                let admission = self.moderation_admission(target, true)?;
                let owns = || {
                    self.account
                        .moderation_view
                        .borrow()
                        .as_ref()
                        .is_some_and(|v| v.admits_remove(intent))
                };
                if !owns() {
                    return Err(Failure::Stale);
                }
                let owner = self.wire.session.owner()?.ok_or(Failure::Denied)?;
                let mut result = Box::pin(crate::moderation::remove_with(
                    &self.wire,
                    intent,
                    admission,
                    || {
                        let current = self.moderation_admission(target, true)?;
                        Ok(current.allowed && current.ordered && owns())
                    },
                ))
                .await;
                // Only the pre-dispatch read can return a fatal transport or
                // identity error here. A failed mutation reply is already
                // mapped to Unconfirmed and must keep its process fence.
                if matches!(
                    result,
                    Err(Failure::Revoked
                        | Failure::ConflictingSession
                        | Failure::Identity
                        | Failure::Protocol
                        | Failure::Vault(_))
                ) {
                    return result.map(|_| ());
                }
                if let Err(Failure::FloodWait(seconds)) = result {
                    self.scoped_wait(seconds, Some(target.peer))?;
                }
                let persisted = match &result {
                    Ok(outcome) => match outcome.refresh_wait {
                        Some(seconds) => self.scoped_wait(seconds, Some(target.peer)),
                        None => Ok(()),
                    },
                    Err(_) => Ok(()),
                };
                let slot = self
                    .account
                    .events
                    .reserve()
                    .await
                    .map_err(|_| Failure::Stopped)?;
                tokio::task::yield_now().await;
                if let Ok(outcome) = &mut result
                    && !(self.moderation_current(target, true, owner)
                        && self
                            .account
                            .moderation_view
                            .borrow()
                            .as_ref()
                            .is_some_and(|v| v.admits_removal_receipt(intent)))
                {
                    // The server already accepted the destructive action. Only
                    // the later observation lost its authority, not the action.
                    outcome.view = None;
                    outcome.confirmed_absent = false;
                }
                slot.send(Event::ModerationRemoved { request, result });
                self.account.notify();
                return persisted;
            }
            Command::OpenPoll {
                request,
                scope,
                owner,
                peer,
                id,
                ref ticket,
            } => {
                if !self.poll_scope_current(scope) {
                    return Err(Failure::Stale);
                }
                let result = crate::polls::open(&self.wire, owner, scope, peer, id, ticket).await;
                return self
                    .publish_poll(request, scope, ticket, result, true)
                    .await;
            }
            Command::VotePoll {
                request,
                ref view,
                ref indices,
                ref ticket,
            } => {
                if !self.poll_scope_current(view.scope()) {
                    return Err(Failure::Stale);
                }
                // The exact scoped result goes to the UI; ambiguity holds the
                // process-wide vote fence even if this connection disappears.
                let result = crate::polls::vote(&self.wire, view, indices, ticket).await;
                if let Err(Failure::FloodWait(seconds)) = result {
                    self.scoped_wait(seconds, Some(view.peer()))?;
                }
                return self
                    .publish_poll(request, view.scope(), ticket, result, false)
                    .await;
            }
            Command::PressBotCallback {
                request,
                ref intent,
                ref ticket,
            } if self.auth == Auth::Authorized => {
                return Box::pin(self.press_bot_callback(request, intent, ticket)).await;
            }
            Command::InspectCloudDraft {
                request,
                ref ticket,
            } if self.auth == Auth::Authorized => {
                return Box::pin(self.inspect_cloud_draft(request, ticket)).await;
            }
            Command::SaveCloudDraft {
                request,
                ref ticket,
                ref mut upload,
            } if self.auth == Auth::Authorized => {
                let upload = upload.take().ok_or(Failure::Input)?;
                return Box::pin(self.save_cloud_draft(request, ticket, upload)).await;
            }
            Command::Dialogs { archived } | Command::FolderPage { archived } => {
                let index = usize::from(archived);
                let cursor = self.cursors[index];
                let unasked = unasked(&command);
                let limit = if unasked {
                    chats::FOLDER_PAGE
                } else {
                    chats::PAGE
                };
                let boxes = &mut self.boxes;
                let names = &mut self.targets.names;
                let page =
                    chats::dialogs_with_metadata(&self.wire, archived, limit, cursor, boxes, names);
                let page = if unasked {
                    let page = tokio::time::timeout(crate::notify_defaults::PATIENCE, page);
                    page.await.unwrap_or(Err(Failure::Timeout))
                } else {
                    page.await
                };
                let (mut dialogs, next, folder_metadata) = match page {
                    Err(error) if unasked && passing(error) => {
                        let failed = Event::DialogsFailed { archived, error };
                        return self.account.emit(failed).await;
                    }
                    page => page?,
                };
                self.dirty |= cursor != Cursor::End;
                self.listed(&mut dialogs).await?;
                self.cursors[index] = next;
                let metadata = self.folder_metadata.page(folder_metadata);
                let event = Event::Dialogs {
                    archived,
                    dialogs,
                    more: next != Cursor::End,
                };
                if self.folders_requested && !metadata.is_empty() {
                    self.account.emit(Event::FolderMetadata(metadata)).await?;
                }
                event
            }
            Command::Folders { ticket } => {
                if ticket.scope().account != self.account.id {
                    return Err(Failure::Stale);
                }
                let own = self
                    .wire
                    .session
                    .owner()?
                    .map(PeerId)
                    .ok_or(Failure::Identity)?;
                // Nobody asks for this request, so its trouble must not take the
                // account offline, and the next command must not wait long.
                let request = folder_projection::request();
                let reply = tokio::time::timeout(
                    crate::notify_defaults::PATIENCE,
                    self.wire.checked(&request),
                );
                let result = match reply.await.unwrap_or(Err(Failure::Timeout)) {
                    Ok(response) => {
                        let references = folder_projection::references(&response, own);
                        FolderSet::from_tl(response, own)
                            .map(|set| (set, references))
                            .map_err(|_| Failure::Protocol)
                    }
                    Err(error) if passing(error) => Err(error),
                    Err(error) => return Err(error),
                };
                // The dates order the whole list too, and a change is worth
                // another attempt even if this one has failed.
                self.folders_requested = true;
                self.name_unlisted().await?;
                let metadata = self.folder_metadata.snapshot();
                let result = result.map(|(mut set, references)| {
                    if !self.premium {
                        set.all_first();
                    }
                    self.folder_references = references;
                    set
                });
                Event::Folders {
                    ticket,
                    result,
                    metadata,
                }
            }
            Command::FolderChats { ticket, ref peers } => {
                if ticket.scope().account != self.account.id {
                    return Err(Failure::Stale);
                }
                let named = &self.folder_references;
                let rows =
                    crate::peer_dialog::load_batch(&self.wire, named, peers, &mut self.boxes);
                let rows = tokio::time::timeout(crate::notify_defaults::PATIENCE / 2, rows);
                let result = match rows.await.unwrap_or(Err(Failure::Timeout)) {
                    Ok((mut dialogs, metadata)) => {
                        self.dirty |= !dialogs.is_empty();
                        // This answer ends a doubt, which a page must not.
                        let stamp = self.mutes.stamp(SystemTime::now(), Instant::now());
                        for row in &dialogs {
                            self.mutes.settle(row.peer, row.mute, stamp);
                            self.unread_marks.settle(row.peer, row.unread_mark, stamp);
                        }
                        self.listed(&mut dialogs).await?;
                        Ok((dialogs, self.folder_metadata.answered(metadata)))
                    }
                    Err(error) if passing(error) => Err(error),
                    Err(error) => return Err(error),
                };
                Event::FolderChats { ticket, result }
            }
            Command::NotifyDefaults => {
                // The menu of a private chat waits for this alone, whatever
                // becomes of the settings.
                if let Some(owner) = self.wire.session.owner()? {
                    self.account.emit(Event::Owner(PeerId(owner))).await?;
                }
                match self.notify_defaults.load(&self.wire, &self.mutes).await {
                    Ok(event) => {
                        // A message which waits for the settings must not
                        // sound before the window knows about the sound.
                        self.sharing().await?;
                        event
                    }
                    Err(error) if passing(error) => Event::NotifyDefaultsFailed(error),
                    Err(error) => return Err(error),
                }
            }
            Command::History {
                peer,
                request,
                before,
            } => {
                // A revocation can overtake a queued continuation. The
                // Groups event has already invalidated the pane and cursor.
                if self.groups.unavailable(peer) {
                    return Ok(());
                }
                // Before the messages, which can take much longer.
                if let Some(presence) = self.presence.unseen() {
                    self.account.emit(presence).await?;
                }
                let page = self
                    .history(peer, chats::PageRequest::History(before))
                    .await?;
                let changes = self.reactions.history(peer, &page.messages, page.reactions);
                self.account
                    .emit(Event::History {
                        peer,
                        request,
                        head: page.head,
                        next: page.next,
                        messages: page.messages,
                    })
                    .await?;
                for event in changes.events(true) {
                    self.account.emit(event).await?;
                }
                return Ok(());
            }
            Command::Search {
                peer,
                request,
                before,
                ref mut query,
            } => {
                let chats::HistoryPage { messages, next, .. } = self
                    .history(
                        peer,
                        chats::PageRequest::Matches {
                            before,
                            query: std::mem::take(query),
                        },
                    )
                    .await?;
                Event::Search {
                    peer,
                    request,
                    next,
                    messages,
                }
            }
            Command::GlobalSearch {
                request,
                ref mut query,
                after,
                archive,
                ref ticket,
            } => {
                let query = std::mem::take(query);
                return self
                    .global_search(request, query, after, archive, ticket)
                    .await;
            }
            Command::ReadPins {
                scope,
                pane,
                request,
                peer,
                ref ticket,
            } => {
                // The full typed rights/search sequence contains several TL
                // response futures. Keep it out of the enum-sized command
                // future, including reconnect paths that never read pins.
                return Box::pin(self.read_pins(scope, pane, request, peer, ticket)).await;
            }
            Command::ClosePins {
                scope,
                pane,
                request,
                peer,
                ref ticket,
            } => {
                return self.close_pins(scope, pane, request, peer, ticket).await;
            }
            Command::SearchContext {
                peer,
                request,
                around,
            } => {
                let chats::HistoryPage { messages, next, .. } = self
                    .history(peer, chats::PageRequest::Around(around))
                    .await?;
                Event::Search {
                    peer,
                    request,
                    next,
                    messages,
                }
            }
            Command::Answered {
                request,
                peer,
                ref ids,
            } => {
                let result = match self.answered(peer, ids).await {
                    Err(error) if !passing(error) => return Err(error),
                    result => result,
                };
                Event::Answered {
                    request,
                    peer,
                    result,
                }
            }
            Command::Contacts { request } => match crate::contacts::load(&self.wire).await {
                Ok((contacts, references)) => {
                    self.contacts.refresh(references);
                    Event::Contacts { request, contacts }
                }
                // The details of a person ask for the list by themselves. Its
                // trouble must not take the account offline each time.
                Err(
                    error @ (Failure::Server
                    | Failure::Timeout
                    | Failure::Protocol
                    | Failure::Offline
                    | Failure::Proxy),
                ) => Event::ContactsFailed { request, error },
                Err(error) => return Err(error),
            },
            Command::SelfProfileIdentity { scope } => {
                return self.self_profile_identity(scope).await;
            }
            Command::ReadSelfProfile {
                request,
                current,
                owner,
                ref ticket,
            } => {
                return self
                    .read_self_profile(
                        request,
                        self_profile_edit::Target {
                            current,
                            owner,
                            ticket: ticket.clone(),
                        },
                    )
                    .await;
            }
            Command::SaveSelfProfile {
                request,
                current,
                owner,
                ref ticket,
                serial,
                ref mut edit,
            } => {
                let edit = edit.take().ok_or(Failure::Stale)?;
                return self
                    .save_self_profile(
                        request,
                        self_profile_edit::Target {
                            current,
                            owner,
                            ticket: ticket.clone(),
                        },
                        serial,
                        edit,
                    )
                    .await;
            }
            Command::Profile { peer, .. } if self.groups.unavailable(peer) => {
                return Err(Failure::UnknownPeer);
            }
            Command::Profile {
                request,
                peer,
                ref ticket,
            } => {
                let answer = crate::profile::read(&self.wire, peer, request, ticket).await;
                self.visits().await?;
                let answer = answer?;
                if let Event::Profile {
                    result: Ok(profile),
                    ..
                } = &answer
                    && let crate::profile::Subject::Room(room) = &profile.subject
                    && let Some(size) = room.members
                {
                    self.groups.counted(peer, size);
                }
                answer
            }
            Command::Person { request, ref ask } => {
                let answer = crate::people_search::answer(&self.wire, &mut self.contacts, ask);
                Event::Person {
                    request,
                    result: Ok(answer.await?),
                }
            }
            Command::PeerDialog { request, peer } => {
                let (mut dialog, metadata) =
                    crate::peer_dialog::load(&self.wire, &self.contacts, peer).await?;
                // The row brings its person into the session, as a page does.
                self.dirty = true;
                self.listed(std::slice::from_mut(&mut dialog)).await?;
                self.folder_facts(metadata).await?;
                Event::PeerDialog { request, dialog }
            }
            Command::CreateGroup {
                request,
                scope,
                ref people,
                ref mut title,
                ref ticket,
            } => {
                if scope.account != self.account.id {
                    return Err(Failure::Stale);
                }
                let title = std::mem::take(title);
                let (contacts, mut facts) = (&self.contacts, Vec::new());
                let sent = crate::group_create::send(
                    &self.wire, contacts, people, title, ticket, &mut facts,
                );
                let mut outcome = sent.await?;
                if let crate::GroupCreation::Created(group) = &mut outcome {
                    self.watch_created(&mut group.dialog, facts).await?;
                }
                Event::GroupCreation { request, outcome }
            }
            Command::CreateChannel {
                request,
                scope,
                ref mut title,
                ref mut about,
                ref ticket,
            } => {
                if scope.account != self.account.id {
                    return Err(Failure::Stale);
                }
                let (title, about) = (std::mem::take(title), std::mem::take(about));
                let (boxes, mut facts) = (&mut self.boxes, Vec::new());
                let sent = crate::channel_create::send(
                    &self.wire, boxes, title, about, ticket, &mut facts,
                );
                let mut outcome = sent.await?;
                if let crate::ChannelCreation::Created(dialog) = &mut outcome {
                    self.watch_created(dialog, facts).await?;
                }
                Event::ChannelCreation { request, outcome }
            }
            Command::InviteToGroup {
                request,
                scope,
                group,
                ref people,
                history,
                ref ticket,
            } => {
                if scope.account != self.account.id {
                    return Err(Failure::Stale);
                }
                let known = self.groups.get(group);
                let order = crate::group_invite::Order {
                    group,
                    people,
                    history,
                    ticket,
                };
                let (outcome, joined) =
                    crate::group_invite::send(&self.wire, &self.contacts, known, order).await?;
                if let Some(event) = self.groups.joined(group, joined) {
                    let stamp = self.mutes.stamp(SystemTime::now(), Instant::now());
                    self.group_update(event, stamp).await?;
                }
                Event::GroupInvitation { request, outcome }
            }
            Command::Forward {
                request,
                source,
                ref rows,
                destination,
                options,
                ref ticket,
            } => {
                let known = |row: &crate::Seen| (row.id, Known::Mark(row.mark));
                let order = crate::forward::Order {
                    source,
                    rows: rows.iter().map(known).collect(),
                    destination,
                    hide: options.hide,
                };
                return self.forward(request, order, options.silent, ticket).await;
            }
            Command::RetryForward(line) => return self.retry_forward(line).await,
            Command::CopyMessageLink {
                request,
                peer,
                id,
                ref ticket,
            } => {
                let link = crate::message_link::export(&self.wire, peer, id, ticket).await?;
                Event::MessageLink {
                    request,
                    result: Ok(link),
                }
            }
            Command::ForumTopics { key, ref ticket } => {
                let active = crate::Scope {
                    account: self.account.id,
                    generation: self.account.generation.ok_or(Failure::Stale)?,
                };
                if active != key.scope
                    || self.search_sync_uncertain()
                    || !self.wire.mutation_clear()
                {
                    return Err(Failure::Stale);
                }
                let owner = self.wire.session.owner()?.ok_or(Failure::Identity)?;
                let grant = self
                    .groups
                    .eligible_forum(key.peer)
                    .ok_or(Failure::Denied)?;
                let page = match Box::pin(crate::forum_topics_wire::fetch(
                    &self.wire, active, key, grant, ticket,
                ))
                .await
                {
                    Err(Failure::Denied) => {
                        if self.groups.disable_forum(key.peer) {
                            self.reads.invalidate_forum(key.peer)?;
                            self.account.emit(Event::ForumUnavailable(key.peer)).await?;
                        }
                        return Err(Failure::Denied);
                    }
                    other => other?,
                };
                let permit = self
                    .account
                    .events
                    .reserve()
                    .await
                    .map_err(|_| Failure::Stopped)?;
                tokio::task::yield_now().await;
                if ticket.strong_count() == 0 {
                    return Err(Failure::Stale);
                }
                if self.auth != Auth::Authorized
                    || self.wire.session.owner()? != Some(owner)
                    || !self.wire.mutation_clear()
                    || self.search_sync_uncertain()
                    || self.groups.eligible_forum(key.peer).is_none()
                {
                    return Err(Failure::Stale);
                }
                permit.send(Event::ForumTopics {
                    key,
                    result: Ok(page),
                });
                self.account.notify();
                return Ok(());
            }
            Command::ForumHistory { key, ref ticket } => {
                let active = crate::Scope {
                    account: self.account.id,
                    generation: self.account.generation.ok_or(Failure::Stale)?,
                };
                let peer = key.target.peer;
                if active != key.target.scope
                    || self.search_sync_uncertain()
                    || !self.wire.mutation_clear()
                {
                    return Err(Failure::Stale);
                }
                let owner = self.wire.session.owner()?.ok_or(Failure::Identity)?;
                let grant = self.groups.eligible_forum(peer).ok_or(Failure::Denied)?;
                let page = match Box::pin(crate::forum_history_wire::fetch(
                    &self.wire, active, key, grant, ticket,
                ))
                .await
                {
                    Err(Failure::Denied) => {
                        if self.groups.disable_forum(peer) {
                            self.reads.invalidate_forum(peer)?;
                            self.account.emit(Event::ForumUnavailable(peer)).await?;
                        }
                        return Err(Failure::Denied);
                    }
                    other => other?,
                };
                let permit = self
                    .account
                    .events
                    .reserve()
                    .await
                    .map_err(|_| Failure::Stopped)?;
                tokio::task::yield_now().await;
                if ticket.strong_count() == 0 {
                    return Err(Failure::Stale);
                }
                if self.auth != Auth::Authorized
                    || self.wire.session.owner()? != Some(owner)
                    || !self.wire.mutation_clear()
                    || self.search_sync_uncertain()
                    || self.groups.eligible_forum(peer).is_none()
                {
                    return Err(Failure::Stale);
                }
                permit.send(Event::ForumHistory {
                    key,
                    result: Ok(page),
                });
                self.account.notify();
                return Ok(());
            }
            Command::CheckShot {
                request,
                ref rows,
                ref ticket,
            } => {
                crate::shot::check(&self.wire, rows, ticket).await?;
                Event::ShotChecked {
                    request,
                    result: Ok(()),
                }
            }
            Command::SharedHistory {
                id,
                ref request,
                ref ticket,
            } => {
                if self.search_sync_uncertain() || !self.wire.mutation_clear() {
                    return Err(Failure::Busy);
                }
                let owner = self.wire.session.owner()?.ok_or(Failure::Identity)?;
                use crate::shared_history_wire::ReadError;
                let mut result = match Box::pin(crate::shared_history_wire::fetch(
                    &self.wire,
                    self.account.id,
                    request,
                    ticket,
                ))
                .await
                {
                    Ok(page) => Ok(page),
                    Err(ReadError::Scoped(error)) => Err(error),
                    Err(ReadError::Account(error)) => return Err(error),
                };
                self.sharing().await?;
                let permit = self
                    .account
                    .events
                    .reserve()
                    .await
                    .map_err(|_| Failure::Stopped)?;
                tokio::task::yield_now().await;
                if ticket.strong_count() == 0 {
                    return Ok(());
                }
                if result.is_ok() && !self.shared_history_current(request.key(), owner, ticket)? {
                    result = Err(Failure::Stale);
                }
                permit.send(Event::SharedHistory { id, result });
                self.account.notify();
                return Ok(());
            }
            Command::SharedHistoryOpen {
                id,
                ref jump,
                ref ticket,
            } => {
                if self.search_sync_uncertain() || !self.wire.mutation_clear() {
                    return Err(Failure::Busy);
                }
                let owner = self.wire.session.owner()?.ok_or(Failure::Identity)?;
                use crate::shared_history_wire::ReadError;
                let mut result = match Box::pin(crate::shared_history_wire::open(
                    &self.wire,
                    self.account.id,
                    jump,
                    ticket,
                ))
                .await
                {
                    Ok(context) => Ok(context),
                    Err(ReadError::Scoped(error)) => Err(error),
                    Err(ReadError::Account(error)) => return Err(error),
                };
                self.sharing().await?;
                let permit = self
                    .account
                    .events
                    .reserve()
                    .await
                    .map_err(|_| Failure::Stopped)?;
                tokio::task::yield_now().await;
                if ticket.strong_count() == 0 {
                    return Ok(());
                }
                if result.is_ok() && !self.shared_history_current(jump.key(), owner, ticket)? {
                    result = Err(Failure::Stale);
                }
                permit.send(Event::SharedHistoryContext { id, result });
                self.account.notify();
                return Ok(());
            }
            Command::Download {
                ref document,
                ref ticket,
                ..
            } => {
                self.targets
                    .documents
                    .download(&self.wire, document, ticket)
                    .await?
            }
            Command::SendQuote {
                scope,
                request,
                peer,
                ref mut text,
                ref quote,
                options,
                ref mut draft,
                ref ticket,
            } => {
                if scope.account != self.account.id || !quote.valid_for(scope, peer) {
                    return Err(Failure::Stale);
                }
                let owner = self.wire.session.owner()?.ok_or(Failure::Identity)?;
                let target = quote.message_id();
                self.quote_gate(owner, peer, target, Some(ticket))?;
                let live = crate::quote_reply_state::submit::Live {
                    context: quote.context(),
                    owner,
                    ticket,
                    ordered: true,
                };
                let prepared = Box::pin(crate::quote_reply_state::submit::prepare_initial(
                    &self.wire, quote, live,
                ))
                .await?;
                self.quote_gate(owner, peer, target, Some(ticket))?;
                self.wire
                    .session
                    .prepare_recipient(peer, self.account.vault.as_ref())?;
                let id = self.outbox.stage_quote(
                    peer,
                    std::mem::take(text),
                    target,
                    prepared.guard(),
                    options,
                    draft.take().map(|draft| (request, draft)),
                )?;
                self.protect_pending()?;
                let pending = self
                    .outbox
                    .lookup(id)
                    .ok_or(Failure::State)?
                    .pending(Some(request));
                self.account.emit(pending).await?;
                // Another packet may have arrived while the receipt waited.
                // Keep the durable own message pending; never dispatch under
                // stale rights or replay it automatically.
                self.quote_gate(owner, peer, target, Some(ticket))?;
                return Box::pin(self.send_prepared(id, Some(prepared))).await;
            }
            Command::Send {
                request,
                peer,
                ref mut text,
                reply_to,
                options,
                ref mut draft,
            } => {
                chats::resolve(&self.wire, peer).await?;
                self.wire
                    .session
                    .prepare_recipient(peer, self.account.vault.as_ref())?;
                let id = self.outbox.stage(
                    peer,
                    std::mem::take(text),
                    reply_to,
                    options,
                    draft.take().map(|draft| (request, draft)),
                )?;
                self.protect_pending()?;
                let pending = self
                    .outbox
                    .lookup(id)
                    .ok_or(Failure::State)?
                    .pending(Some(request));
                self.account.emit(pending).await?;
                return self.send(id).await;
            }
            Command::Retry(id) => return self.send(id).await,
            Command::CheckEdit { peer, .. } | Command::Edit { peer, .. }
                if self.groups.unavailable(peer) =>
            {
                return Err(Failure::UnknownPeer);
            }
            Command::CheckEdit {
                request,
                peer,
                id,
                ref expected,
                ref ticket,
            } => {
                self.targets
                    .check_edit(&self.wire, peer, id, expected, ticket)
                    .await?;
                Event::EditChecked { peer, id, request }
            }
            Command::Edit {
                peer,
                id,
                ref expected,
                ref text,
                ..
            } => Event::Message(
                self.targets
                    .edit(&self.wire, peer, id, expected, text)
                    .await?,
            ),
            Command::CheckDeletion {
                request,
                peer,
                ref ids,
                ref ticket,
            } => Event::DeletionOffer {
                request,
                peer,
                result: Ok(self.check_deletion(request, peer, ids, ticket).await?),
            },
            Command::DeleteMessages {
                request,
                peer,
                others,
                ref ticket,
            } => Event::MessagesDeleted {
                request,
                peer,
                result: Ok(self.delete_messages(request, peer, others, ticket).await?),
            },
            Command::PinDialog { peer, pinned } => actions::pin(&self.wire, peer, pinned).await?,
            Command::Mute {
                request,
                peer,
                change,
            } => {
                if !self.groups.can_mute(peer) {
                    return Err(Failure::Unsupported);
                }
                let mute = crate::mute_change::set(&self.wire, &mut self.mutes, peer, change);
                Event::Muted {
                    request,
                    peer,
                    result: Ok(mute.await?),
                }
            }
            Command::MarkUnread {
                request,
                peer,
                unread,
            } => {
                if !self.groups.can_mark(peer, unread) {
                    return Err(Failure::Unsupported);
                }
                let marks = &mut self.unread_marks;
                let set = crate::unread_change::set(&self.wire, &self.mutes, marks, peer, unread);
                Event::UnreadMarked {
                    request,
                    peer,
                    result: Ok(set.await?),
                }
            }
            Command::RemoveChat {
                request,
                peer,
                removal,
                ref ticket,
            } => {
                let removed = self.remove_chat(peer, removal, ticket).await?;
                if removed {
                    self.pins_reset(Some(peer)).await?;
                }
                Event::ChatRemoved {
                    request,
                    peer,
                    result: Ok(removed),
                }
            }
            Command::Archive { peer, archived } => {
                actions::archive(&self.wire, peer, archived).await?
            }
            Command::Abort(id) => {
                self.outbox.finish(id)?.ok_or(Failure::State)?;
                self.protect_pending()?;
                Event::Aborted(id)
            }
            Command::Read {
                peer,
                request,
                through,
            } => {
                chats::read(&self.wire, peer, through).await?;
                Event::Read {
                    peer,
                    request,
                    through,
                }
            }
            Command::Typing(peer) => return chats::typing(&self.wire, peer).await,
            _ => return Err(Failure::State),
        };
        self.account.emit(event).await
    }

    fn protect_pending(&self) -> Result<(), Failure> {
        self.wire.session.protect_pending(self.outbox.peers())?;
        Ok(())
    }

    fn quote_gate(
        &mut self,
        owner: i64,
        peer: PeerId,
        id: MessageId,
        ticket: Option<&std::sync::Weak<()>>,
    ) -> Result<(), Failure> {
        // All preflight reads are side-effect-free. Fence after them, before
        // staging, and again after the pending receipt before first dispatch.
        if self.auth != Auth::Authorized
            || self.wire.session.owner()? != Some(owner)
            || self.search_sync_uncertain()
            || ticket.is_some_and(|ticket| ticket.strong_count() == 0)
        {
            return Err(Failure::Stale);
        }
        // Earlier closed authority may deny; it never grants permission.
        // The fresh direct full reads still have to prove current rights.
        if peer.0 <= 0
            || peer.0 == owner
            || !self.typing.allows(peer.0)
            || !self
                .account
                .sharing
                .earlier
                .lock()
                .is_ok_and(|closed| !closed.contains(&peer))
            || self
                .restrictions
                .get(&(peer.0, id.0))
                .is_some_and(|(_, r)| r.any())
        {
            return Err(Failure::Denied);
        }
        self.wire
            .check_waiting(|packet| crate::quote_reply_state::submit::queued(packet, peer, id))
    }

    async fn send(&mut self, random_id: i64) -> Result<(), Failure> {
        let item = self.outbox.lookup(random_id);
        let item = item.filter(|item| item.forward.is_none());
        let item = item.ok_or(Failure::State)?;
        let prepared = if let Some(guard) = item.quote_guard {
            let (peer, id) = (item.peer, item.reply_to.ok_or(Failure::Changed)?);
            let owner = self.wire.session.owner()?.ok_or(Failure::Identity)?;
            self.quote_gate(owner, peer, id, None)?;
            let prepared = Box::pin(crate::quote_reply_state::submit::prepare_retry(
                &self.wire, peer, id, owner, guard,
            ))
            .await?;
            self.quote_gate(owner, peer, id, None)?;
            Some(prepared)
        } else {
            None
        };
        Box::pin(self.send_prepared(random_id, prepared)).await
    }

    async fn send_prepared(
        &mut self,
        random_id: i64,
        prepared: Option<crate::quote_reply_state::submit::Prepared>,
    ) -> Result<(), Failure> {
        let item = self.outbox.lookup(random_id).ok_or(Failure::State)?;
        let (peer, scheduled) = (item.peer, item.options.schedule_date.is_some());
        let (id, sent) = chats::send(&self.wire, item, &mut self.targets.names, prepared).await?;
        self.ack(random_id, id).await?;
        // A scheduled message has another ID space and no row yet.
        if let Some(sent) = sent
            && !scheduled
        {
            let date = sent.date;
            self.account
                .emit(Event::SentAt {
                    peer,
                    id,
                    date,
                    byline: sent.byline,
                    marks: sent.marks,
                })
                .await?;
            // The same server-confirmed date belongs to the loaded folder head.
            // Keep the worker's cached fact even before folders are requested.
            if let Some(row) = self.folder_metadata.sent_at(peer, id.0, date)
                && self.folders_requested
            {
                self.account.emit(Event::FolderMetadata(vec![row])).await?;
            }
        }
        Ok(())
    }

    async fn ack(&mut self, random_id: i64, id: MessageId) -> Result<(), Failure> {
        if id.0 <= 0 {
            return Err(Failure::Protocol);
        }
        if let Some(intent) = self.outbox.finish(random_id)? {
            self.protect_pending()?;
            let peer = intent.peer;
            if let Some(schedule_date) = intent.options.schedule_date {
                // Scheduled message IDs do not authorize actions against live history.
                drop(intent);
                return self
                    .account
                    .emit(Event::ScheduleAccepted {
                        peer,
                        random_id,
                        schedule_date,
                    })
                    .await;
            }
            self.targets.remember((peer, id), &intent.text);
            drop(intent);
            self.account
                .emit(Event::Sent {
                    peer,
                    random_id,
                    id,
                })
                .await?;
        }
        Ok(())
    }

    async fn history(
        &mut self,
        peer: PeerId,
        request: chats::PageRequest,
    ) -> Result<chats::HistoryPage, Failure> {
        let result = chats::history(
            &self.wire,
            &mut self.targets,
            &mut self.typing,
            &self.restrictions,
            peer,
            request,
        )
        .await;
        self.visits().await?;
        // Any page can invalidate other watches, even when the response
        // fails validation or the bounded peer filter saturates.
        let mut denied = crate::reaction_counts::Changes::default();
        self.reactions
            .retain(|p| self.typing.allows(p.0), &mut denied);
        for event in denied.events(true) {
            self.account.emit(event).await?;
        }
        let mut page = result?;
        // Hide stale previews and close the actions of a group before any
        // rows from this response become actionable in the UI.
        if let Some(event) = self.groups.restrict_page(peer, &page.chats) {
            self.group_update(event, self.mutes.stamp(SystemTime::now(), Instant::now()))
                .await?;
        }
        if self.groups.unavailable(peer) {
            page.messages.clear();
            page.head = None;
            page.next = None;
            page.reactions = None;
        }
        Ok(page)
    }

    async fn answered(
        &mut self,
        peer: PeerId,
        ids: &[MessageId],
    ) -> Result<Vec<(MessageId, Option<crate::Answered>)>, Failure> {
        if self.groups.unavailable(peer) {
            return Err(Failure::UnknownPeer);
        }
        let names = &mut self.targets.names;
        let answer = chats::answered(&self.wire, names, &self.restrictions, peer, ids);
        let answer = tokio::time::timeout(crate::notify_defaults::PATIENCE / 2, answer).await;
        self.visits().await?;
        let (answers, chats) = answer.unwrap_or(Err(Failure::Timeout))?;
        if let Some(event) = self.groups.restrict_page(peer, &chats) {
            self.group_update(event, self.mutes.stamp(SystemTime::now(), Instant::now()))
                .await?;
        }
        if self.groups.unavailable(peer) {
            return Err(Failure::UnknownPeer);
        }
        Ok(answers)
    }

    /// Collect the people from an answer before anything else is awaited.
    async fn visits(&mut self) -> Result<(), Failure> {
        // The window closes a chat before its rows arrive.
        self.sharing().await?;
        let (people, waiting) = self.wire.statuses.take();
        match self.presence.answer(people, waiting) {
            Some(event) => self.account.emit(event).await,
            None => Ok(()),
        }
    }

    async fn sharing(&mut self) -> Result<(), Failure> {
        let sharing = self.account.sharing.answer(&self.wire.sharing);
        self.pins_sync_barrier().await?;
        let sounds = self.account.sounds.answer(&self.wire.sounds);
        let faces = self.account.faces.answer(&self.wire.faces);
        let seen = self.wire.seen.answer();
        let unsigned = self.account.signed.answer(&self.wire.signed);
        if self.pins.iter().any(Option::is_some) {
            let owner = self.wire.session.owner()?.ok_or(Failure::Identity)?;
            self.pins_recheck(owner).await?;
        }
        // Before the photographs of the same answer, as in `batch`.
        let news = sharing.into_iter().chain(sounds).chain(unsigned);
        for event in news.chain(faces).chain(seen) {
            self.pins_peer_event(&event).await?;
            self.account.emit(event).await?;
        }
        Ok(())
    }

    async fn logout(&mut self, guests: &Guests) -> Result<(), Failure> {
        self.outbox.check_wait()?;
        match self.wire.invoke(&f::auth::LogOut {}).await {
            Err(RpcFailure::Other(Failure::FloodWait(secs))) => {
                self.scoped_wait(secs, None)?;
                return Err(Failure::FloodWait(secs));
            }
            other => {
                other?;
            }
        }
        // Telegram has signed out, so nothing here may keep the rest from it.
        self.outbox.close();
        let erased = [Record::Session, Record::Outbox]
            .map(|record| self.account.vault.erase(self.account.id, record));
        guests.sign_out().await;
        if let Some(event) = self.account.faces.sign_out() {
            self.account.emit(event).await?;
        }
        for result in erased {
            result?;
        }
        Ok(())
    }

    /// The peers of new rows enter the session, and the rows are kept current.
    async fn listed(&mut self, dialogs: &mut [crate::Dialog]) -> Result<(), Failure> {
        let stamp = self.mutes.stamp(SystemTime::now(), Instant::now());
        self.presence.watch(dialogs, self.wire.session.owner()?);
        self.wire.faces.list(dialogs.iter().map(|d| d.peer));
        self.visits().await?;
        self.flush().await?;
        self.mutes.watch(dialogs, stamp);
        if let Some(event) = self.groups.watch(dialogs) {
            self.group_update(event, stamp).await?;
        }
        self.unread_marks.watch(dialogs, stamp);
        Ok(())
    }

    async fn group_update(
        &mut self,
        event: Event,
        stamp: crate::mute::Stamp,
    ) -> Result<(), Failure> {
        if let Event::ForumUnavailable(peer) = &event {
            self.reads.invalidate_forum(*peer)?;
        }
        self.pins_peer_event(&event).await?;
        self.mutes.groups(&event, stamp);
        self.targets.edit_permissions(&event);
        self.unread_marks.groups(&event, stamp);
        self.account.emit(event).await
    }

    async fn batch(
        &mut self,
        mut batch: UpdateAndPeers,
        observed: Option<(i32, Instant)>,
        stamp: crate::mute::Stamp,
        recovered: Option<i64>,
        incoming: common_updates::NewIncoming,
    ) -> Result<(), Failure> {
        for (update, _) in &mut batch.0 {
            if let e::Update::DraftMessage(update) = update
                && let e::DraftMessage::Message(draft) = &mut update.draft
            {
                use zeroize::Zeroize;
                draft.message.zeroize();
            }
        }
        self.deletions.drop_late_edits(&mut batch.0);
        let (updates, users, chats) = &batch;
        if updates.len() > 10_000 || users.len() > 10_000 {
            return Err(Failure::Protocol);
        }
        self.typing.inspect(users, observed.map(|(date, _)| date));
        chats::cache(&self.wire, users, chats).await?;
        self.targets.names.learn(users, chats);
        let faces = self.account.faces.answer(&self.wire.faces);
        let unsigned = self.account.signed.answer(&self.wire.signed);
        for event in unsigned.into_iter().chain(faces) {
            self.account.emit(event).await?;
        }
        let owner = self.wire.session.owner()?.ok_or(Failure::Identity)?;
        let (metadata, changed_folders) = self
            .folder_metadata
            .observe(users, updates.iter().map(|(update, _)| update));
        let premium = users.iter().find_map(|user| match user {
            e::User::User(user) if user.is_self && !user.min => Some(user.premium),
            _ => None,
        });
        // The place of the whole list among the folders depends on it.
        let changed_folders = changed_folders || premium.is_some_and(|now| now != self.premium);
        self.premium = premium.unwrap_or(self.premium);
        if self.folders_requested && changed_folders {
            self.account.emit(Event::FoldersInvalidated).await?;
        }
        let call_admission = observed.and_then(|(server_now, _)| {
            (recovered.is_none()
                && self.auth == Auth::Authorized
                && self.wire.mutation_clear()
                && !self.search_sync_uncertain())
            .then_some(crate::calls::AdmissionContext {
                scope: crate::Scope {
                    account: self.account.id,
                    generation: self.account.generation?,
                },
                server_now,
            })
        });
        let call_changed = self
            .calls
            .changes(&mut batch, owner, call_admission)
            .is_some();
        let caller_restricted = self
            .calls
            .offered_peer()
            .is_some_and(|peer| !self.decline_peer_allowed(peer));
        if caller_restricted {
            self.calls.revoke_offer();
        }
        if call_changed || caller_restricted {
            let competing_scope = self
                .account
                .generation
                .map(|generation| crate::Scope {
                    account: self.account.id,
                    generation,
                })
                .filter(|scope| {
                    self.draft_call_competes(*scope, owner)
                        && self.cloud_draft_sequence.watched_for(*scope, owner)
                });
            let mut slots = self
                .account
                .events
                .reserve_many(if competing_scope.is_some() { 2 } else { 1 })
                .await
                .map_err(|_| Failure::Stopped)?;
            tokio::task::yield_now().await;
            // The session owner can block on the mutex. Never sample the
            // pending-update transport gate before that lookup.
            if self.wire.session.owner()? != Some(owner) {
                self.calls.clear_hint();
            } else if self
                .calls
                .offered_peer()
                .is_some_and(|peer| !self.decline_peer_allowed(peer))
                || self.search_sync_uncertain()
                || !self.wire.mutation_clear()
            {
                self.calls.revoke_offer();
            }
            // Invalidate only the exact watched editor before releasing an
            // actionable competing call; neither draft text nor a new read is
            // projected. Both ordered events use the reserved FIFO slots.
            if let Some(scope) = competing_scope
                && self.draft_call_competes(scope, owner)
                && let Some(key) = self.cloud_draft_sequence.retire_for_competing(scope, owner)
            {
                slots
                    .next()
                    .ok_or(Failure::Stopped)?
                    .send(Event::CloudDraftHint(key));
            }
            slots
                .next()
                .ok_or(Failure::Stopped)?
                .send(Event::IncomingCall(self.calls.hint()));
            self.account.notify();
        }
        for peer in self.groups.forum_changes(&batch, owner) {
            self.reads.invalidate_forum(peer)?;
            self.account.emit(Event::ForumUnavailable(peer)).await?;
        }
        if let Some(event) = self.groups.changes(&batch, owner) {
            self.group_update(event, stamp).await?;
        }
        for event in self.mutes.changes(&batch, stamp) {
            self.account.emit(event).await?;
        }
        if let Some(event) = self.notify_defaults.changes(&batch, stamp) {
            self.account.emit(event).await?;
        }
        for event in self.unread_marks.changes(&batch, stamp) {
            self.account.emit(event).await?;
        }
        if let Some(event) = self.presence.changes(&batch, self.wire.waiting()) {
            self.account.emit(event).await?;
        }
        let lines = batch.0.iter().map(|(update, _)| update);
        if let Some(event) = self.account.sharing.changes(
            lines.clone(),
            observed.is_some()
                && recovered.is_none()
                && self.wire.waiting() == 0
                && !self.search_sync_uncertain(),
        ) {
            self.pins_peer_event(&event).await?;
            self.account.emit(event).await?;
        }
        if let Some(event) = self.account.sounds.changes(lines.clone()) {
            self.account.emit(event).await?;
        }
        if let Some(date) = crate::delivery::elsewhere(lines, owner) {
            self.account.emit(Event::Elsewhere(date)).await?;
        }
        chats::impose_limits(&mut batch.0, &self.restrictions);
        self.pins_recheck(owner).await?;
        self.pins_updates(batch.0.iter().map(|(update, _)| update))
            .await?;
        let mut counts = crate::reaction_counts::Changes::default();
        self.reactions
            .retain(|p| self.typing.allows(p.0), &mut counts);
        // Clear all displayed aggregates together under pressure. A flood of
        // separate one-row updates must not consume the whole output queue.
        let room = self.account.events.capacity() > self.account.events.max_capacity() / 2;
        if !room
            && batch
                .0
                .iter()
                .any(|(u, _)| matches!(u, e::Update::MessageReactions(_)))
        {
            self.reactions.clear_shown(&mut counts);
        }
        let date = observed.filter(|_| room).map(|(date, _)| date);
        let mut channel_reads = self
            .inboxes
            .take_ready(&self.boxes, &mut batch, recovered)?;
        let receipts = crate::forward::receipts(batch.0.iter().map(|(update, _)| update));
        self.received(receipts).await?;
        let mut forum_invalidated = std::collections::HashSet::new();
        for (update, state) in batch.0 {
            use e::Update::*;
            if let Some(channel) =
                channel_updates::later_post(&channel_reads, &update, state.message_box)
                && let Some(read) = channel_reads.remove(&channel)
            {
                self.channel_inbox(read).await?;
            }
            let editing = matches!(update, EditMessage(_) | EditChannelMessage(_));
            let raw = match update {
                NewMessage(u) => u.message,
                NewChannelMessage(u) => u.message,
                EditMessage(u) => u.message,
                EditChannelMessage(u) => u.message,
                MessageReactions(u) => {
                    self.reactions.update(u, date, &mut counts);
                    continue;
                }
                UserTyping(u) => {
                    if let Some((_, at)) = observed
                        && self.typing.allows(u.user_id)
                        && crate::typing::enqueue(
                            &self.account.events,
                            &self.wire.session,
                            owner,
                            u,
                            at,
                        )
                        .await?
                    {
                        self.account.notify();
                    }
                    continue;
                }
                ReadHistoryInbox(u) => {
                    // A thread-local receipt must never clear a whole dialog.
                    if u.top_msg_id.is_none() {
                        self.inbox(chats::peer_id(&u.peer)?, u.max_id, u.still_unread_count)
                            .await?;
                    }
                    continue;
                }
                ReadChannelInbox(u) => {
                    self.channel_inbox(u).await?;
                    continue;
                }
                ReadHistoryOutbox(u) => {
                    self.wire.seen.learn(chats::peer_id(&u.peer)?, u.max_id)?;
                    continue;
                }
                ReadChannelOutbox(u) => {
                    self.wire
                        .seen
                        .learn(channel_peer(u.channel_id)?, u.max_id)?;
                    continue;
                }
                DialogPinned(u) => {
                    if let e::DialogPeer::Peer(dialog) = u.peer {
                        self.account
                            .emit(Event::DialogPinned {
                                peer: chats::peer_id(&dialog.peer)?,
                                pinned: u.pinned,
                            })
                            .await?;
                    }
                    continue;
                }
                PinnedDialogs(u) => {
                    if let Some(event) = actions::pinned_order(u)? {
                        self.account.emit(event).await?;
                    }
                    continue;
                }
                FolderPeers(u) => {
                    for (peer, archived) in actions::folder_changes(u)? {
                        self.account
                            .emit(Event::Archived { peer, archived })
                            .await?;
                    }
                    continue;
                }
                DeleteMessages(u) => {
                    counts.deleted(&u.messages);
                    self.deleted(None, u.messages).await?;
                    continue;
                }
                DeleteChannelMessages(u) => {
                    let peer = channel_id(u.channel_id)
                        .and_then(Id::bot_api_dialog_id)
                        .ok_or(Failure::Protocol)?;
                    self.deleted(Some(PeerId(peer)), u.messages).await?;
                    continue;
                }
                DraftMessage(u) => {
                    self.cloud_draft_hint(owner, &u).await?;
                    continue;
                }
                MessagePoll(u) => {
                    if self
                        .poll_watch
                        .as_ref()
                        .is_some_and(|(_, ticket)| ticket.strong_count() == 0)
                    {
                        self.poll_watch = None;
                    }
                    if self
                        .poll_watch
                        .as_ref()
                        .is_some_and(|(poll, _)| *poll == u.poll_id)
                    {
                        self.account
                            .emit(Event::PollChanged { poll: u.poll_id })
                            .await?;
                    }
                    continue;
                }
                MessageId(u) => {
                    self.ack(u.random_id, crate::MessageId(u.id)).await?;
                    continue;
                }
                _ => continue,
            };
            // Topic service messages have no ordinary display projection. Revoke
            // only a positively loaded ordinary forum at this exact update
            // position; no auto-fetch or change to the generic message path.
            if let e::Message::Service(service) = &raw
                && matches!(
                    &service.action,
                    e::MessageAction::TopicEdit(_) | e::MessageAction::TopicCreate(_)
                )
                && let Ok(peer) = chats::peer_id(&service.peer_id)
                && self.groups.eligible_forum(peer).is_some()
                && forum_invalidated.insert(peer)
            {
                self.reads.invalidate_forum(peer)?;
                self.account
                    .emit(Event::ForumTopicsInvalidated(peer))
                    .await?;
            }
            self.targets.observe(&raw, owner)?;
            let document = self
                .targets
                .documents
                .get(&raw, self.wire.session.home_dc_id()?);
            if let e::Message::Empty(_) = &raw {
                // An edit can empty a row. Nothing is left to show, and no
                // deletion goes to Telegram.
                if editing {
                    let (peer, id) = chats::row_key(&raw);
                    if matches!(peer, Some(e::Peer::User(_))) {
                        counts.deleted(&[id]);
                    }
                    self.deleted(peer.map(chats::peer_id).transpose()?, vec![id])
                        .await?;
                }
                continue;
            }
            let snapshot = crate::reaction_counts::snapshot(&raw, owner);
            let news = crate::delivery::news(&raw);
            let row = crate::content::row(raw, document, &self.targets.names, owner)?;
            if let Some(mut message) = row {
                // An edit in the same difference may have replaced the new row.
                let new = incoming.delivered(&message).unwrap_or(!editing);
                if new
                    && let Some(news) = news
                    && crate::delivery::calls(&message, owner)
                {
                    message.extra.delivery = crate::Delivery::new(crate::News {
                        missed: incoming.missed,
                        ..news
                    });
                }
                self.reactions
                    .message(&message, snapshot, date, &mut counts);
                self.account
                    .emit(if incoming.contains(&message) {
                        Event::RecoveredMessage(message)
                    } else {
                        Event::Message(message)
                    })
                    .await?;
            }
        }
        for read in channel_reads.into_values() {
            self.channel_inbox(read).await?;
        }
        for event in counts.events(false) {
            self.account.emit(event).await?;
        }
        if let Some(event) = self.wire.seen.answer() {
            self.account.emit(event).await?;
        }
        self.name_unlisted().await?;
        // After the messages, because this already knows which of them are
        // deleted again. Their chats must not move up.
        if self.folders_requested && !metadata.is_empty() {
            self.account.emit(Event::FolderMetadata(metadata)).await?;
        }
        self.dirty = true;
        Ok(())
    }

    async fn channel_inbox(
        &self,
        read: grammers_client::tl::types::UpdateReadChannelInbox,
    ) -> Result<(), Failure> {
        let peer = channel_peer(read.channel_id)?;
        self.inbox(peer, read.max_id, read.still_unread_count).await
    }

    async fn inbox(&self, peer: PeerId, max_id: i32, unread: i32) -> Result<(), Failure> {
        if max_id < 0 {
            return Err(Failure::Protocol);
        }
        self.account
            .emit(Event::Inbox {
                peer,
                through: MessageId(max_id),
                unread: u32::try_from(unread).map_err(|_| Failure::Protocol)?,
            })
            .await
    }

    async fn deleted(&mut self, peer: Option<PeerId>, messages: Vec<i32>) -> Result<(), Failure> {
        // Grammers uses an empty delete update to account for the pts of a
        // read receipt or an AffectedMessages result. It removes no rows.
        if messages.is_empty() {
            return Ok(());
        }
        if messages.len() > 10_000 || messages.iter().any(|id| *id <= 0) {
            return Err(Failure::Protocol);
        }
        self.pins_deleted(peer, &messages).await?;
        self.targets.deleted(peer, &messages);
        self.reactions.deleted(peer, &messages);
        self.account
            .emit(Event::Deleted {
                peer,
                ids: messages.into_iter().map(MessageId).collect(),
            })
            .await
    }

    async fn flush(&mut self) -> Result<(), Failure> {
        if self.dirty && self.auth == Auth::Authorized {
            let state = self.boxes.session_state();
            // The common checkpoint excludes private updates still buffered
            // behind a gap. A delayed duplicate must keep the original policy.
            self.restrictions.retain(|_, (pts, _)| *pts > state.pts);
            self.wire
                .session
                .set_update_state(UpdateState::All(state))
                .await?;
            self.wire.session.checkpoint(self.account.vault.as_ref())?;
            self.dirty = false;
            self.last_sync = tokio::time::Instant::now();
        }
        Ok(())
    }

    async fn sync(&mut self) -> Result<(), Failure> {
        if self.last_sync.elapsed() >= Duration::from_secs(3) {
            self.flush().await?;
        }
        self.recovery.promote(&mut self.boxes, Instant::now());
        self.boxes.check_deadlines();
        self.recovery.defer_early(&mut self.boxes, Instant::now());
        if Instant::now() < self.next_difference {
            return Ok(());
        }
        match self.outbox.check_wait() {
            Err(Failure::FloodWait(seconds)) => {
                self.next_difference = Instant::now() + Duration::from_secs(u64::from(seconds));
                return Ok(());
            }
            other => other?,
        }
        match self.recover().await {
            Err(Failure::FloodWait(seconds)) => {
                self.scoped_wait(seconds, None)?;
                Ok(())
            }
            other => other,
        }
    }

    /// The window asks about such chats, but not before it has read the first
    /// page and asked for the folders.
    async fn name_unlisted(&mut self) -> Result<(), Failure> {
        if self.folders_requested {
            let peers = self.folder_metadata.take_unlisted();
            if !peers.is_empty() {
                self.account.emit(Event::Unlisted(peers)).await?;
            }
        }
        Ok(())
    }

    async fn reset_history(&mut self, peer: Option<PeerId>) -> Result<(), Failure> {
        self.pins_reset(peer).await?;
        self.reads.reset(peer)?;
        self.cloud_draft_sequence.retire(peer);
        self.targets.reset_history(peer);
        self.folder_metadata.history_reset(peer);
        if peer.is_none() {
            self.account.sharing.missed();
            // Aggregates are scoped to private dialogs. Keep access exclusions
            // and protected-message records until ordinary validation clears them.
            self.reactions = Default::default();
        }
        // Never advance the checkpoint if the view cannot receive the reset.
        self.account.emit(Event::HistoryReset { peer }).await
    }

    async fn recover(&mut self) -> Result<(), Failure> {
        if self.search_sync_uncertain() {
            self.cloud_draft_recovery().await?;
        }
        self.recovery.defer_early(&mut self.boxes, Instant::now());
        self.pins_sync_barrier().await?;
        let mut recovered = None;
        let incoming;
        let mut batch = if let Some(request) = self.boxes.get_difference()
            && self.common_ready_at().is_none_or(|at| Instant::now() >= at)
        {
            let mut response = match self.wire.invoke(&request).await {
                // A refusal of this read does not invalidate the socket or
                // advance pts. Wait in next() so commands, channel recovery
                // and disconnect remain available during the delay.
                Err(RpcFailure::Other(reason @ (Failure::Server | Failure::Denied))) => {
                    return self.common_refused(reason).await;
                }
                other => other?,
            };
            let seq = self.boxes.session_state().seq;
            recovery::check_common(&request, seq, &mut response)?;
            match &mut response {
                e::updates::Difference::Difference(d) => {
                    channel_updates::check(&self.boxes, &mut d.other_updates)?;
                    self.inboxes.capture(&self.boxes, &d.other_updates, 0)?;
                    let e::updates::State::State(state) = &d.state;
                    self.mutes.observe_server(state.date, Instant::now());
                }
                e::updates::Difference::Empty(d) => {
                    self.mutes.observe_server(d.date, Instant::now())
                }
                e::updates::Difference::Slice(d) => {
                    channel_updates::check(&self.boxes, &mut d.other_updates)?;
                    self.inboxes.capture(&self.boxes, &d.other_updates, 0)?;
                }
                e::updates::Difference::TooLong(d) => {
                    if d.pts <= request.pts {
                        return Err(Failure::Protocol);
                    }
                    self.reset_history(None).await?;
                }
            }
            self.recovery.observe_difference(&mut response);
            incoming = common_updates::NewIncoming::common(&response, request.pts);
            common_updates::reconcile(&mut response)?;
            let batch = self.boxes.apply_difference(response);
            self.account.common_retry.set(None);
            self.recovery.denied = 0;
            if self.boxes.get_difference().is_none() {
                self.recovery.finish(None);
                self.recovery.missing_seq = false;
                self.report_delay(false).await?;
            }
            batch
        } else if let Some(mut request) = self.boxes.get_channel_difference() {
            let e::InputChannel::Channel(channel) = &request.channel else {
                return Err(Failure::Protocol);
            };
            let channel = channel.channel_id;
            let id = channel_id(channel).ok_or(Failure::Protocol)?;
            let Some(reference) = self.wire.session.peer_ref(id).await? else {
                self.inboxes.discard(channel);
                self.recovery.finish(Some(channel));
                self.boxes
                    .end_channel_difference(PrematureEndReason::Banned);
                self.dirty = true;
                return Ok(());
            };
            request.channel = reference.into();
            request.limit = 100;
            match self.wire.invoke(&request).await {
                Ok(mut response) => {
                    self.recovery.channel_succeeded(channel);
                    if match &response {
                        e::updates::ChannelDifference::Difference(d) => d.r#final,
                        e::updates::ChannelDifference::TooLong(d) => d.r#final,
                        e::updates::ChannelDifference::Empty(d) => d.r#final,
                    } {
                        self.recovery.finish(Some(channel));
                    }
                    // Grammers converts the signed timeout into u64 when
                    // setting the next deadline. Reject malformed values first.
                    let timeout = match &response {
                        e::updates::ChannelDifference::Difference(d) => d.timeout,
                        e::updates::ChannelDifference::TooLong(d) => d.timeout,
                        e::updates::ChannelDifference::Empty(d) => d.timeout,
                    };
                    if timeout.is_some_and(|s| s < 0) {
                        return Err(Failure::Protocol);
                    }
                    if channel_updates::stalled(&response, request.pts)? {
                        self.recovery.finish(Some(channel));
                        self.boxes
                            .end_channel_difference(PrematureEndReason::TemporaryServerIssues);
                        self.next_difference = Instant::now() + Duration::from_millis(250);
                        return Ok(());
                    }
                    if let e::updates::ChannelDifference::TooLong(d) = &response {
                        let e::Dialog::Dialog(dialog) = &d.dialog else {
                            return Err(Failure::Protocol);
                        };
                        let peer = chats::peer_id(&dialog.peer)?;
                        let pts = dialog.pts.ok_or(Failure::Protocol)?;
                        if pts <= 0
                            || pts < request.pts
                            || Some(peer.0) != id.bot_api_dialog_id()
                            || dialog.read_inbox_max_id < 0
                            || dialog.unread_count < 0
                        {
                            return Err(Failure::Protocol);
                        }
                        // A partial reply without progress would cause an
                        // unbounded series of resets and history reloads.
                        if !d.r#final && pts == request.pts {
                            self.recovery.finish(Some(channel));
                            self.boxes
                                .end_channel_difference(PrematureEndReason::TemporaryServerIssues);
                            self.next_difference = Instant::now() + Duration::from_millis(250);
                            return Ok(());
                        }
                        self.wire.seen.learn(peer, dialog.read_outbox_max_id)?;
                        self.reset_history(Some(peer)).await?;
                        self.inboxes.reset(channel, pts);
                        self.inbox(peer, dialog.read_inbox_max_id, dialog.unread_count)
                            .await?;
                    }
                    recovered = Some(channel);
                    incoming = common_updates::NewIncoming::channel(&response, request.pts);
                    self.recovery.observe_channel_difference(&mut response);
                    channel_updates::apply(
                        &mut self.boxes,
                        &mut self.inboxes,
                        channel,
                        request.pts,
                        response,
                    )?
                }
                Err(RpcFailure::Other(Failure::Server)) => {
                    self.recovery
                        .retry_channel(&mut self.boxes, channel, Instant::now())?;
                    self.next_difference = Instant::now() + Duration::from_millis(250);
                    return Ok(());
                }
                Err(RpcFailure::Other(Failure::Denied)) => {
                    // A refused RPC does not prove a permanent ban. Discard
                    // the pending receipt, but keep the last proven cursor
                    // for the next hint, including after a cold start.
                    self.inboxes.discard(channel);
                    self.recovery.finish(Some(channel));
                    self.boxes
                        .end_channel_difference(PrematureEndReason::TemporaryServerIssues);
                    self.next_difference = Instant::now() + Duration::from_millis(250);
                    self.dirty = true;
                    return Ok(());
                }
                Err(err) => return Err(err.into()),
            }
        } else {
            return Ok(());
        };
        self.next_difference = Instant::now() + Duration::from_millis(250);
        channel_updates::order_inboxes(&mut batch)?;
        // Recovery can replay old updates. Never restart typing from a difference.
        self.batch(
            batch,
            None,
            self.mutes.stamp(SystemTime::now(), Instant::now()),
            recovered,
            incoming,
        )
        .await
    }
}

fn channel_peer(id: i64) -> Result<PeerId, Failure> {
    let id = channel_id(id).and_then(Id::bot_api_dialog_id);
    id.map(PeerId).ok_or(Failure::Protocol)
}

#[cfg(test)]
mod tests;
