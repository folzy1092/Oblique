// SPDX-License-Identifier: GPL-3.0-or-later
//! Local, one-row selection for an explicit quote reply.
//! This core owns no text, clipboard, RPC, read marker or persistent state.
//! The caller supplies a newly painted row and the current model each pass.
use eframe::egui::{self, Galley, Id, Pos2, Rect, pos2, text::CharIndex};
use oblique_telegram::{
    GroupAction, GroupInfo, GroupKind, Kind, Message, MessageId, PeerId, Scope,
};
use std::{
    ops::Range,
    sync::{Arc, Weak},
};
use unicode_segmentation::UnicodeSegmentation;
use zeroize::Zeroizing;

pub(super) const MAX_QUOTE_UTF16: usize = 1024;
// Ordinary Telegram messages are bounded; refuse anomalous projections before
// any grapheme scan. No row text is copied by this core.
const MAX_ROW_BYTES: usize = 32 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Pane {
    Primary,
    Secondary,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct RowKey {
    scope: Scope,
    peer: PeerId,
    pane: Pane,
    history_epoch: u64,
    revision: u64,
    message: MessageId,
}

/// Explicit current-frame proof from the eventual renderer. False on any
/// focus/lock/modal/streamer/privacy loss, hidden or clipped-out row, or if
/// the row's actual body has not been painted in this pass.
pub(super) struct FrameGate {
    pub focused: bool,
    pub visible: bool,
    pub unobscured: bool,
    pub streamer: bool,
}
impl FrameGate {
    fn allowed(&self) -> bool {
        self.focused && self.visible && self.unobscured && !self.streamer
    }
}

fn allowed_chat(peer: PeerId, group: Option<&GroupInfo>) -> bool {
    match group {
        None => peer.0 > 0,
        Some(GroupInfo::Active(g)) => {
            !g.protected
                && !g.community
                && g.role.is_some()
                && matches!(
                    g.kind,
                    GroupKind::Group
                        | GroupKind::Supergroup
                        | GroupKind::Broadcast
                        | GroupKind::Gigagroup
                )
                && [&g.personal, &g.defaults]
                    .into_iter()
                    .flatten()
                    .all(|l| !l.actions.contains(&GroupAction::ViewMessages))
        }
        _ => false,
    }
}

fn ordinary(row: &Message) -> bool {
    row.id.0 > 0
        && row.date > 0
        && row.text_kind.ordinary()
        && matches!(row.extra.kind, Kind::Text)
        && row.document.is_none()
        && !row.extra.protected
        && row.extra.expires.is_none()
        && !row.extra.scheduled
        && row.extra.inline.is_none()
        && !row.extra.marks.has_spoiler()
        && row.extra.marks.fit(&row.text)
        && !row.text.is_empty()
        && row.text.len() <= MAX_ROW_BYTES
}

/// Borrowed current body. Construct from the actual current pane and model,
/// not from a cached Galley or a copied Message. The exact Galley allocation
/// acts as a weak presentation witness. Reflow/row revision can cancel the
/// gesture conservatively; retaining a previous text allocation is forbidden.
pub(super) struct Geometry {
    pub origin: Pos2,
    pub clip: Rect,
}

/// Fresh paint facts, never cached apart from the weak Galley identity.
pub(super) struct Painted<'a> {
    pub galley: &'a Arc<Galley>,
    pub gate: FrameGate,
    pub geometry: Geometry,
    pub pass: u64,
}

/// Created before the history renderer takes its mutable timeline borrow.
/// Valid only in that exact render pass, with the same timeline epoch and
/// revision. The caller must take `known_owner` from the account's
/// authoritative Owner event; missing/unknown owner allows local selection
/// but never offers a quote action. A group can select locally, not send a
/// quote in this first direct-chat worker scope.
pub(super) struct PaneAuthority {
    scope: Scope,
    peer: PeerId,
    pane: Pane,
    history_epoch: u64,
    revision: u64,
    pass: u64,
    quote_allowed: bool,
}
impl PaneAuthority {
    pub(super) fn current(
        model: &crate::model::Model,
        pane: Pane,
        known_owner: Option<PeerId>,
        pass: u64,
    ) -> Option<Self> {
        Self::with_guard(model, pane, known_owner, pass, false)
    }
    fn with_guard(
        model: &crate::model::Model,
        pane: Pane,
        known_owner: Option<PeerId>,
        pass: u64,
        own_guard: bool,
    ) -> Option<Self> {
        if !model.online()
            || model.sync_delayed
            || model.global_search.is_open()
            || model.split_pick
            || model.change.is_some()
            || model.details.is_some()
            || model.save_document.is_some()
            || model.forward.is_some()
            || model.shot.is_some()
            || model.poll.is_some()
            || model.removal.is_some()
            || (!own_guard && model.guard.pending.is_some())
        {
            return None;
        }
        let peer = match pane {
            Pane::Primary => model.primary?,
            Pane::Secondary => model.secondary?,
        };
        let dialog = model.dialog(peer)?;
        if model.awaiting_submission(peer)
            || !super::may_copy(model, peer)
            || model.waits(peer).is_some()
            || !allowed_chat(peer, dialog.group.as_deref())
        {
            return None;
        }
        let timeline = model.timelines.get(&peer)?;
        Some(Self {
            scope: model.scope,
            peer,
            pane,
            history_epoch: timeline.history_epoch,
            // Zero is used for fresh timelines, not a worker revision.
            revision: timeline.shared_revision.checked_add(1)?,
            pass,
            quote_allowed: peer.0 > 0
                && dialog.group.is_none()
                && known_owner.is_some_and(|owner| owner.0 > 0 && owner != peer),
        })
    }

    pub(super) fn witness<'a>(
        &self,
        timeline: &'a crate::model::Timeline,
        message: MessageId,
        painted: Painted<'a>,
    ) -> Option<Witness<'a>> {
        if self.pass != painted.pass
            || self.history_epoch != timeline.history_epoch
            || timeline.shared_revision.checked_add(1) != Some(self.revision)
            || timeline.waits_for(None, message).is_some()
        {
            return None;
        }
        let index = timeline
            .rows
            .binary_search_by_key(&message.0, |row| row.id.0)
            .ok()?;
        let row = timeline.rows.get(index)?;
        let key = RowKey {
            scope: self.scope,
            peer: self.peer,
            pane: self.pane,
            history_epoch: self.history_epoch,
            revision: self.revision,
            message,
        };
        Witness::admit(key, row, painted, self.quote_allowed)
    }
}

pub(super) struct Witness<'a> {
    key: RowKey,
    row: &'a Message,
    galley: &'a Arc<Galley>,
    geometry: Geometry,
    quote_allowed: bool,
}
impl<'a> Witness<'a> {
    #[cfg(test)]
    pub(super) fn current(
        model: &'a crate::model::Model,
        pane: Pane,
        message: MessageId,
        known_owner: Option<PeerId>,
        painted: Painted<'a>,
    ) -> Option<Self> {
        let authority = PaneAuthority::current(model, pane, known_owner, painted.pass)?;
        authority.witness(model.timelines.get(&authority.peer)?, message, painted)
    }

    fn admit(
        key: RowKey,
        row: &'a Message,
        painted: Painted<'a>,
        quote_allowed: bool,
    ) -> Option<Self> {
        let Painted {
            galley,
            gate,
            geometry,
            ..
        } = painted;
        (gate.allowed()
            && key.scope.account.0 > 0
            && key.scope.generation > 0
            && key.revision != 0
            && row.peer == key.peer
            && row.id == key.message
            && ordinary(row)
            // Exclude synthetic prefixes, media captions and transformed text.
            && galley.text() == row.text
            && geometry.origin.x.is_finite() && geometry.origin.y.is_finite()
            && galley.rect.translate(geometry.origin.to_vec2()).intersect(geometry.clip).is_positive())
            .then_some(Self { key, row, galley, geometry, quote_allowed: quote_allowed && key.peer.0 > 0 })
    }

    /// The pointer must be inside the actual clipped text body. A caller
    /// should intercept its drag locally instead of using global selectable
    /// labels, which can copy automatically. Egui's cursor index is a scalar
    /// index; never pass it as a byte offset.
    pub(super) fn cursor_at(&self, point: Pos2) -> Option<usize> {
        let body = self.galley.rect.translate(self.geometry.origin.to_vec2());
        let shown = body.intersect(self.geometry.clip);
        (shown.is_positive() && shown.contains(point)).then(|| {
            self.galley
                .cursor_from_pos(point - self.geometry.origin)
                .index
                .0
        })
    }

    /// The whole highlighted range must still be physically inside the
    /// current text clip. A scroll/reflow which clips any selected line
    /// revokes rather than allowing a hidden quote.
    fn rects(&self, bytes: &Range<usize>) -> Option<Vec<Rect>> {
        let prefix = self.row.text.get(..bytes.start)?;
        let value = self.row.text.get(bytes.clone())?;
        let start = prefix.chars().count();
        let end = start + value.chars().count();
        let mut at = 0;
        let mut rects = Vec::new();
        for row in &self.galley.rows {
            let count = row.char_count_including_newline().0;
            let limit = at + count;
            let lo = start.max(at);
            let hi = end.min(limit);
            if lo < hi {
                let x1 = row.pos.x + row.x_offset(CharIndex(lo - at));
                let x2 = row.pos.x + row.x_offset(CharIndex(hi - at));
                let rect = Rect::from_min_max(
                    pos2(x1.min(x2), row.min_y()),
                    pos2(x1.max(x2), row.max_y()),
                )
                .translate(self.geometry.origin.to_vec2());
                if !self.geometry.clip.contains_rect(rect) {
                    return None;
                }
                if rect.is_positive() {
                    rects.push(rect);
                }
            }
            at = limit;
        }
        (end <= at && at == self.row.text.chars().count()).then_some(rects)
    }

    fn shows(&self, bytes: &Range<usize>) -> bool {
        self.rects(bytes).is_some()
    }
}

/// Convert Unicode scalar cursor to nearest complete grapheme boundary.
/// A tie chooses the lower boundary; never split a combining sequence, ZWJ
/// family or flag. Out-of-range cursors fail rather than clamp to another row.
fn boundary(text: &str, scalar: usize) -> Option<usize> {
    let count = text.chars().count();
    if scalar > count {
        return None;
    }
    let mut at = 0;
    for (byte, cluster) in text.grapheme_indices(true) {
        let end = at + cluster.chars().count();
        if scalar <= end {
            return Some(if scalar - at <= end - scalar {
                byte
            } else {
                byte + cluster.len()
            });
        }
        at = end;
    }
    (scalar == count).then_some(text.len())
}

fn selected(text: &str, bytes: Range<usize>) -> Option<(&str, i32, i32)> {
    if bytes.start >= bytes.end {
        return None;
    }
    let value = text.get(bytes.clone())?;
    // Check both actual source grapheme boundaries even for a stale or
    // externally supplied range. Bounds are UTF-16 code units, not scalars.
    let grapheme_boundary =
        |byte| byte == text.len() || text.grapheme_indices(true).any(|(i, _)| i == byte);
    if !grapheme_boundary(bytes.start) || !grapheme_boundary(bytes.end) {
        return None;
    }
    let offset = i32::try_from(text.get(..bytes.start)?.encode_utf16().count()).ok()?;
    let units = value.encode_utf16().count();
    if units > MAX_QUOTE_UTF16 {
        return None;
    }
    Some((value, offset, i32::try_from(units).ok()?))
}

struct Drag {
    key: RowKey,
    galley: Weak<Galley>,
    anchor: usize,
    end: usize,
    released: bool,
    quote_allowed: bool,
}
impl Drag {
    fn current(&self, witness: &Witness<'_>) -> bool {
        self.key == witness.key
            && self.quote_allowed == witness.quote_allowed
            && self.galley.ptr_eq(&Arc::downgrade(witness.galley))
    }
    fn bytes(&self) -> Range<usize> {
        self.anchor.min(self.end)..self.anchor.max(self.end)
    }
}

/// No content or persistent identity. The caller must reconcile every
/// frame/logic/privacy event, passing None if the row is absent or not current.
/// A row edit, route/peer/account change, lock, focus loss or reflow discards
/// the pending gesture. No automatically invoked send/copy action exists.
#[derive(Default)]
pub(super) struct Selection {
    drag: Option<Drag>,
}

/// A borrowed, current substring for an explicit quote action. Not a command
/// or a serializable object; caller supplies only the byte range and current
/// scope/revision to the separate worker's independently checked quote core.
pub(super) struct Quote<'a> {
    pub key: RowKey,
    pub bytes: Range<usize>,
    pub text: &'a str,
    pub offset_utf16: i32,
    pub length_utf16: i32,
}
impl RowKey {
    pub(super) fn scope(self) -> Scope {
        self.scope
    }
    pub(super) fn peer(self) -> PeerId {
        self.peer
    }
    pub(super) fn message(self) -> MessageId {
        self.message
    }
    pub(super) fn revision(self) -> u64 {
        self.revision
    }
}

impl Selection {
    pub(super) fn clear(&mut self) {
        self.drag = None;
    }

    pub(super) fn reconcile(&mut self, witness: Option<&Witness<'_>>) {
        if self.drag.as_ref().is_some_and(|d| {
            !witness.is_some_and(|w| d.current(w) && (d.anchor == d.end || w.shows(&d.bytes())))
        }) {
            self.clear();
        }
    }

    /// Call before each scoped worker event, not just once after a batch.
    /// A later reopening or replacement must not resurrect a revoked selection.
    pub(super) fn before_event(&mut self, event: &oblique_telegram::Event) {
        let Some(drag) = &self.drag else {
            return;
        };
        let key = drag.key;
        let revoke = event_revokes(key, event);
        if revoke {
            self.clear();
        }
    }

    /// Explicit primary press in an admitted body. No speculative text output.
    pub(super) fn begin(&mut self, witness: &Witness<'_>, point: Pos2) -> bool {
        self.clear();
        let Some(scalar) = witness.cursor_at(point) else {
            return false;
        };
        self.begin_scalar(witness, scalar)
    }
    fn begin_scalar(&mut self, witness: &Witness<'_>, scalar: usize) -> bool {
        self.clear();
        let Some(at) = boundary(&witness.row.text, scalar) else {
            return false;
        };
        self.drag = Some(Drag {
            key: witness.key,
            galley: Arc::downgrade(witness.galley),
            anchor: at,
            end: at,
            released: false,
            quote_allowed: witness.quote_allowed,
        });
        true
    }

    /// A drag crossing outside this exact row must be canceled by the caller
    /// using reconcile(None), rather than extending into another message.
    pub(super) fn extend(&mut self, witness: &Witness<'_>, point: Pos2) -> bool {
        let Some(scalar) = witness.cursor_at(point) else {
            self.clear();
            return false;
        };
        self.extend_scalar(witness, scalar)
    }
    fn extend_scalar(&mut self, witness: &Witness<'_>, scalar: usize) -> bool {
        self.reconcile(Some(witness));
        let Some(drag) = &mut self.drag else {
            return false;
        };
        if drag.released {
            return false;
        }
        let Some(end) = boundary(&witness.row.text, scalar) else {
            self.clear();
            return false;
        };
        let range = drag.anchor.min(end)..drag.anchor.max(end);
        if range.start != range.end
            && (selected(&witness.row.text, range.clone()).is_none() || !witness.shows(&range))
        {
            // Do not truncate silently or carry a previous valid range after
            // an invalid/oversized selection.
            self.clear();
            return false;
        }
        drag.end = end;
        true
    }

    /// Release freezes the range, not text, and never invokes the quote action.
    pub(super) fn release(&mut self, witness: &Witness<'_>) -> bool {
        self.reconcile(Some(witness));
        let Some(drag) = &mut self.drag else {
            return false;
        };
        let bytes = drag.bytes();
        if !witness.shows(&bytes)
            || selected(&witness.row.text, bytes)
                .is_none_or(|(text, _, _)| text.chars().all(char::is_whitespace))
        {
            self.clear();
            return false;
        }
        drag.released = true;
        true
    }

    /// Byte range for local highlight only; no clipboard or command.
    pub(super) fn highlight(&mut self, witness: &Witness<'_>) -> Option<Range<usize>> {
        self.reconcile(Some(witness));
        let drag = self.drag.as_ref()?;
        let bytes = drag.bytes();
        if bytes.is_empty() {
            return None;
        }
        if selected(&witness.row.text, bytes.clone()).is_none() || !witness.shows(&bytes) {
            self.clear();
            return None;
        }
        Some(bytes)
    }

    /// Only call from the explicit "reply with quote" action, never on a
    /// pointer release or hover. Revalidate exact current witness and consume
    /// the local lease even on failure. Worker independently checks current
    /// authority, revision and substring before sending.
    pub(super) fn take_quote<'a>(&mut self, witness: &Witness<'a>) -> Option<Quote<'a>> {
        self.reconcile(Some(witness));
        let drag = self.drag.take()?;
        if !drag.released || !drag.quote_allowed || !witness.quote_allowed {
            return None;
        }
        let bytes = drag.bytes();
        let (text, offset_utf16, length_utf16) = selected(&witness.row.text, bytes.clone())?;
        if !witness.shows(&bytes) || text.chars().all(char::is_whitespace) {
            return None;
        }
        Some(Quote {
            key: drag.key,
            bytes,
            text,
            offset_utf16,
            length_utf16,
        })
    }
}

// Keep the event fence common to an active gesture and a staged explicit quote.
fn event_revokes(key: RowKey, event: &oblique_telegram::Event) -> bool {
    use oblique_telegram::Event;
    match event {
        Event::Repairing | Event::SyncDelayed(true) | Event::Owner(_) => true,
        Event::Auth(auth) => *auth != oblique_telegram::Auth::Authorized,
        Event::Sharing(rows) => rows
            .iter()
            .any(|(peer, closed)| *peer == key.peer && *closed),
        Event::Groups(rows) => rows
            .iter()
            .any(|(peer, info)| *peer == key.peer && !allowed_chat(*peer, Some(info))),
        Event::HistoryReset { peer } => peer.is_none_or(|peer| peer == key.peer),
        Event::Deleted { peer, ids } => {
            peer.is_none_or(|peer| peer == key.peer) && ids.contains(&key.message)
        }
        Event::Message(row) | Event::RecoveredMessage(row) => {
            row.peer == key.peer && row.id == key.message
        }
        Event::History { peer, messages, .. } => {
            *peer == key.peer && messages.iter().any(|row| row.id == key.message)
        }
        Event::ChatRemoved { peer, .. } => *peer == key.peer,
        Event::PeerDialog { dialog, .. } => {
            dialog.peer == key.peer && !allowed_chat(key.peer, dialog.group.as_deref())
        }
        Event::Dialogs { dialogs, .. } => dialogs
            .iter()
            .any(|d| d.peer == key.peer && !allowed_chat(key.peer, d.group.as_deref())),
        _ => false,
    }
}

struct PendingQuote {
    key: RowKey,
    bytes: Range<usize>,
    text: Zeroizing<String>,
    offset_utf16: i32,
    length_utf16: i32,
}
impl PendingQuote {
    fn new(quote: Quote<'_>) -> Self {
        Self {
            key: quote.key,
            bytes: quote.bytes,
            text: Zeroizing::new(quote.text.to_owned()),
            offset_utf16: quote.offset_utf16,
            length_utf16: quote.length_utf16,
        }
    }

    fn current<'a>(&self, model: &'a crate::model::Model, peer: PeerId) -> Option<&'a str> {
        if self.key.peer() != peer {
            return None;
        }
        // A paste warning for this exact composer must not discard the quote
        // before its separately stamped confirmation is evaluated.
        let own_guard = model.guard.pending.as_ref().is_some_and(|p| p.peer == peer);
        let authority =
            PaneAuthority::with_guard(model, self.key.pane, model.owner_peer(), 0, own_guard)?;
        if !authority.quote_allowed
            || authority.scope != self.key.scope()
            || authority.peer != self.key.peer()
            || authority.history_epoch != self.key.history_epoch
            || authority.revision != self.key.revision()
            || model.waits_for(peer, self.key.message()).is_some()
        {
            return None;
        }
        let timeline = model.timelines.get(&peer)?;
        let index = timeline
            .rows
            .binary_search_by_key(&self.key.message().0, |row| row.id.0)
            .ok()?;
        let row = timeline.rows.get(index)?;
        if !ordinary(row) {
            return None;
        }
        let (text, offset, length) = selected(&row.text, self.bytes.clone())?;
        (text == self.text.as_str() && offset == self.offset_utf16 && length == self.length_utf16)
            .then_some(text)
    }
}

struct Flight {
    key: RowKey,
    ticket: Option<Arc<()>>,
    random_id: Option<i64>,
    revoked_stamp: Option<u64>,
}
pub(crate) struct Prepared {
    pub quote: oblique_telegram::quote_reply_state::Request,
    pub ticket: Weak<()>,
}
fn flight_current(model: &crate::model::Model, key: RowKey) -> bool {
    let pane = match key.pane {
        Pane::Primary => model.primary,
        Pane::Secondary => model.secondary,
    };
    if model.scope != key.scope
        || pane != Some(key.peer)
        || !model.online()
        || model.sync_delayed
        || model.global_search.is_open()
        || model.split_pick
        || model.change.is_some()
        || model.details.is_some()
        || model.save_document.is_some()
        || model.forward.is_some()
        || model.shot.is_some()
        || model.poll.is_some()
        || model.removal.is_some()
        || model.waits_for(key.peer, key.message).is_some()
        || !super::may_copy(model, key.peer)
        || !model
            .owner_peer()
            .is_some_and(|owner| owner.0 > 0 && owner != key.peer)
        || key.peer.0 <= 0
        || !model.dialog(key.peer).is_some_and(|d| d.group.is_none())
    {
        return false;
    }
    let Some(t) = model.timelines.get(&key.peer) else {
        return false;
    };
    t.history_epoch == key.history_epoch
        && t.shared_revision.checked_add(1) == Some(key.revision)
        && t.rows
            .binary_search_by_key(&key.message.0, |row| row.id.0)
            .ok()
            .and_then(|i| t.rows.get(i))
            .is_some_and(ordinary)
}

/// One local gesture and one explicitly staged quote, both transient. The
/// quote body is stored only after the person chooses the quote action, is
/// zeroized on cancellation, and is never part of a persistent draft.
#[derive(Default)]
pub(crate) struct State {
    selection: Selection,
    pending: Option<PendingQuote>,
    revoked: std::collections::HashMap<PeerId, u64>,
    stamps: std::collections::HashMap<PeerId, u64>,
    serial: u64,
    flights: std::collections::HashMap<u64, Flight>,
    secondary_width: Option<f32>,
    seen: bool,
    primary_press: bool,
    press_owned: bool,
    menu: Option<Id>,
    // Retain the input fence even if a drag leaves or loses its row, until
    // the release has been consumed. Never carry it to another gesture.
    gesture: bool,
}
impl State {
    fn changed(&mut self, peer: PeerId) -> u64 {
        self.serial = self.serial.wrapping_add(1).max(1);
        self.stamps.insert(peer, self.serial);
        self.serial
    }
    pub(crate) fn prompt_stamp(&self, peer: PeerId) -> Option<u64> {
        self.stamps.get(&peer).copied()
    }
    fn mark_revoked(&mut self, peer: PeerId) -> u64 {
        if let Some(stamp) = self.revoked.get(&peer) {
            return *stamp;
        }
        let stamp = self.changed(peer);
        self.revoked.insert(peer, stamp);
        stamp
    }
    fn revoke_flights(&mut self, mut affected: impl FnMut(RowKey) -> bool) {
        let requests: Vec<_> = self
            .flights
            .iter()
            .filter_map(|(&request, f)| (f.ticket.is_some() && affected(f.key)).then_some(request))
            .collect();
        for request in requests {
            let Some(flight) = self.flights.get_mut(&request) else {
                continue;
            };
            flight.ticket = None;
            let unstaged = flight.random_id.is_none();
            let peer = flight.key.peer;
            if unstaged {
                let stamp = self.mark_revoked(peer);
                if let Some(flight) = self.flights.get_mut(&request) {
                    flight.revoked_stamp = Some(stamp);
                }
            }
        }
    }

    pub(crate) fn revoke(&mut self) {
        if let Some(q) = self.pending.take() {
            self.mark_revoked(q.key.peer);
        }
        self.revoke_flights(|_| true);
        self.secondary_width = None;
        self.selection.clear();
        self.menu = None;
    }
    /// A physical pane collapse revokes only its own leases, including
    /// acknowledged Pending sends which no longer have an editor preview.
    pub(super) fn secondary_hidden(&mut self) {
        if self
            .pending
            .as_ref()
            .is_some_and(|q| q.key.pane == Pane::Secondary)
            && let Some(q) = self.pending.take()
        {
            self.mark_revoked(q.key.peer);
        }
        self.revoke_flights(|key| key.pane == Pane::Secondary);
        if self
            .selection
            .drag
            .as_ref()
            .is_some_and(|d| d.key.pane == Pane::Secondary)
        {
            self.selection.clear();
            self.menu = None;
        }
        self.secondary_width = None;
    }
    /// Logic can run before the next layout. Conservatively revoke a
    /// secondary quote on a viewport shrink, then let the real pane layout
    /// establish a new visible witness. Primary quote leases are unaffected.
    pub(crate) fn secondary_resize(&mut self, width: f32) {
        if self
            .secondary_width
            .is_some_and(|old| !width.is_finite() || width < old - 0.5)
        {
            self.secondary_hidden();
        }
    }
    pub(super) fn secondary_painted(&mut self, width: f32) {
        self.secondary_resize(width);
        self.secondary_width = width.is_finite().then_some(width);
    }
    pub(crate) fn has_current_quote(&self, model: &crate::model::Model, peer: PeerId) -> bool {
        !self.blocked(peer)
            && self
                .pending
                .as_ref()
                .is_some_and(|q| q.current(model, peer).is_some())
    }
    pub(crate) fn has_pending(&self, peer: PeerId) -> bool {
        self.revoked.contains_key(&peer)
            || self.pending.as_ref().is_some_and(|q| q.key.peer == peer)
    }
    pub(crate) fn waiting(&self, peer: PeerId) -> bool {
        self.flights
            .values()
            .any(|f| f.key.peer == peer && f.random_id.is_none())
    }
    pub(super) fn cancelling(&self, peer: PeerId) -> bool {
        self.flights
            .values()
            .any(|f| f.key.peer == peer && f.random_id.is_none() && f.ticket.is_none())
    }
    pub(crate) fn blocked(&self, peer: PeerId) -> bool {
        self.revoked.contains_key(&peer) || self.waiting(peer)
    }
    pub(crate) fn before_event(&mut self, event: &oblique_telegram::Event) {
        use oblique_telegram::Event;
        self.selection.before_event(event);
        if self
            .pending
            .as_ref()
            .is_some_and(|q| event_revokes(q.key, event))
            && let Some(q) = self.pending.take()
        {
            self.mark_revoked(q.key.peer);
        }
        self.revoke_flights(|key| event_revokes(key, event));
        match event {
            Event::SendFailed { peer, request, .. } => {
                if self
                    .flights
                    .get(request)
                    .is_some_and(|f| f.key.peer == *peer)
                    && let Some(flight) = self.flights.remove(request)
                    && flight.random_id.is_none()
                {
                    // Nothing durable was acknowledged. A new explicit quote
                    // choice (or explicit cancellation) is required.
                    self.mark_revoked(*peer);
                }
            }
            Event::Sent {
                peer, random_id, ..
            } => self
                .flights
                .retain(|_, f| !(f.key.peer == *peer && f.random_id == Some(*random_id))),
            Event::Aborted(id) => self.flights.retain(|_, f| f.random_id != Some(*id)),
            Event::Repairing => self.flights.clear(),
            Event::Auth(auth) if *auth != oblique_telegram::Auth::Authorized => {
                self.flights.clear()
            }
            _ => (),
        }
    }
    pub(super) fn cancel_pending(&mut self, peer: PeerId) {
        if self.waiting(peer) {
            // Cancellation is only a local revocation before dispatch.
            // If Pending already crossed, the ordinary outbox owns it.
            self.revoke_flights(|key| key.peer == peer);
            return;
        }
        let had_pending = self.pending.as_ref().is_some_and(|q| q.key.peer == peer);
        if had_pending {
            self.pending = None;
        }
        if self.revoked.remove(&peer).is_some() || had_pending {
            self.changed(peer);
        }
    }
    pub(super) fn escape(&mut self, ctx: &egui::Context) -> bool {
        if self.selection.drag.is_none() && self.pending.is_none() {
            return false;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            if let Some(menu) = self.menu.take() {
                egui::Popup::close_id(ctx, menu);
            }
            if self.selection.drag.is_some() {
                self.selection.clear();
            } else if let Some(q) = self.pending.take() {
                self.revoked.remove(&q.key.peer);
                self.changed(q.key.peer);
            }
            return true;
        }
        false
    }

    /// Build the typed command only after explicit composer submit. No queued
    /// ordinary send can inherit or drop this quote intent.
    pub(crate) fn invalidate_pending(&mut self, peer: PeerId) {
        if self.pending.as_ref().is_some_and(|q| q.key.peer == peer) {
            self.pending = None;
            self.mark_revoked(peer);
        }
    }

    pub(crate) fn prepare(
        &mut self,
        model: &crate::model::Model,
        peer: PeerId,
        request: u64,
    ) -> Result<Prepared, oblique_telegram::Failure> {
        use oblique_telegram::{Failure, quote_reply_state as quote};
        if self.blocked(peer) || self.flights.contains_key(&request) {
            return Err(Failure::Stale);
        }
        let pending = self
            .pending
            .as_ref()
            .filter(|q| q.key.peer == peer)
            .ok_or(Failure::Stale)?;
        pending.current(model, peer).ok_or(Failure::Changed)?;
        let key = pending.key;
        let timeline = model.timelines.get(&peer).ok_or(Failure::Changed)?;
        let index = timeline
            .rows
            .binary_search_by_key(&key.message.0, |row| row.id.0)
            .map_err(|_| Failure::Changed)?;
        let row = timeline.rows.get(index).ok_or(Failure::Changed)?;
        let quote = quote::Request::new(
            quote::Context {
                scope: key.scope,
                peer,
                row_revision: key.revision,
                admitted: true,
            },
            row,
            pending.bytes.clone(),
        )
        .map_err(|_| Failure::Changed)?;
        let strong = Arc::new(());
        let ticket = Arc::downgrade(&strong);
        self.pending = None; // Drop the UI-owned selected text.
        self.changed(peer);
        self.flights.insert(
            request,
            Flight {
                key,
                ticket: Some(strong),
                random_id: None,
                revoked_stamp: None,
            },
        );
        Ok(Prepared { quote, ticket })
    }

    /// Called only after Model validates the matching request/draft/options.
    /// Pending is the durable staging receipt, NOT the final network send:
    /// keep the strong ticket until Sent/SendFailed/explicit revocation.
    pub(crate) fn staged(
        &mut self,
        peer: PeerId,
        request: u64,
        random_id: i64,
        target: Option<MessageId>,
    ) -> bool {
        let Some(flight) = self.flights.get_mut(&request) else {
            return true;
        };
        if flight.key.peer != peer
            || target != Some(flight.key.message)
            || random_id == 0
            || flight.random_id.is_some()
        {
            self.revoke_flights(|key| key.peer == peer);
            return false;
        }
        flight.random_id = Some(random_id);
        let stamp = flight.revoked_stamp;
        if stamp.is_some() && self.revoked.get(&peer).copied() == stamp {
            self.revoked.remove(&peer);
            self.changed(peer);
        }
        true
    }

    pub(super) fn begin_frame(&mut self, ctx: &egui::Context) {
        self.seen = false;
        self.press_owned = false;
        self.primary_press = ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Primary));
        if self.primary_press {
            self.gesture = false;
        }
    }
    pub(super) fn finish_frame(&mut self, ctx: &egui::Context) {
        let owned_menu = self.menu.is_some_and(|id| egui::Popup::is_id_open(ctx, id));
        if !self.seen
            || self.primary_press && !self.press_owned && !owned_menu
            || egui::Popup::is_any_open(ctx) && !owned_menu
        {
            self.selection.clear();
            self.menu = None;
        }
        if !ctx.input(|i| i.pointer.button_down(egui::PointerButton::Primary)) {
            self.gesture = false;
        }
    }
    pub(super) fn preview<'a>(
        &self,
        model: &'a crate::model::Model,
        peer: PeerId,
    ) -> Option<&'a str> {
        self.pending.as_ref()?.current(model, peer)
    }
    pub(crate) fn revalidate_model(&mut self, model: &crate::model::Model) {
        if self
            .pending
            .as_ref()
            .is_some_and(|q| q.current(model, q.key.peer).is_none())
            && let Some(q) = self.pending.take()
        {
            self.mark_revoked(q.key.peer);
        }
        self.revoke_flights(|key| !flight_current(model, key));
    }
    /// Current history row only. The caller passes the existing response's
    /// hit identity, never registers an overlapping selectable label.
    pub(super) fn row(
        &mut self,
        witness: &Witness<'_>,
        response: &egui::Response,
        over_interactive_text: bool,
    ) -> RowInput {
        let ctx = &response.ctx;
        let id = response.id.with("popup");
        let target = self
            .selection
            .drag
            .as_ref()
            .is_some_and(|d| d.key == witness.key);
        if target {
            self.selection.reconcile(Some(witness));
            self.seen = self.selection.drag.is_some();
            self.menu = self.seen.then_some(id);
        }
        let (pressed, down, released, pos, press_origin) = ctx.input(|i| {
            (
                i.pointer.button_pressed(egui::PointerButton::Primary),
                i.pointer.button_down(egui::PointerButton::Primary),
                i.pointer.button_released(egui::PointerButton::Primary),
                i.pointer.interact_pos(),
                i.pointer.press_origin(),
            )
        });
        let menu = egui::Popup::is_any_open(ctx);
        let mut owns = false;
        if pressed
            && !menu
            && !over_interactive_text
            && response.contains_pointer()
            && let Some(at) = press_origin
            && self.selection.begin(witness, at)
        {
            self.gesture = true;
            self.press_owned = true;
            self.seen = true;
            self.menu = Some(id);
            owns = true;
        }
        let same = self
            .selection
            .drag
            .as_ref()
            .is_some_and(|d| d.current(witness) && !d.released);
        if self.gesture && same && (down || released) {
            owns = true;
            if let Some(point) = pos {
                let valid = self.selection.extend(witness, point);
                if released {
                    if valid && self.selection.release(witness) {
                        self.seen = true;
                        self.menu = Some(id);
                    } else if response.clicked_by(egui::PointerButton::Primary)
                        && !response.dragged_by(egui::PointerButton::Primary)
                    {
                        // An ordinary click was never a nonempty selection.
                        // Preserve the original message click/double click.
                        if !response.drag_stopped_by(egui::PointerButton::Primary) {
                            owns = false;
                            self.gesture = false;
                        }
                    }
                }
            } else {
                self.selection.clear();
            }
        }
        let highlight = if self
            .selection
            .drag
            .as_ref()
            .is_some_and(|d| d.key == witness.key)
        {
            self.selection
                .highlight(witness)
                .and_then(|bytes| witness.rects(&bytes))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let selected = self
            .selection
            .drag
            .as_ref()
            .is_some_and(|d| d.current(witness) && d.released)
            && !highlight.is_empty();
        let quote_menu_input = selected
            && (egui::Popup::is_id_open(ctx, id)
                || ctx.input(|i| {
                    i.pointer.button_pressed(egui::PointerButton::Secondary)
                        || i.pointer.button_released(egui::PointerButton::Secondary)
                }) && response.contains_pointer());
        RowInput {
            owns: owns || self.gesture && !pressed && released || quote_menu_input,
            highlight,
            quote_ready: selected && witness.quote_allowed,
        }
    }

    pub(super) fn stage(&mut self, witness: &Witness<'_>) -> bool {
        let Some(quote) = self.selection.take_quote(witness) else {
            return false;
        };
        if let Some(old) = self.pending.take()
            && old.key.peer != quote.key.peer
        {
            self.mark_revoked(old.key.peer);
        }
        self.revoked.remove(&quote.key.peer);
        self.changed(quote.key.peer);
        self.pending = Some(PendingQuote::new(quote));
        self.menu = None;
        true
    }
    pub(super) fn gesture(&self) -> bool {
        self.gesture
    }
}

pub(super) struct RowInput {
    pub owns: bool,
    pub highlight: Vec<Rect>,
    pub quote_ready: bool,
}

#[cfg(test)]
pub(crate) mod tests;
