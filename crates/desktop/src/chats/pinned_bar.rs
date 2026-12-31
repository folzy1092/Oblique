// SPDX-License-Identifier: GPL-3.0-or-later
//! Native, read-only pinned message bar for a visible chat pane. The existing
//! typed worker supplies bounded admitted pin IDs. Desktop never fetches a
//! preview automatically, never opens hidden data, and never mutates pins.
use crate::{model::Model, streamer::Streamer, theme::Palette};
use eframe::egui::{self, RichText, Ui};
use oblique_telegram::{Auth, GroupInfo, GroupKind, Kind, MessageId};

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
        || model.message_link.is_some()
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
        && !matches!(group, GroupInfo::Active(g) if !g.protected && g.role.is_some() && !g.community
            && matches!(g.kind, GroupKind::Group | GroupKind::Supergroup | GroupKind::Broadcast | GroupKind::Gigagroup))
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
    if row.peer != key.peer
        || row.id != message
        || row.extra.protected
        || row.extra.expires.is_some()
        || row.extra.scheduled
        || row.extra.marks.has_spoiler()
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

/// Call in the actual visible pane after its heading, before history layout.
/// The closed state has one explicit entry. Paint, updates, reconnects and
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
        let button = egui::Button::new("Закреплённые сообщения")
            .fill(p.panel)
            .corner_radius(p.round);
        if ui.add(button).clicked() {
            demands.extend(bars.open(key, true));
        }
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
    let current_preview = id.and_then(|id| preview(model, p.streamer, key, id));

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
                }
            }
        }
        if phase != Phase::Loading {
            refresh = ui.small_button("Обновить").clicked();
        }
    });
    // One explicit operation wins. A close/refresh cannot fall through to a
    // stale navigation after changing the visible panel in the same frame.
    if close {
        demands.extend(bars.close(pane));
        ui.ctx().request_repaint();
    } else if refresh {
        demands.extend(bars.refresh(key, true));
    } else if previous {
        let _ = bars.select(key, true, selected.saturating_sub(1));
        ui.ctx().request_repaint();
    } else if next {
        let _ = bars.select(key, true, selected + 1);
        ui.ctx().request_repaint();
    } else if navigate {
        demands.extend(bars.navigate(key, true, |id| {
            can_navigate(model, p.streamer, key, id, visible)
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
