// SPDX-License-Identifier: GPL-3.0-or-later
//! From the click on a photograph of the history to its large view and back.
//! The row is looked up again in every frame, with everything that decides
//! whether it may be shown. Its texture belongs to the `Loads` of the chats.

use crate::{
    chats,
    model::{Model, Timeline, held::Waits},
    photo_viewer_egui::{self, Outcome},
    photo_viewer_state::Viewer,
    streamer::Streamer,
};
use eframe::egui::{self, Context, Id, TextureHandle};
use oblique_telegram::{Kind, Message, MessageId, PeerId, PhotoId, Picture, Scope};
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

/// What the message itself says. Its chat can still forbid it.
pub(crate) fn may_open(row: &Message) -> bool {
    !row.extra.protected
        && row.extra.expires.is_none()
        && !row.extra.scheduled
        && row.document.is_none()
        && matches!(row.extra.kind, Kind::Photo)
}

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
            || [model.primary, model.secondary] != self.panes
            || !self.panes.contains(&Some(self.peer))
            || self.message.0 <= 0
            || model.group_unavailable(self.peer)
            || model.removing(self.peer)
            || !chats::could_copy(model, self.peer)
        {
            return None;
        }
        let dialog = model.dialog(self.peer)?;
        let timeline = model.timelines.get(&self.peer)?;
        if timeline.history_epoch != self.history_epoch {
            return None;
        }
        let index = timeline
            .rows
            .binary_search_by_key(&self.message.0, |row| row.id.0)
            .ok()?;
        let row = timeline.rows.get(index)?;
        let hide = streamer.elsewhere(self.peer, dialog.group.as_deref());
        if row.peer != self.peer
            || !may_open(row)
            || hide.text
            || (row.extra.kind.names_people() && streamer.authors())
        {
            return None;
        }
        let picture = row.extra.picture.as_ref()?;
        (picture.id() == self.photo).then_some(picture)
    }

    /// In the best texture there is. If it is not good enough for the window,
    /// a better one is asked for like any other photograph on the screen, and
    /// a word says why it is not here.
    fn texture<'a>(
        &self,
        ctx: &Context,
        viewer: &Viewer,
        model: &'a mut Model,
        streamer: Streamer,
    ) -> Option<(&'a TextureHandle, Option<&'static str>)> {
        let picture = self.picture(model, streamer)?.clone();
        let size = photo_viewer_egui::detail(viewer, ctx)?;
        let row = (self.peer, self.message);
        self.freeze(model);
        model.loads.enlarge(ctx, row, &picture, size)
    }

    /// What has been shown stays. But nothing new of it is shown as long as
    /// nobody knows what the group allows and whether the message is still there.
    fn freeze(&self, model: &mut Model) {
        let waits = model.waits_for(self.peer, self.message);
        model.loads.waits = waits;
        model.loads.frozen = (self.peer.0 < 0 && waits.is_some()).then_some(self.photo);
    }

    fn ordinary_modal_free(model: &Model) -> bool {
        !model.split_pick
            && model.change.is_none()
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

/// Which photograph is open. No texture is kept here.
#[derive(Default)]
pub(crate) struct Session {
    viewer: Viewer,
    target: Option<Intent>,
    /// Its row gets the focus back.
    return_to: Option<Intent>,
}

impl Session {
    pub(crate) fn is_open(&self) -> bool {
        self.viewer.is_open()
    }

    /// After new events and before the loader looks at what it has.
    pub(crate) fn freeze(&self, model: &mut Model) {
        model.loads.frozen = None;
        if let Some(intent) = &self.target {
            intent.freeze(model);
        }
    }

    /// After the chats have been drawn, and with them the row of the click.
    pub(crate) fn begin(
        &mut self,
        ctx: &Context,
        model: &mut Model,
        streamer: Streamer,
        allowed: bool,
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
        let Some(picture) = intent.picture(model, streamer) else {
            return false;
        };
        self.viewer.open(picture.size());
        model
            .loads
            .click_large(intent.photo, (intent.peer, intent.message));
        if intent.texture(ctx, &self.viewer, model, streamer).is_none() {
            self.viewer.close();
            return false;
        }
        photo_viewer_egui::opened(ctx, modal_id());
        (self.target, self.return_to) = (Some(intent), None);
        for peer in model.drawn.into_iter().flatten() {
            if let Some(t) = model.timelines.get_mut(&peer) {
                t.cover((peer == intent.peer).then_some(intent.message));
            }
        }
        if model.waits_for(intent.peer, intent.message) == Some(Waits::Message) {
            // Its larger file may be asked for only when the pages of the chat
            // have reached it, and after a long break they stop before.
            model.renew_more(intent.peer);
        }
        ctx.request_repaint();
        true
    }

    /// Before anything else is drawn. `allowed` says that the chats are open
    /// and that nothing covers them. After any outcome except Hidden they are
    /// not drawn in this frame, so they count as not seen.
    pub(crate) fn draw(
        &mut self,
        ctx: &Context,
        model: &mut Model,
        streamer: Streamer,
        allowed: bool,
    ) -> Outcome {
        let allowed =
            allowed && ctx.input(chats::active_window) && Intent::ordinary_modal_free(model);
        let admitted =
            |intent: &Intent, model: &Model| allowed && intent.picture(model, streamer).is_some();
        self.return_to = self.return_to.filter(|intent| admitted(intent, model));
        let texture = self
            .target
            .filter(|_| allowed)
            .and_then(|intent| intent.texture(ctx, &self.viewer, model, streamer));
        let outcome = photo_viewer_egui::show(&mut self.viewer, ctx, modal_id(), texture);
        if outcome != Outcome::Showing && self.target.is_some() {
            model.timelines.values_mut().for_each(Timeline::uncover);
        }
        match outcome {
            Outcome::Showing => {}
            Outcome::Dismissed => {
                if let Some(intent) = self.target.take() {
                    self.return_to = Some(intent).filter(|intent| admitted(intent, model));
                }
            }
            Outcome::Revoked => (self.target, self.return_to) = (None, None),
            Outcome::Hidden => {
                self.target = None;
                let fresh = |e: &egui::Event| {
                    use egui::Event::{Key, PointerButton};
                    matches!(
                        e,
                        PointerButton { pressed: true, .. }
                            | Key {
                                pressed: true,
                                repeat: false,
                                ..
                            }
                    )
                };
                if ctx.input(|i| i.events.iter().any(fresh)) {
                    // Whatever the person does now chooses the focus.
                    self.return_to = None;
                }
            }
        }
        outcome
    }

    /// After the chats have been drawn again.
    pub(crate) fn restore_focus(
        &mut self,
        ctx: &Context,
        model: &Model,
        streamer: Streamer,
        allowed: bool,
    ) {
        let Some(intent) = self.return_to else {
            return;
        };
        let layer = ctx.memory(|m| m.top_modal_layer());
        if layer == Some(egui::LayerId::new(egui::Order::Foreground, modal_id())) {
            // egui knows only after this pass that the view has gone.
            ctx.request_repaint();
            return;
        }
        if ctx.input(|i| i.pointer.any_down() || !i.keys_down.is_empty()) {
            // Esc takes every focus away as long as it is held, and Enter
            // presses whatever has it.
            return;
        }
        self.return_to = None;
        if allowed
            && layer.is_none()
            && ctx.input(chats::active_window)
            && Intent::ordinary_modal_free(model)
            && !egui::Popup::is_any_open(ctx)
            && intent.picture(model, streamer).is_some()
            && model.drawn.contains(&Some(intent.peer))
            // egui also knows the rows of the frame before.
            && ctx.viewport(|v| v.this_pass.widgets.contains(intent.opener))
            && ctx
                .read_response(intent.opener)
                .is_some_and(|r| r.enabled() && r.visible())
        {
            ctx.memory_mut(|m| m.request_focus(intent.opener));
            ctx.request_repaint();
        }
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
        row.text_kind = TextKind::Other;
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
    fn actual_photo_projection_other_is_admitted_and_split_pick_blocks_modal() {
        let (mut model, intent) = fixture();
        let row = model.timelines[&intent.peer].rows.front().unwrap();
        assert_eq!(row.text_kind, TextKind::Other);
        assert!(intent.picture(&model, Streamer::default()).is_some());
        assert!(Intent::ordinary_modal_free(&model));
        model.split_pick = true;
        assert!(!Intent::ordinary_modal_free(&model));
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
    fn ambiguous_and_old_click_offers_are_rejected() {
        let (_, intent) = fixture();
        let ctx = Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            if ui.ctx().current_pass_index() == 0 {
                offer(ui.ctx(), intent);
                offer(ui.ctx(), intent);
                assert!(take_offer(ui.ctx()).is_none());
                offer(ui.ctx(), intent);
            }
        });
        output.textures_delta.clear();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            assert!(take_offer(ui.ctx()).is_none());
        });
        output.textures_delta.clear();
    }

    #[test]
    fn only_a_row_of_the_same_frame_gets_the_focus_back() {
        let (model, intent) = fixture();
        for shown in [false, true] {
            let ctx = Context::default();
            let mut session = Session::default();
            let mut frame = |shown: bool, back: bool| {
                let input = egui::RawInput {
                    focused: true,
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    if shown {
                        let place =
                            egui::Rect::from_min_size(Default::default(), egui::vec2(50., 20.));
                        ui.interact(place, intent.opener, egui::Sense::click());
                    }
                    if back {
                        session.return_to = Some(intent);
                        session.restore_focus(ui.ctx(), &model, Streamer::default(), true);
                    }
                });
                out.textures_delta.clear();
                ctx.memory(|m| m.focused())
            };
            assert_eq!(frame(true, false), None);
            assert_eq!(frame(shown, true), shown.then_some(intent.opener));
        }
    }

    #[test]
    fn a_valid_row_without_current_texture_cannot_open() {
        let (mut model, intent) = fixture();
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
                    assert!(!session.begin(ui.ctx(), &mut model, Streamer::default(), true));
                    assert!(take_offer(ui.ctx()).is_none());
                }
            },
        );
        output.textures_delta.clear();
        assert!(!session.is_open());
    }
}
