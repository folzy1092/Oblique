// SPDX-License-Identifier: GPL-3.0-or-later
//! A single explicit forward. Its line in the other chat repeats it.
use super::{active_window, shot};
use crate::model::{Model, dialog_search};
use crate::streamer::Streamer;
use eframe::egui;
use oblique_telegram::{
    Dialog, Failure, ForwardOptions, ForwardOutcome, ForwardRefusal, ForwardStop, Hide, Message,
    MessageId, PeerId, Scope, SourceBar, TargetBar,
};
use std::collections::HashSet;
use std::sync::Arc;
use zeroize::{Zeroize, Zeroizing};

struct Recipient {
    peer: PeerId,
    title: Zeroizing<String>,
}

pub(crate) struct Forward {
    scope: Scope,
    source: Message,
    query: Zeroizing<String>,
    /// The chats as they stood when the window opened. Messages change the
    /// order of the list, but nobody may move under the pointer here.
    order: Vec<PeerId>,
    known: HashSet<PeerId>,
    recipient: Option<Recipient>,
    silent: bool,
    pending: Option<(u64, Arc<()>)>,
    /// It has a line in the other chat by now, and only the answer ends it.
    stored: bool,
    /// Why the last press has not worked. Only the person can try again.
    trouble: Option<String>,
}

impl Drop for Forward {
    fn drop(&mut self) {
        self.source.text.zeroize();
    }
}

fn eligible(m: &Model, d: &Dialog, source: PeerId) -> bool {
    d.peer.0 > 0
        && d.peer != source
        && d.group.is_none()
        && !d.title.trim().is_empty()
        // The message would open the chat again right after its deletion.
        && !m.removing(d.peer)
}

impl Forward {
    /// As in MawGram, a chat which comes later goes below the others.
    fn complete_order(&mut self, m: &Model) {
        for d in &m.dialogs {
            if self.known.insert(d.peer) {
                self.order.push(d.peer);
            }
        }
    }

    fn current(&self, m: &Model) -> bool {
        self.scope == m.scope
            && m.shot.is_none()
            && shot::available(m, self.source.peer)
            && shot::loaded(m, self.source.peer, self.source.id)
                .is_some_and(|(_, row)| row.seen() == self.source.seen() && shot::sendable(row))
            && self.recipient.as_ref().is_none_or(|r| {
                m.dialog(r.peer).is_some_and(|d| {
                    d.peer == r.peer && eligible(m, d, self.source.peer) && d.title == *r.title
                })
            })
    }

    fn confirm(&mut self, m: &mut Model) {
        if self.pending.is_some() || !self.current(m) {
            return;
        }
        let Some(r) = &self.recipient else { return };
        let ticket = Arc::new(());
        let options = ForwardOptions {
            silent: self.silent,
            hide: Hide::Nothing,
        };
        let id = m.enqueue_forward(
            self.source.peer,
            vec![self.source.seen()],
            r.peer,
            options,
            Arc::downgrade(&ticket),
        );
        self.pending = Some((id, ticket));
        self.stored = false;
        self.trouble = None;
    }
}

pub(crate) fn begin(m: &mut Model, peer: PeerId, id: MessageId) {
    if m.forward.is_some() || m.shot.is_some() || !shot::available(m, peer) {
        return;
    }
    let Some((_, row)) = shot::loaded(m, peer, id) else {
        return;
    };
    if row.peer != peer || !shot::sendable(row) {
        return;
    }
    m.forward = Some(Forward {
        scope: m.scope,
        source: row.clone(),
        query: Default::default(),
        order: vec![],
        known: HashSet::new(),
        recipient: None,
        silent: false,
        pending: None,
        stored: false,
        trouble: None,
    });
}

pub(crate) const UNCERTAIN: &str =
    "Пересылка не подтверждена. Перед повтором проверьте чат получателя.";
/// The same with a line which can be repeated.
pub(crate) const WAITING: &str = "Пересылка не подтверждена и ждёт над полем ввода в чате получателя. Перед повтором проверьте этот чат.";

const NOT_FORWARDED: &str = "Ничего не переслано.";
const PAID: &str = "Этот чат берёт плату за сообщения. Oblique не платит.";
const NO_VOICE: &str = "Получатель не принимает голосовые и видеосообщения.";

/// The window closes before the answer. The worker still gives it, unless the
/// connection ends with it.
pub(crate) fn cancel(m: &mut Model) {
    let Some(mut f) = m.forward.take() else {
        return;
    };
    let Some((request, _)) = f.pending.take() else {
        return;
    };
    // The answer must not settle an earlier doubt, which reads the same.
    let text = if f.stored { WAITING } else { UNCERTAIN };
    let doubt = |shown: &str| shown.contains(text);
    let earlier = m.notice.as_deref().is_some_and(doubt);
    m.forward_left = (!earlier).then_some(request);
    m.warn(text);
}

/// Nothing stops a stored forward any more, so its window stays.
pub(crate) fn revoke(m: &mut Model) {
    let ended = |f: &Forward| !f.stored && !f.current(m);
    if m.forward.as_ref().is_some_and(ended) {
        cancel(m);
    }
}

/// The worker has stored it and is about to write.
pub(crate) fn stored(m: &mut Model, request: u64) {
    let own = |p: &(u64, Arc<()>)| p.0 == request;
    if let Some(f) = &mut m.forward {
        f.stored = f.pending.as_ref().is_some_and(own);
    }
}

pub(crate) fn finished(m: &mut Model, request: u64, outcome: ForwardOutcome) {
    let own = |f: &mut Forward| f.pending.take_if(|p| p.0 == request).is_some();
    let waits = m.forward.as_mut().is_some_and(own);
    if !waits {
        if m.forward_left.take_if(|left| *left == request).is_none() {
            return;
        }
        m.drop_advice(UNCERTAIN);
        m.drop_advice(WAITING);
    }
    match outcome {
        ForwardOutcome::NotSent(_) | ForwardOutcome::Refused(_) => (),
        _ if waits => m.forward = None,
        _ => (),
    }
    let reason = match outcome {
        ForwardOutcome::NotSent(stop) => not_sent(stop),
        ForwardOutcome::Refused(reason) => refused(reason),
        ForwardOutcome::Unknown | ForwardOutcome::Known => return m.warn(WAITING),
        ForwardOutcome::Waits(_) => {
            let text = trouble(outcome).unwrap_or_default();
            return m.warn(format!(
                "{text} Пересылка ждёт над полем ввода в чате получателя."
            ));
        }
        ForwardOutcome::Sent => {
            let success = "Сообщение переслано.";
            #[cfg(feature = "lab")]
            let success = if m.offline_fixture {
                "Стенд · пересылка проверена без отправки."
            } else {
                success
            };
            return m.say(success);
        }
    };
    let text = format!("{NOT_FORWARDED} {reason}");
    // The window covers the notice. It stays open for another attempt.
    if waits && let Some(f) = &mut m.forward {
        f.trouble = Some(text.clone());
        f.stored = false;
    }
    m.warn(text);
    revoke(m);
}

/// Why the last attempt for a line has failed, if anybody knows.
pub(super) fn trouble(outcome: ForwardOutcome) -> Option<String> {
    Some(match outcome {
        ForwardOutcome::Sent | ForwardOutcome::Unknown => return None,
        ForwardOutcome::NotSent(stop) => not_sent(stop),
        ForwardOutcome::Refused(reason) => refused(reason),
        ForwardOutcome::Waits(seconds) => crate::errors::network(Failure::FloodWait(seconds)),
        ForwardOutcome::Known => "Telegram уже принимал эту пересылку.".into(),
    })
}

fn not_sent(stop: ForwardStop) -> String {
    match stop {
        ForwardStop::Failed(Failure::Denied) => {
            "Не удалось подтвердить права или исходное сообщение.".into()
        }
        ForwardStop::Failed(Failure::Changed) => source_bar(SourceBar::Changed).into(),
        ForwardStop::Failed(Failure::Stale) => "Пересылка отменена до отправки.".into(),
        // The general texts ask to check a result, and there is none.
        ForwardStop::Failed(Failure::Slow | Failure::Timeout) => {
            "Telegram отвечает слишком медленно.".into()
        }
        ForwardStop::Failed(error) => crate::errors::network(error),
        // Only one message can be chosen yet, so nobody asks which one it is.
        ForwardStop::Message(_, bar) | ForwardStop::Source(bar) => source_bar(bar).into(),
        ForwardStop::Target(TargetBar::Wait(seconds)) => {
            format!("Медленный режим. Следующее сообщение через {seconds} с.")
        }
        ForwardStop::Target(bar) => target_bar(bar).into(),
    }
}

fn source_bar(bar: SourceBar) -> &'static str {
    match bar {
        SourceBar::Changed => "Сообщение изменилось или удалено.",
        SourceBar::Protected => "Из этого чата пересылать запрещено.",
        SourceBar::Timer => "Сообщения с таймером удаления не пересылаются.",
        SourceBar::Once => "Исчезающие сообщения не пересылаются.",
        SourceBar::Paid => "Платные сообщения не пересылаются.",
        SourceBar::Story => "Истории не пересылаются.",
        SourceBar::Unavailable => "Telegram не показывает это сообщение.",
        SourceBar::Service | SourceBar::Unknown => "Такие сообщения не пересылаются.",
    }
}

fn target_bar(bar: TargetBar) -> &'static str {
    match bar {
        TargetBar::Closed => "В этот чат писать нельзя.",
        TargetBar::Blocked => "Вы заблокировали получателя.",
        TargetBar::Premium => "Получателю могут писать только подписчики Telegram Premium.",
        TargetBar::Paid => PAID,
        TargetBar::Right(_) => "В этом чате вам нельзя отправлять такие сообщения.",
        TargetBar::Voice => NO_VOICE,
        TargetBar::Channel => "Канал не принимает списки задач и опросы с открытыми голосами.",
        TargetBar::OneByOne | TargetBar::Wait(_) => {
            "В группе медленный режим: можно отправить одно сообщение."
        }
        TargetBar::Topics => "Группы с темами пока не поддерживаются.",
        TargetBar::Unknown => "Не удалось проверить чат получателя.",
    }
}

fn refused(reason: ForwardRefusal) -> String {
    let text = match reason {
        ForwardRefusal::Protected => "Из этого чата пересылать запрещено.",
        ForwardRefusal::Banned => "Telegram пока не разрешает вам писать в публичные группы.",
        ForwardRefusal::Flood => "Telegram ограничил вам отправку.",
        ForwardRefusal::Paid => PAID,
        ForwardRefusal::TopicClosed => "Тема закрыта.",
        ForwardRefusal::Voice => NO_VOICE,
        ForwardRefusal::Other => "Telegram отклонил пересылку.",
    };
    text.into()
}

pub(super) fn show(ctx: &egui::Context, m: &mut Model, split: bool, streamer: Streamer) {
    revoke(m);
    let Some(f) = m.forward.as_ref() else { return };
    if !ctx.input(active_window)
        || (!split && m.secondary == Some(f.source.peer))
        || ctx.input(|i| i.key_pressed(egui::Key::Escape))
    {
        cancel(m);
        return;
    }
    let mut f = m.forward.take().unwrap();
    let group = m.dialog(f.source.peer).and_then(|d| d.group.as_deref());
    let source = streamer.elsewhere(f.source.peer, group);
    // A hidden recipient cannot be checked, so it can be neither picked nor
    // confirmed. The number of a chat would give it away as well.
    let hidden = |peer| streamer.elsewhere(peer, None).name;
    if f.pending.is_none() && f.recipient.as_ref().is_some_and(|r| hidden(r.peer)) {
        f.recipient = None;
    }
    f.complete_order(m);
    let mut close = false;
    let mut confirm = false;
    // Room for the reason above the buttons.
    let taken = if f.trouble.is_some() { 355. } else { 295. };
    let dialog = egui::Modal::new(egui::Id::unique((
        "forward",
        f.scope,
        f.source.peer,
        f.source.id.0,
    )))
    .show(ctx, |ui| {
        ui.set_width((ctx.content_rect().width() - 70.).clamp(240., 460.));
        let height = (ctx.content_rect().height() - taken).clamp(65., 350.);
        if let Some(r) = &f.recipient {
            ui.heading("Переслать сообщение?");
            let hide = streamer.elsewhere(r.peer, None);
            ui.add(
                egui::Label::new(egui::RichText::new(hide.name(&r.title)).strong())
                    .truncate()
                    .selectable(false),
            );
            if !hide.name {
                ui.monospace(format!("ID {}", r.peer.0));
            }
            ui.weak("Telegram может показать имя автора и ссылку на его профиль.");
            egui::ScrollArea::vertical()
                .max_height(height)
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(source.text(&f.source.uncovered()))
                            .wrap()
                            .selectable(false),
                    );
                });
            ui.separator();
            if f.pending.is_some() {
                ui.label("Проверяем права и пересылаем…");
                ui.weak("Закрытие окна не отзовёт уже отправленное сообщение.");
                close = ui.button("Закрыть").clicked();
            } else {
                if let Some(text) = &f.trouble {
                    ui.colored_label(ui.visuals().error_fg_color, text);
                }
                ui.checkbox(&mut f.silent, "Без звука");
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Назад").clicked() {
                        f.recipient = None;
                        f.trouble = None;
                    }
                    close = ui.button("Отмена").clicked();
                    confirm = ui.button("Переслать").clicked();
                });
            }
        } else {
            ui.heading("Кому переслать?");
            ui.weak("Личные чаты из загруженного списка");
            ui.add(
                egui::TextEdit::singleline(&mut *f.query)
                    .hint_text("Поиск по имени")
                    .char_limit(80)
                    .desired_width(f32::INFINITY),
            );
            let query = Zeroizing::new(f.query.trim().to_lowercase());
            egui::ScrollArea::vertical()
                .max_height(height)
                .show(ui, |ui| {
                    let mut empty = true;
                    for (count, d) in f
                        .order
                        .iter()
                        .filter_map(|peer| m.dialog(*peer))
                        .filter(|d| {
                            eligible(m, d, f.source.peer)
                                && !hidden(d.peer)
                                && (query.is_empty() || dialog_search::contains(&d.title, &query))
                        })
                        .take(51)
                        .enumerate()
                    {
                        if count == 50 {
                            ui.weak("Уточните имя для поиска остальных чатов.");
                            break;
                        }
                        empty = false;
                        let text = format!("{} · {}", d.peer.0, d.title);
                        let button = egui::Button::new(text).truncate();
                        let size = [ui.available_width(), 30.];
                        // Neither the focus nor a press goes over to another chat.
                        // `push_id` would count the rows above into the ID.
                        let id = egui::Id::unique(("forward-to", f.scope, d.peer));
                        let own = egui::UiBuilder::new().scope_id(id);
                        let button = ui.scope_builder(own, |ui| ui.add_sized(size, button));
                        if button.inner.clicked() {
                            f.recipient = Some(Recipient {
                                peer: d.peer,
                                title: Zeroizing::new(d.title.clone()),
                            });
                        }
                    }
                    if m.dialogs.iter().any(|d| eligible(m, d, f.source.peer) && hidden(d.peer)) {
                        ui.label(
                            "Имена скрыты режимом стримера. Выключите его, чтобы выбрать получателя.",
                        );
                    } else if empty {
                        ui.weak("Подходящих чатов нет.");
                    }
                });
            close = ui.button("Отмена").clicked();
        }
    });
    if close || dialog.should_close() {
        m.forward = Some(f);
        cancel(m);
        return;
    }
    if confirm {
        f.confirm(m);
        ctx.request_repaint();
    }
    m.forward = Some(f);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::fixture;
    use oblique_telegram::{AccountId, Auth, Command, Event};

    /// Confirmed, and the worker has the command.
    fn sent() -> (Model, u64, std::sync::Weak<()>) {
        let (mut m, mut f) = picked();
        // The stand has a text of its own.
        #[cfg(feature = "lab")]
        {
            m.offline_fixture = false;
        }
        f.confirm(&mut m);
        m.forward = Some(f);
        let Some(Command::Forward {
            request,
            ref ticket,
            ..
        }) = m.commands.pop()
        else {
            panic!()
        };
        (m, request, ticket.clone())
    }

    fn told(m: &mut Model, request: u64, outcome: ForwardOutcome) {
        m.ingest(m.scope, Event::Forwarded { request, outcome });
    }

    fn picked() -> (Model, Forward) {
        let mut m = Model::new(Scope {
            account: AccountId(2),
            generation: 3,
        });
        fixture::load(&mut m, 3, 10);
        begin(&mut m, PeerId(1), MessageId(6));
        let mut f = m.forward.take().unwrap();
        f.confirm(&mut m);
        assert!(m.commands.is_empty());
        let d = m.dialog(PeerId(2)).unwrap();
        f.recipient = Some(Recipient {
            peer: d.peer,
            title: Zeroizing::new(d.title.clone()),
        });
        f.silent = true;
        (m, f)
    }

    #[test]
    fn only_a_confirmed_current_recipient_can_receive_the_exact_row_once() {
        let (mut m, mut f) = picked();
        f.confirm(&mut m);
        f.confirm(&mut m);
        assert_eq!(m.commands.len(), 1);
        let Some(Command::Forward {
            source,
            ref rows,
            destination,
            options,
            ref ticket,
            request,
        }) = m.commands.pop()
        else {
            panic!()
        };
        assert!(source == PeerId(1) && *rows == [f.source.seen()]);
        assert!(destination == PeerId(2) && options.silent && options.hide == Hide::Nothing);
        m.forward = Some(f);
        let wrong = Scope {
            generation: 4,
            ..m.scope
        };
        m.ingest(
            wrong,
            Event::Forwarded {
                request,
                outcome: ForwardOutcome::Sent,
            },
        );
        finished(&mut m, request + 1, ForwardOutcome::Sent);
        assert!(m.forward.is_some() && ticket.strong_count() == 1);
        finished(&mut m, request, ForwardOutcome::Sent);
        assert!(m.forward.is_none() && !m.error && ticket.strong_count() == 0);
    }

    #[test]
    fn changed_destination_source_and_generation_fail_closed_before_confirmation() {
        for case in 0..6 {
            let (mut m, mut f) = picked();
            let row = &mut m.timelines.get_mut(&PeerId(1)).unwrap().rows[5];
            match case {
                0 => m
                    .dialogs
                    .iter_mut()
                    .find(|d| d.peer == PeerId(2))
                    .unwrap()
                    .title
                    .push('!'),
                // The worker gives a changed message another mark.
                1 => row.extra.mark += 1,
                5 => row.extra.protected = true,
                2 => m.scope.generation += 1,
                3 => f.recipient.as_mut().unwrap().peer = PeerId(1),
                _ => m.primary = None,
            }
            f.confirm(&mut m);
            m.forward = Some(f);
            revoke(&mut m);
            assert!(m.commands.is_empty() && m.forward.is_none());
        }
    }

    #[test]
    fn news_beside_the_message_leave_the_window_open() {
        let (mut m, mut f) = picked();
        let row = &mut m.timelines.get_mut(&PeerId(1)).unwrap().rows[5];
        row.byline.group += 1;
        assert!(*row != f.source);
        f.confirm(&mut m);
        m.forward = Some(f);
        revoke(&mut m);
        assert!(m.commands.len() == 1 && m.forward.is_some());
    }

    #[test]
    fn network_failure_keeps_the_receipt_warning_with_or_without_offline_first() {
        for offline in [true, false] {
            let (mut m, mut f) = picked();
            f.confirm(&mut m);
            m.forward = Some(f);
            if offline {
                m.ingest(m.scope, Event::Auth(Auth::Offline));
            }
            m.fail("Сбой.");
            assert!(m.forward.is_none());
            assert_eq!(m.notice.unwrap(), format!("Сбой. {UNCERTAIN}"));
        }
    }

    #[test]
    fn its_result_keeps_the_advice_about_a_new_group() {
        use crate::model::new_group::{CREATED, UNCERTAIN as GROUP};
        for (result, group, error) in [
            (ForwardOutcome::Sent, GROUP, true),
            (
                ForwardOutcome::NotSent(ForwardStop::Failed(Failure::Denied)),
                GROUP,
                true,
            ),
            (ForwardOutcome::Unknown, GROUP, true),
            // Two good news are not a warning.
            (ForwardOutcome::Sent, CREATED, false),
        ] {
            let (mut m, request, _) = sent();
            m.notice = Some(group.into());
            m.error = group != CREATED;
            finished(&mut m, request, result);
            let shown = m.notice.unwrap();
            assert!(shown.ends_with(group) && shown.len() > group.len());
            assert_eq!(m.error, error, "{shown}");
        }
    }

    #[test]
    fn a_known_failure_says_so_and_leaves_the_window_open() {
        use {ForwardOutcome::*, ForwardRefusal::*};
        for (outcome, reason) in [
            (
                NotSent(ForwardStop::Failed(Failure::Slow)),
                "Telegram отвечает слишком медленно.",
            ),
            (
                NotSent(ForwardStop::Failed(Failure::Timeout)),
                "Telegram отвечает слишком медленно.",
            ),
            (
                NotSent(ForwardStop::Failed(Failure::Changed)),
                "Сообщение изменилось или удалено.",
            ),
            (
                NotSent(ForwardStop::Failed(Failure::Busy)),
                "Очередь запросов заполнена.",
            ),
            (
                NotSent(ForwardStop::Source(SourceBar::Protected)),
                "Из этого чата пересылать запрещено.",
            ),
            (
                NotSent(ForwardStop::Message(MessageId(6), SourceBar::Timer)),
                "Сообщения с таймером удаления не пересылаются.",
            ),
            (
                NotSent(ForwardStop::Target(TargetBar::Wait(30))),
                "Следующее сообщение через 30 с.",
            ),
            (
                NotSent(ForwardStop::Target(TargetBar::Blocked)),
                "Вы заблокировали получателя.",
            ),
            (
                NotSent(ForwardStop::Failed(Failure::FloodWait(30))),
                "подождать 30 с.",
            ),
            (Refused(Protected), "Из этого чата пересылать запрещено."),
            (Refused(Other), "Telegram отклонил пересылку."),
        ] {
            let (mut m, request, ticket) = sent();
            told(&mut m, request, outcome);
            let notice = m.notice.clone().unwrap();
            assert!(m.error && notice.starts_with(NOT_FORWARDED), "{notice}");
            assert!(notice.contains(reason), "{notice}");
            // Neither text sends anybody to look for a result.
            assert!(!notice.contains(UNCERTAIN) && !notice.contains("Проверьте результат"));
            let mut f = m.forward.take().unwrap();
            assert!(f.trouble.as_ref() == Some(&notice) && f.pending.is_none());
            assert!(ticket.strong_count() == 0 && m.commands.is_empty());
            // Only another press tries again, as a new request.
            f.confirm(&mut m);
            assert!(f.trouble.is_none());
            assert!(
                matches!(m.commands[..], [Command::Forward { request: next, .. }] if next > request)
            );
        }
    }

    #[test]
    fn the_first_outcome_counts_and_a_break_after_it_adds_nothing() {
        for (outcome, held) in [
            (ForwardOutcome::Unknown, true),
            (ForwardOutcome::Unknown, false),
            (
                ForwardOutcome::NotSent(ForwardStop::Failed(Failure::Timeout)),
                true,
            ),
            (
                ForwardOutcome::NotSent(ForwardStop::Failed(Failure::Timeout)),
                false,
            ),
        ] {
            let (mut m, request, _) = sent();
            told(&mut m, request, outcome);
            let notice = m.notice.clone().unwrap();
            assert_eq!(notice == WAITING, outcome == ForwardOutcome::Unknown);
            m.ingest(
                m.scope,
                if held {
                    Event::Repairing
                } else {
                    Event::Auth(Auth::Offline)
                },
            );
            assert!(m.forward.is_none());
            told(
                &mut m,
                request,
                ForwardOutcome::NotSent(ForwardStop::Failed(Failure::Timeout)),
            );
            assert_eq!(m.notice, Some(notice));
        }
    }

    #[test]
    fn a_late_answer_to_a_closed_window_ends_the_doubt_and_never_retries() {
        for case in 0..4 {
            for (outcome, notice) in [
                (ForwardOutcome::Sent, "Сообщение переслано."),
                (ForwardOutcome::Unknown, WAITING),
                (
                    ForwardOutcome::NotSent(ForwardStop::Failed(Failure::Stale)),
                    "Ничего не переслано. Пересылка отменена до отправки.",
                ),
            ] {
                let (mut m, request, ticket) = sent();
                match case {
                    0 => cancel(&mut m),
                    1 => m.ingest(m.scope, Event::Auth(Auth::Offline)),
                    2 => m.ingest(m.scope, Event::Repairing),
                    _ => m.ingest(
                        m.scope,
                        Event::Deleted {
                            peer: Some(PeerId(1)),
                            ids: vec![MessageId(6)],
                        },
                    ),
                }
                assert!(m.forward.is_none() && ticket.strong_count() == 0);
                assert_eq!(m.notice.as_deref(), Some(UNCERTAIN));
                told(&mut m, request + 1, ForwardOutcome::Sent);
                assert_eq!(m.notice.as_deref(), Some(UNCERTAIN));
                told(&mut m, request, outcome);
                assert_eq!(m.notice.as_deref(), Some(notice), "{case}");
                told(
                    &mut m,
                    request,
                    ForwardOutcome::NotSent(ForwardStop::Failed(Failure::Offline)),
                );
                assert_eq!(m.notice.as_deref(), Some(notice), "{case}");
                assert!(m.commands.is_empty() && m.forward.is_none());
            }
        }
    }

    /// The worker has stored it and writes it now.
    fn writes(m: &mut Model, request: u64) {
        let event = Event::ForwardPending {
            request: Some(request),
            peer: PeerId(2),
            random_id: 77,
            left: 1,
            options: Default::default(),
        };
        m.ingest(m.scope, event);
    }

    #[test]
    fn only_the_answer_ends_a_forward_which_is_on_its_way() {
        for stored in [false, true] {
            let (mut m, request, ticket) = sent();
            writes(&mut m, if stored { request } else { request + 1 });
            // The message is deleted in the meantime.
            let gone = Event::Deleted {
                peer: Some(PeerId(1)),
                ids: vec![MessageId(6)],
            };
            m.ingest(m.scope, gone);
            assert_eq!(m.forward.is_some(), stored);
            assert_eq!(ticket.strong_count() == 1, stored);
            assert_eq!(m.notice.is_none(), stored);
        }
    }

    #[test]
    fn whoever_closes_a_stored_forward_reads_where_it_waits() {
        use ForwardOutcome::{Known, Refused, Sent, Unknown, Waits};
        for (outcome, notice) in [
            (Sent, "Сообщение переслано."),
            (Unknown, WAITING),
            (Known, WAITING),
            (
                Refused(ForwardRefusal::Other),
                "Ничего не переслано. Telegram отклонил пересылку.",
            ),
        ] {
            let (mut m, request, _) = sent();
            writes(&mut m, request);
            cancel(&mut m);
            assert!(m.error && m.notice.as_deref() == Some(WAITING));
            told(&mut m, request, outcome);
            assert_eq!(m.notice.as_deref(), Some(notice));
        }
        // An open window would invite to send it a second time.
        for outcome in [Unknown, Known, Waits(30)] {
            let (mut m, request, _) = sent();
            writes(&mut m, request);
            told(&mut m, request, outcome);
            assert!(m.forward.is_none() && m.pending.len() == 1);
            let shown = m.notice.unwrap();
            assert!(
                shown.contains("над полем ввода в чате получателя"),
                "{shown}"
            );
            assert_eq!(shown.contains("30 с"), outcome == Waits(30), "{shown}");
        }
        // After a refusal the next press is a new forward.
        let (mut m, request, _) = sent();
        writes(&mut m, request);
        m.ingest(m.scope, Event::Aborted(77));
        told(&mut m, request, Refused(ForwardRefusal::Other));
        assert!(m.pending.is_empty() && !m.forward.as_ref().unwrap().stored);
        // The message is gone, and so is the window now.
        m.primary = None;
        revoke(&mut m);
        assert!(m.forward.is_none());
    }

    #[test]
    fn a_late_answer_settles_only_its_own_doubt() {
        let (mut m, request, _) = sent();
        // An earlier forward has never been confirmed.
        m.warn(UNCERTAIN);
        cancel(&mut m);
        told(&mut m, request, ForwardOutcome::Sent);
        assert_eq!(m.notice.as_deref(), Some(UNCERTAIN));
    }
}

#[cfg(test)]
mod interaction;
