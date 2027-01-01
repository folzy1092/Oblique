// SPDX-License-Identifier: GPL-3.0-or-later
//! Native foreground selection of the actual source timeline. No text cache,
//! second navigation, message send, hidden selection, or local file picker.
//! App must reconcile before event ingress and on every real cover/navigation
//! boundary, and keep ordinary background input/read publication off while
//! blocking. Source lease outlives the toolbar only for its own unsent picker.
use super::{Current, Gate, Row, Target, adapter, root_input, toolbar::Toolbar};
use crate::{
    chats::{self, content, shot},
    model::{Model, Timeline},
    theme::Palette,
};
use eframe::egui::{self, Context, Response, Ui};
use oblique_telegram::{MessageId, PeerId};
use std::{collections::BTreeMap, ops::Range, sync::Arc};

struct Source {
    target: Target,
    pane: usize,
    history_epoch: u64,
    entry_width: f32,
    initial: MessageId,
    first_draw: bool,
    offset: f32,
    lease: Arc<()>,
}
impl Source {
    fn current(&self, m: &Model) -> bool {
        m.scope == self.target.scope
            && m.owner_peer() == Some(PeerId(self.target.owner))
            && m.online()
            && !m.away
            && !m.sync_delayed
            && m.held.is_none()
            && [m.primary, m.secondary][self.pane] == Some(self.target.source)
            && (self.pane == 0 || m.split_fits)
            && !m.closed_sharing.contains(&self.target.source)
            && m.timelines
                .get(&self.target.source)
                .is_some_and(|t| t.history_epoch == self.history_epoch)
            && shot::ready(m, self.target.source)
    }
    fn own_question(&self, m: &Model) -> bool {
        m.forward
            .as_ref()
            .and_then(|f| f.multi.as_ref())
            .is_some_and(|guard| guard.owns(self.target, &self.lease))
    }
    fn gate(&self, m: &Model, allowed: bool, privacy: bool) -> Gate {
        Gate {
            source_visible: allowed && self.current(m),
            copy_allowed: chats::may_copy(m, self.target.source),
            privacy_clear: privacy,
            online_unlocked: allowed
                && !m.away
                && m.online()
                && m.held.is_none()
                && !m.sync_delayed,
            other_modal_clear: m.forward.is_none() || self.own_question(m),
        }
    }
}

/// The source is not inferred from a selected row after navigation. Only an
/// explicit entry gesture creates it; every scope, pane or privacy loss drops
/// the sole strong lease before another observation can be accepted.
#[derive(Default)]
pub(crate) struct Host {
    source: Option<Source>,
    toolbar: Toolbar,
    epoch: u64,
}
impl Host {
    pub(crate) fn blocking(&self) -> bool {
        self.toolbar.blocking()
    }
    pub(crate) fn revoke(&mut self) {
        self.source = None;
    }
    #[cfg(test)]
    pub(crate) fn current_source(&self) -> Option<PeerId> {
        self.source.as_ref().map(|s| s.target.source)
    }
    pub(crate) fn refusal(&self) -> Option<&'static str> {
        self.toolbar.refusal()
    }
    /// A newer model event may withdraw a lease before a following event in
    /// the same batch restores the old-looking state.
    pub(crate) fn reconcile_model(&mut self, m: &Model) {
        let invalid = self.source.as_ref().is_some_and(|s| {
            if !s.current(m)
                || !other_clear(m, s.target.source)
                || m.forward.is_some() && !s.own_question(m)
            {
                return true;
            }
            // Even a model-only event must retire a changed selected mark or
            // album before another event can make it look like the old pane.
            if self.toolbar.active() {
                let rows = observed(m, s.target.source);
                let current = rows
                    .as_ref()
                    .and_then(|rows| Current::new(s.target, &s.lease, s.gate(m, true, true), rows));
                !self.toolbar.valid_source(current.as_ref())
            } else {
                false
            }
        });
        if invalid {
            self.revoke();
        }
    }
    pub(crate) fn sync(&mut self, ctx: &Context, m: &Model, allowed: bool, privacy: bool) {
        let was_blocking = self.toolbar.blocking();
        self.reconcile_model(m);
        if !allowed || !privacy || !root_input(ctx)
            // Until the ordinary split has been painted at a smaller width,
            // we cannot prove that the originally visible secondary survives.
            || self.source.as_ref().is_some_and(|s| s.pane == 1 && ctx.content_rect().width() + 1. < s.entry_width)
        {
            self.revoke();
        }
        let source = self.source.as_ref();
        let rows = source
            .filter(|_| self.toolbar.blocking())
            .and_then(|s| observed(m, s.target.source));
        let current = source.zip(rows.as_ref()).and_then(|(s, rows)| {
            Current::new(s.target, &s.lease, s.gate(m, allowed, privacy), rows)
        });
        self.toolbar.sync(ctx, current.as_ref());
        if was_blocking && !self.toolbar.blocking() {
            ctx.request_repaint();
        }
        if !self.toolbar.blocking() && !self.source.as_ref().is_some_and(|s| s.own_question(m)) {
            self.revoke();
        }
    }
    pub(crate) fn can_begin(&self, m: &Model, peer: PeerId) -> bool {
        !self.blocking()
            && m.forward.is_none()
            && m.online()
            && !m.away
            && m.held.is_none()
            && !m.sync_delayed
            && m.owner_peer().is_some_and(|owner| owner.0 > 0)
            && other_clear(m, peer)
            && ((m.primary == Some(peer) && m.secondary != Some(peer) && m.drawn[0] == Some(peer))
                || (m.secondary == Some(peer)
                    && m.primary != Some(peer)
                    && m.drawn[1] == Some(peer)))
    }
    pub(crate) fn begin(
        &mut self,
        response: &Response,
        m: &Model,
        peer: PeerId,
        id: MessageId,
        allowed: bool,
        privacy: bool,
    ) -> bool {
        self.sync(&response.ctx, m, allowed, privacy);
        if !allowed || !privacy || !self.can_begin(m, peer) {
            return false;
        }
        let Some(epoch) = self.epoch.checked_add(1) else {
            return false;
        };
        let Some(target) =
            Target::authorized(m.scope, &m.auth, m.owner_peer().map(|p| p.0), peer, epoch)
        else {
            return false;
        };
        let Some(t) = m.timelines.get(&peer) else {
            return false;
        };
        let source = Source {
            target,
            pane: usize::from(m.primary != Some(peer)),
            history_epoch: t.history_epoch,
            entry_width: response.ctx.content_rect().width(),
            initial: id,
            first_draw: true,
            offset: 0.,
            lease: Arc::new(()),
        };
        let Some(mut rows) = observed(m, peer) else {
            return false;
        };
        let Ok(index) = rows.binary_search_by_key(&id.0, |row| row.message.id.0) else {
            return false;
        };
        // The actual context-menu response belongs to this currently painted
        // row; unrelated rows are never invented as drawn hits.
        rows[index].drawn = true;
        let current = Current::new(
            source.target,
            &source.lease,
            source.gate(m, allowed, privacy),
            &rows,
        );
        if self.toolbar.begin(response, current.as_ref(), id) {
            self.epoch = epoch;
            self.source = Some(source);
            true
        } else {
            false
        }
    }

    /// Sole foreground while selection is open. The source really is
    /// painted here, but `drawn` is restored before the host's network/read
    /// publication: selecting does not mark, fetch or send messages.
    pub(crate) fn show(&mut self, ui: &mut Ui, m: &mut Model, p: Palette, allowed: bool) {
        let ctx = ui.ctx().clone();
        let privacy = !p.streamer.on() && root_input(&ctx);
        self.sync(&ctx, m, allowed, privacy);
        let Some(source) = self.source.as_mut() else {
            return;
        };
        if !self.toolbar.active() || !source.current(m) {
            return;
        }
        // The neutral handoff fence can cover the first frame of the real
        // recipient question; never render a second selector behind it.
        if source.own_question(m) {
            return;
        }
        let old_drawn = m.drawn;
        m.drawn = [None; 2];
        m.drawn[source.pane] = Some(source.target.source);
        let gate = source.gate(m, allowed, privacy);
        let picked = {
            let Some(mut rows) = observed(m, source.target.source) else {
                m.drawn = old_drawn;
                self.revoke();
                return;
            };
            let title = m
                .dialog(source.target.source)
                .map(|d| d.title.as_str())
                .unwrap_or("Чат");
            ui.heading("Выбор сообщений");
            ui.label(title);
            ui.weak("Сообщения загруженной истории. Альбом выбирается целиком.");
            let current = Current::new(source.target, &source.lease, gate, &rows);
            let pick = self.toolbar.show(ui, current.as_ref(), p).map(|pick| {
                adapter::prepare(
                    &ctx,
                    m,
                    pick,
                    source.target.pane_epoch,
                    &source.lease,
                    gate,
                    p.streamer,
                )
            });
            if pick.is_none() && self.toolbar.active() {
                let height = 76.;
                let mut scroll = egui::ScrollArea::vertical().id_salt((
                    "forward-selection-history",
                    source.target.scope,
                    source.target.pane_epoch,
                ));
                let page = ui.available_height().max(height);
                let jump = ctx.input_mut(|i| {
                    let none = egui::Modifiers::NONE;
                    if i.consume_key(none, egui::Key::PageDown) {
                        Some(source.offset + page)
                    } else if i.consume_key(none, egui::Key::PageUp) {
                        Some((source.offset - page).max(0.))
                    } else if i.consume_key(none, egui::Key::Home) {
                        Some(0.)
                    } else if i.consume_key(none, egui::Key::End) {
                        Some(rows.len() as f32 * (height + ui.spacing().item_spacing.y))
                    } else {
                        None
                    }
                });
                if std::mem::take(&mut source.first_draw) {
                    let at = rows
                        .binary_search_by_key(&source.initial.0, |r| r.message.id.0)
                        .unwrap_or_default();
                    scroll = scroll.vertical_scroll_offset(
                        at.saturating_sub(2) as f32 * (height + ui.spacing().item_spacing.y),
                    );
                } else if let Some(offset) = jump {
                    scroll = scroll.vertical_scroll_offset(offset);
                }
                let shown = scroll.show_rows(ui, height, rows.len(), |ui, visible| {
                    for row in &mut rows[visible.clone()] {
                        row.drawn = true;
                    }
                    let current = Current::new(source.target, &source.lease, gate, &rows);
                    for index in visible {
                        let message = rows[index].message;
                        if !self.toolbar.active() {
                            break;
                        }
                        ui.push_id(message.id.0, |ui| {
                            ui.allocate_ui_with_layout(
                                egui::vec2(ui.available_width(), height),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    ui.set_min_height(height);
                                    p.panel_frame(5).corner_radius(p.round).show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        let description = preview(&rows[index]);
                                        let label = ui.add(
                                            egui::Label::new(description)
                                                .truncate()
                                                .selectable(false),
                                        );
                                        if let Some(response) =
                                            self.toolbar.row(ui, current.as_ref(), message.id)
                                        {
                                            let _ = response.labelled_by(label.id);
                                        }
                                    });
                                },
                            );
                        });
                    }
                });
                source.offset = shown.state.clamped_offset().y;
            }
            pick
        };
        if let Some(picked) = picked {
            // Same root frame/pass, with the borrowed rows released before
            // installing; the existing Forward still has no recipient.
            if picked
                .and_then(|prepared| {
                    prepared.install(
                        &ctx,
                        m,
                        source.target.pane_epoch,
                        &source.lease,
                        gate,
                        p.streamer,
                    )
                })
                .is_err()
            {
                m.warn("Выбор изменился. Выберите сообщения заново.");
            }
        }
        m.drawn = old_drawn;
        if !self.toolbar.blocking() && !source.own_question(m) {
            self.revoke();
        }
    }
}

/// Move the host temporarily so it can observe the real Model without
/// borrowing its own storage. A revoked unsent recipient question is closed
/// immediately even on a logic-only frame; legacy and already confirmed
/// forwards maintain their existing durable result path.
pub(crate) fn sync_model(m: &mut Model, ctx: &Context, allowed: bool, privacy: bool) {
    let mut host = std::mem::take(&mut m.forward_selection);
    host.sync(ctx, m, allowed, privacy);
    m.forward_selection = host;
    if m.forward
        .as_ref()
        .is_some_and(|f| f.multi.is_some() && f.pending.is_none())
    {
        super::super::revoke(m);
    }
}

pub(crate) fn revoke_model(m: &mut Model) {
    m.forward_selection.revoke();
    if m.forward
        .as_ref()
        .is_some_and(|f| f.multi.is_some() && f.pending.is_none())
    {
        super::super::revoke(m);
    }
}

pub(crate) fn show_model(ui: &mut Ui, m: &mut Model, p: Palette, allowed: bool) {
    let mut host = std::mem::take(&mut m.forward_selection);
    host.show(ui, m, p, allowed);
    m.forward_selection = host;
    // The selection foreground is not an ordinary observed/read chat.
    m.drawn = [None; 2];
}

pub(crate) fn begin_model(
    response: &Response,
    m: &mut Model,
    peer: PeerId,
    id: MessageId,
    allowed: bool,
    privacy: bool,
) {
    let mut host = std::mem::take(&mut m.forward_selection);
    if !host.begin(response, m, peer, id, allowed, privacy)
        && let Some(reason) = host.refusal()
    {
        m.warn(reason);
    }
    m.forward_selection = host;
}

fn preview(row: &Row<'_>) -> String {
    let message = row.message;
    if message.extra.bar().is_some() {
        return "Недоступное сообщение".to_owned();
    }
    if !row.confirmed
        || row.waiting
        || message.extra.mark == 0
        || message.extra.scheduled
        || message.id.0 <= 0
    {
        return "Сообщение еще не подтверждено".to_owned();
    }
    let text = content::found(message);
    let text = crate::model::short_line(&text, 160);
    if text.is_empty() {
        "Сообщение".to_owned()
    } else {
        text
    }
}

fn other_clear(m: &Model, peer: PeerId) -> bool {
    shot::ready(m, peer)
        && m.shot.is_none()
        && m.poll.is_none()
        && m.message_link.is_none()
        && m.removal.is_none()
        && m.deletion.is_none()
        && !m.cloud_draft_competing_call()
        && !m.links.modal_open()
        && !m.contacts.people.modal_open()
        && !m.global_search.is_open()
        && !m.reaction_picker.blocking()
        && !chats::moderation::blocking(m)
        && !m.text_selection.gesture()
        && !m.text_selection.has_pending(peer)
        && !m.text_selection.blocked(peer)
}

/// A contiguous album spanning the deque's two physical slices is checked on
/// both portions; gap_beside uses the complete timeline, so no group copy or
/// numeric message-ID adjacency assumption is needed.
fn album_complete(t: &Timeline, group: Range<usize>) -> bool {
    let (a, b) = t.rows.as_slices();
    let end = group.end.min(a.len());
    if group.start < end && t.gap_beside(&a[group.start..end]) {
        return false;
    }
    let start = group.start.saturating_sub(a.len());
    let end = group.end.saturating_sub(a.len());
    start >= end || !t.gap_beside(&b[start..end])
}
fn observed(m: &Model, peer: PeerId) -> Option<Vec<Row<'_>>> {
    let t = m.timelines.get(&peer)?;
    let mut groups = BTreeMap::<i64, (usize, usize, usize)>::new();
    for (i, row) in t.rows.iter().enumerate() {
        if let Some(id) = row.extra.album {
            let g = groups.entry(id).or_insert((i, i, 0));
            g.1 = i;
            g.2 += 1;
        }
    }
    let complete: BTreeMap<_, _> = groups
        .into_iter()
        .map(|(id, (first, last, n))| {
            (
                id,
                id != 0 && last - first + 1 == n && album_complete(t, first..last + 1),
            )
        })
        .collect();
    let waits = m.waits(peer);
    Some(
        t.rows
            .iter()
            .map(|message| Row {
                message,
                confirmed: m.confirmed(peer, message.id),
                waiting: t.waits_for(waits, message.id).is_some(),
                drawn: false,
                complete_album: message
                    .extra
                    .album
                    .is_none_or(|id| complete.get(&id) == Some(&true)),
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::fixture, profile::Settings};
    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape};
    use oblique_telegram::{AccountId, Scope};

    fn model() -> Model {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 3, 5);
        m.notify_defaults.owner = Some(PeerId(77));
        m.drawn = [Some(PeerId(1)), None];
        for row in &mut m.timelines.get_mut(&PeerId(1)).unwrap().rows {
            row.extra.mark = (100 + row.id.0) as u64;
            if (2..=3).contains(&row.id.0) {
                row.extra.album = Some(17);
            }
        }
        m
    }
    fn click(pos: Pos2, pressed: bool) -> Vec<Event> {
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]
    }
    fn draw(
        ctx: &Context,
        time: &mut f64,
        events: Vec<Event>,
        mut render: impl FnMut(&mut Ui),
    ) -> Vec<(String, Pos2)> {
        *time += 0.22;
        let out = ctx.run_ui(
            RawInput {
                focused: true,
                events,
                time: Some(*time),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(700., 600.))),
                ..Default::default()
            },
            |ui| render(ui),
        );
        let labels = out
            .shapes
            .iter()
            .filter_map(|s| {
                let Shape::Text(t) = &s.shape else {
                    return None;
                };
                let r = t.visual_bounding_rect();
                s.clip_rect
                    .contains_rect(r)
                    .then(|| (t.galley.text().to_owned(), r.center()))
            })
            .collect();
        out.drop_without_applying_deltas();
        labels
    }
    fn at(labels: &[(String, Pos2)], title: &str) -> Pos2 {
        labels
            .iter()
            .find(|(t, _)| t == title)
            .map(|p| p.1)
            .unwrap_or_else(|| panic!("missing {title}: {labels:?}"))
    }
    #[test]
    fn actual_foreground_selection_keeps_source_lease_after_picker_and_retires_on_transient_owner_loss()
     {
        let mut m = model();
        let mut host = Host::default();
        let ctx = Context::default();
        let p = Settings::default().theme.palette(false);
        let mut time = 0.;
        let entry = |host: &mut Host, m: &Model, ui: &mut Ui| {
            let response = ui.button("Выбрать сообщения");
            if response.clicked() {
                assert!(host.begin(&response, m, PeerId(1), MessageId(2), true, true));
            }
        };
        let pos = at(
            &draw(&ctx, &mut time, vec![], |ui| entry(&mut host, &m, ui)),
            "Выбрать сообщения",
        );
        draw(&ctx, &mut time, click(pos, true), |ui| {
            entry(&mut host, &m, ui)
        });
        draw(&ctx, &mut time, click(pos, false), |ui| {
            entry(&mut host, &m, ui)
        });
        assert!(host.blocking() && host.current_source() == Some(PeerId(1)));
        assert!(m.commands.is_empty());
        let mut labels = Vec::new();
        for _ in 0..4 {
            labels = draw(&ctx, &mut time, vec![], |ui| host.show(ui, &mut m, p, true));
        }
        assert!(labels.iter().any(|(t, _)| t == "Выбрано: 2 из 100"));
        let choose = at(&labels, "Выбрать получателя");
        draw(&ctx, &mut time, click(choose, true), |ui| {
            host.show(ui, &mut m, p, true)
        });
        assert!(m.forward.is_none() && m.commands.is_empty());
        draw(&ctx, &mut time, click(choose, false), |ui| {
            host.show(ui, &mut m, p, true)
        });
        assert!(m.forward.is_some() && m.commands.is_empty());
        draw(&ctx, &mut time, vec![], |ui| {
            host.sync(ui.ctx(), &m, true, true)
        });
        assert!(!host.blocking() && host.current_source() == Some(PeerId(1)));
        assert!(m.forward.as_ref().unwrap().ended(&m).is_none());
        m.notify_defaults.owner = Some(PeerId(88));
        host.reconcile_model(&m);
        m.notify_defaults.owner = Some(PeerId(77));
        crate::chats::forward::revoke(&mut m);
        assert!(m.forward.is_none() && m.commands.is_empty());
    }

    #[test]
    fn album_observation_uses_exact_contiguous_loaded_ids_and_never_uses_drawn_by_default() {
        let mut m = model();
        let rows = observed(&m, PeerId(1)).unwrap();
        assert!(rows.iter().all(|r| !r.drawn && r.complete_album));
        drop(rows);
        let timeline = m.timelines.get_mut(&PeerId(1)).unwrap();
        timeline.rows.pop_front();
        timeline.end = false;
        let rows = observed(&m, PeerId(1)).unwrap();
        assert!(
            rows.iter()
                .filter(|r| r.message.extra.album == Some(17))
                .all(|r| !r.complete_album)
        );
        drop(rows);
        let timeline = m.timelines.get_mut(&PeerId(1)).unwrap();
        timeline.end = true;
        timeline.rows[3].extra.album = Some(17); // reused ID separated by a row
        let rows = observed(&m, PeerId(1)).unwrap();
        assert!(
            rows.iter()
                .filter(|r| r.message.extra.album == Some(17))
                .all(|r| !r.complete_album)
        );
    }
    #[test]
    fn keyboard_scrolls_real_virtual_history_without_sending_or_changing_selection() {
        let mut m = model();
        fixture::populate(&mut m, PeerId(1), 100);
        for row in &mut m.timelines.get_mut(&PeerId(1)).unwrap().rows {
            row.extra.mark = (100 + row.id.0) as u64;
        }
        let mut host = Host::default();
        let ctx = Context::default();
        let p = Settings::default().theme.palette(false);
        let mut time = 0.;
        let entry = |host: &mut Host, m: &Model, ui: &mut Ui| {
            let response = ui.button("Выбрать сообщения");
            if response.clicked() {
                assert!(host.begin(&response, m, PeerId(1), MessageId(2), true, true));
            }
        };
        let pos = at(
            &draw(&ctx, &mut time, vec![], |ui| entry(&mut host, &m, ui)),
            "Выбрать сообщения",
        );
        draw(&ctx, &mut time, click(pos, true), |ui| {
            entry(&mut host, &m, ui)
        });
        draw(&ctx, &mut time, click(pos, false), |ui| {
            entry(&mut host, &m, ui)
        });
        let _ = draw(&ctx, &mut time, vec![], |ui| host.show(ui, &mut m, p, true));
        let key = |key| {
            vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]
        };
        let _ = draw(&ctx, &mut time, key(egui::Key::PageDown), |ui| {
            host.show(ui, &mut m, p, true)
        });
        assert!(host.source.as_ref().unwrap().offset > 0.);
        let _ = draw(&ctx, &mut time, key(egui::Key::Home), |ui| {
            host.show(ui, &mut m, p, true)
        });
        assert!(host.source.as_ref().unwrap().offset < 1.);
        assert!(host.blocking() && m.commands.is_empty() && m.forward.is_none());
    }
    #[test]
    fn protected_and_unconfirmed_rows_never_reveal_their_cached_preview() {
        let mut m = model();
        let row = &mut m.timelines.get_mut(&PeerId(1)).unwrap().rows[0];
        row.text = "SYNTHETIC_PRIVATE_TEXT".into();
        row.extra.protected = true;
        let rows = observed(&m, PeerId(1)).unwrap();
        assert_eq!(preview(&rows[0]), "Недоступное сообщение");
        drop(rows);
        let row = &mut m.timelines.get_mut(&PeerId(1)).unwrap().rows[0];
        row.extra.protected = false;
        let observed = Row {
            message: row,
            confirmed: false,
            waiting: true,
            drawn: true,
            complete_album: true,
        };
        assert_eq!(preview(&observed), "Сообщение еще не подтверждено");
    }
}
