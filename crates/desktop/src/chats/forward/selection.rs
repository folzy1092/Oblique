// SPDX-License-Identifier: GPL-3.0-or-later
//! Scoped, bounded selection of existing Telegram messages for the existing
//! forward question. This is not a local-file picker or a send operation.
//! The host must sync before each relevant event, paint and picker handoff,
//! including transient loss of the source pane. Only the existing forward
//! question can obtain recipient consent and dispatch its worker command.
use eframe::egui;
use oblique_telegram::{Auth, Message, MessageId, PeerId, Scope, Seen};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Weak},
};

const MAX: usize = 100;

/// The exact authorized account and visible source-pane lifetime. Epoch must
/// change on reopening/replacing the pane, including another pane of this peer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Target {
    scope: Scope,
    owner: i64,
    source: PeerId,
    pane_epoch: u64,
}
impl Target {
    pub(crate) fn authorized(
        scope: Scope,
        auth: &Auth,
        owner: Option<i64>,
        source: PeerId,
        pane_epoch: u64,
    ) -> Option<Self> {
        let owner = owner?;
        (*auth == Auth::Authorized
            && owner > 0
            && scope.account.0 > 0
            && scope.generation > 0
            && source.0 != 0
            && pane_epoch > 0)
            .then_some(Self {
                scope,
                owner,
                source,
                pane_epoch,
            })
    }
}

/// A borrowed row from the host's current timeline, not a copied history cache.
/// `confirmed` is Model::confirmed, `waiting` covers pending edits/deletes, and
/// `drawn` identifies an actual current hit target. `complete_album` requires
/// authoritative history continuity around the entire album (not numeric IDs).
pub(crate) struct Row<'a> {
    pub(crate) message: &'a Message,
    pub(crate) confirmed: bool,
    pub(crate) waiting: bool,
    pub(crate) drawn: bool,
    pub(crate) complete_album: bool,
}

/// Independent live host checks, default closed when anything is unknown.
#[derive(Clone, Copy, Default)]
pub(crate) struct Gate {
    pub(crate) source_visible: bool,
    pub(crate) copy_allowed: bool,
    pub(crate) privacy_clear: bool,
    pub(crate) online_unlocked: bool,
    pub(crate) other_modal_clear: bool,
}
impl Gate {
    fn open(self) -> bool {
        self.source_visible
            && self.copy_allowed
            && self.privacy_clear
            && self.online_unlocked
            && self.other_modal_clear
    }
}

/// One fresh host observation. The gate must combine current source visibility,
/// copy rights, authorized online/lock state, streamer privacy and modal state.
/// Pass None immediately on any loss, even if reacquired in the same frame.
pub(crate) struct Current<'a> {
    target: Target,
    lease: &'a Arc<()>,
    rows: &'a [Row<'a>],
}
impl<'a> Current<'a> {
    /// A strictly ordered, unambiguous single-peer timeline is required. Actual
    /// history remains borrowed throughout; we retain only row identity marks.
    pub(crate) fn new(
        target: Target,
        lease: &'a Arc<()>,
        gate: Gate,
        rows: &'a [Row<'a>],
    ) -> Option<Self> {
        (gate.open()
            && rows.iter().all(|r| r.message.peer == target.source)
            && rows
                .windows(2)
                .all(|p| p[0].message.id.0 < p[1].message.id.0))
        .then_some(Self {
            target,
            lease,
            rows,
        })
    }
    fn row(&self, id: MessageId) -> Option<&Row<'a>> {
        let index = self
            .rows
            .binary_search_by_key(&id.0, |row| row.message.id.0)
            .ok()?;
        self.rows.get(index)
    }
    fn album(&self, id: i64) -> Option<&[Row<'a>]> {
        let has = |r: &Row<'_>| r.message.extra.album == Some(id);
        let first = self.rows.iter().position(has)?;
        let last = self.rows.iter().rposition(has)?;
        let group = &self.rows[first..=last];
        // A reused album number or interposed row is ambiguous even if the
        // caller certified both separate pages. Never join such windows.
        group
            .iter()
            .all(|r| has(r) && r.complete_album)
            .then_some(group)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Member {
    seen: Seen,
    album: Option<i64>,
}
impl Member {
    fn new(row: &Row<'_>) -> Option<Self> {
        let m = row.message;
        // Unlike the existing own-text single-row exception, a multi-select
        // requires a positive exact mark from the confirmed server projection.
        (row.confirmed
            && !row.waiting
            && m.id.0 > 0
            && m.extra.mark > 0
            && m.extra.bar().is_none()
            && !m.extra.scheduled
            && m.extra.album != Some(0)
            && (m.extra.album.is_none() || row.complete_album))
            .then_some(Self {
                seen: m.seen(),
                album: m.extra.album,
            })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Refusal {
    Stale,
    NotDrawn,
    Unavailable,
    IncompleteAlbum,
    TooMany,
    Empty,
    AlreadyFrozen,
    SameFrame,
}

struct Session {
    target: Target,
    lease: Weak<()>,
    rows: BTreeMap<i32, Member>,
    last_change: u64,
    frozen: bool,
}
impl Session {
    fn valid(&self, current: &Current<'_>) -> bool {
        if self.target != current.target
            || !self.lease.ptr_eq(&Arc::downgrade(current.lease))
            || !self
                .rows
                .values()
                .all(|member| current.row(member.seen.id).and_then(Member::new) == Some(*member))
        {
            return false;
        }
        // A newly described member of an already selected album cannot be
        // silently added, or the user's frozen selection would change.
        let albums: BTreeSet<_> = self.rows.values().filter_map(|m| m.album).collect();
        if albums.is_empty() {
            return true;
        }
        // One scan, even for one hundred distinct selected albums. Each album
        // must remain contiguous, complete, and exactly the selected members.
        let mut previous = None;
        let mut seen = BTreeSet::new();
        for row in current.rows {
            let album = row.message.extra.album.filter(|id| albums.contains(id));
            if album != previous {
                if album.is_some_and(|id| !seen.insert(id)) {
                    return false;
                }
                previous = album;
            }
            if album.is_some()
                && (!row.complete_album || !self.rows.contains_key(&row.message.id.0))
            {
                return false;
            }
        }
        true
    }
}

/// No text, media or recipient, no serialization and no network capability.
#[derive(Default)]
pub(crate) struct Selection {
    session: Option<Session>,
    fence: Option<u64>,
}

/// The single-use handoff to the existing, still unsent destination picker.
/// Only a fresh `take_for_picker` can construct it. Never call enqueue_forward
/// from this handoff: its row list is only the input to the existing question.
pub(crate) struct PickerInput<'a> {
    target: Target,
    frame: u64,
    pass: u64,
    rows: Vec<Seen>,
    current: &'a Current<'a>,
}
impl PickerInput<'_> {
    pub(crate) fn scope(&self) -> Scope {
        self.target.scope
    }
    #[cfg(test)]
    pub(crate) fn owner(&self) -> i64 {
        self.target.owner
    }
    pub(crate) fn source(&self) -> PeerId {
        self.target.source
    }
    pub(crate) fn rows(&self) -> &[Seen] {
        &self.rows
    }
}

pub(super) fn root_input(ctx: &egui::Context) -> bool {
    ctx.input(|i| {
        let raw = &i.raw;
        raw.viewport_id == egui::ViewportId::ROOT
            && raw.focused
            && i.focused
            && raw.viewports.get(&egui::ViewportId::ROOT).is_some_and(|v| {
                v.focused != Some(false)
                    && v.minimized != Some(true)
                    && v.visible() != Some(false)
                    && !v.close_requested()
            })
            && !raw.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::WindowFocused(false)
                        | egui::Event::Key {
                            key: egui::Key::Escape,
                            pressed: true,
                            ..
                        }
                )
            })
    })
}
fn quiet(ctx: &egui::Context) -> bool {
    ctx.input(|i| {
        !i.pointer.any_down()
            && !i.key_down(egui::Key::Enter)
            && !i.key_down(egui::Key::Space)
            && !i.raw.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::PointerButton { .. }
                        | egui::Event::Key { .. }
                        | egui::Event::Touch { .. }
                )
            })
    })
}

impl Selection {
    /// Suppress unrelated chat shortcuts on selection/revocation frames.
    /// This does not block the existing destination picker after handoff.
    pub(crate) fn blocking(&self) -> bool {
        self.session.is_some() || self.fence.is_some()
    }
    pub(crate) fn cancel(&mut self, ctx: &egui::Context) {
        if self.session.take().is_some() {
            self.fence = Some(ctx.cumulative_frame_nr_for(egui::ViewportId::ROOT));
        }
    }
    /// Check before every ingress, render and handoff, even after egui consumed
    /// Escape. Keep a revocation frame from becoming an unrelated chat action.
    pub(crate) fn sync(&mut self, ctx: &egui::Context, current: Option<&Current<'_>>) -> bool {
        let input = root_input(ctx);
        let valid = self
            .session
            .as_ref()
            .is_some_and(|s| input && current.is_some_and(|c| s.valid(c)));
        if !valid && self.session.is_some() {
            self.cancel(ctx);
        } else if self
            .fence
            .is_some_and(|frame| ctx.cumulative_frame_nr_for(egui::ViewportId::ROOT) > frame)
            && input
            && quiet(ctx)
        {
            self.fence = None;
        }
        valid
    }
    pub(crate) fn begin(
        &mut self,
        ctx: &egui::Context,
        current: &Current<'_>,
        id: MessageId,
    ) -> Result<(), Refusal> {
        if self.session.is_some() || self.fence.is_some() || !root_input(ctx) {
            return Err(Refusal::Stale);
        }
        let mut session = Session {
            target: current.target,
            lease: Arc::downgrade(current.lease),
            rows: BTreeMap::new(),
            last_change: ctx.cumulative_frame_nr_for(egui::ViewportId::ROOT),
            frozen: false,
        };
        edit(&mut session, current, id)?;
        self.session = Some(session);
        Ok(())
    }
    pub(crate) fn toggle(
        &mut self,
        ctx: &egui::Context,
        current: &Current<'_>,
        id: MessageId,
    ) -> Result<(), Refusal> {
        if !self.sync(ctx, Some(current)) {
            return Err(Refusal::Stale);
        }
        let s = self.session.as_mut().ok_or(Refusal::Stale)?;
        if s.frozen {
            return Err(Refusal::AlreadyFrozen);
        }
        edit(s, current, id)?;
        s.last_change = ctx.cumulative_frame_nr_for(egui::ViewportId::ROOT);
        if s.rows.is_empty() {
            self.cancel(ctx);
        }
        Ok(())
    }
    /// Call only after sync in the same render pass.
    pub(crate) fn contains(&self, id: MessageId) -> bool {
        self.session
            .as_ref()
            .is_some_and(|s| s.rows.contains_key(&id.0))
    }
    pub(crate) fn count(&self) -> usize {
        self.session.as_ref().map_or(0, |s| s.rows.len())
    }
    /// A separate explicit gesture opens the destination picker; it freezes the
    /// selected rows and cannot itself forward anything.
    pub(crate) fn freeze(
        &mut self,
        ctx: &egui::Context,
        current: &Current<'_>,
    ) -> Result<(), Refusal> {
        if !self.sync(ctx, Some(current)) {
            return Err(Refusal::Stale);
        }
        let s = self.session.as_mut().ok_or(Refusal::Stale)?;
        if s.frozen {
            return Err(Refusal::AlreadyFrozen);
        }
        if s.rows.is_empty() {
            return Err(Refusal::Empty);
        }
        if ctx.cumulative_frame_nr_for(egui::ViewportId::ROOT) <= s.last_change {
            return Err(Refusal::SameFrame);
        }
        s.frozen = true;
        Ok(())
    }
    /// Once and only once, after a fresh check, in the same host pass which
    /// constructs the existing forward question from these exact seen rows.
    pub(crate) fn take_for_picker<'a>(
        &mut self,
        ctx: &egui::Context,
        current: &'a Current<'a>,
    ) -> Option<PickerInput<'a>> {
        if !self.sync(ctx, Some(current)) || !self.session.as_ref()?.frozen {
            return None;
        }
        let s = self.session.take()?;
        self.fence = Some(ctx.cumulative_frame_nr_for(egui::ViewportId::ROOT));
        Some(PickerInput {
            target: s.target,
            frame: ctx.cumulative_frame_nr_for(egui::ViewportId::ROOT),
            pass: ctx.cumulative_pass_nr_for(egui::ViewportId::ROOT),
            rows: s.rows.into_values().map(|m| m.seen).collect(),
            current,
        })
    }
}

enum EditPlan {
    Remove(Member),
    Add(Vec<Member>),
}
/// The same eligibility and atomic album limit for drawing an enabled control
/// and for actually changing the selection. No text or message clones.
fn plan_edit(session: &Session, current: &Current<'_>, id: MessageId) -> Result<EditPlan, Refusal> {
    if session.frozen {
        return Err(Refusal::AlreadyFrozen);
    }
    let row = current.row(id).ok_or(Refusal::Stale)?;
    if !row.drawn {
        return Err(Refusal::NotDrawn);
    }
    if row.message.extra.album.is_some() && !row.complete_album {
        return Err(Refusal::IncompleteAlbum);
    }
    let member = Member::new(row).ok_or(Refusal::Unavailable)?;
    if session.rows.contains_key(&id.0) {
        return Ok(EditPlan::Remove(member));
    }
    let mut group = vec![];
    if let Some(album) = member.album {
        for row in current.album(album).ok_or(Refusal::IncompleteAlbum)? {
            group.push(Member::new(row).ok_or(Refusal::Unavailable)?);
            if group.len() > MAX {
                return Err(Refusal::TooMany);
            }
        }
    } else {
        group.push(member);
    }
    let add = group
        .iter()
        .filter(|m| !session.rows.contains_key(&m.seen.id.0))
        .count();
    if session.rows.len() + add > MAX {
        return Err(Refusal::TooMany);
    }
    Ok(EditPlan::Add(group))
}
fn edit(session: &mut Session, current: &Current<'_>, id: MessageId) -> Result<(), Refusal> {
    match plan_edit(session, current, id)? {
        EditPlan::Remove(member) => match member.album {
            Some(album) => session.rows.retain(|_, m| m.album != Some(album)),
            None => {
                session.rows.remove(&member.seen.id.0);
            }
        },
        EditPlan::Add(group) => {
            for member in group {
                session.rows.insert(member.seen.id.0, member);
            }
        }
    }
    Ok(())
}

pub(crate) mod adapter;
pub(crate) mod host;
pub(crate) mod toolbar;

#[cfg(test)]
mod tests;
