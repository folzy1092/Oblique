// SPDX-License-Identifier: GPL-3.0-or-later
//! Native, read-only pinned message bar for a visible chat pane. The existing
//! typed worker supplies bounded admitted IDs and sanitized preview text.
//! Automatically load only the actual visible authorized chat; never mark read or mutate pins.
use crate::{model::Model, streamer::Streamer, theme::Palette};
use eframe::egui::{self, RichText, Ui};
use oblique_telegram::{Auth, Command, GroupAction, GroupInfo, GroupKind, Kind, MessageId, PeerId};

pub(crate) mod state;
pub(crate) use state::{Bars, Demand, Failed, Key, Pane, Phase, Reply};

/// Parent supplies physical pane visibility (not merely a stored split
/// selection). Re-evaluate on route, resize and before worker snapshots.
pub(crate) fn current_key(
    model: &Model,
    streamer: Streamer,
    pane: Pane,
    visible: bool,
) -> Option<Key> {
    if !visible
        || model.auth != Auth::Authorized
        || streamer.on()
        || model.split_pick
        || model.change.is_some()
        || model.details.is_some()
        || model.save_document.is_some()
        || model.forward.is_some()
        || model.shot.is_some()
        || model.poll.is_some()
        || model.reaction_picker.blocking()
        || super::moderation::blocking(model)
        || model.removal.is_some()
        || model.guard.pending.is_some()
    {
        return None;
    }
    let peer = match pane {
        Pane::Primary => model.primary,
        Pane::Secondary => model.secondary,
    }?;
    if model.waits(peer).is_some()
        || !model.pin_peer_supported(peer)
        || model.group_unavailable(peer)
        || model.removing(peer)
        || model.closed_sharing.contains(&peer)
        || !super::may_copy(model, peer)
    {
        return None;
    }
    let dialog = model.dialog(peer)?;
    let hide = streamer.elsewhere(peer, dialog.group.as_deref());
    if hide.name || hide.text {
        return None;
    }
    // Forums/communities have independent topic pins. This adapter does not
    // conflate them with the ordinary chat-wide pin projection.
    if let Some(group) = dialog.group.as_deref()
        && !allowed_group(group)
    {
        return None;
    }
    let timeline = model.timelines.get(&peer)?;
    Some(Key {
        scope: model.scope,
        pane,
        peer,
        history_epoch: timeline.history_epoch,
    })
}

/// Mirror the worker's group read policy before snapshots or navigation.
pub(crate) fn allowed_group(info: &GroupInfo) -> bool {
    matches!(info, GroupInfo::Active(g) if !g.protected && !g.community && g.role.is_some()
        && matches!(g.kind, GroupKind::Group | GroupKind::Supergroup | GroupKind::Broadcast | GroupKind::Gigagroup)
        && [&g.personal, &g.defaults].into_iter().flatten().all(|l| !l.actions.contains(&GroupAction::ViewMessages)))
}

/// egui treats repeated Space/Enter as a click on a focused button. An
/// explicit network read must require a fresh press, not another held-key
/// repeat after an earlier response completed. Pointer clicks still work.
fn fresh_read_click(response: egui::Response) -> bool {
    response.clicked_by(egui::PointerButton::Primary)
        || (response.clicked()
            && !response.ctx.input(|i| {
                i.events.iter().any(|e| {
                    matches!(
                        e,
                        egui::Event::Key {
                            key: egui::Key::Enter | egui::Key::Space,
                            pressed: true,
                            repeat: true,
                            ..
                        }
                    )
                })
            }))
}

pub(crate) fn current_keys(
    model: &Model,
    streamer: Streamer,
    visible: [bool; 2],
) -> [Option<Key>; 2] {
    [
        current_key(model, streamer, Pane::Primary, visible[0]),
        current_key(model, streamer, Pane::Secondary, visible[1]),
    ]
}

/// A loaded row is always the more restrictive local proof. An unloaded
/// row can be shown only from the same atomic admitted pin snapshot.
fn preview(model: &Model, streamer: Streamer, key: Key, message: MessageId) -> Option<String> {
    if current_key(model, streamer, key.pane, true) != Some(key) {
        return None;
    }
    let timeline = model.timelines.get(&key.peer)?;
    let index = timeline
        .rows
        .binary_search_by_key(&message.0, |row| row.id.0)
        .ok()?;
    let row = timeline.rows.get(index)?;
    if model.waits_for(key.peer, message).is_some()
        || row.peer != key.peer
        || row.id != message
        || row.extra.protected
        || row.extra.expires.is_some()
        || row.extra.scheduled
        || matches!(row.extra.kind, Kind::Once { .. } | Kind::Service(_))
    {
        return None;
    }
    if row.extra.marks.has_spoiler() {
        return Some("Сообщение со спойлером".into());
    }
    let text = row.uncovered();
    let mut result = String::new();
    for word in text.split_whitespace() {
        if result.len() >= 512 {
            break;
        }
        if !result.is_empty() {
            result.push(' ');
        }
        for ch in word.chars().filter(|ch| {
            !ch.is_control() && !matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        }) {
            if result.len() + ch.len_utf8() > 512 {
                break;
            }
            result.push(ch);
        }
    }
    if result.trim().is_empty() {
        result = if matches!(row.extra.kind, Kind::Photo) {
            "Фото"
        } else {
            "Закреплённое сообщение"
        }
        .into();
    }
    Some(result)
}

fn unloaded(model: &Model, key: Key, message: MessageId) -> bool {
    model.timelines.get(&key.peer).is_some_and(|timeline| {
        timeline
            .rows
            .binary_search_by_key(&message.0, |row| row.id.0)
            .is_err()
    })
}

fn admitted_preview(
    model: &Model,
    bars: &Bars,
    streamer: Streamer,
    key: Key,
    message: MessageId,
) -> Option<String> {
    if current_key(model, streamer, key.pane, true) != Some(key) {
        return None;
    }
    if unloaded(model, key, message) {
        bars.preview(key, message).map(|text| {
            if text.is_empty() {
                "Закреплённое сообщение".into()
            } else {
                text.to_owned()
            }
        })
    } else {
        preview(model, streamer, key, message)
    }
}

/// Revalidation hook for the parent when consuming Navigate. Never call
/// Open/Find solely from a stale row or a stored result count.
pub(crate) fn can_navigate(
    model: &Model,
    streamer: Streamer,
    key: Key,
    message: MessageId,
    visible: bool,
) -> bool {
    current_key(model, streamer, key.pane, visible) == Some(key)
        && admitted_preview(model, &model.pinned_bars, streamer, key, message).is_some()
}

/// Queue exact weak-lease commands. Close already dropped the strong lease;
/// no action in this path can request history, send a read or mutate pins.
fn queue(model: &mut Model, demand: Demand) {
    let command = match demand {
        Demand::Read {
            key,
            request,
            ticket,
        } => Command::ReadPins {
            scope: key.scope,
            pane: key.pane.wire(),
            request,
            peer: key.peer,
            ticket,
        },
        Demand::Close {
            key,
            request,
            ticket,
        } => Command::ClosePins {
            scope: key.scope,
            pane: key.pane.wire(),
            request,
            peer: key.peer,
            ticket,
        },
        Demand::Navigate { .. } => return,
    };
    model.commands.push(command);
}

fn queue_all(model: &mut Model, demands: Vec<Demand>) {
    for demand in demands {
        queue(model, demand);
    }
}

pub(crate) fn close_all(model: &mut Model) {
    // Privacy/lock/account transitions must not append a network operation
    // under a hidden shield. Dropping every strong view lease is the worker's
    // cancellation authority. Explicit visible dismiss still sends ClosePins.
    let _ = model.pinned_bars.close_all();
    model.commands.retain(|command| {
        !matches!(
            command,
            Command::ReadPins { .. } | Command::ClosePins { .. }
        )
    });
}

pub(crate) fn changed(model: &mut Model, peer: PeerId, id: MessageId) {
    let commands = model.pinned_bars.changed(model.scope, peer, id);
    queue_all(model, commands);
}

pub(crate) fn deleted(model: &mut Model, peer: Option<PeerId>, ids: &[MessageId]) {
    let demands = model.pinned_bars.deleted(model.scope, peer, ids);
    queue_all(model, demands);
}

pub(crate) fn invalidate(model: &mut Model, peer: Option<PeerId>) {
    let demands = model.pinned_bars.invalidate(model.scope, peer);
    queue_all(model, demands);
}

/// Use actual physical pane visibility after layout; before poll compare
/// prior painted pane identities and revoke secondary on any viewport resize.
pub(crate) fn reconcile_model(model: &mut Model, streamer: Streamer, visible: [bool; 2]) {
    let keys = current_keys(model, streamer, visible);
    let commands = model.pinned_bars.reconcile(keys);
    queue_all(model, commands);
}

pub(crate) fn viewport_width(ctx: &egui::Context) -> f32 {
    ctx.input(|i| i.viewport().inner_rect.map(|r| r.width()))
        .unwrap_or_else(|| ctx.content_rect().width())
}

pub(crate) fn reconcile_before_poll(model: &mut Model, streamer: Streamer, width: f32) {
    if let Some(close) = model.pinned_bars.reconcile_width(width) {
        queue(model, close);
    }
    let visible = [
        model.drawn[0].is_some() && model.drawn[0] == model.primary,
        model.drawn[1].is_some() && model.drawn[1] == model.secondary,
    ];
    reconcile_model(model, streamer, visible);
}

/// Model only accepts pane snapshots from the authenticated worker. The App
/// revoked leases for streamer/lock/hidden states before polling. Recheck
/// the actual prior drawn pane and current route/rights/epoch here.
fn event_key(model: &Model, pane: u8, peer: PeerId) -> Option<Key> {
    let pane = Pane::from_wire(pane)?;
    let visible = model.drawn[usize::from(pane.wire())] == Some(peer);
    current_key(model, Streamer::default(), pane, visible).filter(|key| key.peer == peer)
}

pub(crate) fn receive(model: &mut Model, reply: Reply) {
    let key = event_key(model, reply.pane, reply.peer);
    if let Some(close) = model.pinned_bars.reply(key, reply) {
        queue(model, close);
    }
}

pub(crate) fn failed(model: &mut Model, event: Failed) {
    let key = event_key(model, event.pane, event.peer);
    if let Some(close) = model.pinned_bars.failed(key, event) {
        queue(model, close);
    }
}

/// Selected current pin: loaded row uses the passive local jump;
/// an admitted unloaded preview opens the existing read-neutral context.
/// Both routes require the exact selected request and live lease.
pub(crate) fn dispatch(
    ctx: &egui::Context,
    model: &mut Model,
    streamer: Streamer,
    demand: Demand,
    visible: bool,
) {
    match demand {
        Demand::Navigate {
            key,
            request,
            message,
        } => {
            if !super::privacy_lost(ctx)
                && can_navigate(model, streamer, key, message, visible)
                && matches!(model.pinned_bars.navigate(key,true,|id| id==message),Some(Demand::Navigate{request:r,message:m,..}) if r==request && m==message)
            {
                if unloaded(model, key, message) {
                    model.find(key.peer, crate::model::Find::Answered(message));
                } else if let Some(t) = model.timelines.get_mut(&key.peer) {
                    super::show_row(ctx, t, key.scope, key.peer, message);
                }
            }
        }
        other => queue(model, other),
    }
}

/// Offline lab only: synthetic confirmed IDs from the current fixture rows.
/// Production always uses the typed worker; no fallback to local pin inference.
#[cfg(feature = "lab")]
pub(crate) fn fixture_ids(model: &Model, pane: u8, peer: PeerId) -> Option<Vec<MessageId>> {
    let key = event_key(model, pane, peer)?;
    let t = model.timelines.get(&peer)?;
    Some(
        t.rows
            .iter()
            .rev()
            .filter(|row| preview(model, Streamer::default(), key, row.id).is_some())
            .take(3)
            .map(|row| row.id)
            .collect(),
    )
}

/// The App owns automatic network work, after it has painted its physical
/// panes and applied any navigation/modal changes. A reusable pane renderer
/// only displays state and handles explicit input; drawing it is not itself
/// authority to issue an automatic lookup.
pub(crate) fn auto_load_drawn(
    ctx: &egui::Context,
    model: &mut Model,
    streamer: Streamer,
    allowed: bool,
) {
    if !allowed || super::privacy_lost(ctx) {
        close_all(model);
        return;
    }
    let visible = [
        model.drawn[0].is_some() && model.drawn[0] == model.primary,
        model.drawn[1].is_some() && model.drawn[1] == model.secondary,
    ];
    let keys = current_keys(model, streamer, visible);
    let demands = model.pinned_bars.reconcile(keys);
    queue_all(model, demands);
    for key in keys.into_iter().flatten() {
        let demands = model.pinned_bars.auto_open(key, true);
        if !demands.is_empty() {
            model.pinned_bars.note_width(key, viewport_width(ctx));
            queue_all(model, demands);
        }
    }
}

/// Explicit pin entry belongs to the existing chat heading, never a new row.
/// Reserve the same compact toolbar slot when denied to avoid shifting the
/// other actions as privacy changes, but expose no interactive widget.
pub(crate) fn toolbar(ui: &mut Ui, model: &mut Model, p: Palette, pane: Pane, visible: bool) {
    let visible = visible && !super::privacy_lost(ui.ctx());
    let key = current_key(model, p.streamer, pane, visible);
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.remove::<egui::Pos2>(toolbar_test_id(pane)));
    if let Some(key) = key {
        let open = model.pinned_bars.panel_visible(key);
        let response = super::icon(ui, super::Glyph::Pin, "Закреплённые сообщения", open, p);
        #[cfg(test)]
        ui.ctx()
            .data_mut(|d| d.insert_temp(toolbar_test_id(pane), response.rect.center()));
        if fresh_read_click(response) {
            let demands = if open {
                model.pinned_bars.dismiss(key).into_iter().collect()
            } else {
                let demands = model.pinned_bars.open(key, true);
                model.pinned_bars.note_width(key, viewport_width(ui.ctx()));
                demands
            };
            for demand in demands {
                dispatch(ui.ctx(), model, p.streamer, demand, visible);
            }
            ui.ctx().request_repaint();
        }
    } else {
        ui.allocate_space(egui::vec2(36., 36.));
    }
}

#[cfg(test)]
pub(crate) fn toolbar_test_id(pane: Pane) -> egui::Id {
    egui::Id::unique(("pinned-bar-toolbar-test", pane.wire()))
}

/// Call in the actual visible pane after its heading, before history layout.
/// Closed or automatically empty/loading state consumes no height.
/// This panel never starts the initial read; actual pane activation does.
/// Explicit refresh uses the exact scope/pane. Root also reconciles both panes
/// before poll and closes all on sticky window/lock/streamer boundaries.
pub(crate) fn panel(
    ui: &mut Ui,
    model: &Model,
    p: Palette,
    bars: &mut Bars,
    pane: Pane,
    visible: bool,
) -> Vec<Demand> {
    let visible = visible && !super::privacy_lost(ui.ctx());
    let Some(key) = current_key(model, p.streamer, pane, visible) else {
        return bars.close(pane).into_iter().collect();
    };
    let mut demands = Vec::new();
    if bars.is_open(pane) && bars.shown(key, true).is_none() {
        demands.extend(bars.close(pane));
        // A route change closes the previous bar. No implicit open here.
        return demands;
    }
    if !bars.panel_visible(key) {
        return demands;
    }

    let Some(shown) = bars.shown(key, true) else {
        return demands;
    };
    let (phase, complete, selected, count, error) = (
        shown.phase,
        shown.complete,
        shown.selected,
        shown.ids.map_or(0, |ids| ids.len()),
        shown.error,
    );
    let id = shown.ids.and_then(|ids| ids.get(selected)).copied();
    let current_preview = id.and_then(|id| admitted_preview(model, bars, p.streamer, key, id));

    let mut close = false;
    let mut refresh = false;
    let mut previous = false;
    let mut next = false;
    let mut navigate = false;
    p.panel_frame(7).corner_radius(10).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Закреплённые").strong().color(p.text));
            close = ui.small_button("Закрыть").clicked();
            if phase == Phase::Loading {
                ui.spinner();
            }
        });
        match phase {
            Phase::Loading => {
                ui.weak("Загрузка закреплённых…");
            }
            Phase::Unknown => {
                ui.weak("Список неизвестен");
            }
            Phase::NeedsRefresh if count == 0 => {
                ui.weak("Закрепления изменились. Обновите список");
            }
            Phase::Failed => {
                ui.colored_label(p.danger, "Не удалось получить закреплённые");
                if let Some(error) = error {
                    if error == oblique_telegram::Failure::Denied {
                        ui.weak("Закрепления недоступны для этого чата");
                    } else {
                        ui.weak(crate::errors::network(error));
                    }
                }
            }
            Phase::Ready if count == 0 && complete => {
                ui.weak("Закреплённых сообщений нет");
            }
            Phase::Ready if count == 0 => {
                ui.weak("Неполный список: доступные закрепления не найдены");
            }
            Phase::Ready | Phase::NeedsRefresh => {
                if phase == Phase::NeedsRefresh {
                    ui.weak("Список требует обновления");
                    if let Some(error) = error {
                        ui.weak(crate::errors::network(error));
                    }
                }
                ui.horizontal_wrapped(|ui| {
                    if count > 1 {
                        previous = ui
                            .add_enabled(selected > 0, egui::Button::new("Назад").small())
                            .clicked();
                        next = ui
                            .add_enabled(selected + 1 < count, egui::Button::new("Далее").small())
                            .clicked();
                        ui.weak(if complete {
                            format!("{} из {}", selected + 1, count)
                        } else {
                            format!("{} из {} доступных", selected + 1, count)
                        });
                    }
                    if !complete {
                        ui.weak("Неполный список");
                    }
                });
                if let Some(text) = &current_preview {
                    ui.add(
                        egui::Label::new(RichText::new(text).color(p.text))
                            .truncate()
                            .selectable(false),
                    );
                    navigate = ui.small_button("Перейти").clicked();
                } else {
                    ui.weak("Закреплённое сообщение не загружено или недоступно");
                }
            }
        }
        if phase != Phase::Loading {
            refresh = fresh_read_click(ui.small_button("Обновить"));
        }
    });
    // One explicit operation wins. A close/refresh cannot fall through to a
    // stale navigation after changing the visible panel in the same frame.
    if close {
        demands.extend(bars.dismiss(key));
        ui.ctx().request_repaint();
    } else if refresh {
        demands.extend(bars.refresh(key, true));
        bars.note_width(key, viewport_width(ui.ctx()));
    } else if previous {
        let _ = bars.select(key, true, selected.saturating_sub(1));
        ui.ctx().request_repaint();
    } else if next {
        let _ = bars.select(key, true, selected + 1);
        ui.ctx().request_repaint();
    } else if navigate {
        demands.extend(bars.navigate(key, true, |id| {
            current_key(model, p.streamer, key.pane, visible) == Some(key)
                && admitted_preview(model, bars, p.streamer, key, id).is_some()
        }));
    }
    demands
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use oblique_telegram::{AccountId, PeerId, Scope};

    fn model() -> Model {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        crate::model::fixture::load(&mut m, 3, 10);
        m
    }

    fn draw(
        ctx: &egui::Context,
        model: &Model,
        p: Palette,
        bars: &mut Bars,
    ) -> (Vec<Demand>, Vec<String>) {
        let mut demands = Vec::new();
        let mut out = ctx.run_ui(
            egui::RawInput {
                focused: true,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(360., 480.),
                )),
                ..Default::default()
            },
            |ui| demands.extend(panel(ui, model, p, bars, Pane::Primary, true)),
        );
        let labels = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        out.textures_delta.clear();
        (demands, labels)
    }

    #[test]
    fn awaiting_link_does_not_shift_the_closed_pin_header() {
        let mut m = model();
        let p = Theme::default().palette(false);
        let ctx = egui::Context::default();
        let mut bars = Bars::default();
        let draw = |m: &Model, bars: &mut Bars| {
            let mut height = 0.0;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    focused: true,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(360., 480.),
                    )),
                    ..Default::default()
                },
                |ui| {
                    let start = ui.cursor().min.y;
                    assert!(panel(ui, m, p, bars, Pane::Primary, true).is_empty());
                    height = ui.cursor().min.y - start;
                },
            );
            output.textures_delta.clear();
            height
        };
        let before = draw(&m, &mut bars);
        assert_eq!(before, 0.0, "closed pins must not change history height");
        // Link request waits in the background, not in a modal. Do not shift
        // history hit targets underneath the user's next click while waiting.
        super::super::message_link::begin(&ctx, &mut m, PeerId(1), MessageId(2));
        assert!(m.message_link.is_some());
        assert_eq!(draw(&m, &mut bars), before);
        super::super::message_link::cancel(&mut m);
        assert_eq!(draw(&m, &mut bars), before);
        let mut hidden = p;
        hidden.streamer.set(crate::streamer::MODE, true);
        let mut height = -1.0;
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            let start = ui.cursor().min.y;
            assert!(panel(ui, &m, hidden, &mut bars, Pane::Primary, true).is_empty());
            height = ui.cursor().min.y - start;
        });
        assert_eq!(height, before, "streamer mode must not move history rows");
    }

    #[test]
    fn held_activation_does_not_repeat_network_read() {
        let ctx = egui::Context::default();
        let press = |key, pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let draw = |events: Vec<egui::Event>, focus: bool| {
            let mut fired = false;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ui| {
                    let response = ui.button("Refresh");
                    if focus {
                        response.request_focus();
                    }
                    fired = fresh_read_click(response);
                },
            );
            out.textures_delta.clear();
            fired
        };
        assert!(!draw(vec![], true));
        for key in [egui::Key::Enter, egui::Key::Space] {
            assert!(draw(vec![press(key, true)], false));
            // egui sets repeat when a second pressed event arrives without
            // release, as native eframe does for a held physical key.
            assert!(!draw(vec![press(key, true)], false));
            assert!(!draw(vec![press(key, false)], false));
            assert!(draw(vec![press(key, true)], false));
            assert!(!draw(vec![press(key, false)], false));
        }
    }

    #[test]
    fn view_messages_deny_revokes_live_bar_for_personal_and_default_limits() {
        use oblique_telegram::{GroupDetails, GroupRole, Limits};
        use std::sync::Arc;
        for personal in [true, false] {
            let mut m = model();
            let peer = PeerId(1);
            let allowed = GroupDetails {
                kind: GroupKind::Group,
                members: Some(3),
                role: Some(GroupRole::Member),
                protected: false,
                admin: Box::new([]),
                personal: None,
                defaults: None,
                community: false,
            };
            let index = m.dialogs.iter().position(|d| d.peer == peer).unwrap();
            m.dialogs[index].group = Some(Arc::new(GroupInfo::Active(allowed.clone())));
            m.drawn = [Some(peer), None];
            let key = current_key(&m, Streamer::default(), Pane::Primary, true).unwrap();
            let demands = m.pinned_bars.open(key, true);
            let [Demand::Read { ticket, .. }] = demands.as_slice() else {
                panic!("no read")
            };
            assert_eq!(ticket.strong_count(), 1);
            let limits = Limits {
                actions: Box::new([GroupAction::ViewMessages]),
                until_date: 0,
            };
            let mut denied = allowed;
            if personal {
                denied.personal = Some(limits);
            } else {
                denied.defaults = Some(limits);
            }
            let info = Arc::new(GroupInfo::Active(denied));
            assert!(!allowed_group(&info));
            m.ingest(m.scope, oblique_telegram::Event::Groups(vec![(peer, info)]));
            assert_eq!(ticket.strong_count(), 0);
            assert!(current_key(&m, Streamer::default(), Pane::Primary, true).is_none());
        }
    }

    #[test]
    fn privacy_close_revokes_pending_pin_and_preserves_unrelated_queue() {
        let mut m = model();
        m.commands.clear();
        let key = current_key(&m, Streamer::default(), Pane::Primary, true).unwrap();
        let demands = m.pinned_bars.auto_open(key, true);
        let [Demand::Read { ticket, .. }] = demands.as_slice() else {
            panic!("no auto read")
        };
        let weak = ticket.clone();
        queue_all(&mut m, demands);
        m.commands.push(Command::NotifyDefaults);
        assert_eq!(weak.strong_count(), 1);
        close_all(&mut m);
        assert_eq!(weak.strong_count(), 0);
        assert!(matches!(m.commands.as_slice(), [Command::NotifyDefaults]));
        assert!(!m.pinned_bars.is_open(Pane::Primary));
    }

    #[test]
    fn current_pane_row_scope_and_privacy_required() {
        let mut m = model();
        let streamer = Streamer::default();
        let key = current_key(&m, streamer, Pane::Primary, true).unwrap();
        assert!(can_navigate(&m, streamer, key, MessageId(1), true));
        assert!(!can_navigate(&m, streamer, key, MessageId(100), true));
        assert!(!can_navigate(&m, streamer, key, MessageId(1), false));
        m.timelines
            .get_mut(&PeerId(1))
            .unwrap()
            .rows
            .front_mut()
            .unwrap()
            .extra
            .protected = true;
        assert!(!can_navigate(&m, streamer, key, MessageId(1), true));
        m.timelines
            .get_mut(&PeerId(1))
            .unwrap()
            .rows
            .front_mut()
            .unwrap()
            .extra
            .protected = false;
        m.timelines.get_mut(&PeerId(1)).unwrap().history_epoch += 1;
        assert!(!can_navigate(&m, streamer, key, MessageId(1), true));
        let mut streamer = streamer;
        streamer.set(crate::streamer::MODE, true);
        assert!(current_key(&m, streamer, Pane::Primary, true).is_none());
    }

    #[test]
    fn actual_model_commands_leases_and_scope_invalidation() {
        let mut m = model();
        m.drawn = [Some(PeerId(1)), None];
        let key = current_key(&m, Streamer::default(), Pane::Primary, true).unwrap();
        let demands = m.pinned_bars.open(key, true);
        let ctx = egui::Context::default();
        for demand in demands {
            dispatch(&ctx, &mut m, Streamer::default(), demand, true);
        }
        let Some(command) = m.commands.pop() else {
            panic!("no command")
        };
        let Command::ReadPins {
            scope,
            pane,
            request,
            peer,
            ref ticket,
        } = command
        else {
            panic!("not pins")
        };
        assert_eq!(ticket.strong_count(), 1);
        m.ingest(
            scope,
            oblique_telegram::Event::Pins {
                scope,
                pane,
                request,
                peer,
                ids: Some(vec![MessageId(1)]),
                rows: vec![],
                complete: true,
                needs_refresh: false,
                deferred: false,
            },
        );
        assert_eq!(
            m.pinned_bars.shown(key, true).unwrap().ids.unwrap(),
            &[MessageId(1)]
        );
        m.ingest(
            scope,
            oblique_telegram::Event::Pins {
                scope,
                pane,
                request,
                peer,
                ids: None,
                rows: vec![],
                complete: false,
                needs_refresh: true,
                deferred: false,
            },
        );
        assert!(m.pinned_bars.shown(key, true).unwrap().ids.is_none());
        assert_eq!(ticket.strong_count(), 0);
        assert!(matches!(m.commands.pop(),Some(Command::ClosePins{request:r,..}) if r>request));
    }

    #[test]
    fn actual_panel_renders_only_known_preview_and_neutral_placeholder() {
        let mut m = model();
        m.timelines
            .get_mut(&PeerId(1))
            .unwrap()
            .rows
            .front_mut()
            .unwrap()
            .text = "synthetic pinned preview".into();
        let p = Theme::default().palette(false);
        let key = current_key(&m, p.streamer, Pane::Primary, true).unwrap();
        let ctx = egui::Context::default();
        let mut bars = Bars::default();
        let (demands, _) = draw(&ctx, &m, p, &mut bars);
        assert!(demands.is_empty(), "closed panel must not auto-read");
        let commands = bars.open(key, true);
        let [Demand::Read { request, .. }] = commands.as_slice() else {
            panic!("no request")
        };
        assert!(
            bars.reply(
                Some(key),
                Reply {
                    scope: key.scope,
                    pane: key.pane.wire(),
                    request: *request,
                    peer: key.peer,
                    ids: Some(vec![MessageId(1), MessageId(100)]),
                    rows: vec![],
                    complete: false,
                    needs_refresh: false,
                    deferred: false
                }
            )
            .is_none()
        );
        let (demands, labels) = draw(&ctx, &m, p, &mut bars);
        assert!(demands.is_empty());
        assert!(
            labels
                .iter()
                .any(|label| label.contains("synthetic pinned preview"))
        );
        assert!(bars.select(key, true, 1));
        let (demands, labels) = draw(&ctx, &m, p, &mut bars);
        assert!(demands.is_empty());
        assert!(labels.iter().any(|label| label.contains("не загружено")));
        assert!(
            labels
                .iter()
                .all(|label| !label.contains("synthetic pinned preview") && label != "Перейти")
        );
    }
    #[test]
    fn repaired_chat_does_not_expose_unconfirmed_loaded_pin_text_or_navigation() {
        let mut m = model();
        let peer = PeerId(1);
        let streamer = Streamer::default();
        m.drawn = [Some(peer), None];
        #[cfg(feature = "lab")]
        {
            m.offline_fixture = false;
        }
        let mut row = m.timelines[&peer].rows.back().unwrap().clone();
        let id = row.id;
        let stale_text = "synthetic stale pin text";
        m.timelines
            .get_mut(&peer)
            .unwrap()
            .rows
            .back_mut()
            .unwrap()
            .text = stale_text.into();
        let dialog = m.dialog(peer).unwrap().clone();
        m.ingest(m.scope, oblique_telegram::Event::Repairing);
        m.ingest(m.scope, oblique_telegram::Event::Auth(Auth::Authorized));
        assert!(m.waits(peer).is_some());
        assert!(current_key(&m, streamer, Pane::Primary, true).is_none());
        m.ingest(
            m.scope,
            oblique_telegram::Event::Dialogs {
                archived: false,
                dialogs: vec![dialog],
                more: false,
            },
        );
        assert!(m.waits(peer).is_none());
        assert!(m.waits_for(peer, id).is_some());
        let key = current_key(&m, streamer, Pane::Primary, true).unwrap();
        let demands = m.pinned_bars.auto_open(key, true);
        let [Demand::Read { request, .. }] = demands.as_slice() else {
            panic!("expected a fresh read");
        };
        let request = *request;
        m.ingest(
            m.scope,
            oblique_telegram::Event::Pins {
                scope: key.scope,
                pane: 0,
                request,
                peer,
                ids: Some(vec![id]),
                rows: vec![oblique_telegram::PinPreview {
                    id,
                    text: "fresh sanitized pin".into(),
                }],
                complete: true,
                needs_refresh: false,
                deferred: false,
            },
        );
        assert!(m.pinned_bars.preview(key, id).is_some());
        assert!(admitted_preview(&m, &m.pinned_bars, streamer, key, id).is_none());
        assert!(!can_navigate(&m, streamer, key, id, true));
        let mut bars = std::mem::take(&mut m.pinned_bars);
        let (_, labels) = draw(
            &egui::Context::default(),
            &m,
            Theme::default().palette(false),
            &mut bars,
        );
        assert!(
            labels
                .iter()
                .all(|label| !label.contains(stale_text) && label != "Перейти")
        );
        m.pinned_bars = bars;
        let request = m
            .commands
            .iter()
            .find_map(|command| match command {
                Command::History {
                    peer: p, request, ..
                } if *p == peer => Some(*request),
                _ => None,
            })
            .expect("renewal history request");
        row.text = "renewed pin text".into();
        m.ingest(
            m.scope,
            oblique_telegram::Event::History {
                peer,
                request,
                head: None,
                next: None,
                messages: vec![row],
            },
        );
        assert!(m.waits_for(peer, id).is_none());
        assert_eq!(
            admitted_preview(&m, &m.pinned_bars, streamer, key, id).as_deref(),
            Some("renewed pin text")
        );
        assert!(can_navigate(&m, streamer, key, id, true));
    }

    #[test]
    fn unloaded_pin_uses_exact_admitted_read_neutral_context_and_loaded_denial_wins() {
        let mut m = model();
        m.commands.clear();
        let peer = PeerId(1);
        m.drawn = [Some(peer), None];
        let streamer = Streamer::default();
        let key = current_key(&m, streamer, Pane::Primary, true).unwrap();
        let commands = m.pinned_bars.auto_open(key, true);
        let [Demand::Read { request, .. }] = commands.as_slice() else {
            panic!("no auto read")
        };
        let request = *request;
        let old = MessageId(100);
        m.ingest(
            m.scope,
            oblique_telegram::Event::Pins {
                scope: key.scope,
                pane: 0,
                request,
                peer,
                ids: Some(vec![old]),
                rows: vec![oblique_telegram::PinPreview {
                    id: old,
                    text: "synthetic older pin".into(),
                }],
                complete: true,
                needs_refresh: false,
                deferred: false,
            },
        );
        assert!(can_navigate(&m, streamer, key, old, true));
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(
            egui::RawInput {
                focused: true,
                ..Default::default()
            },
            |ui| {
                let demand = m.pinned_bars.navigate(key, true, |id| id == old).unwrap();
                dispatch(ui.ctx(), &mut m, streamer, demand, true);
            },
        );
        output.textures_delta.clear();
        assert!(m.commands.iter().any(|c| matches!(c, Command::SearchContext { peer: p, around, .. } if *p == peer && *around == old)));
        assert!(m.timelines[&peer].passive);
        assert!(
            m.commands
                .iter()
                .all(|c| !matches!(c, Command::Read { .. }))
        );
        let timeline = m.timelines.get_mut(&peer).unwrap();
        let mut row = timeline.rows.back().unwrap().clone();
        row.id = old;
        row.extra.protected = true;
        timeline.rows.push_back(row);
        assert!(!can_navigate(&m, streamer, key, old, true));
        m.commands.clear();
        let mut output = ctx.run_ui(
            egui::RawInput {
                focused: true,
                ..Default::default()
            },
            |ui| {
                dispatch(
                    ui.ctx(),
                    &mut m,
                    streamer,
                    Demand::Navigate {
                        key,
                        request,
                        message: old,
                    },
                    true,
                );
            },
        );
        output.textures_delta.clear();
        assert!(m.commands.is_empty());
    }
}
