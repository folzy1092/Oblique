use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use grammers_client::client::PasswordToken;
use grammers_client::sender::{ConnectionParams, NoRetries, SenderPoolHandle};
use grammers_client::{Client, InvocationError, SenderPool, SignInError, tl};
use grammers_session::Session;
use grammers_session::updates::UpdatesLike;
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout};
use zeroize::Zeroizing;

use crate::session::AccountSession;
use crate::{Failure, Network, VaultError};

mod line;
#[cfg(test)]
pub(crate) use line::{Centres, Nowhere, Opening};
pub(crate) use line::{Line, waits_of};

/// Grammers throws away the packets which do not fit. Only the taken places cost
/// memory.
pub(crate) const ROOM: usize = 1000;
const RPC_TIMEOUT: Duration = Duration::from_secs(30);
/// So often a request beside the account can make it check its session.
const DOUBTS: Duration = Duration::from_secs(60);
const MAX_BODY: usize = 8 * 1024 * 1024;

/// Redirects and password challenges are valid only at the expected step of
/// authentication. Elsewhere they are rejected, never auto-followed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RpcFailure {
    Migrate(i32),
    Password,
    SlowMode(u32),
    /// Why people were not added. Only for the two requests which add them.
    Invite(crate::InviteRefusal),
    /// Why there is no new channel. Only for the request which creates one.
    Channel(crate::ChannelRefusal),
    /// Why nothing was forwarded. Only for the request which forwards.
    Forward(crate::ForwardRefusal),
    /// Only for the request which reads files.
    File(FileRefusal),
    NotModified,
    Other(Failure),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileRefusal {
    /// The message has to be read again for a new reference.
    Expired,
    /// The file is in another data centre.
    Elsewhere,
    /// There is no such file, or nobody has signed in there.
    Invalid,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CheckedReadError {
    Transport(Failure),
    Payload(Failure),
}

impl From<RpcFailure> for Failure {
    fn from(value: RpcFailure) -> Self {
        match value {
            RpcFailure::Migrate(_) | RpcFailure::Password => Self::Protocol,
            RpcFailure::SlowMode(seconds) => Self::FloodWait(seconds),
            RpcFailure::Invite(_) | RpcFailure::Channel(_) | RpcFailure::Forward(_) => Self::Denied,
            RpcFailure::NotModified => Self::Denied,
            RpcFailure::File(FileRefusal::Expired | FileRefusal::Invalid) => Self::Denied,
            RpcFailure::File(FileRefusal::Elsewhere) => Self::Server,
            RpcFailure::Other(err) => err,
        }
    }
}

/// A few requests learn the reason of a refusal. All others get a closed error.
fn failure(err: InvocationError, proxy: bool, method: u32) -> RpcFailure {
    if let Some(reason) = crate::group_invite::refusal(method, &err) {
        RpcFailure::Invite(reason)
    } else if let Some(reason) = crate::channel_create::refusal(method, &err) {
        RpcFailure::Channel(reason)
    } else if let Some(reason) = crate::forward::refusal(method, &err) {
        RpcFailure::Forward(reason)
    } else if let Some(reason) = file_refusal(method, &err) {
        RpcFailure::File(reason)
    } else {
        redact(err, proxy, Some(method))
    }
}

fn file_refusal(method: u32, err: &InvocationError) -> Option<FileRefusal> {
    use tl::Identifiable;
    let InvocationError::Rpc(e) = err else {
        return None;
    };
    if method != tl::functions::upload::GetFile::CONSTRUCTOR_ID {
        None
    } else if e.code == 303 && e.is("FILE_MIGRATE") {
        Some(FileRefusal::Elsewhere)
    } else if e.code == 400 && e.name.starts_with("FILE_REFERENCE_") {
        Some(FileRefusal::Expired)
    } else if e.code == 400 && e.is("FILE_ID_INVALID") {
        Some(FileRefusal::Invalid)
    } else {
        None
    }
}

fn redact(err: InvocationError, proxy: bool, method: Option<u32>) -> RpcFailure {
    use InvocationError::*;
    use tl::Identifiable;
    use tl::functions::{channels, messages};
    RpcFailure::Other(match err {
        Rpc(e)
            if e.code == 303
                && (e.is("PHONE_MIGRATE") || e.is("NETWORK_MIGRATE") || e.is("USER_MIGRATE")) =>
        {
            if let Some(dc) = e
                .value
                .and_then(|id| i32::try_from(id).ok())
                .filter(|dc| *dc > 0)
            {
                return RpcFailure::Migrate(dc);
            }
            Failure::Protocol
        }
        Rpc(e) if e.is("SESSION_PASSWORD_NEEDED") => return RpcFailure::Password,
        Rpc(e) if e.is("SLOWMODE_WAIT") => {
            return RpcFailure::SlowMode(e.value.unwrap_or(60).max(1));
        }
        // The account is frozen. Waiting does not help.
        Rpc(e) if e.is("FROZEN_METHOD_INVALID") => Failure::Denied,
        Rpc(e) if e.code == 420 || e.is("FLOOD_WAIT") => {
            Failure::FloodWait(e.value.unwrap_or(60).max(1))
        }
        Rpc(e) if e.is("PHONE_CODE_EXPIRED") || e.is("AUTH_TOKEN_EXPIRED") => Failure::Expired,
        Rpc(e) if e.is("PHONE_CODE_INVALID") || e.is("PHONE_CODE_EMPTY") => Failure::InvalidCode,
        Rpc(e) if e.is("PASSWORD_HASH_INVALID") => Failure::InvalidPassword,
        Rpc(e) if e.is("PHONE_NUMBER_INVALID") => Failure::Input,
        Rpc(e) if e.is("API_ID_INVALID") || e.is("API_ID_PUBLISHED_FLOOD") => Failure::Credentials,
        Rpc(e)
            if method == Some(messages::SearchGlobal::CONSTRUCTOR_ID)
                && e.is("SEARCH_QUERY_EMPTY") =>
        {
            Failure::Input
        }
        Rpc(e) if e.is("USERNAME_NOT_OCCUPIED") || e.is("USERNAME_INVALID") => Failure::UnknownPeer,
        Rpc(e) if e.is("RANDOM_ID_DUPLICATE") => Failure::Unconfirmed,
        Rpc(e) if e.is("AUTH_KEY_DUPLICATED") => Failure::ConflictingSession,
        Rpc(e)
            if e.code == 400
                && e.value.is_none()
                && matches!(
                    (method, e.name.as_str()),
                    (
                        Some(
                            messages::EditChatTitle::CONSTRUCTOR_ID
                                | channels::EditTitle::CONSTRUCTOR_ID
                        ),
                        "CHAT_NOT_MODIFIED" | "CHAT_TITLE_NOT_MODIFIED"
                    ) | (
                        Some(messages::EditChatAbout::CONSTRUCTOR_ID),
                        "CHAT_ABOUT_NOT_MODIFIED" | "CHAT_NOT_MODIFIED"
                    ) | (
                        Some(messages::EditChatDefaultBannedRights::CONSTRUCTOR_ID),
                        "CHAT_NOT_MODIFIED"
                    ) | (
                        Some(messages::SendReaction::CONSTRUCTOR_ID),
                        "MESSAGE_NOT_MODIFIED"
                    )
                ) =>
        {
            return RpcFailure::NotModified;
        }
        Rpc(e) if e.code == 401 => Failure::Revoked,
        Rpc(e) if e.code == 403 || e.code == 400 || e.code == 406 => Failure::Denied,
        Rpc(_) => Failure::Server,
        Session(err) => Failure::Vault(
            err.downcast_ref::<VaultError>()
                .copied()
                .unwrap_or(VaultError::Unavailable),
        ),
        Io(_) if proxy => Failure::Proxy,
        Io(_) | Dropped(_) => Failure::Offline,
        Authentication(_) | Deserialize(_) | Transport(_) | InvalidDc => Failure::Protocol,
    })
}

pub(crate) fn decode<T: tl::Deserializable>(body: &[u8]) -> Result<T, Failure> {
    if body.is_empty() || body.len() > MAX_BODY || !body.len().is_multiple_of(4) {
        return Err(Failure::Protocol);
    }
    let mut cursor = tl::Cursor::from_slice(body);
    let result = T::deserialize(&mut cursor).map_err(|_| Failure::Protocol)?;
    if cursor.pos() != body.len() {
        return Err(Failure::Protocol);
    }
    Ok(result)
}

struct Live {
    client: Client,
    handle: SenderPoolHandle,
    runner: JoinHandle<()>,
    network: Network,
    api_id: i32,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.handle.quit();
        self.runner.abort();
    }
}

/// The same for every connection, so that each of them uses the proxy. The
/// defaults ask the system for its name and can start programs for that.
fn params(network: Network) -> ConnectionParams {
    ConnectionParams {
        device_model: format!("Oblique ({})", std::env::consts::OS),
        app_version: format!("Oblique {}", env!("CARGO_PKG_VERSION")),
        use_ipv6: network.ipv6,
        proxy_url: network.socks5.map(|addr| format!("socks5://{addr}")),
        retry_policy: Box::new(NoRetries),
        ..Default::default()
    }
}

type Answer = Result<Vec<u8>, RpcFailure>;
pub(crate) type Reply = Pin<Box<dyn Future<Output = Answer> + Send>>;
/// The method, the seconds to wait and when the server said so.
type Wait = (u32, u32, Instant);

/// A request on its way. If nobody waits for the answer any more, it is still
/// received: the server may demand a wait before the next such request.
struct Call {
    method: u32,
    reply: Option<Reply>,
    late: mpsc::UnboundedSender<Wait>,
}

impl Future for Call {
    type Output = Answer;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Answer> {
        let reply = self.reply.as_mut().expect("answered once");
        let answer = ready!(reply.as_mut().poll(cx));
        self.reply = None;
        Poll::Ready(answer)
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        let Some(reply) = self.reply.take() else {
            return;
        };
        let (method, late) = (self.method, self.late.clone());
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                match reply.await {
                    Err(RpcFailure::Other(Failure::FloodWait(seconds))) => {
                        let _ = late.send((method, seconds, Instant::now()));
                    }
                    Ok(body) => drop(Zeroizing::new(body)),
                    Err(_) => (),
                }
            });
        }
    }
}

#[cfg(test)]
pub(crate) type Script = Box<dyn Fn(Vec<u8>) -> Answer>;

enum Endpoint {
    Live(Live),
    #[cfg(test)]
    Fixture(std::rc::Rc<dyn Fn(Vec<u8>) -> Answer>),
    #[cfg(test)]
    Slow(std::rc::Rc<dyn Fn(Vec<u8>) -> Reply>, Arc<dyn Centres>),
}

/// What the requests of the account and those beside them have to know of each
/// other at once.
#[derive(Default)]
struct Shared {
    /// When the last answer came which shows that the internet works. See
    /// `within`.
    answered: Cell<Option<Instant>>,
    /// When the account has got its last answer, and how long that took.
    home: Cell<Option<(Instant, Duration)>>,
    /// By method. The account stores a wait only when it is free again.
    waits: RefCell<HashMap<u32, Instant>>,
    /// The session has been refused beside the account, or nothing answers.
    refused: Notify,
    refusal_pending: Cell<bool>,
    doubted: Cell<Option<Instant>>,
}

impl Shared {
    fn wait(&self, method: u32, until: Option<Instant>) {
        if let Some(until) = until {
            let mut waits = self.waits.borrow_mut();
            let known = waits.entry(method).or_insert(until);
            *known = until.max(*known);
        }
    }

    fn check(&self, method: u32) -> Result<(), RpcFailure> {
        let left = self.waits.borrow().get(&method).copied();
        let left = left.map_or(Duration::ZERO, |until| until - Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        let seconds = left.as_secs() + u64::from(left.subsec_nanos() != 0);
        let seconds = u32::try_from(seconds).unwrap_or(u32::MAX);
        Err(RpcFailure::Other(Failure::FloodWait(seconds)))
    }

    fn learn(&self, method: u32, asked: Instant, answer: &Answer) {
        match answer {
            Ok(_) => {
                self.answered.set(Some(Instant::now()));
                self.home.set(Some((Instant::now(), asked.elapsed())));
            }
            Err(RpcFailure::Other(Failure::FloodWait(seconds))) => {
                let wait = Duration::from_secs((*seconds).into());
                self.wait(method, Instant::now().checked_add(wait));
            }
            Err(RpcFailure::Other(Failure::Revoked | Failure::ConflictingSession)) => {
                let now = Instant::now();
                if self.doubted.get().is_none_or(|last| now - last >= DOUBTS) {
                    self.doubted.set(Some(now));
                    self.refusal_pending.set(true);
                    self.refused.notify_one();
                }
            }
            Err(_) => (),
        }
    }
}

/// Requests beside those of the account, on the same connection. They wait for
/// nothing but their own answers and outlive no connection.
#[derive(Clone)]
pub(crate) struct Courier {
    pub(crate) session: Arc<AccountSession>,
    late: mpsc::UnboundedSender<Wait>,
    shared: Rc<Shared>,
    way: Way,
}

#[derive(Clone)]
enum Way {
    /// With the API identity of the account.
    Live(SenderPoolHandle, Network, i32),
    #[cfg(test)]
    Fixture(std::rc::Rc<dyn Fn(Vec<u8>) -> Answer>),
    #[cfg(test)]
    Slow(std::rc::Rc<dyn Fn(Vec<u8>) -> Reply>, Arc<dyn Centres>),
}

impl Courier {
    fn send<R: tl::RemoteCall + tl::Identifiable>(&self, request: &R) -> Result<Call, RpcFailure> {
        let request = request.to_bytes();
        let reply: Reply = match &self.way {
            Way::Live(handle, network, _) => {
                let dc = self.session.home_dc_id();
                let dc = dc.map_err(|e| RpcFailure::Other(e.into()))?;
                let (handle, proxy) = (handle.clone(), network.socks5.is_some());
                Box::pin(async move {
                    timeout(RPC_TIMEOUT, handle.raw_invoke_in_dc(dc, request))
                        .await
                        .map_err(|_| RpcFailure::Other(Failure::Timeout))?
                        .map_err(|err| failure(err, proxy, R::CONSTRUCTOR_ID))
                })
            }
            #[cfg(test)]
            Way::Fixture(script) => Box::pin(std::future::ready(script(request))),
            #[cfg(test)]
            Way::Slow(script, _) => script(request),
        };
        Ok(Call {
            method: R::CONSTRUCTOR_ID,
            reply: Some(reply),
            late: self.late.clone(),
        })
    }

    /// A wait which the server demands is remembered for the whole account.
    pub(crate) async fn ask<R: tl::RemoteCall + tl::Identifiable>(
        &self,
        request: &R,
    ) -> Result<R::Return, RpcFailure> {
        self.shared.check(R::CONSTRUCTOR_ID)?;
        let asked = Instant::now();
        let body = self.send(request)?.await;
        self.shared.learn(R::CONSTRUCTOR_ID, asked, &body);
        if let Err(RpcFailure::Other(Failure::FloodWait(seconds))) = body {
            let wait = (R::CONSTRUCTOR_ID, seconds, Instant::now());
            let _ = self.late.send(wait);
        }
        decode(&Zeroizing::new(body?)).map_err(RpcFailure::Other)
    }

    /// The end of a wait which is known for this method.
    pub(crate) fn ready_at(&self, method: u32) -> Option<Instant> {
        let until = self.shared.waits.borrow().get(&method).copied();
        until.filter(|until| *until > Instant::now())
    }

    /// When the account has got its last answer, and how long that took.
    pub(crate) fn home(&self) -> Option<(Instant, Duration)> {
        self.shared.home.get()
    }
}

pub(crate) struct Wire {
    pub(crate) session: Arc<AccountSession>,
    pub(crate) limits: crate::outbox::Limits,
    pub(crate) statuses: crate::profile::Statuses,
    pub(crate) sharing: crate::sharing::Facts,
    pub(crate) faces: crate::faces::Facts,
    pub(crate) signed: crate::signed::Facts,
    pub(crate) seen: crate::seen::Facts,
    pub(crate) sounds: crate::sounds::Facts,
    // A cached refusal is never a new server wait. Record only actual replies
    // and the precise RPC that failed, even for commands with several requests.
    refused: Cell<Option<(u32, bool)>>,
    late: (mpsc::UnboundedSender<Wait>, mpsc::UnboundedReceiver<Wait>),
    shared: Rc<Shared>,
    endpoint: Endpoint,
    updates: mpsc::Receiver<UpdatesLike>,
    /// Small FIFO inspected by an explicit send. It is still part of the
    /// actor queue, not yet applied to any account state or update counters.
    inspected: VecDeque<UpdatesLike>,
    /// How many packets still in the raw receiver precede the gap.
    before_gap: Option<usize>,
    #[cfg(test)]
    _keep_alive: Option<mpsc::Sender<UpdatesLike>>,
    /// The time a scripted server takes for every answer.
    #[cfg(test)]
    pub(crate) delay: Duration,
}

impl Wire {
    pub(crate) fn open(session: Arc<AccountSession>, api_id: i32, network: Network) -> Self {
        let params = ConnectionParams {
            updates_channel_capacity: ROOM.try_into().expect("room for updates"),
            ..params(network)
        };
        let pool = SenderPool::with_configuration(session.clone(), api_id, params);
        let live = Live {
            handle: pool.handle.thin.clone(),
            client: Client::new(pool.handle),
            runner: tokio::spawn(pool.runner.run()),
            network,
            api_id,
        };
        Self {
            session,
            limits: Default::default(),
            statuses: Default::default(),
            sharing: Default::default(),
            faces: Default::default(),
            signed: Default::default(),
            seen: Default::default(),
            sounds: Default::default(),
            refused: Cell::new(None),
            late: mpsc::unbounded_channel(),
            shared: Default::default(),
            endpoint: Endpoint::Live(live),
            updates: pool.updates,
            before_gap: None,
            inspected: VecDeque::new(),
            #[cfg(test)]
            _keep_alive: None,
            #[cfg(test)]
            delay: Duration::ZERO,
        }
    }

    #[cfg(test)]
    pub(crate) fn fixture(session: Arc<AccountSession>, script: Script) -> Self {
        Self::fixture_with(session, script, mpsc::channel(1).1)
    }

    #[cfg(test)]
    pub(crate) fn fixture_active(session: Arc<AccountSession>, script: Script) -> Self {
        let (tx, updates) = mpsc::channel(1);
        let mut wire = Self::fixture_with(session, script, updates);
        wire._keep_alive = Some(tx);
        wire
    }

    #[cfg(test)]
    pub(crate) fn fixture_with(
        session: Arc<AccountSession>,
        script: Script,
        updates: mpsc::Receiver<UpdatesLike>,
    ) -> Self {
        Self {
            session,
            limits: Default::default(),
            statuses: Default::default(),
            sharing: Default::default(),
            faces: Default::default(),
            signed: Default::default(),
            seen: Default::default(),
            sounds: Default::default(),
            refused: Cell::new(None),
            late: mpsc::unbounded_channel(),
            shared: Default::default(),
            endpoint: Endpoint::Fixture(script.into()),
            updates,
            before_gap: None,
            inspected: VecDeque::new(),
            _keep_alive: None,
            delay: Duration::ZERO,
        }
    }

    #[cfg(test)]
    pub(crate) fn fixture_pending(
        session: Arc<AccountSession>,
        started: tokio::sync::oneshot::Sender<()>,
    ) -> Self {
        let started = Cell::new(Some(started));
        Self::fixture_slow(
            session,
            Box::new(move |_| {
                let started = started.take().expect("unexpected second RPC");
                started.send(()).unwrap();
                Box::pin(std::future::pending())
            }),
        )
    }

    #[cfg(test)]
    pub(crate) fn fixture_slow(
        session: Arc<AccountSession>,
        script: Box<dyn Fn(Vec<u8>) -> Reply>,
    ) -> Self {
        Self::fixture_far(session, script, Arc::new(Nowhere))
    }

    #[cfg(test)]
    pub(crate) fn fixture_far(
        session: Arc<AccountSession>,
        script: Box<dyn Fn(Vec<u8>) -> Reply>,
        centres: Arc<dyn Centres>,
    ) -> Self {
        let (tx, updates) = mpsc::channel(1);
        Self {
            session,
            limits: Default::default(),
            statuses: Default::default(),
            sharing: Default::default(),
            faces: Default::default(),
            signed: Default::default(),
            seen: Default::default(),
            sounds: Default::default(),
            refused: Cell::new(None),
            late: mpsc::unbounded_channel(),
            shared: Default::default(),
            endpoint: Endpoint::Slow(script.into(), centres),
            updates,
            before_gap: None,
            inspected: VecDeque::new(),
            _keep_alive: Some(tx),
            delay: Duration::ZERO,
        }
    }

    pub(crate) fn courier(&self) -> Courier {
        Courier {
            session: self.session.clone(),
            late: self.late.0.clone(),
            shared: self.shared.clone(),
            way: match &self.endpoint {
                Endpoint::Live(live) => Way::Live(live.handle.clone(), live.network, live.api_id),
                #[cfg(test)]
                Endpoint::Fixture(script) => Way::Fixture(script.clone()),
                #[cfg(test)]
                Endpoint::Slow(script, centres) => Way::Slow(script.clone(), centres.clone()),
            },
        }
    }

    /// Tell the requests beside the account what it knows about their methods.
    pub(crate) fn share_waits(&self, methods: &[u32]) {
        for method in methods {
            let until = self.limits.ready_at(*method).map(Instant::from_std);
            self.shared.wait(*method, until);
        }
    }

    /// Packets already received, but not taken yet, and a gap not told yet.
    pub(crate) fn waiting(&self) -> usize {
        self.inspected.len() + self.updates.len() + usize::from(self.before_gap.is_some())
    }

    /// Snapshot for reads which can expose history or authorize a later action.
    /// Unlike quote lookahead, observing it must not move any packet or consume
    /// the pending transport marker. Only the account loop processes recovery.
    pub(crate) fn mutation_clear(&self) -> bool {
        self.waiting() == 0 && !self.shared.refusal_pending.get() && !self.updates.is_closed()
    }

    /// Look at already-received packets without reordering or applying them.
    /// A busy receiver costs at most a small fixed number of inspections; it
    /// must return to the ordinary actor loop rather than outrun recovery.
    pub(crate) fn check_waiting(
        &mut self,
        inspect: impl Fn(&UpdatesLike) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        const LIMIT: usize = 16;
        if self.before_gap.is_some()
            || self.shared.refusal_pending.get()
            || self.updates.is_closed()
        {
            return Err(Failure::Stale);
        }
        for packet in &self.inspected {
            inspect(packet)?;
        }
        loop {
            let count = self.updates.len();
            if count == 0 {
                return Ok(());
            }
            if count > LIMIT - self.inspected.len() {
                return Err(Failure::Stale);
            }
            let packet = self.updates.try_recv().map_err(|_| Failure::Stale)?;
            self.note_raw_take();
            let result = inspect(&packet);
            self.inspected.push_back(packet);
            result?;
            if self.before_gap.is_some() {
                return Err(Failure::Stale);
            }
        }
    }

    /// Whatever has been received so far is older than these people.
    pub(crate) fn keep_statuses(&self, users: &[tl::enums::User]) {
        self.statuses.keep(users, self.waiting());
    }

    /// A read was given up, and nothing has answered for a while. See `next`.
    pub(crate) fn doubt(&self) {
        self.shared.refusal_pending.set(true);
        self.shared.refused.notify_one();
    }

    /// The next update. A session which has been refused for a picture makes
    /// the account ask for missed updates, and the answer to that decides. So
    /// does a connection which may be dead. It also asks when packets have been
    /// thrown away.
    pub(crate) async fn next(&mut self) -> Result<UpdatesLike, Failure> {
        if let Some(packet) = self.inspected.pop_front() {
            return Ok(packet);
        }
        if self.before_gap == Some(0) {
            self.before_gap = None;
            return Ok(UpdatesLike::ConnectionClosed);
        }
        let update = tokio::select! {
            biased;
            update = self.updates.recv() => update.ok_or(Failure::Offline)?,
            _ = self.shared.refused.notified() => {
                self.shared.refusal_pending.set(false);
                return Ok(UpdatesLike::ConnectionClosed);
            }
        };
        self.note_raw_take();
        Ok(update)
    }

    fn note_raw_take(&mut self) {
        let left = self.updates.len();
        // Nobody else makes room, so a full buffer is seen here.
        if left + 1 >= ROOM {
            self.before_gap.get_or_insert(ROOM);
        }
        if let Some(before) = &mut self.before_gap {
            *before -= 1;
        }
    }

    pub(crate) fn take_wait(
        &self,
        destination: Option<crate::PeerId>,
    ) -> Option<(u32, Option<crate::PeerId>)> {
        let (method, slow) = self.refused.take()?;
        Some((method, if slow { destination } else { None }))
    }

    /// A wait demanded in an answer nobody waited for, and what is left of it.
    pub(crate) fn late_wait(&mut self) -> Option<(u32, u32)> {
        let (method, seconds, at) = self.late.1.try_recv().ok()?;
        let passed = u32::try_from(at.elapsed().as_secs()).unwrap_or(u32::MAX);
        Some((method, seconds.saturating_sub(passed)))
    }

    pub(crate) async fn invoke<R: tl::RemoteCall + tl::Identifiable>(
        &self,
        request: &R,
    ) -> Result<R::Return, RpcFailure> {
        let body = self.raw(request).await?;
        decode(&body).map_err(RpcFailure::Other)
    }

    // Generated TL readers discard unknown flag bits. On a content export
    // boundary, demand a lossless round trip before trusting the decoded flags.
    pub(crate) async fn checked<R: tl::RemoteCall + tl::Identifiable>(
        &self,
        request: &R,
    ) -> Result<R::Return, Failure>
    where
        R::Return: tl::Serializable,
    {
        use tl::Serializable;
        let body = self.raw(request).await?;
        let decoded: R::Return = decode(&body)?;
        if Zeroizing::new(decoded.to_bytes()) != body {
            return Err(Failure::Unsupported);
        }
        Ok(decoded)
    }

    /// For a request whose answer alone may be at fault. That says nothing
    /// about the connection, which `Failure::Protocol` would end.
    pub(crate) async fn invoke_apart<R: tl::RemoteCall + tl::Identifiable>(
        &self,
        request: &R,
    ) -> Result<R::Return, Failure> {
        let body = self.raw(request).await?;
        decode(&body).map_err(|_| Failure::Unsupported)
    }

    pub(crate) async fn checked_read_origin<R: tl::RemoteCall + tl::Identifiable>(
        &self,
        request: &R,
    ) -> Result<R::Return, CheckedReadError>
    where
        R::Return: tl::Serializable,
    {
        use tl::Serializable;
        let body = self
            .raw(request)
            .await
            .map_err(|error| CheckedReadError::Transport(error.into()))?;
        let decoded: R::Return = decode(&body).map_err(CheckedReadError::Payload)?;
        if Zeroizing::new(decoded.to_bytes()) != body {
            return Err(CheckedReadError::Payload(Failure::Unsupported));
        }
        Ok(decoded)
    }

    async fn raw<R: tl::RemoteCall + tl::Identifiable>(
        &self,
        request: &R,
    ) -> Result<Zeroizing<Vec<u8>>, RpcFailure> {
        self.refused.set(None);
        self.limits
            .check(R::CONSTRUCTOR_ID, None)
            .map_err(RpcFailure::Other)?;
        self.shared.check(R::CONSTRUCTOR_ID)?;
        #[cfg(test)]
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        let asked = Instant::now();
        let body = self.courier().send(request)?.await;
        if let Err(error @ (RpcFailure::Other(Failure::FloodWait(_)) | RpcFailure::SlowMode(_))) =
            &body
        {
            self.refused.set(Some((
                R::CONSTRUCTOR_ID,
                matches!(error, RpcFailure::SlowMode(_)),
            )));
        }
        self.shared.learn(R::CONSTRUCTOR_ID, asked, &body);
        body.map(Zeroizing::new)
    }

    /// One limit for several reads in a row. Running out of it soon after an
    /// answer means a slow server, not a broken connection, which must stay
    /// usable. Silence during the last half of the limit counts as a broken
    /// one, even if the first requests went well.
    /// Only reads: the result of an interrupted change would be unknown.
    pub(crate) async fn within<T, E: From<Failure>>(
        &self,
        limit: Duration,
        reads: impl Future<Output = Result<T, E>>,
    ) -> Result<T, E> {
        let half = Instant::now() + limit / 2;
        match timeout(limit, reads).await {
            Ok(result) => result,
            Err(_) if self.shared.answered.get().is_some_and(|at| at >= half) => {
                Err(Failure::Slow.into())
            }
            Err(_) => Err(Failure::Timeout.into()),
        }
    }

    pub(crate) async fn migrate(&self, dc: i32) -> Result<(), Failure> {
        let old = self.session.home_dc_id()?;
        if dc == old || self.session.dc_option(dc)?.is_none() || self.session.owner()?.is_some() {
            return Err(Failure::Protocol);
        }
        match &self.endpoint {
            Endpoint::Live(live) => {
                live.handle.disconnect_from_dc(old);
            }
            #[cfg(test)]
            Endpoint::Fixture(_) | Endpoint::Slow(..) => {}
        }
        self.session.set_home_dc_id(dc).await?;
        Ok(())
    }

    pub(crate) async fn password(
        &self,
        password: Zeroizing<String>,
        login: &crate::account::LoginControl,
    ) -> Result<(), Failure> {
        let tl::enums::account::Password::Password(info) =
            self.invoke(&tl::functions::account::GetPassword {}).await?;
        login.check()?;
        if !info.has_password
            || info.srp_id.is_none()
            || info.srp_b.as_ref().is_none_or(Vec::is_empty)
            || info.secure_random.is_empty()
            || matches!(
                info.current_algo,
                None | Some(tl::enums::PasswordKdfAlgo::Unknown)
            )
        {
            return Err(Failure::Unsupported);
        }
        #[cfg(not(test))]
        let Endpoint::Live(live) = &self.endpoint;
        #[cfg(test)]
        let Endpoint::Live(live) = &self.endpoint else {
            return Err(Failure::Unsupported);
        };
        match timeout(
            RPC_TIMEOUT,
            live.client
                .check_password(PasswordToken::new(info), password.as_bytes()),
        )
        .await
        {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(SignInError::InvalidPassword(_))) => Err(Failure::InvalidPassword),
            Ok(Err(SignInError::Other(err))) => {
                Err(redact(err, live.network.socks5.is_some(), None).into())
            }
            Ok(Err(_)) => Err(Failure::Unsupported),
            Err(_) => Err(Failure::Timeout),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use grammers_client::sender::RpcError;

    #[test]
    fn errors_are_closed_and_flood_wait_is_not_retried() {
        let rpc = |code, name: &str, value| {
            redact(
                InvocationError::Rpc(RpcError {
                    code,
                    name: name.to_owned(),
                    value,
                    caused_by: None,
                }),
                false,
                None,
            )
        };
        assert_eq!(
            rpc(420, "FLOOD_WAIT", Some(86)),
            RpcFailure::Other(Failure::FloodWait(86))
        );
        assert_eq!(
            rpc(420, "SLOWMODE_WAIT", Some(300)),
            RpcFailure::SlowMode(300)
        );
        assert_eq!(
            rpc(303, "PHONE_MIGRATE", None),
            RpcFailure::Other(Failure::Protocol)
        );
        assert_eq!(
            rpc(401, "SESSION_PASSWORD_NEEDED", None),
            RpcFailure::Password
        );
        assert_eq!(
            rpc(401, "SESSION_REVOKED", None),
            RpcFailure::Other(Failure::Revoked)
        );
        assert_eq!(
            rpc(406, "AUTH_KEY_DUPLICATED", None),
            RpcFailure::Other(Failure::ConflictingSession)
        );
        assert_eq!(
            rpc(400, "PHONE_CODE_EXPIRED", None),
            RpcFailure::Other(Failure::Expired)
        );
        // Nobody has this public name. Any other refusal is not that answer.
        for name in ["USERNAME_NOT_OCCUPIED", "USERNAME_INVALID"] {
            assert_eq!(
                rpc(400, name, None),
                RpcFailure::Other(Failure::UnknownPeer)
            );
        }
        assert_eq!(
            rpc(400, "PASSWORD_HASH_INVALID", None),
            RpcFailure::Other(Failure::InvalidPassword)
        );
        let err: Failure = rpc(403, "private-error-detail", None).into();
        assert!(!err.to_string().contains("private-error-detail"));
    }

    #[test]
    fn chat_not_modified_is_typed_without_changing_public_failures() {
        use tl::Identifiable;
        use tl::functions::{channels, messages, updates};

        let rpc = |method, code, name: &str, value| {
            redact(
                InvocationError::Rpc(RpcError {
                    code,
                    name: name.to_owned(),
                    value,
                    caused_by: None,
                }),
                false,
                Some(method),
            )
        };
        for (method, name) in [
            (messages::EditChatTitle::CONSTRUCTOR_ID, "CHAT_NOT_MODIFIED"),
            (
                channels::EditTitle::CONSTRUCTOR_ID,
                "CHAT_TITLE_NOT_MODIFIED",
            ),
            (
                messages::EditChatAbout::CONSTRUCTOR_ID,
                "CHAT_ABOUT_NOT_MODIFIED",
            ),
            (messages::EditChatAbout::CONSTRUCTOR_ID, "CHAT_NOT_MODIFIED"),
            (
                messages::EditChatDefaultBannedRights::CONSTRUCTOR_ID,
                "CHAT_NOT_MODIFIED",
            ),
        ] {
            let result = rpc(method, 400, name, None);
            assert_eq!(result, RpcFailure::NotModified);
            assert_eq!(Failure::from(result), Failure::Denied);
            assert_eq!(
                rpc(method, 403, name, None),
                RpcFailure::Other(Failure::Denied)
            );
            assert_eq!(
                rpc(method, 400, name, Some(1)),
                RpcFailure::Other(Failure::Denied)
            );
            assert_eq!(
                rpc(updates::GetState::CONSTRUCTOR_ID, 400, name, None),
                RpcFailure::Other(Failure::Denied)
            );
        }
        assert_eq!(
            rpc(
                messages::EditChatTitle::CONSTRUCTOR_ID,
                400,
                "CHAT_ABOUT_NOT_MODIFIED",
                None
            ),
            RpcFailure::Other(Failure::Denied)
        );
    }

    #[test]
    fn only_the_request_for_a_channel_learns_why_there_is_none() {
        use crate::ChannelRefusal::*;
        use tl::Identifiable;
        use tl::functions::{channels, messages, updates};
        let refused = |method, code, name: &str| {
            let error = RpcError {
                code,
                name: name.to_owned(),
                value: None,
                caused_by: None,
            };
            failure(InvocationError::Rpc(error), false, method)
        };
        let create = channels::CreateChannel::CONSTRUCTOR_ID;
        for (code, name, reason) in [
            (400, "CHANNELS_TOO_MUCH", TooMany),
            (403, "USER_RESTRICTED", Restricted),
            (406, "USER_RESTRICTED", Restricted),
            (400, "NO_CHAT_TITLE", Title),
            (400, "CHAT_TITLE_EMPTY", Title),
            (400, "CHAT_ABOUT_TOO_LONG", About),
        ] {
            let result = refused(create, code, name);
            assert_eq!(result, RpcFailure::Channel(reason), "{name}");
            assert_eq!(Failure::from(result), Failure::Denied);
            for other in [
                messages::CreateChat::CONSTRUCTOR_ID,
                messages::AddChatUser::CONSTRUCTOR_ID,
                channels::InviteToChannel::CONSTRUCTOR_ID,
                channels::EditTitle::CONSTRUCTOR_ID,
                updates::GetChannelDifference::CONSTRUCTOR_ID,
            ] {
                let expected = RpcFailure::Other(Failure::Denied);
                assert_eq!(refused(other, code, name), expected, "{name}");
            }
            // An inner error does not tell that there is no channel.
            let expected = RpcFailure::Other(Failure::Server);
            assert_eq!(refused(create, 500, name), expected, "{name}");
        }
        for (name, reason) in [
            ("SOMETHING_NEW", RpcFailure::Other(Failure::Denied)),
            ("FLOOD_WAIT", RpcFailure::Other(Failure::FloodWait(60))),
        ] {
            assert_eq!(refused(create, 400, name), reason);
        }
        // A frozen account cannot wait until it may.
        for (name, reason) in [
            ("FROZEN_METHOD_INVALID", Failure::Denied),
            ("SOMETHING_NEW", Failure::FloodWait(60)),
        ] {
            let expected = RpcFailure::Other(reason);
            assert_eq!(refused(create, 420, name), expected, "{name}");
        }
        let invite = refused(messages::AddChatUser::CONSTRUCTOR_ID, 400, "USER_KICKED");
        assert_eq!(invite, RpcFailure::Invite(crate::InviteRefusal::Removed));
        // Its own search says so in other words.
        for (search, reason) in [
            (messages::SearchGlobal::CONSTRUCTOR_ID, Failure::Input),
            (messages::Search::CONSTRUCTOR_ID, Failure::Denied),
        ] {
            let expected = RpcFailure::Other(reason);
            assert_eq!(refused(search, 400, "SEARCH_QUERY_EMPTY"), expected);
        }
    }

    /// Other requests get the error which they have always got.
    #[test]
    fn only_a_request_for_a_file_learns_what_is_wrong_with_it() {
        use tl::Identifiable;
        use tl::functions::{messages, upload};
        let refused = |method, code, name: &str| {
            let error = RpcError {
                code,
                name: name.to_owned(),
                value: None,
                caused_by: None,
            };
            failure(InvocationError::Rpc(error), false, method)
        };
        for (code, name, refusal, whole) in [
            (303, "FILE_MIGRATE", FileRefusal::Elsewhere, Failure::Server),
            (
                400,
                "FILE_REFERENCE_EXPIRED",
                FileRefusal::Expired,
                Failure::Denied,
            ),
            (
                400,
                "FILE_ID_INVALID",
                FileRefusal::Invalid,
                Failure::Denied,
            ),
        ] {
            let answer = refused(upload::GetFile::CONSTRUCTOR_ID, code, name);
            assert_eq!(answer, RpcFailure::File(refusal), "{name}");
            assert_eq!(Failure::from(answer), whole, "{name}");
            let other = refused(messages::GetHistory::CONSTRUCTOR_ID, code, name);
            assert!(matches!(other, RpcFailure::Other(_)), "{name}");
        }
    }

    #[test]
    fn only_the_request_which_forwards_learns_why_nothing_was_forwarded() {
        use crate::ForwardRefusal::*;
        use tl::Identifiable;
        use tl::functions::messages;
        let refused = |method, code, name: &str, value| {
            let error = RpcError {
                code,
                name: name.to_owned(),
                value,
                caused_by: None,
            };
            failure(InvocationError::Rpc(error), false, method)
        };
        let forward = messages::ForwardMessages::CONSTRUCTOR_ID;
        for (code, name, value, reason) in [
            (400, "CHAT_FORWARDS_RESTRICTED", None, Protected),
            (400, "USER_BANNED_IN_CHANNEL", None, Banned),
            (400, "PEER_FLOOD", None, Flood),
            (403, "ALLOW_PAYMENT_REQUIRED", Some(5), Paid),
            (400, "TOPIC_CLOSED", None, TopicClosed),
            (400, "VOICE_MESSAGES_FORBIDDEN", None, Voice),
        ] {
            let result = refused(forward, code, name, value);
            assert_eq!(result, RpcFailure::Forward(reason), "{name}");
            assert_eq!(Failure::from(result), Failure::Denied);
            let text = messages::SendMessage::CONSTRUCTOR_ID;
            let expected = RpcFailure::Other(Failure::Denied);
            assert_eq!(refused(text, code, name, value), expected, "{name}");
            // An inner error does not tell that nothing was forwarded.
            let expected = RpcFailure::Other(Failure::Server);
            assert_eq!(refused(forward, 500, name, value), expected, "{name}");
        }
        for (code, name, expected) in [
            (400, "SOMETHING_NEW", Failure::Denied),
            (420, "FLOOD_WAIT", Failure::FloodWait(60)),
            (500, "RANDOM_ID_DUPLICATE", Failure::Unconfirmed),
        ] {
            let result = refused(forward, code, name, None);
            assert_eq!(result, RpcFailure::Other(expected), "{name}");
        }
    }

    #[test]
    fn malformed_and_oversized_tl_fails_closed() {
        use tl::Serializable;
        let mut packet = true.to_bytes();
        assert_eq!(decode::<bool>(&packet), Ok(true));
        for n in 0..packet.len() {
            assert!(decode::<bool>(&packet[..n]).is_err());
        }
        packet.extend_from_slice(&[0; 4]);
        assert!(decode::<bool>(&packet).is_err());
        assert!(decode::<bool>(&vec![0; MAX_BODY + 4]).is_err());
        assert!(decode::<tl::enums::Updates>(&[0; 4]).is_err());
    }
}
