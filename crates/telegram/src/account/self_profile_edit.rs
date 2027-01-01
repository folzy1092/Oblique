// SPDX-License-Identifier: GPL-3.0-or-later
//! Actor-owned self name/bio editing. Only the authenticated account's own
//! profile, with an explicit one-shot UI lease and ordered fresh server reads.
//! No outbox, hidden writes, optimistic change, or automatic retry. Telegram's
//! updateProfile has no CAS: an external write after preflight can still race.
use super::Connected;
use crate::{
    Auth, Event, Failure, Scope,
    self_profile_edit::{
        Current, Edit, Error, Live, Observation,
        presentation::{Snapshot, Verified},
        wire,
    },
    session::AccountSession,
};
use grammers_client::tl::{enums as e, functions as f};
use std::sync::{Arc, Weak};
use zeroize::Zeroize;

/// The UI's expected Owner event and exact currently visible editor. Never use
/// it as the authenticated identity without checking the actual account session.
pub(super) struct Target {
    pub(super) current: Current,
    pub(super) owner: i64,
    pub(super) ticket: Weak<()>,
}

/// A scoped UI result plus, separately, any actual transport/account failure to
/// return to the ordinary account loop. No private payload or raw error text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Fault {
    pub(super) feedback: Error,
    pub(super) recovery: Option<Failure>,
}
impl From<Error> for Fault {
    fn from(feedback: Error) -> Self {
        Self {
            feedback,
            recovery: None,
        }
    }
}
impl Fault {
    fn network(failure: Failure) -> Self {
        let feedback = match failure {
            Failure::Denied => Error::Denied,
            Failure::Unsupported | Failure::Protocol => Error::Unsupported,
            _ => Error::Stale,
        };
        Self {
            feedback,
            recovery: Some(failure),
        }
    }
    /// From the moment the typed mutation is invoked, every incomplete outcome
    /// is uncertain. Still propagate real recovery/refusal to the actor loop.
    fn after_write(self) -> Self {
        Self {
            feedback: Error::Uncertain,
            ..self
        }
    }
}

type Result<T> = std::result::Result<T, Fault>;

struct Entry {
    target: Target,
    session: Weak<AccountSession>,
    serial: u64,
    published: bool,
    observation: Observation,
}
impl Entry {
    fn matches(&self, target: &Target, serial: u64) -> bool {
        self.target.current == target.current
            && self.target.owner == target.owner
            && self.target.ticket.ptr_eq(&target.ticket)
            && self.serial == serial
    }
}

/// A verified write is still account/session/form-scoped until its result
/// event is actually sent. Consume this only after the event slot is reserved.
pub(super) struct Saved {
    current: Current,
    owner: i64,
    ticket: Weak<()>,
    session: Weak<AccountSession>,
    verified: Verified,
}
impl Saved {
    pub(super) fn publish(self, c: &Connected<'_>, target: &Target) -> Result<Verified> {
        live(c, target).map_err(Fault::after_write)?;
        if self.current != target.current
            || self.owner != target.owner
            || !self.ticket.ptr_eq(&target.ticket)
            || !self.session.ptr_eq(&Arc::downgrade(&c.wire.session))
            || !self
                .verified
                .snapshot()
                .matches(target.current, target.owner, &target.ticket)
        {
            return Err(Error::Uncertain.into());
        }
        Ok(self.verified)
    }
}

/// One editor per live Connected actor. Drop/clear on auth loss or replacement;
/// keep no operation in a retry queue. In shared registration, take this field
/// out temporarily while calling with &Connected and restore its result.
#[derive(Default)]
pub(super) struct Editor {
    serial: u64,
    newest: Option<Current>,
    entry: Option<Entry>,
}
impl Editor {
    pub(super) fn clear(&mut self) {
        self.entry = None;
    }
    pub(super) async fn read(&mut self, c: &Connected<'_>, target: &Target) -> Result<Snapshot> {
        live(c, target)?;
        // A newly authorized read replaces an earlier form. Stale input cannot
        // replace it, because the exact account/generation and live lease were
        // checked first. Current revision is monotonic within that UI scope.
        if self.newest.is_some_and(|past| {
            past.scope == target.current.scope && past.revision > target.current.revision
        }) {
            return Err(Error::Stale.into());
        }
        if self.entry.as_ref().is_some_and(|entry| {
            entry.target.current == target.current
                && !entry.target.ticket.ptr_eq(&target.ticket)
                && entry.target.ticket.strong_count() > 0
        }) {
            return Err(Error::Stale.into());
        }
        self.newest = Some(target.current);
        self.clear();
        let (serial, observation) = self.fresh(c, target).await?;
        let snapshot = Snapshot::from_observation(&observation, live(c, target)?)?;
        self.entry = Some(Entry {
            target: Target {
                current: target.current,
                owner: target.owner,
                ticket: target.ticket.clone(),
            },
            session: Arc::downgrade(&c.wire.session),
            serial,
            published: false,
            observation,
        });
        Ok(snapshot)
    }

    /// Recheck after the host has reserved space for the result event. Mark
    /// exactly once, immediately before synchronous permit.send(snapshot); no
    /// await between admission and publish. An undispatched view cannot be used
    /// to authorize a write, even if a stale caller guesses its serial.
    pub(super) fn admit_read_receipt(
        &mut self,
        c: &Connected<'_>,
        target: &Target,
        snapshot: &Snapshot,
    ) -> Result<()> {
        let mut entry = self
            .entry
            .take_if(|entry| entry.matches(target, snapshot.serial()))
            .ok_or(Error::Stale)?;
        if entry.published {
            // Duplicate delivery does not consume an already admitted view;
            // its exact first Save still owns the one observation.
            self.entry = Some(entry);
            return Err(Error::Stale.into());
        }
        // If this admission is stale, drop the unpublished observation. Once
        // recovery settles, require a new explicit read rather than reusing it.
        live(c, target)?;
        let (first, last, bio) = entry.observation.values();
        if snapshot.fields() != [first, last, bio]
            || !entry.session.ptr_eq(&Arc::downgrade(&c.wire.session))
            || !snapshot.matches(target.current, target.owner, &target.ticket)
        {
            return Err(Error::Stale.into());
        }
        entry.published = true;
        self.entry = Some(entry);
        Ok(())
    }

    /// The UI must echo the serial of its exact Snapshot and the same form lease,
    /// with explicitly edited fields. An unrelated old receipt cannot consume a
    /// newer form; the matching operation is consumed even if preflight fails.
    pub(super) async fn save(
        &mut self,
        c: &Connected<'_>,
        target: &Target,
        serial: u64,
        edit: Edit,
    ) -> Result<Saved> {
        let entry = self
            .entry
            .take_if(|entry| entry.matches(target, serial))
            .ok_or(Error::Stale)?;
        if !entry.published || !entry.session.ptr_eq(&Arc::downgrade(&c.wire.session)) {
            return Err(Error::Stale.into());
        }
        let consent = entry.observation.confirm(live(c, target)?, edit)?;
        let (_, fresh) = self.fresh(c, target).await?;
        let (request, pending) = wire::take_request(consent, live(c, target)?, fresh)?;
        let request = WipedUpdate(request.into_tl());
        // Let already queued lease revocation/recovery become visible before
        // the one irreversible RPC. No packet is removed from the actor queue.
        live(c, target)?;
        tokio::task::yield_now().await;
        live(c, target)?;
        let reply = c
            .wire
            .invoke(&request.0)
            .await
            .map_err(|e| Fault::network(e.into()).after_write());
        drop(request);
        let reply = WipedUser(reply?);
        let admitted = live(c, target).map_err(Fault::after_write)?;
        let accepted = wire::accept(pending, admitted, Some(&reply.0))
            .map_err(|e| Fault::from(e).after_write())?;
        drop(reply);
        // The returned User has no bio. Only a distinct fresh full self read
        // with a newer observation can produce Verified, and no retry is done.
        live(c, target).map_err(Fault::after_write)?;
        let (_, fresh) = self.fresh(c, target).await.map_err(Fault::after_write)?;
        let verified = Verified::from_readback(
            accepted,
            live(c, target).map_err(Fault::after_write)?,
            fresh,
        )
        .map_err(|e| Fault::from(e).after_write())?;
        Ok(Saved {
            current: target.current,
            owner: target.owner,
            ticket: target.ticket.clone(),
            session: Arc::downgrade(&c.wire.session),
            verified,
        })
    }

    async fn fresh(&mut self, c: &Connected<'_>, target: &Target) -> Result<(u64, Observation)> {
        let request = wire::read_request(target.current, live(c, target)?)?;
        let response = c
            .wire
            .invoke(&request)
            .await
            .map_err(|e| Fault::network(e.into()))?;
        let response = WipedFull(response);
        self.serial = self.serial.checked_add(1).ok_or(Error::Stale)?;
        let observation =
            wire::observe(target.current, live(c, target)?, self.serial, &response.0)?;
        Ok((self.serial, observation))
    }
}

/// Exact bound session, independently of any UI field. No positive result or
/// mutation while ordinary queued updates/recovery could invalidate identity.
impl Connected<'_> {
    fn profile_identity_current(&self, scope: Scope) -> bool {
        scope.account == self.account.id
            && Some(scope.generation) == self.account.generation
            && scope.generation > 0
            && self.auth == Auth::Authorized
            && self.wire.mutation_clear()
            && !self.search_sync_uncertain()
    }

    pub(super) async fn self_profile_identity(
        &self,
        scope: Scope,
    ) -> std::result::Result<(), Failure> {
        if !self.profile_identity_current(scope) {
            return Err(Failure::Stale);
        }
        let owner = self
            .wire
            .session
            .owner()?
            .filter(|owner| *owner > 0)
            .ok_or(Failure::Identity)?;
        let slot = self
            .account
            .events
            .reserve()
            .await
            .map_err(|_| Failure::Stopped)?;
        // Identity can feed ordinary model ownership as well as this modal.
        // Never allow event queue delay to publish a pre-recovery owner.
        tokio::task::yield_now().await;
        if !self.profile_identity_current(scope)
            || self.wire.session.owner()? != Some(owner)
            || !self.profile_identity_current(scope)
        {
            return Err(Failure::Stale);
        }
        slot.send(Event::Owner(crate::PeerId(owner)));
        self.account.notify();
        Ok(())
    }

    pub(super) async fn read_self_profile(
        &mut self,
        request: u64,
        target: Target,
    ) -> std::result::Result<(), Failure> {
        let mut editor = std::mem::take(&mut self.self_profile_editor);
        let result = editor.read(self, &target).await;
        let slot = self
            .account
            .events
            .reserve()
            .await
            .map_err(|_| Failure::Stopped)?;
        tokio::task::yield_now().await;
        let result = result.and_then(|snapshot| {
            editor.admit_read_receipt(self, &target, &snapshot)?;
            Ok(snapshot)
        });
        self.self_profile_editor = editor;
        let recovery = result.as_ref().err().and_then(|fault| fault.recovery);
        slot.send(Event::SelfProfileRead {
            request,
            result: result.map_err(|fault| fault.feedback),
        });
        self.account.notify();
        recovery.map_or(Ok(()), Err)
    }

    pub(super) async fn save_self_profile(
        &mut self,
        request: u64,
        target: Target,
        serial: u64,
        edit: Edit,
    ) -> std::result::Result<(), Failure> {
        let mut editor = std::mem::take(&mut self.self_profile_editor);
        let result = editor.save(self, &target, serial, edit).await;
        let slot = self
            .account
            .events
            .reserve()
            .await
            .map_err(|_| Failure::Stopped)?;
        tokio::task::yield_now().await;
        let result = result.and_then(|saved| saved.publish(self, &target));
        self.self_profile_editor = editor;
        let recovery = result.as_ref().err().and_then(|fault| fault.recovery);
        slot.send(Event::SelfProfileSaved {
            request,
            result: result.map_err(|fault| fault.feedback),
        });
        self.account.notify();
        recovery.map_or(Ok(()), Err)
    }
}

fn live<'a>(c: &Connected<'_>, target: &'a Target) -> Result<Live<'a>> {
    if c.auth != Auth::Authorized
        || target.current.revision == 0
        || target.owner <= 0
        || target.ticket.strong_count() == 0
    {
        return Err(Error::Stale.into());
    }
    let scope = Scope {
        account: c.account.id,
        generation: c.account.generation.ok_or(Error::Stale)?,
    };
    if scope != target.current.scope
        || !(1..=100).contains(&scope.account.0)
        || scope.generation == 0
        || !c.wire.mutation_clear()
        || c.search_sync_uncertain()
    {
        return Err(Error::Stale.into());
    }
    let owner = c
        .wire
        .session
        .owner()
        .map_err(|e| Fault::network(Failure::Vault(e)))?
        .ok_or(Error::Denied)?;
    if owner != target.owner || owner <= 0
        // The persisted-owner mutex can wait on another lane. Recheck the
        // UI lease and transport ordering after that synchronous boundary.
        || target.ticket.strong_count() == 0
        || !c.profile_identity_current(scope)
    {
        return Err(Error::Stale.into());
    }
    Ok(Live {
        current: target.current,
        owner,
        admitted: true,
        ordered: true,
        ticket: &target.ticket,
    })
}

/// The core's temporary generated TL request contains ordinary Strings. Wipe
/// these copies even if the await is cancelled. Wire owns its serialized bytes.
struct WipedUpdate(f::account::UpdateProfile);
impl Drop for WipedUpdate {
    fn drop(&mut self) {
        self.0.first_name.zeroize();
        self.0.last_name.zeroize();
        self.0.about.zeroize();
    }
}
fn wipe_user(user: &mut e::User) {
    if let e::User::User(user) = user {
        user.first_name.zeroize();
        user.last_name.zeroize();
        user.username.zeroize();
        user.phone.zeroize();
    }
}
struct WipedUser(e::User);
impl Drop for WipedUser {
    fn drop(&mut self) {
        wipe_user(&mut self.0);
    }
}
struct WipedFull(e::users::UserFull);
impl Drop for WipedFull {
    fn drop(&mut self) {
        let e::users::UserFull::Full(full) = &mut self.0;
        let e::UserFull::Full(info) = &mut full.full_user;
        info.about.zeroize();
        for user in &mut full.users {
            wipe_user(user);
        }
    }
}
