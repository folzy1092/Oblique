// SPDX-License-Identifier: GPL-3.0-or-later
//! Global message-search panel. Separate from the loaded-dialog filter and
//! ordinary per-chat search. Only the authenticated worker's admitted safe
//! previews can enter the state; the current model rechecks before paint
//! and selection. No network, read marks, clipboard or hidden copies here.
use crate::{model::Model, streamer::Streamer, theme::Palette};
use eframe::egui::{
    self, Align, Button, Context, Id, Key as EguiKey, Modifiers, RichText, ScrollArea, TextEdit, Ui,
};
use oblique_telegram::{
    Auth, Command, Failure, GlobalSearchStatus, Kind, MessageId, PeerId, Scope,
};

pub(crate) mod state;
#[cfg(test)]
use state::Page;
pub(crate) use state::{Area, Demand, Phase, Row, Search, ViewScope};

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
        && model.message_link.is_none()
        && model.shot.is_none()
        && model.poll.is_none()
        && model.removal.is_none()
        && model.guard.pending.is_none()
}

/// The worker already checked each raw result; this is a second current
/// desktop policy gate. Unknown dialogs remain undisplayable until the
/// actor has authorized and projected a matching dialog. Never trust a
/// title carried inside an earlier result or a server count.
fn project(model: &Model, streamer: Streamer, peer: PeerId, message: MessageId) -> Option<Row> {
    if !allowed(model, streamer)
        || model.group_unavailable(peer)
        || model.removing(peer)
        || model.closed_sharing.contains(&peer)
    {
        return None;
    }
    let dialog = model.dialog(peer)?;
    if dialog.peer != peer
        || (!model.archived && dialog.archived)
        || !super::markers::may_copy(peer, dialog.group.as_deref())
    {
        return None;
    }
    let hide = streamer.list(peer, dialog.group.as_deref());
    if hide.name || hide.text {
        return None;
    }
    // Worker supplies IDs only. Never fetch extra data or show a result
    // whose current message is not already locally present and admitted.
    let timeline = model.timelines.get(&peer)?;
    let index = timeline
        .rows
        .binary_search_by_key(&message.0, |m| m.id.0)
        .ok()?;
    let m = timeline.rows.get(index)?;
    if m.peer != peer
        || m.id != message
        || m.date <= 0
        || m.extra.protected
        || m.extra.expires.is_some()
        || m.extra.scheduled
        || m.extra.marks.has_spoiler()
        || matches!(m.extra.kind, Kind::Once { .. } | Kind::Service(_))
    {
        return None;
    }
    let source = m.uncovered();
    let mut preview = String::new();
    for word in source.split_whitespace() {
        if !preview.is_empty() && preview.len() < 1024 {
            preview.push(' ');
        }
        for ch in word.chars().filter(|ch| !state::unsafe_char(*ch)) {
            if preview.len() + ch.len_utf8() > 1024 {
                break;
            }
            preview.push(ch);
        }
        if preview.len() >= 1024 {
            break;
        }
    }
    if preview.trim().is_empty() {
        return None;
    }
    Some(Row {
        peer,
        message,
        date: m.date,
        preview,
    })
}

pub(crate) fn admit(model: &Model, streamer: Streamer, row: &Row) -> bool {
    project(model, streamer, row.peer, row.message)
        .is_some_and(|current| current.date == row.date && current.preview == row.preview)
}

/// Use in the event consumer with the current model and streamer settings.
/// Worker Page rows are admitted sanitized metadata, never raw TL/messages.
#[cfg(test)]
pub(crate) fn accept(search: &mut Search, model: &Model, streamer: Streamer, page: Page) -> bool {
    let v = view(model);
    search.accept(v, allowed(model, streamer), page, |row| {
        admit(model, streamer, row)
    })
}

/// Queue exact weak-lease commands. Navigation is an explicit current
/// local-admitted hit; open passive read-only context through existing path.
pub(crate) fn dispatch(model: &mut Model, streamer: Streamer, demand: Demand) {
    let command = match demand {
        Demand::Start {
            key,
            request,
            query,
            ticket,
        } => Command::StartGlobalSearch {
            scope: key.view.scope,
            search: key.lifetime,
            request: u64::from(request),
            query,
            include_archive: key.view.area == Area::IncludingArchive,
            ticket,
        },
        Demand::Next {
            key,
            request,
            ticket,
        } => Command::ContinueGlobalSearch {
            scope: key.view.scope,
            search: key.lifetime,
            request: u64::from(request),
            retry: false,
            ticket,
        },
        Demand::Retry {
            key,
            request,
            ticket,
        } => Command::ContinueGlobalSearch {
            scope: key.view.scope,
            search: key.lifetime,
            request: u64::from(request),
            retry: true,
            ticket,
        },
        Demand::Cancel {
            key,
            request,
            ticket,
        } => Command::CancelGlobalSearch {
            scope: key.view.scope,
            search: key.lifetime,
            request: u64::from(request),
            ticket,
        },
        Demand::Navigate { key, peer, message } => {
            if model.global_search.bound_key() == Some(key)
                && model
                    .global_search
                    .navigate(
                        view(model),
                        allowed(model, streamer),
                        peer,
                        message,
                        |row| admit(model, streamer, row),
                    )
                    .is_some()
            {
                crate::chat_keys::open_passive(model, peer);
                model.find(peer, crate::model::Find::Answered(message));
                if let Some(cancel) = model.global_search.close() {
                    dispatch(model, streamer, cancel);
                }
            }
            return;
        }
    };
    model.commands.push(command);
}

pub(crate) fn cancel(model: &mut Model) {
    if let Some(cancel) = model.global_search.close() {
        dispatch(model, Streamer::default(), cancel);
    }
}

pub(crate) fn revalidate_model(model: &mut Model) {
    let mut search = std::mem::take(&mut model.global_search);
    let cancel = search.revalidate(|row| admit(model, Streamer::default(), row));
    model.global_search = search;
    if let Some(cancel) = cancel {
        dispatch(model, Streamer::default(), cancel);
    }
}

pub(crate) fn worker_snapshot(
    model: &mut Model,
    scope: Scope,
    lifetime: u64,
    request: u64,
    status: GlobalSearchStatus,
    hits: &[(PeerId, MessageId)],
) {
    let phase = match status {
        GlobalSearchStatus::Idle => Phase::Idle,
        GlobalSearchStatus::Loading => Phase::Loading,
        GlobalSearchStatus::More => Phase::More,
        GlobalSearchStatus::Complete => Phase::Complete,
        GlobalSearchStatus::Partial => Phase::Partial,
        GlobalSearchStatus::Failed => Phase::Failed,
        GlobalSearchStatus::Retryable => Phase::Retryable,
        GlobalSearchStatus::Cancelled => Phase::Cancelled,
    };
    let mut search = std::mem::take(&mut model.global_search);
    let streamer = Streamer::default(); // App revokes before poll when streamer/route changes.
    let _ = search.worker_snapshot(
        view(model),
        allowed(model, streamer),
        state::WorkerPage {
            scope,
            lifetime,
            request,
            phase,
            hits,
        },
        |peer, msg| project(model, streamer, peer, msg),
    );
    model.global_search = search;
}

pub(crate) fn worker_failed(
    model: &mut Model,
    scope: Scope,
    lifetime: u64,
    request: u64,
    error: Failure,
    retryable: bool,
) {
    let _ = model
        .global_search
        .worker_failed(scope, lifetime, request, error, retryable);
}

#[cfg(feature = "lab")]
pub(crate) fn fixture_hits(
    model: &Model,
    query: &str,
    include_archive: bool,
) -> (GlobalSearchStatus, Vec<(PeerId, MessageId)>) {
    if include_archive != model.archived {
        return (GlobalSearchStatus::Cancelled, Vec::new());
    }
    let needle = query.trim().to_lowercase();
    let mut hits = Vec::new();
    for (&peer, timeline) in &model.timelines {
        for row in &timeline.rows {
            if let Some(p) = project(model, Streamer::default(), peer, row.id)
                && p.preview.to_lowercase().contains(&needle)
            {
                hits.push((p.date, p.peer, p.message));
            }
        }
    }
    hits.sort_unstable_by_key(|(date, peer, id)| {
        (std::cmp::Reverse(*date), peer.0, std::cmp::Reverse(id.0))
    });
    let partial = hits.len() > 50;
    hits.truncate(50);
    (
        if partial {
            GlobalSearchStatus::Partial
        } else {
            GlobalSearchStatus::Complete
        },
        hits.into_iter().map(|(_, peer, id)| (peer, id)).collect(),
    )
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
        if let Some((view, token)) = search.editor() {
            scrub_editor(ctx, query_id(view, token));
        }
        let cancel = search.close();
        scrub_retired(search, ctx);
        (true, cancel)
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

fn query_id(view: ViewScope, editor: u64) -> Id {
    Id::unique(("global-message-search-query", view.scope, editor))
}

fn scrub_editor(ctx: &Context, id: Id) {
    if let Some(mut state) = TextEdit::load_state(ctx, id) {
        state.clear_undoer();
    }
    ctx.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(id));
    ctx.memory_mut(|m| m.surrender_focus(id));
}

fn scrub_retired(search: &mut Search, ctx: &Context) {
    for (view, token) in search.take_retired_editors() {
        scrub_editor(ctx, query_id(view, token));
    }
}

pub(crate) fn scrub_retired_model(model: &mut Model, ctx: &Context) {
    scrub_retired(&mut model.global_search, ctx);
}

pub(crate) fn cancel_with_context(model: &mut Model, ctx: &Context) {
    cancel(model);
    scrub_retired_model(model, ctx);
}

/// Raw focus loss wins even if a later same-batch focus gain restores the
/// final flag. Also usable on logic-only/minimized frames before worker poll.
pub(crate) fn privacy_lost(ctx: &Context) -> bool {
    ctx.input(|i| {
        !i.focused
            || !i.raw.focused
            || i.viewport().focused == Some(false)
            || i.viewport().visible() == Some(false)
            || i.viewport().minimized == Some(true)
            || i.raw
                .events
                .iter()
                .any(|e| matches!(e, egui::Event::WindowFocused(false)))
            || i.events
                .iter()
                .any(|e| matches!(e, egui::Event::WindowFocused(false)))
    })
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
    let allowed = allowed(model, p.streamer)
        && ui.ctx().input(super::active_window)
        && !privacy_lost(ui.ctx());
    let mut demands = Vec::new();
    scrub_retired(search, ui.ctx());
    let was_open = search.is_open();
    let previous_editor = search.editor();
    demands.extend(search.reconcile(v, allowed));
    if was_open && !search.is_open() {
        scrub_retired(search, ui.ctx());
        if let Some((view, token)) = previous_editor {
            scrub_editor(ui.ctx(), query_id(view, token));
        }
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
        let Some((view, token)) = search.editor() else { return };
        let field = query_id(view, token);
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
            if let Some(error) = search.error() { ui.colored_label(p.danger, crate::errors::network(error)); }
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
        if let Some((view, token)) = search.editor() {
            scrub_editor(ui.ctx(), query_id(view, token));
        }
        demands.extend(search.close());
        scrub_retired(search, ui.ctx());
        ui.ctx().request_repaint();
        return Panel {
            shown: true,
            demands,
        };
    } else if clear {
        if let Some((view, token)) = search.editor() {
            scrub_editor(ui.ctx(), query_id(view, token));
        }
        demands.extend(search.clear());
        scrub_retired(search, ui.ctx());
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
    use oblique_telegram::AccountId;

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
        let row = project(&model, streamer, PeerId(1), MessageId(1)).unwrap();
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
        #[cfg(feature = "lab")]
        {
            let message = model
                .timelines
                .get_mut(&PeerId(1))
                .unwrap()
                .rows
                .front_mut()
                .unwrap();
            message.extra.marks = oblique_telegram::Marks::lab(vec![oblique_telegram::Mark::lab(
                0..message.text.len(),
                oblique_telegram::Style::Spoiler,
            )]);
            assert!(!admit(&model, streamer, &row));
            model
                .timelines
                .get_mut(&PeerId(1))
                .unwrap()
                .rows
                .front_mut()
                .unwrap()
                .extra
                .marks = Default::default();
        }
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
        model
            .timelines
            .get_mut(&PeerId(1))
            .unwrap()
            .rows
            .front_mut()
            .unwrap()
            .text = "visible needle".into();
        let rows = vec![
            project(&model, p.streamer, PeerId(1), MessageId(1)).unwrap(),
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
    fn actual_model_commands_lease_snapshot_and_revocation() {
        let mut model = model();
        let v = view(&model);
        assert!(model.global_search.open(v, true));
        model.global_search.query_mut().push_str("needle");
        let demands = model.global_search.start(v, true);
        for demand in demands {
            dispatch(&mut model, Streamer::default(), demand);
        }
        let Some(Command::StartGlobalSearch {
            scope,
            search,
            request,
            ref ticket,
            ..
        }) = model.commands.pop()
        else {
            panic!("no worker command")
        };
        assert_eq!(ticket.strong_count(), 1);
        model.ingest(
            scope,
            oblique_telegram::Event::GlobalSearch {
                scope,
                search,
                request,
                status: GlobalSearchStatus::Complete,
                hits: vec![(PeerId(1), MessageId(1))],
            },
        );
        assert_eq!(model.global_search.rows().len(), 1);
        model.ingest(
            scope,
            oblique_telegram::Event::GlobalSearch {
                scope,
                search,
                request,
                status: GlobalSearchStatus::Partial,
                hits: vec![],
            },
        );
        assert!(model.global_search.rows().is_empty());
        cancel(&mut model);
        assert_eq!(ticket.strong_count(), 0);
        assert!(
            matches!(model.commands.pop(), Some(Command::CancelGlobalSearch { request: next, .. }) if next > request)
        );
    }

    /// The worker forgets a running search, and the chats stay on the screen.
    #[test]
    fn a_break_closes_the_search_and_none_begins_until_the_return() {
        let mut model = model();
        let v = view(&model);
        assert!(model.global_search.open(v, true));
        model.global_search.query_mut().push_str("needle");
        for demand in model.global_search.start(v, true) {
            dispatch(&mut model, Streamer::default(), demand);
        }
        let Some(Command::StartGlobalSearch { ref ticket, .. }) = model.commands.pop() else {
            panic!("no worker command")
        };
        model.hold();
        assert!(!model.global_search.is_open() && !model.dialogs.is_empty());
        assert_eq!(ticket.strong_count(), 0);
        assert!(!allowed(&model, Streamer::default()));
    }

    #[test]
    fn raw_focus_loss_is_sticky_and_query_cannot_undo_after_reopen() {
        let model = model();
        let p = Theme::default().palette(false);
        let v = view(&model);
        let mut search = Search::default();
        search.open(v, true);
        let ctx = Context::default();
        let _ = draw(&ctx, &model, &mut search, p, vec![]);
        let _ = draw(
            &ctx,
            &model,
            &mut search,
            p,
            vec![egui::Event::Text("private query".into())],
        );
        assert_eq!(search.query(), "private query");
        let (old_view, old_editor) = search.editor().unwrap();
        scrub_editor(&ctx, query_id(old_view, old_editor));
        let _ = search.close();
        scrub_retired(&mut search, &ctx);
        assert!(search.query().is_empty());
        assert!(search.open(v, true));
        assert_ne!(search.editor().unwrap().1, old_editor);
        let _ = draw(&ctx, &model, &mut search, p, vec![]);
        let undo = egui::Event::Key {
            key: EguiKey::Z,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        };
        let _ = draw(&ctx, &model, &mut search, p, vec![undo]);
        assert!(search.query().is_empty());
        let mut output = ctx.run_ui(
            egui::RawInput {
                focused: true,
                events: vec![
                    egui::Event::WindowFocused(false),
                    egui::Event::WindowFocused(true),
                ],
                ..Default::default()
            },
            |ui| assert!(privacy_lost(ui.ctx())),
        );
        output.textures_delta.clear();
    }

    #[test]
    fn logic_only_focus_loss_revokes_lease_even_if_focus_recovers_before_paint() {
        let mut model = model();
        let v = view(&model);
        assert!(model.global_search.open(v, true));
        model.global_search.query_mut().push_str("private query");
        for demand in model.global_search.start(v, true) {
            dispatch(&mut model, Streamer::default(), demand);
        }
        let ticket = match model.commands.last() {
            Some(Command::StartGlobalSearch { ticket, .. }) => ticket.clone(),
            _ => panic!("missing leased worker command"),
        };
        let ctx = Context::default();
        let mut output = ctx.run_ui(
            egui::RawInput {
                focused: true,
                ..Default::default()
            },
            |_| {},
        );
        output.textures_delta.clear();
        assert_eq!(ticket.strong_count(), 1);

        // eframe run_logic updates only the raw window metadata, leaving
        // InputState.focused and events from the previous UI pass.
        let _ = ctx.run_logic(
            &egui::RawInput {
                focused: false,
                ..Default::default()
            },
            |ctx| {
                assert!(ctx.input(|i| i.focused));
                assert!(privacy_lost(ctx));
                cancel_with_context(&mut model, ctx);
            },
        );
        assert!(!model.global_search.is_open());
        assert!(model.global_search.query().is_empty());
        assert_eq!(ticket.strong_count(), 0);

        let _ = ctx.run_logic(
            &egui::RawInput {
                focused: true,
                ..Default::default()
            },
            |ctx| {
                assert!(!privacy_lost(ctx));
                assert!(!model.global_search.is_open());
            },
        );
        let mut raw = egui::RawInput {
            focused: true,
            ..Default::default()
        };
        raw.viewports.get_mut(&raw.viewport_id).unwrap().focused = Some(false);
        let _ = ctx.run_logic(&raw, |ctx| assert!(privacy_lost(ctx)));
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
