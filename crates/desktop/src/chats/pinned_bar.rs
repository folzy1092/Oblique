// SPDX-License-Identifier: GPL-3.0-or-later
//! Native, read-only pinned message bar for a visible chat pane. The existing
//! typed worker supplies bounded admitted pin IDs. Desktop never fetches a
//! preview automatically, never opens hidden data, and never mutates pins.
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
        || model.removal.is_some()
        || model.guard.pending.is_some()
    {
        return None;
    }
    let peer = match pane {
        Pane::Primary => model.primary,
        Pane::Secondary => model.secondary,
    }?;
    if model.group_unavailable(peer)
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

/// No speculative content retrieval or cached previews. If the admitted
/// worker pin is not in the currently authorized loaded history, display a
/// neutral placeholder with no navigation button. The caller must recheck
/// the same key and local row before passive selection.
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
    if row.id != message {
        return None;
    }
    words(row, key)
}

fn words(row: &oblique_telegram::Message, key: Key) -> Option<String> {
    if row.peer != key.peer
        || row.extra.protected
        || row.extra.expires.is_some()
        || row.extra.scheduled
        || matches!(row.extra.kind, Kind::Once { .. } | Kind::Service(_))
    {
        return None;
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
        result = "Закреплённое сообщение".into();
    }
    Some(result)
}

fn unloaded(model: &Model, key: Key, id: MessageId) -> bool {
    model
        .timelines
        .get(&key.peer)
        .is_some_and(|t| t.rows.iter().all(|row| row.id != id))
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
        && preview(model, streamer, key, message).is_some()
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
    let demands = model.pinned_bars.close_all();
    queue_all(model, demands);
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

/// Actual UI selection: only a current known local row. Use existing
/// history jump (passive, no context RPC and no read). The selected pin and
/// request are checked again against the current pane, not a prior paint.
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
            if unloaded(model, key, message)
                && current_key(model, streamer, key.pane, visible) == Some(key)
            {
                model.find(key.peer, crate::model::Find::Answered(message));
                return;
            }
            if !super::global_search::privacy_lost(ctx)
                && can_navigate(model, streamer, key, message, visible)
                && matches!(model.pinned_bars.navigate(key,true,|id| id==message),Some(Demand::Navigate{request:r,message:m,..}) if r==request && m==message)
                && let Some(t) = model.timelines.get_mut(&key.peer)
            {
                super::show_row(ctx, t, key.scope, key.peer, message);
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

/// Explicit pin entry belongs to the existing chat heading, never a new row.
/// Reserve the same compact toolbar slot when denied to avoid shifting the
/// other actions as privacy changes, but expose no interactive widget.
pub(crate) fn toolbar(ui: &mut Ui, model: &mut Model, p: Palette, pane: Pane, visible: bool) {
    let visible = visible && !super::global_search::privacy_lost(ui.ctx());
    let key = current_key(model, p.streamer, pane, visible);
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.remove::<egui::Pos2>(toolbar_test_id(pane)));
    if let Some(key) = key {
        let open = model.pinned_bars.is_open(pane);
        let response = super::icon(ui, super::Glyph::Pin, "Закреплённые сообщения", open, p);
        #[cfg(test)]
        if !open {
            ui.ctx()
                .data_mut(|d| d.insert_temp(toolbar_test_id(pane), response.rect.center()));
        }
        if fresh_read_click(response) {
            let demands = if open {
                model.pinned_bars.close(pane).into_iter().collect()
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
/// Closed state consumes no height. Paint, updates, reconnects and
/// switching selection never issue ReadPins. A caller submits returned
/// demand only under its exact scope/pane. Root also reconciles both panes
/// before poll and closes all on sticky window/lock/streamer boundaries.
pub(crate) fn panel(
    ui: &mut Ui,
    model: &Model,
    p: Palette,
    bars: &mut Bars,
    pane: Pane,
    visible: bool,
) -> Vec<Demand> {
    let visible = visible && !super::global_search::privacy_lost(ui.ctx());
    let Some(key) = current_key(model, p.streamer, pane, visible) else {
        return bars.close(pane).into_iter().collect();
    };
    let mut demands = Vec::new();
    if bars.is_open(pane) && bars.shown(key, true).is_none() {
        demands.extend(bars.close(pane));
        // A route change closes the previous bar. No implicit open here.
        return demands;
    }
    if !bars.is_open(pane) {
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
    let current_preview = id.and_then(|id| {
        // The copy of the history is the newer one, and it may be stricter.
        if unloaded(model, key, id) {
            words(bars.row(key, id)?, key)
        } else {
            preview(model, p.streamer, key, id)
        }
    });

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
            Phase::NeedsRefresh => {
                ui.weak("Закрепления изменились. Обновите список");
            }
            Phase::Failed => {
                ui.colored_label(p.danger, "Не удалось получить закреплённые");
                if let Some(error) = error {
                    ui.weak(crate::errors::network(error));
                }
            }
            Phase::Ready if count == 0 && complete => {
                ui.weak("Закреплённых сообщений нет");
            }
            Phase::Ready if count == 0 => {
                ui.weak("Неполный список: доступные закрепления не найдены");
            }
            Phase::Ready => {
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
                    navigate = id.is_some_and(|id| unloaded(model, key, id))
                        && ui.small_button("Перейти").clicked();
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
        demands.extend(bars.close(pane));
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
            can_navigate(model, p.streamer, key, id, visible) || unloaded(model, key, id)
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
                complete: true,
                needs_refresh: false,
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
                complete: false,
                needs_refresh: true,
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
                    complete: false,
                    needs_refresh: false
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
}
