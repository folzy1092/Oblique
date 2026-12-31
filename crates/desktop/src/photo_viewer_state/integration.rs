// SPDX-License-Identifier: GPL-3.0-or-later
//! Integration boundary for the message-photo modal.
//!
//! The App owns one Session; the history click supplies identity and opener
//! only. The caller supplies the real Loads accessor, which must check the
//! exact current row/Arc, spoiler state, current sharp texture and cache.
//! Nothing here asks for media, clones a texture or reads a hidden image.

use crate::{
    chats,
    model::Model,
    photo_viewer_egui::{self, Outcome},
    photo_viewer_state::{Current, Key, Viewer},
    streamer::Streamer,
};
use eframe::egui::{self, Context, Id, TextureHandle, TextureId};
use oblique_telegram::{Auth, Kind, MessageId, PeerId, PhotoId, Picture, Scope};
use std::sync::Arc;

/// Identity/timing only. Capture these from the actual painted row, never
/// from search results, a preview, a thumbnail or an asynchronous answer.
#[derive(Clone, Copy)]
pub(crate) struct Intent {
    pub scope: Scope,
    pub panes: [Option<PeerId>; 2],
    pub history_epoch: u64,
    pub peer: PeerId,
    pub message: MessageId,
    pub photo: PhotoId,
    pub opener: Id,
}

/// A transient checked identity returned for the existing loader's optional
/// keep-alive. The caller must not create demand, fetch bytes or retain a
/// texture; merely touch the exact admitted current cache entry.
#[derive(Clone, Copy)]
pub(crate) struct Keep {
    pub scope: Scope,
    pub peer: PeerId,
    pub message: MessageId,
    pub photo: PhotoId,
    pub texture: TextureId,
}

pub(crate) struct Drawn {
    pub outcome: Outcome,
    pub keep: Option<Keep>,
}

/// Inject only the existing, narrow read-only cache/accessor. Its contract:
/// return a current sharp texture iff the exact row/Arc is still admitted,
/// the spoiler is uncovered for this row and the cache identity still
/// corresponds to it. Never call Loads::draw/wanted or request a new file.
pub(crate) type TextureFor =
    for<'a> fn(&'a Model, (PeerId, MessageId), &'a Arc<Picture>) -> Option<&'a TextureHandle>;

fn intent_id() -> Id {
    Id::unique("oblique-photo-viewer-click")
}

fn modal_id() -> Id {
    Id::unique("oblique-photo-viewer-modal")
}

/// A click offer has a lifetime of exactly one UI frame. Multiple offers
/// in one pass are ambiguous and fail closed. No payload/texture is stored.
pub(crate) fn offer(ctx: &Context, intent: Intent) {
    if ctx.current_pass_index() != 0 {
        return;
    }
    let frame = ctx.cumulative_frame_nr();
    ctx.data_mut(|d| {
        let old = d.get_temp::<(u64, Option<Intent>)>(intent_id());
        let next = if old.is_some_and(|(previous, _)| previous == frame) {
            None
        } else {
            Some(intent)
        };
        d.insert_temp(intent_id(), (frame, next));
    });
}

/// Take before returning to App. A delayed or duplicate row cannot open it.
pub(crate) fn take_offer(ctx: &Context) -> Option<Intent> {
    let frame = ctx.cumulative_frame_nr();
    let (offered, intent) =
        ctx.data_mut(|d| d.remove_temp::<(u64, Option<Intent>)>(intent_id()))?;
    (offered == frame).then_some(intent).flatten()
}

impl Intent {
    fn picture<'a>(&self, model: &'a Model, streamer: Streamer) -> Option<&'a Arc<Picture>> {
        if model.scope != self.scope
            || model.auth != Auth::Authorized
            || [model.primary, model.secondary] != self.panes
            || !self.panes.contains(&Some(self.peer))
            || self.message.0 <= 0
            || model.group_unavailable(self.peer)
            || model.removing(self.peer)
            || !chats::may_copy(model, self.peer)
        {
            return None;
        }
        let dialog = model.dialog(self.peer)?;
        let timeline = model.timelines.get(&self.peer)?;
        if timeline.history_epoch != self.history_epoch
            || self.history_epoch.checked_add(1).is_none()
        {
            return None;
        }
        let index = timeline
            .rows
            .binary_search_by_key(&self.message.0, |row| row.id.0)
            .ok()?;
        let row = timeline.rows.get(index)?;
        let hide = streamer.elsewhere(self.peer, dialog.group.as_deref());
        if row.peer != self.peer
            || row.extra.protected
            || row.extra.expires.is_some()
            || row.extra.scheduled
            || row.document.is_some()
            || !row.text_kind.ordinary()
            || !matches!(row.extra.kind, Kind::Photo)
            || hide.text
            || (row.extra.kind.names_people() && streamer.authors())
        {
            return None;
        }
        let picture = row.extra.picture.as_ref()?;
        (picture.id() == self.photo).then_some(picture)
    }

    fn witness<'a>(
        &self,
        model: &'a Model,
        streamer: Streamer,
        texture_for: TextureFor,
    ) -> Option<Current<'a, PhotoId, TextureId, TextureHandle>> {
        let picture = self.picture(model, streamer)?;
        let handle = texture_for(model, (self.peer, self.message), picture)?;
        let [w, h] = handle.resolution();
        Some(Current {
            key: Key {
                account: self.scope.account.0,
                generation: self.scope.generation,
                scene: self.history_epoch.checked_add(1)?,
                peer: self.peer.0,
                message: self.message.0,
                photo: self.photo,
                texture: handle.id(),
            },
            pixels: [u32::try_from(w).ok()?, u32::try_from(h).ok()?],
            handle,
        })
    }

    fn ordinary_modal_free(model: &Model) -> bool {
        model.change.is_none()
            && model.details.is_none()
            && model.save_document.is_none()
            && model.forward.is_none()
            && model.message_link.is_none()
            && model.shot.is_none()
            && model.poll.is_none()
            && model.removal.is_none()
            && model.guard.pending.is_none()
    }
}

/// One session owned by App, never stored in Model/persistence. Target and
/// delayed focus contain identities only; texture handles never survive draw.
#[derive(Default)]
pub(crate) struct Session {
    viewer: Viewer<PhotoId, TextureId>,
    target: Option<Intent>,
    return_to: Option<Intent>,
}

impl Session {
    /// Called only after regular Chats rendering for the same frame has
    /// reported the explicit intent. A visible current pane is mandatory.
    pub(crate) fn begin(
        &mut self,
        ctx: &Context,
        model: &Model,
        streamer: Streamer,
        allowed: bool,
        texture_for: TextureFor,
    ) -> bool {
        let Some(intent) = take_offer(ctx) else {
            return false;
        };
        if !allowed
            || self.viewer.is_open()
            || !ctx.input(chats::active_window)
            || egui::Popup::is_any_open(ctx)
            || ctx.memory(|m| m.top_modal_layer().is_some())
            || !Intent::ordinary_modal_free(model)
            || !model.drawn.contains(&Some(intent.peer))
        {
            return false;
        }
        let witness = intent.witness(model, streamer, texture_for);
        if !self.viewer.open(witness.as_ref()) {
            return false;
        }
        self.return_to = None;
        self.target = Some(intent);
        ctx.request_repaint();
        true
    }

    /// App calls this before ordinary UI/chat shortcuts, after logic has
    /// polled, expired, applied route/security signals and tidied the cache.
    /// allowed must include Chats + authorized + visible, unlocked, no
    /// pending/protection/shield and no superseding window/modal.
    ///
    /// Non-Hidden means skip normal chat interaction/rendering and report
    /// empty drawn/wanted. No additional read or typing while a photo fills
    /// the window. Revoked means discard stale opener, never restore it.
    pub(crate) fn draw(
        &mut self,
        ctx: &Context,
        model: &Model,
        streamer: Streamer,
        allowed: bool,
        texture_for: TextureFor,
    ) -> Drawn {
        let allowed =
            allowed && ctx.input(chats::active_window) && Intent::ordinary_modal_free(model);
        if self
            .return_to
            .is_some_and(|intent| !allowed || intent.picture(model, streamer).is_none())
        {
            self.return_to = None;
        }
        let current = self
            .target
            .filter(|_| allowed)
            .and_then(|intent| intent.witness(model, streamer, texture_for));
        let outcome = photo_viewer_egui::show(&mut self.viewer, ctx, modal_id(), current.as_ref());
        let keep = match (outcome, current, self.target) {
            (Outcome::Showing, Some(current), Some(intent)) => Some(Keep {
                scope: intent.scope,
                peer: intent.peer,
                message: intent.message,
                photo: intent.photo,
                texture: current.key.texture,
            }),
            _ => None,
        };
        match outcome {
            Outcome::Dismissed => {
                if let Some(intent) = self.target.take() {
                    if allowed && intent.picture(model, streamer).is_some() {
                        self.return_to = Some(intent);
                    } else {
                        self.return_to = None;
                    }
                }
            }
            Outcome::Revoked => {
                self.target = None;
                self.return_to = None;
            }
            Outcome::Hidden => {
                self.target = None;
            }
            Outcome::Showing => {}
        }
        Drawn { outcome, keep }
    }

    /// Call after the normal Chats layout on a quiet Hidden frame. Do not
    /// recover an opener from a departed, unpainted or privacy-revoked row.
    /// Egui remembers the previous modal until the end of one pass, so give
    /// it one quiet repaint before attempting focus rather than stealing it.
    pub(crate) fn restore_focus(
        &mut self,
        ctx: &Context,
        model: &Model,
        streamer: Streamer,
        allowed: bool,
    ) -> bool {
        let Some(intent) = self.return_to else {
            return false;
        };
        if !allowed
            || !ctx.input(chats::active_window)
            || !Intent::ordinary_modal_free(model)
            || egui::Popup::is_any_open(ctx)
            || intent.picture(model, streamer).is_none()
            || !model.drawn.contains(&Some(intent.peer))
        {
            self.return_to = None;
            return false;
        }
        let layer = ctx.memory(|m| m.top_modal_layer());
        if layer == Some(egui::LayerId::new(egui::Order::Foreground, modal_id())) {
            ctx.request_repaint();
            return false;
        }
        self.return_to = None;
        if layer.is_some()
            || !ctx
                .read_response(intent.opener)
                .is_some_and(|r| r.enabled() && r.visible())
        {
            return false;
        }
        ctx.memory_mut(|m| m.request_focus(intent.opener));
        ctx.request_repaint();
        true
    }
}

#[cfg(all(test, feature = "lab"))]
mod tests {
    use super::*;
    use oblique_telegram::{AccountId, TextKind};

    fn fixture() -> (Model, Intent) {
        let scope = Scope {
            account: AccountId(1),
            generation: 1,
        };
        let mut model = Model::new(scope);
        crate::model::fixture::load(&mut model, 3, 10);
        let peer = PeerId(1);
        model.drawn = [Some(peer), None];
        let t = model.timelines.get_mut(&peer).unwrap();
        let row = t.rows.front_mut().unwrap();
        row.document = None;
        row.text_kind = TextKind::Plain;
        row.extra.kind = Kind::Photo;
        row.extra.protected = false;
        row.extra.expires = None;
        row.extra.scheduled = false;
        let photo = Picture::lab(8, 4, &[], false);
        row.extra.picture = Some(photo.clone());
        let intent = Intent {
            scope,
            panes: [Some(peer), None],
            history_epoch: t.history_epoch,
            peer,
            message: row.id,
            photo: photo.id(),
            opener: Id::unique("photo opener lab"),
        };
        (model, intent)
    }

    #[test]
    fn exact_route_scope_and_epoch_required() {
        let (mut model, intent) = fixture();
        let streamer = Streamer::default();
        assert!(intent.picture(&model, streamer).is_some());
        model.scope.generation += 1;
        assert!(intent.picture(&model, streamer).is_none());
        model.scope = intent.scope;
        model.secondary = Some(PeerId(2));
        assert!(intent.picture(&model, streamer).is_none());
        model.secondary = None;
        model.timelines.get_mut(&intent.peer).unwrap().history_epoch += 1;
        assert!(intent.picture(&model, streamer).is_none());
    }

    #[test]
    fn row_revocation_and_protection_fail_closed() {
        let (mut model, intent) = fixture();
        let streamer = Streamer::default();
        fn row(m: &mut Model, peer: PeerId) -> &mut oblique_telegram::Message {
            m.timelines
                .get_mut(&peer)
                .unwrap()
                .rows
                .front_mut()
                .unwrap()
        }
        row(&mut model, intent.peer).extra.protected = true;
        assert!(intent.picture(&model, streamer).is_none());
        row(&mut model, intent.peer).extra.protected = false;
        row(&mut model, intent.peer).extra.expires = Some(i32::MAX);
        assert!(intent.picture(&model, streamer).is_none());
        row(&mut model, intent.peer).extra.expires = None;
        row(&mut model, intent.peer).extra.scheduled = true;
        assert!(intent.picture(&model, streamer).is_none());
        row(&mut model, intent.peer).extra.scheduled = false;
        model.closed_sharing.insert(intent.peer);
        assert!(intent.picture(&model, streamer).is_none());
        model.closed_sharing.remove(&intent.peer);
        model
            .timelines
            .get_mut(&intent.peer)
            .unwrap()
            .rows
            .pop_front();
        assert!(intent.picture(&model, streamer).is_none());
    }

    #[test]
    fn a_valid_row_without_current_texture_cannot_open() {
        fn absent<'a>(
            _: &'a Model,
            _: (PeerId, MessageId),
            _: &'a Arc<Picture>,
        ) -> Option<&'a TextureHandle> {
            None
        }
        let (model, intent) = fixture();
        let ctx = Context::default();
        let mut session = Session::default();
        let mut output = ctx.run_ui(
            egui::RawInput {
                focused: true,
                ..Default::default()
            },
            |ui| {
                if ui.ctx().current_pass_index() == 0 {
                    offer(ui.ctx(), intent);
                    assert!(!session.begin(ui.ctx(), &model, Streamer::default(), true, absent));
                    assert!(take_offer(ui.ctx()).is_none());
                }
            },
        );
        output.textures_delta.clear();
        assert!(!session.viewer.is_open());
    }
}
