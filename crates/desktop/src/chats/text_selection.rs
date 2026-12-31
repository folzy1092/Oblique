// SPDX-License-Identifier: GPL-3.0-or-later
//! Local, one-row selection for an explicit quote reply.
//! This core owns no text, clipboard, RPC, read marker or persistent state.
//! The caller supplies a newly painted row and the current model each pass.
use eframe::egui::{Galley, Pos2, Rect, pos2, text::CharIndex};
use oblique_telegram::{
    GroupAction, GroupInfo, GroupKind, Kind, Message, MessageId, PeerId, Scope,
};
use std::{
    ops::Range,
    sync::{Arc, Weak},
};
use unicode_segmentation::UnicodeSegmentation;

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
        if !model.online()
            || model.sync_delayed
            || model.split_pick
            || model.change.is_some()
            || model.details.is_some()
            || model.save_document.is_some()
            || model.forward.is_some()
            || model.shot.is_some()
            || model.poll.is_some()
            || model.removal.is_some()
            || model.guard.pending.is_some()
        {
            return None;
        }
        let peer = match pane {
            Pane::Primary => model.primary?,
            Pane::Secondary => model.secondary?,
        };
        let dialog = model.dialog(peer)?;
        if !super::may_copy(model, peer)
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
    fn shows(&self, bytes: &Range<usize>) -> bool {
        let Some(prefix) = self.row.text.get(..bytes.start) else {
            return false;
        };
        let Some(value) = self.row.text.get(bytes.clone()) else {
            return false;
        };
        let start = prefix.chars().count();
        let end = start + value.chars().count();
        let mut at = 0;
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
                    return false;
                }
            }
            at = limit;
        }
        end <= at && at == self.row.text.chars().count()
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
        use oblique_telegram::Event;
        let Some(drag) = &self.drag else {
            return;
        };
        let key = drag.key;
        let revoke = match event {
            Event::Repairing | Event::SyncDelayed(true) => true,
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
        };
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

#[cfg(test)]
mod tests;
