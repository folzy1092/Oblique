// SPDX-License-Identifier: GPL-3.0-or-later
//! Global message-search panel. Separate from the loaded-dialog filter and
//! ordinary per-chat search. Only the authenticated worker's admitted safe
//! previews can enter the state; the current model rechecks before paint
//! and selection. No network, read marks, clipboard or hidden copies here.
use crate::{model::Model, streamer::Streamer, theme::Palette};
use eframe::egui::{
    self, Align, Button, Context, Id, Key as EguiKey, Modifiers, RichText, ScrollArea, TextEdit, Ui,
};
use oblique_telegram::{Auth, Kind};

pub(crate) mod state;
pub(crate) use state::{Area, Demand, Key, Page, Phase, Row, Search, ViewScope};

/// Archive-origin search includes archived dialogs (WireSearch uses
/// folder_id None). Ordinary main-list search excludes them.
pub(crate) fn view(model: &Model) -> ViewScope {
    ViewScope {
        scope: model.scope,
        area: if model.archived {
            Area::IncludingArchive
        } else {
            Area::Main
        },
    }
}

/// Conservative global-search privacy rule: streamer mode can hide different
/// peer kinds, while searchGlobal has one account-wide query. Do not retain
/// or issue it in that mode, even if a particular current chat looks visible.
pub(crate) fn allowed(model: &Model, streamer: Streamer) -> bool {
    model.auth == Auth::Authorized
        && !streamer.on()
        && !model.split_pick
        && model.change.is_none()
        && model.details.is_none()
        && model.save_document.is_none()
        && model.forward.is_none()
        && model.shot.is_none()
        && model.poll.is_none()
        && model.removal.is_none()
        && model.guard.pending.is_none()
}

/// The worker already checked each raw result; this is a second current
/// desktop policy gate. Unknown dialogs remain undisplayable until the
/// actor has authorized and projected a matching dialog. Never trust a
/// title carried inside an earlier result or a server count.
pub(crate) fn admit(model: &Model, streamer: Streamer, row: &Row) -> bool {
    if !allowed(model, streamer)
        || model.group_unavailable(row.peer)
        || model.removing(row.peer)
        || model.closed_sharing.contains(&row.peer)
    {
        return false;
    }
    let Some(dialog) = model.dialog(row.peer) else {
        return false;
    };
    if dialog.peer != row.peer
        || (!model.archived && dialog.archived)
        || !super::markers::may_copy(row.peer, dialog.group.as_deref())
    {
        return false;
    }
    let hide = streamer.list(row.peer, dialog.group.as_deref());
    if hide.name || hide.text {
        return false;
    }
    // A worker-admitted result need not have an already loaded history.
    // If the current local row is present, newer local privacy/expiry
    // policy overrides the earlier result. Worker deletion/edit updates
    // must also drive state::deleted for absent/evicted histories.
    let local = model.timelines.get(&row.peer).and_then(|timeline| {
        let index = timeline
            .rows
            .binary_search_by_key(&row.message.0, |m| m.id.0)
            .ok()?;
        timeline.rows.get(index)
    });
    local.is_none_or(|m| {
        m.peer == row.peer
            && m.id == row.message
            && m.date == row.date
            && !m.extra.protected
            && m.extra.expires.is_none()
            && !m.extra.scheduled
            && !matches!(m.extra.kind, Kind::Once { .. } | Kind::Service(_))
    })
}

/// Use in the event consumer with the current model and streamer settings.
/// Worker Page rows are admitted sanitized metadata, never raw TL/messages.
pub(crate) fn accept(search: &mut Search, model: &Model, streamer: Streamer, page: Page) -> bool {
    let v = view(model);
    search.accept(v, allowed(model, streamer), page, |row| {
        admit(model, streamer, row)
    })
}

/// Consume Escape before chat shortcuts if this panel is open. Do not close
/// a different top modal or popup. Caller sends returned Cancel intent.
pub(crate) fn escape(ctx: &Context, search: &mut Search) -> (bool, Option<Demand>) {
    if search.is_open()
        && ctx.input(super::active_window)
        && ctx.memory(|m| m.top_modal_layer().is_none())
        && !egui::Popup::is_any_open(ctx)
        && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, EguiKey::Escape))
    {
        (true, search.close())
    } else {
        (false, None)
    }
}

pub(crate) struct Panel {
    /// If true, replace the ordinary dialog rows, not their navigation or
    /// loaded-dialog filter. The App must reconcile on other routes too.
    pub shown: bool,
    pub demands: Vec<Demand>,
}

fn query_id(view: ViewScope) -> Id {
    Id::unique(("global-message-search-query", view.scope))
}

fn status_text(phase: Phase, count: usize) -> String {
    match phase {
        Phase::Idle => "Введите запрос и нажмите «Найти»".into(),
        Phase::Loading => "Поиск…".into(),
        Phase::More if count == 0 => "На этой странице нет доступных совпадений".into(),
        Phase::More => format!("Доступно результатов: {count}"),
        Phase::Complete if count == 0 => "Ничего не найдено".into(),
        Phase::Complete => format!("Найдено: {count}"),
        Phase::Partial => format!("Частичный результат: {count}"),
        Phase::Failed => "Не удалось завершить поиск".into(),
        Phase::Retryable => "Не удалось получить страницу".into(),
        Phase::Cancelled => "Поиск отменён".into(),
    }
}

/// Place near existing local-search filter in the chat list. When closed,
/// render one honest entry point. When open, show query controls, actual
/// statuses and virtualized results. No automatic requests from paint,
/// edits, scroll, timer, error, reconnect or scope changes.
pub(crate) fn panel(ui: &mut Ui, model: &Model, p: Palette, search: &mut Search) -> Panel {
    let v = view(model);
    let allowed = allowed(model, p.streamer) && ui.ctx().input(super::active_window);
    let mut demands = Vec::new();
    let was_open = search.is_open();
    demands.extend(search.reconcile(v, allowed));
    if was_open && !search.is_open() {
        ui.ctx().request_repaint();
        return Panel {
            shown: true,
            demands,
        };
    }
    if !search.is_open() {
        let button = Button::new("Поиск по сообщениям")
            .fill(p.panel)
            .corner_radius(p.round);
        if ui
            .add_enabled(allowed, button)
            .on_disabled_hover_text("Недоступно без авторизации или в режиме стримера")
            .clicked()
        {
            search.open(v, allowed);
        }
        if !search.is_open() {
            return Panel {
                shown: false,
                demands,
            };
        }
    }

    demands.extend(search.revalidate(|row| admit(model, p.streamer, row)));
    if !search.is_open() {
        ui.ctx().request_repaint();
        return Panel {
            shown: true,
            demands,
        };
    }
    let mut close = false;
    let mut clear = false;
    let mut start = false;
    let mut next = false;
    let mut retry = false;
    p.panel_frame(9).corner_radius(12).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Поиск сообщений").strong().color(p.text));
            close = ui.small_button("Закрыть").clicked();
        });
        ui.weak(match v.area {
            Area::Main => "Основные чаты",
            Area::IncludingArchive => "Включая архив",
        });
        let field = query_id(v);
        if search.take_focus() {
            ui.memory_mut(|m| m.request_focus(field));
        }
        let edit = ui.add_sized(
            [ui.available_width().max(1.0), 32.0],
            TextEdit::singleline(search.query_mut())
                .id(field)
                .hint_text("Фраза или слово")
                .char_limit(512),
        );
        if edit.changed() {
            demands.extend(search.edited());
        }
        let valid = state::valid_query(search.query());
        let can_start = valid && search.phase() != Phase::Loading;
        // A genuine unmodified Enter on the global query only. Consume it
        // locally so it cannot become a send action in the active chat.
        let enter = (edit.has_focus() || edit.lost_focus())
            && ui.input(|i| i.raw.events.iter().any(|e| matches!(
                e, egui::Event::Key { key: EguiKey::Enter, pressed: true, repeat: false, modifiers, .. } if modifiers.is_none()
            )));
        if enter {
            ui.input_mut(|i| i.consume_key(Modifiers::NONE, EguiKey::Enter));
            start |= can_start;
        }
        ui.horizontal_wrapped(|ui| {
            start |= ui.add_enabled(can_start, Button::new("Найти")).clicked();
            clear = ui.add_enabled(!search.query().is_empty() || search.bound_key().is_some(), Button::new("Очистить")).clicked();
        });
        ui.horizontal_wrapped(|ui| {
            if search.phase() == Phase::Loading {
                ui.spinner();
            }
            ui.label(status_text(search.phase(), search.rows().len()));
        });
        if search.phase() == Phase::More {
            next = ui.button("Следующая страница").clicked();
        } else if search.phase() == Phase::Retryable {
            retry = ui.button("Повторить").clicked();
        }
    });
    // Exactly one explicit operation wins. A close/clear can never also
    // start a request because button geometry moved during the same frame.
    if close {
        demands.extend(search.close());
        ui.ctx().request_repaint();
        return Panel {
            shown: true,
            demands,
        };
    } else if clear {
        demands.extend(search.clear());
    } else if start {
        demands.extend(search.start(v, allowed));
    } else if next {
        demands.extend(search.next(v, allowed));
    } else if retry {
        demands.extend(search.retry(v, allowed));
    }

    let mut selected = None;
    let rows = search.rows();
    let height = 68.0;
    ScrollArea::vertical()
        .id_salt(("global-message-results", v.scope))
        .show_rows(ui, height, rows.len(), |ui, range| {
            for index in range {
                let row = &rows[index];
                // Mandatory immediate recheck even after revalidate, before
                // drawing names/previews or creating an actionable widget.
                if !admit(model, p.streamer, row) {
                    continue;
                }
                let Some(dialog) = model.dialog(row.peer) else {
                    continue;
                };
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), height),
                    egui::Layout::top_down(Align::Min),
                    |ui| {
                        p.panel_frame(6).corner_radius(8).show(ui, |ui| {
                            ui.horizontal_top(|ui| {
                                let date = jiff::Timestamp::from_second(i64::from(row.date))
                                    .ok()
                                    .map(|t| {
                                        t.to_zoned(jiff::tz::TimeZone::system())
                                            .strftime("%d.%m")
                                            .to_string()
                                    });
                                if let Some(date) = date {
                                    ui.weak(date);
                                }
                                if ui.button("Перейти").clicked() {
                                    selected = Some((row.peer, row.message));
                                }
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&dialog.title).strong().color(p.text),
                                    )
                                    .truncate()
                                    .selectable(false),
                                );
                            });
                            ui.add(
                                egui::Label::new(RichText::new(&row.preview).color(p.muted))
                                    .truncate()
                                    .selectable(false),
                            );
                        });
                    },
                );
            }
        });
    if let Some((peer, message)) = selected {
        demands.extend(search.navigate(v, allowed, peer, message, |row| {
            admit(model, p.streamer, row)
        }));
    }
    Panel {
        shown: true,
        demands,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use oblique_telegram::{AccountId, MessageId, PeerId, Scope};

    fn model() -> Model {
        let mut model = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        crate::model::fixture::load(&mut model, 3, 10);
        model
    }

    fn result(model: &Model, peer: i64, id: i32, preview: &str) -> Row {
        let peer = PeerId(peer);
        let date = model
            .timelines
            .get(&peer)
            .and_then(|t| t.rows.iter().find(|r| r.id == MessageId(id)))
            .map_or(1234567890, |r| r.date);
        Row {
            peer,
            message: MessageId(id),
            date,
            preview: preview.to_owned(),
        }
    }

    fn draw(
        ctx: &Context,
        model: &Model,
        search: &mut Search,
        palette: Palette,
        events: Vec<egui::Event>,
    ) -> (Vec<Demand>, Vec<String>) {
        let mut demands = Vec::new();
        let mut output = ctx.run_ui(
            egui::RawInput {
                focused: true,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(280., 600.),
                )),
                events,
                ..Default::default()
            },
            |ui| demands.extend(panel(ui, model, palette, search).demands),
        );
        let labels = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        output.textures_delta.clear();
        (demands, labels)
    }

    #[test]
    fn current_archive_protection_and_streamer_checks() {
        let mut model = model();
        let streamer = Streamer::default();
        let row = result(&model, 1, 1, "test needle");
        assert!(admit(&model, streamer, &row));
        model
            .timelines
            .get_mut(&PeerId(1))
            .unwrap()
            .rows
            .front_mut()
            .unwrap()
            .extra
            .protected = true;
        assert!(!admit(&model, streamer, &row));
        model
            .timelines
            .get_mut(&PeerId(1))
            .unwrap()
            .rows
            .front_mut()
            .unwrap()
            .extra
            .protected = false;
        model
            .dialogs
            .iter_mut()
            .find(|d| d.peer == PeerId(1))
            .unwrap()
            .archived = true;
        assert!(!admit(&model, streamer, &row));
        model.archived = true;
        assert!(admit(&model, streamer, &row));
        let mut streamer = streamer;
        streamer.set(crate::streamer::MODE, true);
        assert!(!admit(&model, streamer, &row));
    }

    #[test]
    fn actual_panel_does_not_render_hidden_result_or_issue_implicit_request() {
        let mut model = model();
        let p = Theme::default().palette(false);
        let v = view(&model);
        let mut search = Search::default();
        assert!(search.open(v, true));
        search.query_mut().push_str("needle");
        let demands = search.start(v, true);
        let [Demand::Start { key, request, .. }] = demands.as_slice() else {
            panic!("no request")
        };
        model.closed_sharing.insert(PeerId(2));
        let rows = vec![
            result(&model, 1, 1, "visible needle"),
            result(&model, 2, 1, "hidden secret"),
        ];
        assert!(accept(
            &mut search,
            &model,
            p.streamer,
            Page {
                key: *key,
                request: *request,
                revision: 1,
                phase: Phase::Complete,
                rows,
            }
        ));
        let ctx = Context::default();
        for _ in 0..3 {
            let (requests, labels) = draw(&ctx, &model, &mut search, p, vec![]);
            assert!(requests.is_empty());
            assert!(labels.iter().all(|text| !text.contains("hidden secret")));
            if labels.iter().any(|text| text.contains("visible needle")) {
                assert!(search.phase() == Phase::Partial);
                return;
            }
        }
        panic!("admitted preview was not rendered");
    }

    #[test]
    fn actual_query_text_and_enter_are_explicit_search() {
        let model = model();
        let p = Theme::default().palette(false);
        let v = view(&model);
        let mut search = Search::default();
        search.open(v, true);
        let ctx = Context::default();
        let (requests, _) = draw(&ctx, &model, &mut search, p, vec![]);
        assert!(requests.is_empty());
        let (requests, _) = draw(
            &ctx,
            &model,
            &mut search,
            p,
            vec![egui::Event::Text("needle".into())],
        );
        assert!(requests.is_empty());
        assert_eq!(search.query(), "needle");
        let enter = egui::Event::Key {
            key: EguiKey::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let (requests, _) = draw(&ctx, &model, &mut search, p, vec![enter]);
        assert!(matches!(requests.as_slice(), [Demand::Start { query, .. }] if query == "needle"));
    }
}
