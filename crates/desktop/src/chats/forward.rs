// SPDX-License-Identifier: GPL-3.0-or-later
//! A single explicit forward. Its line in the other chat repeats it.
use super::question::{Click, Control, Reply};
use super::{active_window, content, question, shot};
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
pub(crate) mod selection;
mod targets;

struct Recipient {
    peer: PeerId,
    title: Zeroizing<String>,
}

pub(crate) struct Forward {
    scope: Scope,
    /// One message or a whole album, as the person has seen it.
    rows: Vec<Message>,
    /// Nobody knows whether more of the album is above them.
    part: bool,
    /// A multi-selection must still mean the same complete albums at the
    /// recipient confirmation. Ordinary single/partial forwards keep their
    /// existing semantics and explicit partial warning.
    multi: Option<selection::adapter::FinalGuard>,
    targets: Targets,
    recipient: Option<Recipient>,
    /// Since the last step, which can be the first half of a double click.
    pause: question::Pause,
    silent: bool,
    hide: Hide,
    pending: Option<(u64, Arc<()>)>,
    /// It has a line in the other chat by now, and only the answer ends it.
    stored: bool,
    /// Why the last press has not worked. Only the person can try again.
    trouble: Option<String>,
}

/// A window which has closed before its answer.
pub(crate) struct Closed {
    /// None for a doubt which was there before, and which no answer ends.
    request: Option<u64>,
    /// `UNCERTAIN` in the notice is also about this one.
    doubt: bool,
    /// Why the program has closed it, if it was not the person.
    reason: Option<String>,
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

    pub(crate) fn source(&self) -> PeerId {
        self.rows[0].peer
    }

    fn id(&self) -> egui::Id {
        egui::Id::unique(("forward", self.scope, self.source(), self.rows[0].id.0))
    }

    /// Why nothing can go on with it. The reason is empty if the person sees it
    /// elsewhere, or has done it.
    fn ended(&self, m: &Model) -> Option<String> {
        let source = self.source();
        if self.scope != m.scope || m.shot.is_some() || !m.online() {
            return Some(String::new());
        }
        let group = m.dialog(source).and_then(|d| d.group.as_deref());
        if m.closed_sharing.contains(&source) || !super::markers::may_copy(source, group) {
            return Some(source_bar(SourceBar::Protected).into());
        }
        if !shot::ready(m, source) {
            return Some(String::new());
        }
        if let Some(guard) = &self.multi
            && !guard.current(m, &self.rows, self.pending.is_none())
        {
            return Some("Выбор или состав альбома изменился. Выберите сообщения заново.".into());
        }
        // The worker reads a confirmed message again, so it need not be here.
        let gone = |id| m.timelines.get(&source).is_some_and(|t| t.lacks(id));
        let row = |seen: &Message| match shot::loaded(m, source, seen.id) {
            Some((_, now)) if same(seen, now) => now.extra.bar(),
            None if self.pending.is_some() && !gone(seen.id) => None,
            _ => Some(SourceBar::Changed),
        };
        if let Some(bar) = self.rows.iter().find_map(row) {
            return Some(source_bar(bar).into());
        }
        let recipient = self.recipient.as_ref()?;
        targets::ended(m, recipient, &self.rows)
    }

    fn confirm(&mut self, m: &mut Model) {
        if self.pending.is_some() || self.ended(m).is_some() {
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
        self.pause = Default::default();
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
    // As in MawGram, an album goes as far as it is loaded.
    let mut rows = vec![row.clone()];
    let mut part = false;
    if let Some(t) = m.timelines.get(&peer).filter(|_| row.extra.album.is_some()) {
        let own = t.rows.iter().filter(|r| r.extra.album == row.extra.album);
        rows = own.cloned().collect();
        part = t.gap_beside(&rows);
    }
    for row in &rows {
        if let Some(waits) = m.waits_for(peer, row.id) {
            return m.not_yet(waits);
        }
        if let Some(bar) = row.extra.bar() {
            let which = options::which(&rows, row.id).unwrap_or_default();
            return m.warn(format!("{NOT_FORWARDED} {which} {}", source_bar(bar)));
        }
    }
    if !rows.iter().all(|row| row.peer == peer && goes(row)) {
        return;
    }
    m.forward = Some(Forward {
        scope: m.scope,
        rows,
        part,
        multi: None,
        targets: Default::default(),
        recipient: None,
        pause: Default::default(),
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

/// Both again, as soon as the notice speaks about another forward.
pub(crate) const EARLIER: &str =
    "Одна из прошлых пересылок не подтверждена. Перед повтором проверьте чат получателя.";
pub(crate) const EARLIER_WAITING: &str = "Одна из прошлых пересылок не подтверждена и ждёт над полем ввода в чате получателя. Перед повтором проверьте этот чат.";
/// Behind the time which Telegram wants. This one is no doubt.
pub(crate) const PAUSED: &str = "Пересылка ждёт над полем ввода в чате получателя.";

/// Why a question has gone which the person has not closed.
pub(crate) const CUT_OFF: &str = "Окно пересылки закрыто: нет соединения. Ничего не переслано.";
pub(crate) const CLOSED: &str = "Окно пересылки закрыто. Ничего не переслано.";

const NOT_FORWARDED: &str = "Ничего не переслано.";
const PART: &str = "Возможно, загружен не весь альбом. Уйдёт только то, что показано здесь.";
const MORE: &str =
    "Вместе с сообщением уйдёт и то, чего здесь не видно: кнопки, страница, картинка или файл.";
const PAID: &str = "Этот чат берёт плату за сообщения. Oblique не платит.";
const NO_VOICE: &str = "Получатель не принимает голосовые и видеосообщения.";

/// The window closes before the answer. The worker still gives it, unless the
/// connection ends with it.
pub(crate) fn cancel(m: &mut Model) {
    end(m, None);
}

/// Nobody can answer the question any more. That does not end what the person
/// has confirmed. Whether there was a question.
pub(crate) fn close(m: &mut Model) -> bool {
    m.forward.take_if(|f| f.pending.is_none()).is_some()
}

/// Nothing stops a stored forward any more, so its window stays.
pub(crate) fn revoke(m: &mut Model) {
    let ended = |f: &Forward| (!f.stored).then(|| f.ended(m))?;
    if let Some(reason) = m.forward.as_ref().and_then(ended) {
        end(m, (!reason.is_empty()).then_some(reason));
    }
}

fn end(m: &mut Model, reason: Option<String>) {
    let Some(mut f) = m.forward.take() else {
        return;
    };
    let Some((request, _)) = f.pending.take() else {
        if let Some(reason) = reason {
            m.warn(format!("{reason} {NOT_FORWARDED}"));
        }
        return;
    };
    let shown = m.notice.as_deref().unwrap_or_default();
    if !shown.contains(UNCERTAIN) && !shown.contains(EARLIER) {
        // The person has put the others away.
        for closed in &mut m.forwards_closed {
            closed.doubt = false;
        }
        m.forwards_closed.retain(|closed| closed.request.is_some());
    } else if !m.forwards_closed.iter().any(|closed| closed.doubt) {
        m.forwards_closed.push(Closed {
            request: None,
            doubt: true,
            reason: None,
        });
    }
    m.forwards_closed.push(Closed {
        request: Some(request),
        doubt: !f.stored,
        reason,
    });
    if f.stored {
        waiting(m);
    } else {
        m.reword(WAITING, EARLIER_WAITING);
        m.warn(UNCERTAIN);
    }
}

/// The last forward has a line which nobody has confirmed.
fn waiting(m: &mut Model) {
    m.reword(UNCERTAIN, EARLIER);
    m.reword(WAITING, EARLIER_WAITING);
    // That can have been about the same line, when its window was closed.
    if m.pending.iter().filter(|p| p.forward.is_some()).count() < 2 {
        m.drop_advice(EARLIER_WAITING);
    }
    m.warn(WAITING);
}

/// The lines have been told, and there is none. What became of the last one
/// was not heard here, because the profile was being locked.
pub(crate) fn unheard(m: &mut Model) {
    m.reword(EARLIER_WAITING, EARLIER);
    m.reword(WAITING, UNCERTAIN);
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
    let closed = |closed: &Closed| closed.request == Some(request);
    let closed = m.forwards_closed.iter().position(closed);
    let closed = closed.map(|index| m.forwards_closed.remove(index));
    if !waits && closed.is_none() {
        return;
    }
    if closed.as_ref().is_some_and(|closed| closed.doubt)
        && !m.forwards_closed.iter().any(|closed| closed.doubt)
    {
        m.drop_advice(UNCERTAIN);
        m.drop_advice(EARLIER);
    }
    // What is still in doubt is not about this one.
    m.reword(UNCERTAIN, EARLIER);
    m.reword(WAITING, EARLIER_WAITING);
    // The program has taken it back and knows why.
    if outcome == ForwardOutcome::NotSent(Failure::Stale.into())
        && let Some(reason) = closed.and_then(|closed| closed.reason)
    {
        return m.warn(format!("{reason} {NOT_FORWARDED}"));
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
        ForwardOutcome::Unknown | ForwardOutcome::Known => return waiting(m),
        ForwardOutcome::Waits(_) => {
            let text = trouble(outcome).unwrap_or_default();
            return m.warn(format!("{text} {PAUSED}"));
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
        f.pause = Default::default();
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
        TargetBar::Topics => "Чаты с темами пока не поддерживаются.",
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

/// What one frame begins with.
struct Frame {
    first: bool,
    ready: bool,
    veiled: bool,
    /// What the keys have asked for.
    chord: Click,
}

pub(super) fn show(ctx: &egui::Context, m: &mut Model, split: bool, p: Palette) {
    // The multi-select consent remains subject to raw root focus and privacy
    // through the recipient step, including an Escape consumed by a widget.
    if m.forward
        .as_ref()
        .is_some_and(|f| f.multi.is_some() && f.pending.is_none())
        && (!selection::root_input(ctx) || p.streamer.on())
    {
        return cancel(m);
    }
    revoke(m);
    let Some(f) = m.forward.as_mut() else { return };
    // Escape belongs to an input method as long as it composes.
    let composes = f.recipient.is_none() && f.targets.composes(ctx);
    let source = f.source();
    if !composes && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        return cancel(m);
    }
    if !ctx.input(active_window) || !split && m.secondary == Some(source) {
        close(m);
    }
    let Some(mut f) = m.forward.take() else {
        return;
    };
    // A hidden recipient cannot be checked, so it can be neither picked nor
    // confirmed. The number of a chat would give it away as well.
    let hidden = |peer| targets::hidden(m, peer, p.streamer);
    if f.pending.is_none() && f.recipient.as_ref().is_some_and(|r| hidden(r.peer)) {
        f.recipient = None;
        f.pause.again();
    }
    // The person answers what the last frame has shown.
    let ready = f.pause.ready;
    let first = f.pause.first(ctx);
    let group = m.dialog(source).and_then(|d| d.group.as_deref());
    let text = p.streamer.elsewhere(source, group).text;
    let veiled = f.rows.iter().any(|row| content::veiled(row, text, &p));
    let chords = crate::chat_keys::sends(ctx);
    let chord = match chords[..] {
        [] => Click::No,
        _ if !f.asks() || !ready || veiled => Click::No,
        [_] if !question::any_press(ctx) => Click::Own,
        _ => Click::Unclear,
    };
    let shown = (f.hide, f.silent);
    let mut reply = Reply::Waits;
    let dialog = question::dialog(ctx, f.id(), p, |ui| {
        if f.recipient.is_some() {
            let frame = Frame {
                first,
                ready,
                veiled,
                chord,
            };
            reply = question(ui, m, &mut f, &p, &frame);
            return;
        }
        ui.heading("Кому переслать?");
        ui.weak("Все загруженные чаты");
        f.recipient = f.targets.show(ui, m, &f.rows, p.streamer, composes, ready);
        if f.recipient.is_some() {
            f.targets.left();
            f.pause.again();
            ui.ctx().request_repaint();
        }
        let cancel = ui.add_enabled(f.pause.ready, egui::Button::new("Отмена"));
        if ready && question::click(&cancel, Control::Cancel) == Click::Own {
            reply = Reply::Cancels;
        }
    });
    // The window lies in front of the rest, also for a click which egui finds
    // beside it only at the end of the frame.
    let window = dialog.response.rect;
    let inside = |event: &egui::Event| match event {
        egui::Event::PointerButton { pos, .. } => window.contains(*pos),
        _ => false,
    };
    let beside = dialog.backdrop_response.clicked();
    if beside && ready && !ctx.input(|i| i.events.iter().any(inside)) {
        reply = Reply::Cancels;
    }
    match reply {
        Reply::Waits => (),
        Reply::Cancels => {
            m.forward = Some(f);
            return cancel(m);
        }
        Reply::Accepts => {
            if f.multi.is_some() && (!selection::root_input(ctx) || p.streamer.on()) {
                m.forward = Some(f);
                return cancel(m);
            }
            f.silent |= chords == [true];
            f.confirm(m);
            ctx.request_repaint();
        }
        // What goes is what the person has seen.
        Reply::Unclear => {
            (f.hide, f.silent) = shown;
            f.pause.again();
            ctx.request_repaint();
        }
    }
    m.forward = Some(f);
}

/// Everything which goes, where to, and the last choices.
fn question(ui: &mut egui::Ui, m: &Model, f: &mut Forward, p: &Palette, frame: &Frame) -> Reply {
    let Some(r) = &f.recipient else {
        return Reply::Waits;
    };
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
    let more = f.rows.iter().any(|row| row.extra.more);
    // Room for what stands below.
    let notes = [f.trouble.is_some(), more, f.part].map(|note| if note { 45. } else { 0. });
    let taken = 270. + notes.iter().sum::<f32>();
    egui::ScrollArea::vertical()
        .max_height((ui.ctx().content_rect().height() - taken).clamp(40., 350.))
        .show(ui, |ui| {
            for row in &f.rows {
                let text = if frame.veiled {
                    crate::streamer::HIDDEN.to_owned()
                } else {
                    content::found(row)
                };
                ui.add(egui::Label::new(text).wrap().selectable(false));
            }
        });
    if f.part {
        ui.weak(PART);
    }
    if more {
        ui.weak(MORE);
    }
    ui.separator();
    if f.pending.is_some() {
        ui.label("Проверяем права и пересылаем…");
        ui.weak("Закрытие окна не отзовёт уже отправленное.");
        let close = ui.add_enabled(f.pause.ready, egui::Button::new("Закрыть"));
        return match question::click(&close, Control::Accept) {
            Click::No => Reply::Waits,
            Click::Own => Reply::Cancels,
            Click::Unclear => Reply::Unclear,
        };
    }
    // They are the same ones whatever else the question says by now.
    let id = f.id();
    let own = |part: &str| egui::UiBuilder::new().scope_id(id.with(part));
    let boxes = ui.scope_builder(own("boxes"), |ui| {
        // The clicks before were meant for something else.
        if !f.pause.ready {
            ui.disable();
        }
        let click = options::show(ui, &f.rows, &mut f.hide);
        ui.weak(if f.hide == Hide::Nothing {
            "Telegram может показать имя автора и ссылку на его профиль."
        } else {
            "Имена отправителей будут скрыты."
        });
        click.and(question::tick(ui, &mut f.silent, "Без звука"))
    });
    if let Some(text) = &f.trouble {
        ui.colored_label(ui.visuals().error_fg_color, text);
    }
    // Nobody could tell what would go.
    if frame.veiled {
        ui.label("Сообщение скрыто. Чтобы переслать его, выключите режим стримера.");
    }
    let buttons = ui.scope_builder(own("buttons"), |ui| {
        let row = ui.horizontal_wrapped(|ui| {
            let button =
                |ui: &mut egui::Ui, word| ui.add_enabled(f.pause.ready, egui::Button::new(word));
            let back = question::click(&button(ui, "Назад"), Control::Accept);
            let cancel = ui.button("Отмена");
            if frame.first {
                cancel.request_focus();
            }
            let send = if frame.veiled {
                Click::No
            } else {
                question::accepts(&button(ui, "Переслать"))
            };
            // Nobody has seen it for long enough before.
            let cancel = match question::click(&cancel, Control::Cancel) {
                _ if !frame.ready => Click::No,
                click => click,
            };
            (back, cancel, send)
        });
        row.inner
    });
    let (back, cancel, send) = buttons.inner;
    let send = send.and(frame.chord);
    match boxes.inner.and(back).and(send) {
        _ if cancel == Click::Own => return Reply::Cancels,
        click if click.and(cancel) == Click::Unclear => return Reply::Unclear,
        _ if send == Click::Own => return Reply::Accepts,
        _ => (),
    }
    if back == Click::Own {
        (f.recipient, f.trouble) = (None, None);
        f.pause.again();
    }
    Reply::Waits
}

/// A forward after the question and its answer. The worker has the command.
#[cfg(test)]
pub(crate) fn confirmed(m: &mut Model, id: i32, to: PeerId) -> (u64, std::sync::Weak<()>) {
    begin(m, PeerId(1), MessageId(id));
    let mut f = m.forward.take().unwrap();
    f.recipient = Some(Recipient {
        peer: to,
        title: Zeroizing::new(m.dialog(to).unwrap().title.clone()),
    });
    f.confirm(m);
    m.forward = Some(f);
    let Some(oblique_telegram::Command::Forward {
        request,
        ref ticket,
        ..
    }) = m.commands.pop()
    else {
        panic!("no request")
    };
    (request, ticket.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::fixture;
    use oblique_telegram::{AccountId, Auth, Command, Event};

    fn sent() -> (Model, u64, std::sync::Weak<()>) {
        let (mut m, _) = picked();
        // The stand has a text of its own.
        #[cfg(feature = "lab")]
        {
            m.offline_fixture = false;
        }
        let (request, ticket) = confirmed(&mut m, 6, PeerId(2));
        (m, request, ticket)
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

        type Change = fn(&mut Message);
        // The person has pressed on another one, so they read which one it is.
        let cases: [(Change, &str); 2] = [
            (
                |row| row.extra.protected = row.id.0 == 7,
                "Мешает фотография, 3 из 3. Из этого чата пересылать запрещено.",
            ),
            (
                |row| (row.extra.protected, row.extra.expires) = (false, Some(9)),
                "Мешает фотография, 1 из 3. Сообщения с таймером удаления не пересылаются.",
            ),
        ];
        for (change, reason) in cases {
            album(&mut m, change);
            m.notice = None;
            begin(&mut m, PeerId(1), MessageId(6));
            assert!(m.forward.is_none());
            assert_eq!(notice(&m), format!("{NOT_FORWARDED} {reason}"));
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
    fn an_album_at_the_edge_of_what_is_loaded_may_have_more_parts() {
        for (above, end, part) in [
            (true, false, false),
            (false, false, true),
            (false, true, false),
        ] {
            let (mut m, _) = picked();
            album(&mut m, |_| ());
            let t = m.timelines.get_mut(&PeerId(1)).unwrap();
            t.end = end;
            if !above {
                t.rows.drain(..4);
            }
            begin(&mut m, PeerId(1), MessageId(6));
            let f = m.forward.as_ref().unwrap();
            assert_eq!((f.rows.len(), f.part), (3, part));
            // A single message is always whole.
            m.forward = None;
            m.timelines.get_mut(&PeerId(1)).unwrap().rows[0].extra.album = None;
            let first = m.timelines[&PeerId(1)].rows[0].id;
            begin(&mut m, PeerId(1), first);
            assert!(!m.forward.unwrap().part);
        }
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
    fn a_failure_after_the_break_keeps_the_receipt_warning() {
        for held in [true, false] {
            let (mut m, mut f) = picked();
            f.confirm(&mut m);
            m.forward = Some(f);
            m.ingest(
                m.scope,
                if held {
                    Event::Repairing
                } else {
                    Event::Auth(Auth::Offline)
                },
            );
            m.fail("Сбой.");
            assert!(m.forward.is_none());
            assert_eq!(m.notice.unwrap(), format!("Сбой. {UNCERTAIN}"));
        }
    }

    #[test]
    fn a_break_says_that_it_has_closed_the_window() {
        type News = fn() -> Event;
        let events: [(News, &str); 3] = [
            (|| Event::Repairing, CUT_OFF),
            (|| Event::Auth(Auth::Offline), CUT_OFF),
            // The person sees that nobody is signed in.
            (|| Event::Auth(Auth::Login), ""),
        ];
        for (event, text) in events {
            for asks in [false, true] {
                let (mut m, mut f) = picked();
                f.recipient.take_if(|_| !asks);
                m.forward = Some(f);
                m.ingest(m.scope, event());
                assert!(m.forward.is_none() && m.commands.is_empty());
                assert_eq!(notice(&m), text);
                if !text.is_empty() {
                    m.ingest(m.scope, Event::Failed(Failure::Offline));
                    assert!(m.error && notice(&m) == text);
                }
            }
        }
    }

    #[test]
    fn the_failure_of_something_else_ends_nothing() {
        for failed in [Event::Failed, Event::ActionFailed] {
            let failure = crate::errors::network(Failure::Timeout);
            let (mut m, f) = picked();
            m.forward = Some(f);
            m.ingest(m.scope, failed(Failure::Timeout));
            revoke(&mut m);
            assert!(m.forward.as_ref().is_some_and(|f| f.asks()));
            assert_eq!(notice(&m), failure);

            let (mut m, _, ticket) = sent();
            m.ingest(m.scope, failed(Failure::Timeout));
            revoke(&mut m);
            assert!(m.forward.is_some() && ticket.strong_count() == 1);
            assert_eq!(notice(&m), failure);
            // The worker is lost.
            m.ingest(m.scope, Event::Auth(Auth::Offline));
            m.ingest(m.scope, failed(Failure::Stopped));
            assert!(m.forward.is_none() && ticket.strong_count() == 0);
            assert!(notice(&m).contains(UNCERTAIN));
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
            // The window has waited for another press.
            let waited = outcome != ForwardOutcome::Unknown;
            let notice = if waited { CUT_OFF } else { &notice };
            assert_eq!(m.notice.as_deref(), Some(notice));
            told(
                &mut m,
                request,
                ForwardOutcome::NotSent(ForwardStop::Failed(Failure::Timeout)),
            );
            assert_eq!(m.notice.as_deref(), Some(notice));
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
                let own = outcome == ForwardOutcome::NotSent(Failure::Stale.into());
                let notice = if case == 3 && own {
                    // The person had no part in it.
                    "Сообщение изменилось или удалено. Ничего не переслано."
                } else {
                    notice
                };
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
    fn writes(m: &mut Model, request: u64, line: i64) {
        let event = Event::ForwardPending {
            request: Some(request),
            peer: PeerId(2),
            random_id: line,
            left: 1,
            options: Default::default(),
        };
        m.ingest(m.scope, event);
    }

    /// What the worker tells about a stored one, in its order.
    fn answers(m: &mut Model, request: u64, line: i64, outcome: ForwardOutcome) {
        let left = (outcome == ForwardOutcome::Sent).then_some(0);
        let event = match outcome {
            ForwardOutcome::Refused(_) | ForwardOutcome::NotSent(_) => Event::Aborted(line),
            _ => Event::ForwardLine {
                random_id: line,
                left,
                outcome,
            },
        };
        m.ingest(m.scope, event);
        told(m, request, outcome);
    }

    #[test]
    fn only_the_answer_ends_a_forward_which_is_on_its_way() {
        for stored in [false, true] {
            let (mut m, request, ticket) = sent();
            writes(&mut m, if stored { request } else { request + 1 }, 77);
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
            writes(&mut m, request, 77);
            cancel(&mut m);
            assert!(m.error && m.notice.as_deref() == Some(WAITING));
            answers(&mut m, request, 77, outcome);
            assert_eq!(m.notice.as_deref(), Some(notice));
        }
        // An open window would invite to send it a second time.
        for outcome in [Unknown, Known, Waits(30)] {
            let (mut m, request, _) = sent();
            writes(&mut m, request, 77);
            answers(&mut m, request, 77, outcome);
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
        writes(&mut m, request, 77);
        answers(&mut m, request, 77, Refused(ForwardRefusal::Other));
        assert!(m.pending.is_empty() && !m.forward.as_ref().unwrap().stored);
        // The message is gone, and so is the window now.
        m.primary = None;
        revoke(&mut m);
        assert!(m.forward.is_none());
    }

    const STALE: ForwardOutcome = ForwardOutcome::NotSent(ForwardStop::Failed(Failure::Stale));
    const TAKEN_BACK: &str = "Ничего не переслано. Пересылка отменена до отправки.";

    fn notice(m: &Model) -> &str {
        m.notice.as_deref().unwrap_or_default()
    }

    #[test]
    fn a_late_answer_settles_only_its_own_doubt() {
        for (outcome, own) in [(ForwardOutcome::Sent, "Переслано."), (STALE, TAKEN_BACK)] {
            // Nobody will ever tell the result of an earlier forward.
            let (mut m, request, _) = sent();
            m.warn(UNCERTAIN);
            cancel(&mut m);
            assert_eq!(notice(&m), UNCERTAIN);
            told(&mut m, request, outcome);
            assert!(m.error && notice(&m) == format!("{own} {EARLIER}"));

            // Two windows were closed one after the other.
            let (mut m, first, _) = sent();
            cancel(&mut m);
            let (second, _) = confirmed(&mut m, 5, PeerId(2));
            cancel(&mut m);
            told(&mut m, first, STALE);
            assert_eq!(notice(&m), format!("{TAKEN_BACK} {EARLIER}"));
            told(&mut m, second, outcome);
            assert_eq!(notice(&m), own);

            // The second one has got as far as its line.
            let (mut m, first, _) = sent();
            cancel(&mut m);
            let (second, _) = confirmed(&mut m, 5, PeerId(2));
            writes(&mut m, second, 71);
            cancel(&mut m);
            assert_eq!(notice(&m), format!("{WAITING} {EARLIER}"));
            told(&mut m, first, outcome);
            assert_eq!(notice(&m), format!("{own} {EARLIER_WAITING}"));

            // The person has read about the first one and put that away.
            let (mut m, _, _) = sent();
            cancel(&mut m);
            m.notice = None;
            let (second, _) = confirmed(&mut m, 5, PeerId(2));
            cancel(&mut m);
            told(&mut m, second, outcome);
            assert_eq!(notice(&m), own);
        }
    }

    #[test]
    fn another_forward_does_not_settle_the_one_which_waits() {
        use ForwardOutcome::{Refused, Sent, Unknown};
        let refused = Refused(ForwardRefusal::Other);
        let refusal = "Ничего не переслано. Telegram отклонил пересылку.";
        for (outcome, own) in [
            (Sent, "Переслано."),
            (STALE, TAKEN_BACK),
            (refused, refusal),
        ] {
            for (closes, stored) in [(false, false), (true, false), (true, true)] {
                let (mut m, first, _) = sent();
                writes(&mut m, first, 70);
                answers(&mut m, first, 70, Unknown);
                assert_eq!(notice(&m), WAITING);
                let (second, _) = confirmed(&mut m, 5, PeerId(2));
                if stored {
                    writes(&mut m, second, 71);
                }
                if closes {
                    cancel(&mut m);
                    // Two doubts, and nobody takes them for one.
                    let text = if stored { WAITING } else { UNCERTAIN };
                    assert_eq!(notice(&m), format!("{text} {EARLIER_WAITING}"));
                }
                if stored {
                    answers(&mut m, second, 71, outcome);
                } else {
                    told(&mut m, second, outcome);
                }
                assert_eq!(notice(&m), format!("{own} {EARLIER_WAITING}"));
                // The first one arrives after all.
                let arrived = Event::ForwardLine {
                    random_id: 70,
                    left: Some(0),
                    outcome: Sent,
                };
                m.ingest(m.scope, arrived);
                assert_eq!(notice(&m), own);
            }
        }
    }

    #[test]
    fn a_question_says_why_it_goes_and_so_does_a_withdrawn_forward() {
        type Change = fn(&mut Model);
        fn friend(m: &mut Model) -> &mut oblique_telegram::Dialog {
            m.dialogs.iter_mut().find(|d| d.peer == PeerId(2)).unwrap()
        }
        fn row(m: &mut Model) -> &mut Message {
            &mut m.timelines.get_mut(&PeerId(1)).unwrap().rows[5]
        }
        let cases: [(Change, &str); 6] = [
            (
                |m| row(m).extra.mark += 1,
                "Сообщение изменилось или удалено.",
            ),
            (
                |m| row(m).extra.protected = true,
                "Из этого чата пересылать запрещено.",
            ),
            (
                |m| m.closed_sharing.extend([PeerId(1)]),
                "Из этого чата пересылать запрещено.",
            ),
            (|m| friend(m).title.push('!'), "Чат получателя изменился."),
            (
                |m| m.dialogs.retain(|d| d.peer != PeerId(2)),
                "Чат получателя изменился.",
            ),
            // The person sees or does this.
            (|m| m.primary = None, ""),
        ];
        for (change, reason) in cases {
            let told_now = format!("{reason} {NOT_FORWARDED}");
            let (mut m, f) = picked();
            m.forward = Some(f);
            change(&mut m);
            revoke(&mut m);
            assert!(m.forward.is_none() && m.commands.is_empty());
            let expected = if reason.is_empty() { "" } else { &told_now };
            assert_eq!(notice(&m), expected);

            let (mut m, request, ticket) = sent();
            change(&mut m);
            revoke(&mut m);
            assert!(m.forward.is_none() && ticket.strong_count() == 0);
            // The worker can have been faster.
            assert_eq!(notice(&m), UNCERTAIN);
            told(&mut m, request, STALE);
            let expected = if reason.is_empty() {
                TAKEN_BACK
            } else {
                &told_now
            };
            assert_eq!(notice(&m), expected);
        }
    }
}

#[cfg(test)]
mod interaction;
