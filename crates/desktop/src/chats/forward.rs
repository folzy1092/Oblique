// SPDX-License-Identifier: GPL-3.0-or-later
//! A single explicit forward. Its line in the other chat repeats it.
use super::{active_window, content, shot};
use crate::model::Model;
use crate::theme::Palette;
use eframe::egui;
use oblique_telegram::{
    Failure, ForwardOptions, ForwardOutcome, ForwardRefusal, ForwardStop, GroupAction, Hide,
    Message, MessageId, PeerId, Scope, SourceBar, TargetBar,
};
use std::sync::Arc;
use targets::Targets;
use zeroize::{Zeroize, Zeroizing};

mod options;
mod targets;

struct Recipient {
    peer: PeerId,
    title: Zeroizing<String>,
}

pub(crate) struct Forward {
    scope: Scope,
    /// One message or a whole album, as the person has seen it.
    rows: Vec<Message>,
    targets: Targets,
    recipient: Option<Recipient>,
    silent: bool,
    hide: Hide,
    pending: Option<(u64, Arc<()>)>,
    /// It has a line in the other chat by now, and only the answer ends it.
    stored: bool,
    /// Why the last press has not worked. Only the person can try again.
    trouble: Option<String>,
}

impl Drop for Forward {
    fn drop(&mut self) {
        for row in &mut self.rows {
            row.text.zeroize();
        }
    }
}

/// The worker asks Telegram again. What it would refuse for certain is not
/// offered.
pub(super) fn goes(row: &Message) -> bool {
    row.id.0 > 0 && row.extra.bar().is_none()
}

/// An own text has no mark until Telegram has shown it for the first time.
fn same(seen: &Message, now: &Message) -> bool {
    let described = seen.extra.mark == 0 && !now.edited && seen.text == now.text;
    seen.seen() == now.seen() || described
}

impl Forward {
    /// The next press sends.
    pub(crate) fn asks(&self) -> bool {
        self.recipient.is_some() && self.pending.is_none()
    }

    fn source(&self) -> PeerId {
        self.rows[0].peer
    }

    fn current(&self, m: &Model) -> bool {
        let source = self.source();
        self.scope == m.scope
            && m.shot.is_none()
            && shot::ready(m, source)
            && self.rows.iter().all(|seen| {
                shot::loaded(m, source, seen.id)
                    .is_some_and(|(_, now)| same(seen, now) && goes(now))
            })
            && self
                .recipient
                .as_ref()
                .is_none_or(|r| targets::current(m, r, &self.rows))
    }

    fn confirm(&mut self, m: &mut Model) {
        if self.pending.is_some() || !self.current(m) {
            return;
        }
        let Some(r) = &self.recipient else { return };
        let ticket = Arc::new(());
        let options = ForwardOptions {
            silent: self.silent,
            hide: self.hide,
        };
        let id = m.enqueue_forward(
            self.source(),
            self.rows.iter().map(Message::seen).collect(),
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
    if m.forward.is_some() || m.shot.is_some() || !shot::ready(m, peer) {
        return;
    }
    let Some((_, row)) = shot::loaded(m, peer, id) else {
        return;
    };
    // As in MawGram, an album goes as a whole.
    let rows = match row.extra.album {
        None => vec![row.clone()],
        album => {
            let rows = m.timelines.get(&peer).map(|t| &t.rows);
            let own = rows.into_iter().flatten();
            own.filter(|row| row.extra.album == album)
                .cloned()
                .collect()
        }
    };
    let free = |row: &Message| row.peer == peer && m.confirmed(peer, row.id) && goes(row);
    if !rows.iter().all(free) {
        return;
    }
    m.forward = Some(Forward {
        scope: m.scope,
        rows,
        targets: Default::default(),
        recipient: None,
        silent: false,
        hide: Hide::Nothing,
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
    let ended = match outcome {
        ForwardOutcome::NotSent(_) | ForwardOutcome::Refused(_) => None,
        _ if waits => m.forward.take(),
        _ => None,
    };
    let reason = match outcome {
        ForwardOutcome::NotSent(stop) => {
            let which = match (stop, &m.forward) {
                (ForwardStop::Message(id, _), Some(f)) if waits => options::which(&f.rows, id),
                _ => None,
            };
            let which = which.map_or_else(String::new, |which| which + " ");
            which + &not_sent(stop)
        }
        ForwardOutcome::Refused(reason) => refused(reason),
        ForwardOutcome::Unknown | ForwardOutcome::Known => return m.warn(WAITING),
        ForwardOutcome::Waits(_) => {
            let text = trouble(outcome).unwrap_or_default();
            return m.warn(format!(
                "{text} Пересылка ждёт над полем ввода в чате получателя."
            ));
        }
        ForwardOutcome::Sent => {
            let recipient = ended.as_ref().and_then(|f| f.recipient.as_ref());
            let own = |r: &Recipient| m.saved_messages(r.peer) == Some(true);
            let success = if recipient.is_some_and(own) {
                "Переслано в «Избранное»."
            } else {
                "Переслано."
            };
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
        ForwardStop::Message(_, bar) | ForwardStop::Source(bar) => source_bar(bar).into(),
        ForwardStop::Target(bar) => target_bar(bar),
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

fn target_bar(bar: TargetBar) -> String {
    let text = match bar {
        TargetBar::Closed => "В этот чат писать нельзя.",
        TargetBar::Blocked => "Вы заблокировали получателя.",
        TargetBar::Premium => "Получателю могут писать только подписчики Telegram Premium.",
        TargetBar::Paid => PAID,
        TargetBar::Right(GroupAction::PostMessages) => "Нет права писать в этот канал.",
        TargetBar::Right(action) => {
            return format!("В этом чате вам нельзя отправлять {}.", withheld(action));
        }
        TargetBar::Voice => NO_VOICE,
        TargetBar::Channel => "Канал не принимает списки задач и опросы с открытыми голосами.",
        TargetBar::OneByOne => "В группе медленный режим: можно отправить одно сообщение.",
        TargetBar::Wait(seconds) => {
            let pause = crate::errors::pause(seconds.into());
            return format!("Медленный режим. Следующее сообщение через {pause}.");
        }
        TargetBar::Topics => "Группы с темами пока не поддерживаются.",
        TargetBar::Unknown => "Не удалось проверить чат получателя.",
    };
    text.into()
}

fn withheld(action: GroupAction) -> &'static str {
    match action {
        GroupAction::SendPhotos => "фотографии",
        GroupAction::SendVideos => "видео",
        GroupAction::SendGifs => "GIF",
        GroupAction::SendVoices => "голосовые сообщения",
        GroupAction::SendRoundVideos => "видеосообщения",
        GroupAction::SendAudios => "аудиофайлы",
        GroupAction::SendStickers => "стикеры",
        GroupAction::SendDocs => "файлы",
        GroupAction::SendPolls => "опросы",
        GroupAction::SendGames => "игры",
        GroupAction::SendInline => "сообщения через ботов",
        GroupAction::SendPlain => "текст",
        _ => "такие сообщения",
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

pub(super) fn show(ctx: &egui::Context, m: &mut Model, split: bool, p: Palette) {
    revoke(m);
    let Some(f) = m.forward.as_mut() else { return };
    // Escape belongs to an input method as long as it composes.
    let composes = f.targets.composes(ctx);
    let source = f.source();
    if !ctx.input(active_window)
        || (!split && m.secondary == Some(source))
        || !composes && ctx.input(|i| i.key_pressed(egui::Key::Escape))
    {
        cancel(m);
        return;
    }
    let mut f = m.forward.take().unwrap();
    // A hidden recipient cannot be checked, so it can be neither picked nor
    // confirmed. The number of a chat would give it away as well.
    let hidden = |peer| targets::hidden(m, peer, p.streamer);
    if f.pending.is_none() && f.recipient.as_ref().is_some_and(|r| hidden(r.peer)) {
        f.recipient = None;
        f.targets.left();
    }
    let mut close = false;
    let mut confirm = false;
    if let Some(silent) = crate::chat_keys::sends(ctx).filter(|_| f.asks()) {
        f.silent |= silent;
        confirm = true;
    }
    let dialog = egui::Modal::new(egui::Id::unique((
        "forward",
        f.scope,
        source,
        f.rows[0].id.0,
    )))
    .show(ctx, |ui| {
        ui.set_width((ctx.content_rect().width() - 70.).clamp(240., 460.));
        let height = ctx.content_rect().height();
        if f.recipient.is_some() {
            question(ui, m, &mut f, height, &p, &mut close, &mut confirm);
            return;
        }
        ui.heading("Кому переслать?");
        ui.weak("Все загруженные чаты");
        let height = (height - 295.).clamp(65., 350.);
        let picked = f.targets.show(ui, m, &f.rows, height, p.streamer, composes);
        if picked.is_some() {
            f.recipient = picked;
            ui.ctx().request_repaint();
        }
        close = ui.button("Отмена").clicked();
    });
    if close || dialog.should_close() && !composes {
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

/// Everything which goes, where to, and the last choices.
fn question(
    ui: &mut egui::Ui,
    m: &Model,
    f: &mut Forward,
    height: f32,
    p: &Palette,
    close: &mut bool,
    confirm: &mut bool,
) {
    let Some(r) = &f.recipient else { return };
    ui.heading("Переслать?");
    let saved = m.saved_messages(r.peer) == Some(true);
    let hide = !saved && targets::hidden(m, r.peer, p.streamer);
    let title = if hide {
        crate::streamer::HIDDEN
    } else {
        &r.title
    };
    ui.add(
        egui::Label::new(egui::RichText::new(title).strong())
            .truncate()
            .selectable(false),
    );
    if !hide && !saved {
        ui.monospace(format!("ID {}", r.peer.0));
    }
    ui.label(options::what(&f.rows));
    let group = m.dialog(f.source()).and_then(|d| d.group.as_deref());
    let source = p.streamer.elsewhere(f.source(), group);
    let more = f.rows.iter().any(|row| row.extra.more);
    // Room for what stands below.
    let taken = 270. + if f.trouble.is_some() { 60. } else { 0. } + if more { 40. } else { 0. };
    egui::ScrollArea::vertical()
        .max_height((height - taken).clamp(40., 350.))
        .show(ui, |ui| {
            for row in &f.rows {
                let text = if content::veiled(row, source.text, p) {
                    crate::streamer::HIDDEN.to_owned()
                } else {
                    content::found(row)
                };
                ui.add(egui::Label::new(text).wrap().selectable(false));
            }
        });
    if more {
        ui.weak("В сообщении есть кнопки или ссылка на страницу, которые Oblique не показывает.");
    }
    ui.separator();
    if f.pending.is_some() {
        ui.label("Проверяем права и пересылаем…");
        ui.weak("Закрытие окна не отзовёт уже отправленное.");
        *close = ui.button("Закрыть").clicked();
        return;
    }
    options::show(ui, &f.rows, &mut f.hide);
    ui.weak(if f.hide == Hide::Nothing {
        "Telegram может показать имя автора и ссылку на его профиль."
    } else {
        "Имена отправителей будут скрыты."
    });
    ui.checkbox(&mut f.silent, "Без звука");
    if let Some(text) = &f.trouble {
        ui.colored_label(ui.visuals().error_fg_color, text);
    }
    ui.horizontal_wrapped(|ui| {
        if ui.button("Назад").clicked() {
            f.recipient = None;
            f.trouble = None;
            f.targets.left();
        }
        *close = ui.button("Отмена").clicked();
        *confirm |= ui.button("Переслать").clicked();
    });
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
        assert!(f.source() == PeerId(1) && f.rows.len() == 1);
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
        assert!(source == PeerId(1) && *rows == [f.rows[0].seen()]);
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
    fn an_own_text_can_go_before_telegram_has_described_it() {
        use oblique_telegram::TextKind;
        type Change = fn(&mut Message);
        let cases: [(Change, bool); 4] = [
            (|_| (), true),
            // Its first description.
            (
                |row| (row.extra.mark, row.text_kind, row.date) = (17, TextKind::Plain, 5),
                true,
            ),
            (|row| (row.extra.mark, row.edited) = (17, true), false),
            (
                |row| (row.extra.mark, row.text) = (17, "Иное".into()),
                false,
            ),
        ];
        for (change, stays) in cases {
            let (mut m, _) = picked();
            let row = |m: &mut Model, change: Change| {
                change(&mut m.timelines.get_mut(&PeerId(1)).unwrap().rows[5]);
            };
            row(&mut m, |row| {
                (row.extra.mark, row.text_kind, row.date) = (0, TextKind::Acknowledged, 0);
                (row.outgoing, row.edited) = (true, false);
            });
            begin(&mut m, PeerId(1), MessageId(6));
            assert!(m.forward.is_some());
            row(&mut m, change);
            revoke(&mut m);
            assert_eq!(m.forward.is_some(), stays);
        }
    }

    /// The rows 5 to 7 of the fixture belong together.
    fn album(m: &mut Model, change: impl Fn(&mut Message)) {
        use oblique_telegram::Kind;
        let rows = &mut m.timelines.get_mut(&PeerId(1)).unwrap().rows;
        for (row, kind) in
            rows.iter_mut()
                .skip(4)
                .zip([Kind::Photo, Kind::Video { seconds: 9 }, Kind::Photo])
        {
            (row.extra.kind, row.extra.album) = (kind, Some(44));
            row.text.clear();
            change(row);
        }
        rows[7].extra.album = Some(45);
    }

    #[test]
    fn an_album_goes_as_a_whole_or_not_at_all() {
        let (mut m, mut f) = picked();
        album(&mut m, |_| ());
        begin(&mut m, PeerId(1), MessageId(6));
        let whole = m.forward.take().unwrap();
        f.rows = whole.rows.clone();
        f.confirm(&mut m);
        let Some(Command::Forward {
            ref rows, request, ..
        }) = m.commands.pop()
        else {
            panic!()
        };
        assert_eq!(rows.iter().map(|r| r.id.0).collect::<Vec<_>>(), [5, 6, 7]);
        // The window says which one it is, and nobody else can know.
        m.forward = Some(f);
        let stop = ForwardStop::Message(MessageId(6), SourceBar::Timer);
        told(&mut m, request, ForwardOutcome::NotSent(stop));
        let text = "Ничего не переслано. Мешает видео, 2 из 3. Сообщения с таймером удаления не пересылаются.";
        assert_eq!(m.notice.as_deref(), Some(text));
        assert_eq!(m.forward.take().unwrap().trouble.as_deref(), Some(text));

        for change in [
            (|row| row.extra.protected = row.id.0 == 7) as fn(&mut Message),
            |row| row.extra.expires = (row.id.0 == 5).then_some(9),
        ] {
            album(&mut m, change);
            begin(&mut m, PeerId(1), MessageId(6));
            assert!(m.forward.is_none());
        }
        // One of them disappears below the question.
        album(&mut m, |row| {
            (row.extra.protected, row.extra.expires) = (false, None)
        });
        begin(&mut m, PeerId(1), MessageId(6));
        assert!(m.forward.is_some());
        let gone = Event::Deleted {
            peer: Some(PeerId(1)),
            ids: vec![MessageId(7)],
        };
        m.ingest(m.scope, gone);
        assert!(m.forward.is_none() && m.commands.is_empty());
    }

    #[test]
    fn saved_messages_are_named_when_the_forward_has_arrived() {
        let (mut m, mut f) = picked();
        #[cfg(feature = "lab")]
        {
            m.offline_fixture = false;
        }
        m.notify_defaults.owner = Some(PeerId(77));
        // The own chat has no name of its own to check, and is not loaded.
        assert!(m.dialog(PeerId(77)).is_none());
        let saved = |title: &str| Recipient {
            peer: PeerId(77),
            title: Zeroizing::new(title.into()),
        };
        f.recipient = Some(saved("Елена"));
        f.confirm(&mut m);
        assert!(m.commands.is_empty());
        f.recipient = Some(saved(targets::SAVED));
        f.confirm(&mut m);
        let Some(Command::Forward {
            request,
            destination: PeerId(77),
            ..
        }) = m.commands.pop()
        else {
            panic!()
        };
        m.forward = Some(f);
        told(&mut m, request, ForwardOutcome::Sent);
        assert_eq!(m.notice.as_deref(), Some("Переслано в «Избранное»."));
    }

    #[test]
    fn news_beside_the_message_leave_the_window_open() {
        let (mut m, mut f) = picked();
        let row = &mut m.timelines.get_mut(&PeerId(1)).unwrap().rows[5];
        row.byline.group += 1;
        assert!(*row != f.rows[0]);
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
                (ForwardOutcome::Sent, "Переслано."),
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
            (Sent, "Переслано."),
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
