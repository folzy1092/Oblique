// SPDX-License-Identifier: GPL-3.0-or-later
//! A single explicit, attributed forward. Never queue a retry.
use super::{active_window, shot};
use crate::model::{Model, dialog_search};
use crate::streamer::Streamer;
use eframe::egui;
use oblique_telegram::{Dialog, Failure, Message, MessageId, PeerId, Scope};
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
        && m.waits(d.peer).is_none()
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
                .is_some_and(|(_, row)| row == &self.source)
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
        let id = m.enqueue_forward(
            self.source.clone(),
            r.peer,
            self.silent,
            Arc::downgrade(&ticket),
        );
        self.pending = Some((id, ticket));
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
    });
}

pub(crate) const UNCERTAIN: &str =
    "Пересылка не подтверждена. Перед повтором проверьте чат получателя.";

pub(crate) fn cancel(m: &mut Model) {
    if m.forward.take().is_some_and(|f| f.pending.is_some()) {
        m.warn(UNCERTAIN);
    }
}

pub(crate) fn revoke(m: &mut Model) {
    if m.forward.as_ref().is_some_and(|f| !f.current(m)) {
        cancel(m);
    }
}

pub(crate) fn finished(m: &mut Model, request: u64, result: Result<(), Failure>) {
    revoke(m);
    if m.forward
        .as_ref()
        .and_then(|f| f.pending.as_ref())
        .map(|p| p.0)
        != Some(request)
    {
        return;
    }
    m.forward = None;
    let success = "Сообщение переслано.";
    #[cfg(feature = "lab")]
    let success = if m.offline_fixture {
        "Стенд · пересылка проверена без отправки."
    } else {
        success
    };
    match result {
        Ok(()) => m.say(success),
        Err(Failure::Denied | Failure::Stale) => {
            m.warn("Не удалось подтвердить права или исходное сообщение.")
        }
        // Only the checks before the message are ever cut short like this.
        Err(Failure::Slow) => m.warn("Telegram отвечает слишком медленно. Сообщение не переслано."),
        Err(_) => m.warn(UNCERTAIN),
    }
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
    let dialog = egui::Modal::new(egui::Id::unique((
        "forward",
        f.scope,
        f.source.peer,
        f.source.id.0,
    )))
    .show(ctx, |ui| {
        ui.set_width((ctx.content_rect().width() - 70.).clamp(240., 460.));
        let height = (ctx.content_rect().height() - 295.).clamp(65., 350.);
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
                ui.checkbox(&mut f.silent, "Без звука");
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Назад").clicked() {
                        f.recipient = None;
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
            ref source,
            destination,
            silent,
            ref ticket,
            request,
        }) = m.commands.pop()
        else {
            panic!()
        };
        assert!(*source == f.source && destination == PeerId(2) && silent);
        m.forward = Some(f);
        let wrong = Scope {
            generation: 4,
            ..m.scope
        };
        m.ingest(
            wrong,
            Event::Forwarded {
                request,
                result: Ok(()),
            },
        );
        finished(&mut m, request + 1, Ok(()));
        assert!(m.forward.is_some() && ticket.strong_count() == 1);
        finished(&mut m, request, Ok(()));
        assert!(m.forward.is_none() && !m.error && ticket.strong_count() == 0);
    }

    #[test]
    fn changed_destination_source_and_generation_fail_closed_before_confirmation() {
        for case in 0..5 {
            let (mut m, mut f) = picked();
            match case {
                0 => m
                    .dialogs
                    .iter_mut()
                    .find(|d| d.peer == PeerId(2))
                    .unwrap()
                    .title
                    .push('!'),
                1 => m.timelines.get_mut(&PeerId(1)).unwrap().rows[5]
                    .text
                    .push('!'),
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
            (Ok(()), GROUP, true),
            (Err(Failure::Denied), GROUP, true),
            (Err(Failure::Unconfirmed), GROUP, true),
            // Two good news are not a warning.
            (Ok(()), CREATED, false),
        ] {
            let (mut m, mut f) = picked();
            f.confirm(&mut m);
            m.forward = Some(f);
            let Some(Command::Forward { request, .. }) = m.commands.pop() else {
                panic!()
            };
            m.notice = Some(group.into());
            m.error = group != CREATED;
            finished(&mut m, request, result);
            let shown = m.notice.unwrap();
            assert!(shown.ends_with(group) && shown.len() > group.len());
            assert_eq!(m.error, error, "{shown}");
        }
    }

    #[test]
    fn a_slow_check_is_reported_as_not_forwarded() {
        let (mut m, mut f) = picked();
        f.confirm(&mut m);
        m.forward = Some(f);
        let Some(Command::Forward { request, .. }) = m.commands.pop() else {
            panic!()
        };
        finished(&mut m, request, Err(Failure::Slow));
        let notice = m.notice.unwrap();
        assert!(m.error && notice.ends_with("не переслано.") && !notice.contains(UNCERTAIN));
    }

    #[test]
    fn revoke_in_flight_or_missing_receipt_never_retries() {
        for case in 0..4 {
            let (mut m, mut f) = picked();
            f.confirm(&mut m);
            m.forward = Some(f);
            let Some(Command::Forward {
                ref ticket,
                request,
                ..
            }) = m.commands.pop()
            else {
                panic!()
            };
            match case {
                0 => cancel(&mut m),
                1 => m.ingest(m.scope, Event::Auth(Auth::Offline)),
                2 => m.ingest(
                    m.scope,
                    Event::Deleted {
                        peer: Some(PeerId(1)),
                        ids: vec![MessageId(6)],
                    },
                ),
                _ => finished(&mut m, request, Err(Failure::Unconfirmed)),
            }
            finished(&mut m, request, Ok(()));
            assert!(m.commands.is_empty() && m.forward.is_none() && ticket.strong_count() == 0);
            assert_eq!(m.notice.as_deref(), Some(UNCERTAIN));
        }
    }
}

#[cfg(test)]
mod interaction;
