// SPDX-License-Identifier: GPL-3.0-or-later
//! The other data centres of Telegram, as a guest of the account: how it signs
//! in there, and when one of them is left alone. No trouble with them reaches
//! the account. MawGram 005e8da8, mtproto/mtp_instance.cpp.
use crate::{
    Failure, Vault,
    wire::{Courier, FileRefusal, Line, RpcFailure, waits_of},
};
use grammers_client::tl::{Identifiable, RemoteCall, enums as e, functions as f};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    future::{Future, poll_fn},
    pin::Pin,
    rc::Rc,
    sync::Arc,
    task::Poll,
    time::Duration,
};
use tokio::{
    sync::Mutex,
    time::{Instant, timeout},
};
use zeroize::Zeroize;

const EXPORT: u32 = f::auth::ExportAuthorization::CONSTRUCTOR_ID;

/// For a connection with a new key, which takes about six answers. Twice as
/// long after each failure, because a stopped attempt keeps nothing.
const OPEN: Duration = Duration::from_secs(15);
const LONGEST: Duration = Duration::from_secs(120);
/// As long as the account waits for an answer.
const ANSWER: Duration = Duration::from_secs(30);
/// After so much silence a connection has to show first that it still works.
const SILENT: Duration = Duration::from_secs(15);
/// Without a request it is closed.
const IDLE: Duration = Duration::from_secs(50);
/// Open at a time.
const LINES: usize = 4;
/// After one failure of the network after the other.
const PAUSES: [Duration; 4] = [
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_secs(120),
    Duration::from_secs(600),
];
/// So many of them in a row can mean the line of the person, see `pause`.
const DOUBTFUL: usize = 3;
/// After an answer which nobody can read, such as "too many connections".
const GARBLED: Duration = Duration::from_secs(120);
const REFUSED: Duration = Duration::from_secs(600);
/// New authorizations in a day, so that no fault can make many of them.
const SPENT: usize = 3;
const DAY: Duration = Duration::from_secs(24 * 3600);
/// Longer than any worker runs.
const EVER: Duration = Duration::from_secs(365 * 24 * 3600);
/// For the sign-out everywhere. The person waits for it.
const LEAVE: Duration = Duration::from_secs(5);

/// A data centre which is not asked until then.
#[derive(Clone, Copy)]
pub(crate) struct Shut {
    pub until: Instant,
    /// Telegram wants it.
    pub demanded: bool,
}

pub(crate) enum Refusal {
    /// See `Guests::shut`.
    Shut,
    /// Nobody needs the answer any more.
    Unseen,
    /// `Guests::enter` has to be called again: the connection was idle for long.
    Closed,
    /// The same, for a new authorization.
    SignedOut,
    /// The answer to this request.
    Rpc(RpcFailure),
}

/// What outlives the connection of the account.
#[derive(Default)]
struct Known {
    /// After trouble with the network. A new connection of the account ends it.
    paused: Option<Instant>,
    /// How often in a row.
    lost: usize,
    refused: Option<Shut>,
    spent: Vec<Instant>,
    /// An unknown file has already been a reason to sign in again.
    guessed: bool,
}

/// A stored transport key alone proves no account identity.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum GuestAuth {
    #[default]
    New,
    Unverified,
    Verified,
}

#[derive(Default)]
struct Place {
    line: Option<Line>,
    auth: GuestAuth,
    /// Telegram has denied it, and no good answer has come since.
    doubted: bool,
    /// A good answer has come.
    proven: bool,
    /// The last answer on this connection. None if it is closed.
    heard: Option<Instant>,
}

impl Place {
    fn rest(&mut self) {
        self.heard = None;
        if let Some(line) = &self.line {
            line.rest();
        }
    }

    fn close(&mut self) {
        (self.line, self.heard) = (None, None);
    }
}

/// `Guests` and `Place` must never get a `Debug`: there are keys in them.
pub(crate) struct Guests {
    vault: Arc<dyn Vault>,
    courier: RefCell<Option<Courier>>,
    owner: Cell<Option<i64>>,
    known: RefCell<HashMap<i32, Known>>,
    /// Locked for a whole step, so an unlocked one is not in use.
    places: RefCell<HashMap<i32, Rc<Mutex<Place>>>>,
}

impl Guests {
    pub(crate) fn new(vault: Arc<dyn Vault>) -> Self {
        Self {
            vault,
            courier: Default::default(),
            owner: Default::default(),
            known: Default::default(),
            places: Default::default(),
        }
    }

    /// Before each round of the account. None without a signed-in connection:
    /// all others end with it.
    pub(crate) fn attach(&self, courier: Option<Courier>) {
        let Some(new) = courier else {
            self.places.borrow_mut().clear();
            *self.courier.borrow_mut() = None;
            return;
        };
        let mut courier = self.courier.borrow_mut();
        if courier.is_some() {
            return;
        }
        let mut known = self.known.borrow_mut();
        let owner = new.session.owner().ok().flatten();
        if self.owner.replace(owner) != owner {
            known.clear();
        }
        for one in known.values_mut() {
            (one.paused, one.lost) = (None, 0);
        }
        *courier = Some(new);
    }

    /// The methods whose waits concern these connections.
    pub(crate) fn waits(&self) -> Vec<u32> {
        let courier = self.courier.borrow();
        let abroad = courier.as_ref().map(|c| c.session.abroad());
        let abroad = abroad.unwrap_or_default().into_iter().map(waits_of);
        abroad.chain([EXPORT]).collect()
    }

    pub(crate) fn shut(&self, dc: i32) -> Option<Shut> {
        let courier = self.courier.borrow();
        let demanded = courier.as_ref().and_then(|c| c.ready_at(waits_of(dc)));
        let known = self.known.borrow();
        let known = known.get(&dc);
        let shut = |demanded| move |until| Shut { until, demanded };
        let reasons = [
            demanded.map(shut(true)),
            known.and_then(|known| known.paused).map(shut(false)),
            known.and_then(|known| known.refused),
        ];
        let now = Instant::now();
        let reasons = reasons.into_iter().flatten().filter(|s| s.until > now);
        reasons.max_by_key(|shut| shut.until)
    }

    /// Connect and sign in, as far as needed. Afterwards `ask` can follow.
    /// With `stop` nothing new is begun.
    pub(crate) async fn enter(&self, dc: i32, stop: &Cell<bool>) -> Result<(), Refusal> {
        let (courier, place) = self.place(dc).ok_or(Refusal::Unseen)?;
        let mut place = place.lock().await;
        if self.shut(dc).is_some() {
            return Err(Refusal::Shut);
        }
        self.open(&courier, dc, &mut place).await?;
        if place.auth == GuestAuth::Verified {
            return Ok(());
        }
        if stop.get() {
            return Err(Refusal::Unseen);
        }
        if place.auth == GuestAuth::Unverified {
            self.verify_restored(&courier, dc, &mut place).await?;
            if place.auth == GuestAuth::Verified {
                return Ok(());
            }
        }
        if stop.get() {
            return Err(Refusal::Unseen);
        }
        self.sign_in(&courier, dc, &mut place).await
    }

    /// Only after `enter`.
    pub(crate) async fn ask<R: RemoteCall + Identifiable>(
        &self,
        dc: i32,
        request: &R,
    ) -> Result<R::Return, Refusal> {
        let (courier, place) = self.place(dc).ok_or(Refusal::Unseen)?;
        let mut place = place.lock().await;
        if self.shut(dc).is_some() {
            return Err(Refusal::Shut);
        }
        let Some(line) = place
            .line
            .as_ref()
            .filter(|_| place.heard.is_some() && place.auth == GuestAuth::Verified)
        else {
            return Err(Refusal::Closed);
        };
        let begun = Instant::now();
        let error = match courier.ask_there(line, ANSWER, request).await {
            Ok(answer) => {
                place.heard = Some(Instant::now());
                (place.doubted, place.proven) = (false, true);
                self.know(dc, |known| known.lost = 0);
                return Ok(answer);
            }
            Err(error) => error,
        };
        match error {
            RpcFailure::Other(Failure::Revoked) => {
                place.heard = Some(Instant::now());
                place.auth = GuestAuth::New;
                if std::mem::replace(&mut place.doubted, true) {
                    self.refuse(dc, REFUSED);
                    return Err(Refusal::Shut);
                }
                Err(Refusal::SignedOut)
            }
            // MawGram takes it for a missing authorization as well.
            RpcFailure::File(FileRefusal::Invalid)
                if !place.proven
                    && !self.know(dc, |known| std::mem::replace(&mut known.guessed, true)) =>
            {
                place.heard = Some(Instant::now());
                place.auth = GuestAuth::New;
                Err(Refusal::SignedOut)
            }
            RpcFailure::Other(
                Failure::FloodWait(_) | Failure::ConflictingSession | Failure::Protocol,
            ) => {
                self.trouble(&courier, dc, &mut place, begun, &error);
                Err(Refusal::Shut)
            }
            RpcFailure::Other(Failure::Timeout | Failure::Offline | Failure::Proxy) => {
                self.trouble(&courier, dc, &mut place, begun, &error);
                Err(Refusal::Rpc(error))
            }
            error => {
                place.heard = Some(Instant::now());
                Err(Refusal::Rpc(error))
            }
        }
    }

    /// When a connection has been idle for so long that `sweep` closes it.
    pub(crate) fn idle_at(&self) -> Option<Instant> {
        let places = self.places.borrow();
        let heard = places.values().filter_map(|p| p.try_lock().ok()?.heard);
        Some(heard.min()? + IDLE)
    }

    pub(crate) fn sweep(&self) {
        for place in self.places.borrow().values() {
            if let Ok(mut place) = place.try_lock()
                && place.heard.is_some_and(|heard| heard.elapsed() >= IDLE)
            {
                place.rest();
            }
        }
    }

    /// The account has signed out, and these keys go with it. Nothing is
    /// written, because the record has been erased.
    pub(crate) async fn sign_out(&self) {
        let Some(courier) = self.courier.borrow().clone() else {
            return;
        };
        let known = courier.session.abroad();
        let known = known.into_iter().filter(|dc| courier.session.has_key(*dc));
        let mut all: Vec<Pin<Box<dyn Future<Output = ()> + '_>>> = Vec::new();
        for dc in known {
            all.push(Box::pin(async move {
                let Some((courier, place)) = self.place(dc) else {
                    return;
                };
                let mut place = place.lock().await;
                if place.line.is_none() {
                    place.line = courier.line(dc).await;
                }
                if let Some(line) = &place.line
                    && (place.auth == GuestAuth::Verified
                        || self_identity(&courier, line, LEAVE).await == Ok(Some(true)))
                {
                    let _ = courier.ask_there(line, LEAVE, &f::auth::LogOut {}).await;
                }
            }));
        }
        let everywhere = poll_fn(|cx| {
            all.retain_mut(|one| one.as_mut().poll(cx).is_pending());
            match all.is_empty() {
                true => Poll::Ready(()),
                false => Poll::Pending,
            }
        });
        let _ = timeout(LEAVE, everywhere).await;
        // Whoever signs in again wants new authorizations. Only a wait which
        // Telegram demands is still true.
        for known in self.known.borrow_mut().values_mut() {
            known.spent.clear();
            known.refused = known.refused.filter(|shut| shut.demanded);
        }
    }

    fn place(&self, dc: i32) -> Option<(Courier, Rc<Mutex<Place>>)> {
        let courier = self.courier.borrow().clone()?;
        let mut places = self.places.borrow_mut();
        let place = places.entry(dc).or_insert_with(|| {
            let auth = if courier.session.has_key(dc) {
                GuestAuth::Unverified
            } else {
                GuestAuth::New
            };
            Rc::new(Mutex::new(Place {
                auth,
                ..Default::default()
            }))
        });
        let place = place.clone();
        Some((courier, place))
    }

    fn know<T>(&self, dc: i32, what: impl FnOnce(&mut Known) -> T) -> T {
        what(self.known.borrow_mut().entry(dc).or_default())
    }

    async fn open(&self, courier: &Courier, dc: i32, place: &mut Place) -> Result<(), Refusal> {
        match place.heard {
            Some(heard) if heard.elapsed() < SILENT => return Ok(()),
            Some(_) => (),
            None => self.make_room(dc),
        }
        loop {
            if place.line.is_none() {
                place.line = courier.line(dc).await;
            }
            let Some(line) = &place.line else {
                self.refuse(dc, GARBLED);
                return Err(Refusal::Shut);
            };
            let begun = Instant::now();
            // The time in which home answers tells how slow the line of the
            // person is.
            let slow = courier.home().map_or(Duration::ZERO, |(_, time)| time * 8);
            let lost = self.know(dc, |known| known.lost.min(3));
            let limit = slow.max(OPEN * (1 << lost)).min(LONGEST);
            let ping = f::Ping { ping_id: 1 };
            let Err(error) = courier.ask_there(line, limit, &ping).await else {
                place.heard = Some(Instant::now());
                let key = line.key();
                if key.is_some_and(|key| courier.session.learn_key(dc, &key)) {
                    place.auth = GuestAuth::New;
                }
                return Ok(());
            };
            let refused = matches!(
                error,
                RpcFailure::Other(Failure::Revoked | Failure::ConflictingSession)
            );
            if refused && courier.session.has_key(dc) {
                // Once more with a new key.
                self.forget(courier, dc, place);
                if !self.exhausted(dc) {
                    continue;
                }
            } else {
                self.trouble(courier, dc, place, begun, &error);
            }
            return Err(Refusal::Shut);
        }
    }

    /// Recheck a restored key or an import whose answer was lost. Keep the key
    /// on transient errors, without exporting again or reading any pictures.
    async fn verify_restored(
        &self,
        courier: &Courier,
        dc: i32,
        place: &mut Place,
    ) -> Result<(), Refusal> {
        let line = place.line.as_ref().ok_or(Refusal::Closed)?;
        let begun = Instant::now();
        match self_identity(courier, line, ANSWER).await {
            Ok(Some(true)) => {
                place.auth = GuestAuth::Verified;
                place.heard = Some(Instant::now());
                Ok(())
            }
            Ok(Some(false)) => {
                self.forget(courier, dc, place);
                self.refuse(dc, EVER);
                Err(Refusal::Shut)
            }
            Ok(None) => {
                self.refuse(dc, GARBLED);
                Err(Refusal::Shut)
            }
            // Only a definitive refusal of this authorization allows a fresh
            // import; a failed/unsupported identity query does not.
            Err(RpcFailure::Other(Failure::Revoked)) => {
                place.auth = GuestAuth::New;
                Ok(())
            }
            Err(error) => {
                self.trouble(courier, dc, place, begun, &error);
                Err(Refusal::Shut)
            }
        }
    }

    /// Home gives out an authorization, which is good for one import.
    async fn sign_in(&self, courier: &Courier, dc: i32, place: &mut Place) -> Result<(), Refusal> {
        if self.exhausted(dc) {
            return Err(Refusal::Shut);
        }
        // Import can succeed remotely before the worker gets its answer. A
        // new foreign authorization must have a recoverable local key first.
        // Leave already authorized centres and the home connection alone.
        if !courier.session.has_key(dc) || courier.session.checkpoint(self.vault.as_ref()).is_err()
        {
            self.refuse(dc, GARBLED);
            return Err(Refusal::Shut);
        }
        let begun = Instant::now();
        let export = f::auth::ExportAuthorization { dc_id: dc };
        let e::auth::ExportedAuthorization::Authorization(mut exported) =
            match courier.ask(&export).await {
                Ok(exported) => exported,
                Err(error) => {
                    match (&error, courier.ready_at(EXPORT)) {
                        (RpcFailure::Other(Failure::FloodWait(_)), Some(until)) => {
                            let demanded = true;
                            self.know(dc, |k| k.refused = Some(Shut { until, demanded }));
                        }
                        // The connection of the account is in trouble.
                        (
                            RpcFailure::Other(Failure::Timeout | Failure::Offline | Failure::Proxy),
                            _,
                        ) => self.know(dc, |k| k.paused = Some(Instant::now() + PAUSES[0])),
                        _ => self.trouble(courier, dc, place, begun, &error),
                    }
                    return Err(Refusal::Shut);
                }
            };
        let owner = courier.session.owner().ok().flatten().filter(|id| *id > 0);
        // auth.exportedAuthorization.id is the current user, not an opaque
        // token. Refuse an inconsistent response before sending any bytes.
        if Some(exported.id) != owner {
            exported.bytes.zeroize();
            self.refuse(dc, EVER);
            return Err(Refusal::Shut);
        }
        let Some(line) = &place.line else {
            exported.bytes.zeroize();
            return Err(Refusal::Closed);
        };
        self.know(dc, |known| known.spent.push(Instant::now()));
        let mut import = f::auth::ImportAuthorization {
            id: exported.id,
            bytes: exported.bytes,
        };
        let answer = courier.ask_there(line, ANSWER, &import).await;
        import.bytes.zeroize();
        if let Some(key) = line.key() {
            courier.session.learn_key(dc, &key);
        }
        match answer {
            Ok(e::auth::Authorization::Authorization(mut done)) => {
                done.future_auth_token.zeroize();
                // An absent identity proves neither this user nor another.
                // Keep the checkpointed key pending and ask that same DC for
                // self; never let a missing id authorize the first file.
                if done.user.id() <= 0 {
                    place.auth = GuestAuth::Unverified;
                    self.keep(courier);
                    self.verify_restored(courier, dc, place).await?;
                    return if place.auth == GuestAuth::Verified {
                        Ok(())
                    } else {
                        // Only an explicit revocation reached this branch.
                        // Retry in a later request, never inside this import.
                        self.refuse(dc, GARBLED);
                        Err(Refusal::Shut)
                    };
                }
                if Some(done.user.id()) != owner {
                    self.forget(courier, dc, place);
                    self.refuse(dc, EVER);
                    return Err(Refusal::Shut);
                }
            }
            Ok(e::auth::Authorization::SignUpRequired(_)) => {
                self.forget(courier, dc, place);
                self.refuse(dc, EVER);
                return Err(Refusal::Shut);
            }
            Err(error) => {
                if let RpcFailure::Other(Failure::Timeout | Failure::Offline | Failure::Proxy) =
                    error
                {
                    // Telegram may have done it. If not, the next request says so.
                    place.auth = GuestAuth::Unverified;
                    self.keep(courier);
                }
                self.trouble(courier, dc, place, begun, &error);
                return Err(Refusal::Shut);
            }
        }
        (place.auth, place.heard) = (GuestAuth::Verified, Some(Instant::now()));
        self.keep(courier);
        Ok(())
    }

    /// What a failure means for everything which wants to go there.
    fn trouble(
        &self,
        courier: &Courier,
        dc: i32,
        place: &mut Place,
        begun: Instant,
        error: &RpcFailure,
    ) {
        match error {
            RpcFailure::Other(Failure::Timeout | Failure::Offline | Failure::Proxy) => {
                place.close();
                self.pause(courier, dc, begun);
            }
            RpcFailure::Other(Failure::Server) => self.pause(courier, dc, begun),
            // `Courier` keeps it.
            RpcFailure::Other(Failure::FloodWait(_)) => (),
            RpcFailure::Other(Failure::Protocol | Failure::Vault(_)) => {
                place.close();
                self.refuse(dc, GARBLED);
            }
            RpcFailure::Other(Failure::Revoked | Failure::ConflictingSession) => {
                self.forget(courier, dc, place);
                self.refuse(dc, REFUSED);
            }
            _ => self.refuse(dc, REFUSED),
        }
    }

    fn pause(&self, courier: &Courier, dc: i32, begun: Instant) {
        // Without an answer from home it can be the line of the person. But a
        // quiet account asks nothing there, and a refusal can come at once.
        let alive = courier.home().is_some_and(|(at, _)| at >= begun);
        self.know(dc, |known| {
            let mut pause = PAUSES[known.lost.min(PAUSES.len() - 1)];
            if !alive && known.lost < DOUBTFUL {
                pause = pause.min(PAUSES[1]);
            }
            known.lost += 1;
            known.paused = Some(Instant::now() + pause);
        });
    }

    fn refuse(&self, dc: i32, pause: Duration) {
        let until = Instant::now() + pause;
        let shut = Shut {
            until,
            demanded: false,
        };
        self.know(dc, |known| {
            if known.refused.is_none_or(|old| old.until < until) {
                known.refused = Some(shut);
            }
        });
    }

    /// Whether there have been enough new authorizations for today.
    fn exhausted(&self, dc: i32) -> bool {
        let rest = self.know(dc, |known| {
            known.spent.retain(|at| at.elapsed() < DAY);
            let full = known.spent.len() >= SPENT;
            full.then(|| DAY - known.spent[0].elapsed())
        });
        if let Some(rest) = rest {
            self.refuse(dc, rest);
        }
        rest.is_some()
    }

    /// The key is worth nothing any more.
    fn forget(&self, courier: &Courier, dc: i32, place: &mut Place) {
        place.close();
        place.auth = GuestAuth::New;
        if courier.session.has_key(dc) {
            self.know(dc, |known| known.spent.push(Instant::now()));
            courier.session.forget_key(dc);
            self.keep(courier);
        }
    }

    /// Best effort after an outcome; the mandatory checkpoint before import
    /// already stored the key. Photo errors must not sign the account out.
    fn keep(&self, courier: &Courier) {
        let _ = courier.session.checkpoint(self.vault.as_ref());
    }

    fn make_room(&self, dc: i32) {
        let places = self.places.borrow();
        let (mut open, mut idle) = (0, None);
        for (_, place) in places.iter().filter(|(other, _)| **other != dc) {
            match place.try_lock().map(|place| place.heard) {
                Ok(None) => continue,
                Ok(Some(heard)) if idle.is_none_or(|(at, _)| heard < at) => {
                    idle = Some((heard, place));
                }
                _ => (),
            }
            open += 1;
        }
        if open >= LINES
            && let Some((_, place)) = idle
            && let Ok(mut place) = place.try_lock()
        {
            place.rest();
        }
    }
}

/// Read self on the *foreign* line, never through the home connection.
async fn self_identity(
    courier: &Courier,
    line: &Line,
    limit: Duration,
) -> Result<Option<bool>, RpcFailure> {
    let owner = courier.session.owner().ok().flatten().filter(|id| *id > 0);
    let users = courier
        .ask_there(
            line,
            limit,
            &f::users::GetUsers {
                id: vec![e::InputUser::UserSelf],
            },
        )
        .await?;
    let [e::User::User(user)] = &users[..] else {
        return Ok(None);
    };
    if !user.is_self || user.id <= 0 || user.bot || user.deleted || user.min {
        return Ok(None);
    }
    Ok(owner.map(|owner| owner == user.id))
}
