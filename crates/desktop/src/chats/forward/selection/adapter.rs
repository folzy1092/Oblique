// SPDX-License-Identifier: GPL-3.0-or-later
//! Bridge one freshly frozen selection into the existing, *unsent* forward
//! dialogue. It does not construct a destination, ticket, outbox or command.
use super::{Gate, MAX, Member, PickerInput, Refusal, Target, root_input};
use crate::{
    chats::{forward::Forward, shot},
    model::Model,
    streamer::Streamer,
};
use eframe::egui;
use oblique_telegram::{Hide, Message, PeerId};
use std::{
    collections::BTreeSet,
    sync::{Arc, Weak},
};

struct Fence {
    target: Target,
    lease: Weak<()>,
    frame: u64,
    pass: u64,
}
/// A one-shot, unsent question. The host cannot obtain its Forward directly;
/// installation rechecks the live account, source and raw input again.
pub(crate) struct Prepared {
    fence: Fence,
    forward: Forward,
}
impl Fence {
    fn valid(
        &self,
        ctx: &egui::Context,
        model: &Model,
        pane_epoch: u64,
        lease: &Arc<()>,
        gate: Gate,
        streamer: Streamer,
    ) -> bool {
        let source = self.target.source;
        root_input(ctx)
            && ctx.cumulative_frame_nr_for(egui::ViewportId::ROOT) == self.frame
            && ctx.cumulative_pass_nr_for(egui::ViewportId::ROOT) == self.pass
            && gate.open()
            && !streamer.on()
            && model.scope == self.target.scope
            && model.notify_defaults.owner == Some(PeerId(self.target.owner))
            && pane_epoch == self.target.pane_epoch
            && self.lease.ptr_eq(&Arc::downgrade(lease))
            && (model.primary == Some(source) || model.secondary == Some(source))
            && model.drawn.contains(&Some(source))
            && model.forward.is_none()
            && model.shot.is_none()
            && shot::ready(model, source)
    }
}
impl Prepared {
    /// Call in the very same root frame and pass, after releasing the borrowed
    /// selection observation. Rotate the source-pane lease on even a transient
    /// hide/reopen/identity/rights change. No confirmation, sending or retry.
    pub(crate) fn install(
        self,
        ctx: &egui::Context,
        model: &mut Model,
        pane_epoch: u64,
        lease: &Arc<()>,
        gate: Gate,
        streamer: Streamer,
    ) -> Result<(), Refusal> {
        if !self
            .fence
            .valid(ctx, model, pane_epoch, lease, gate, streamer)
        {
            return Err(Refusal::Stale);
        }
        verify_rows(model, self.fence.target.source, &self.forward.rows)?;
        model.forward = Some(self.forward);
        Ok(())
    }
}

/// Must be called in the same root frame and pass as `take_for_picker`. The live
/// Model and pane lease are checked independently of the borrowed selection.
/// `Prepared::install` consumes the result after that borrow is released.
pub(crate) fn prepare(
    ctx: &egui::Context,
    model: &Model,
    input: PickerInput<'_>,
    pane_epoch: u64,
    lease: &Arc<()>,
    gate: Gate,
    streamer: Streamer,
) -> Result<Prepared, Refusal> {
    let source = input.source();
    let fence = Fence {
        target: input.target,
        lease: Arc::downgrade(input.current.lease),
        frame: input.frame,
        pass: input.pass,
    };
    if !fence.valid(ctx, model, pane_epoch, lease, gate, streamer) {
        return Err(Refusal::Stale);
    }
    let seen = input.rows();
    if seen.is_empty() || seen.len() > MAX || !seen.windows(2).all(|p| p[0].id.0 < p[1].id.0) {
        return Err(Refusal::Stale);
    }
    let mut admitted = Vec::with_capacity(seen.len());
    for seen in seen {
        let (_, row) = shot::loaded(model, source, seen.id).ok_or(Refusal::Stale)?;
        let before = input
            .current
            .row(seen.id)
            .and_then(Member::new)
            .ok_or(Refusal::Stale)?;
        if row.peer != source
            || row.seen() != *seen
            || row.seen() != before.seen
            || row.extra.album != before.album
            || row.extra.bar().is_some()
            || row.extra.scheduled
            || model.waits_for(source, seen.id).is_some()
        {
            return Err(Refusal::Stale);
        }
        admitted.push(row);
    }
    // The existing question still starts at "Кому переслать?". It displays
    // these exact rows, then requires its own separate recipient confirmation.
    let forward = Forward {
        scope: input.scope(),
        rows: admitted.into_iter().cloned().collect(),
        part: false,
        targets: Default::default(),
        recipient: None,
        pause: Default::default(),
        silent: false,
        hide: Hide::Nothing,
        pending: None,
        stored: false,
        trouble: None,
    };
    verify_rows(model, source, &forward.rows)?;
    Ok(Prepared { fence, forward })
}

fn verify_rows(model: &Model, source: PeerId, rows: &[Message]) -> Result<(), Refusal> {
    if rows.is_empty() || rows.len() > MAX || !rows.windows(2).all(|p| p[0].id.0 < p[1].id.0) {
        return Err(Refusal::Stale);
    }
    let timeline = model.timelines.get(&source).ok_or(Refusal::Stale)?;
    let mut albums = BTreeSet::new();
    for before in rows {
        let (_, now) = shot::loaded(model, source, before.id).ok_or(Refusal::Stale)?;
        if before.peer != source
            || now.peer != source
            || now.id.0 <= 0
            || now.extra.mark == 0
            || now.seen() != before.seen()
            || now.extra.album != before.extra.album
            || now.extra.bar().is_some()
            || now.extra.scheduled
            || model.waits_for(source, now.id).is_some()
        {
            return Err(Refusal::Stale);
        }
        if let Some(album) = now.extra.album {
            albums.insert(album);
        }
    }
    if albums.is_empty() {
        return Ok(());
    }
    // A changed timeline cannot silently add to, split or truncate an album.
    // This also requires the host's stronger complete-album witness at initial
    // selection, not just coincident grouped_id witnesses on disjoint pages.
    let selected: BTreeSet<_> = rows.iter().map(|r| r.id.0).collect();
    let mut previous = None;
    let mut groups = BTreeSet::new();
    for row in &timeline.rows {
        let album = row.extra.album.filter(|id| albums.contains(id));
        if album != previous {
            if album.is_some_and(|id| !groups.insert(id)) {
                return Err(Refusal::IncompleteAlbum);
            }
            previous = album;
        }
        if album.is_some() && !selected.contains(&row.id.0) {
            return Err(Refusal::IncompleteAlbum);
        }
    }
    // Borrow selected group slices for the existing authoritative gap model,
    // without making another copy of their text or media.
    for album in albums {
        let has = |row: &Message| row.extra.album == Some(album);
        let first = rows.iter().position(has).ok_or(Refusal::IncompleteAlbum)?;
        let last = rows.iter().rposition(has).ok_or(Refusal::IncompleteAlbum)?;
        let group = &rows[first..=last];
        if !group.iter().all(has) || timeline.gap_beside(group) {
            return Err(Refusal::IncompleteAlbum);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
