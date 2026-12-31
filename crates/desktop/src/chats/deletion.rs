// SPDX-License-Identifier: GPL-3.0-or-later
//! The question before one message is deleted (OB-DELETE-BOTH-01). MawGram
//! 005e8da8, boxes/delete_messages_box.cpp. Telegram first says who can lose
//! it. One answer belongs to one message of one connection and is used once.
use super::question::{Click, Pause, Reply, Sent, buttons, dialog, name, tick, waiting};
use super::{content, global_search::privacy_lost};
use crate::{
    errors::network,
    model::{Model, short_line},
    streamer::Hide,
    theme::Palette,
};
use eframe::egui::{Context, Id, Key};
#[cfg(feature = "lab")]
use oblique_telegram::Event;
use oblique_telegram::{
    Command, Deletion as Outcome, DeletionOffer, Document, Failure, GroupAction, GroupInfo,
    GroupKind, GroupRole, Kind, Message, MessageId, PeerId, PhotoId, Reach, Scope,
};
use std::sync::Arc;
use zeroize::Zeroizing;

pub(crate) const UNKNOWN: &str =
    "Неизвестно, удалилось ли сообщение. Проверьте чат, прежде чем повторять.";
pub(crate) const COPY_LEFT: &str =
    "Сообщение удалено у вас. На другой стороне могла остаться его копия.";
pub(crate) const NOT_DELETED: &str = "Сообщение не удалено.";
const GONE: &str = "Сообщение уже удалено.";
const REFUSED: &str = "У вас нет права удалить это сообщение.";
const UNPAID: &str = "Если удалить эту публикацию сейчас, оплата за неё не придёт. \
                      Это можно сделать в другом клиенте Telegram.";
const CHANGED: &str = "Сообщение не удалено: пока вопрос был открыт, условия изменились. \
                       Откройте его ещё раз.";
/// Said to whoever wants another account or the import before the answer.
pub(crate) const WAIT: &str = "Сначала дождитесь ответа об удалении сообщения.";
/// The menu says it while another deletion has no answer yet.
pub(super) const BUSY: &str = "Дождитесь ответа о предыдущем удалении.";
const HIDDEN: &str = "Чтобы подтвердить, выключите режим стримера.";

enum State {
    Checking {
        request: u64,
        /// Dropping it stops a check which has not been sent yet.
        _ticket: Arc<()>,
        pause: Pause,
    },
    Asking {
        request: u64,
        offer: DeletionOffer,
        others: bool,
        pause: Pause,
    },
    Sent(Sent),
}

pub(crate) struct Deletion {
    scope: Scope,
    peer: PeerId,
    id: MessageId,
    /// What the person has seen when the question was opened.
    text: Zeroizing<String>,
    kind: Kind,
    edited: bool,
    picture: Option<PhotoId>,
    document: Option<Document>,
    /// Whether the messages of others could be deleted for everyone.
    admin: bool,
    state: State,
}

impl Deletion {
    /// The message is still the one which the question shows.
    fn current(&self, m: &Model) -> bool {
        self.scope == m.scope
            && m.online()
            && m.is_open(self.peer)
            && m.confirmed(self.peer, self.id)
            && row(m, self.peer, self.id).is_some_and(|row| {
                self.shows(row)
                    && (!self.admin || admin(m, self.peer))
                    && Rights::of(m, self.peer).cover(row)
            })
    }

    /// The person would see the same in it as when the question was opened.
    fn shows(&self, row: &Message) -> bool {
        let file = match (&row.document, &self.document) {
            // A reaction can already give it another revision.
            (Some(now), Some(then)) => now.same_file(then),
            (now, then) => now.is_none() && then.is_none(),
        };
        row.text == *self.text
            && row.extra.kind == self.kind
            && row.edited == self.edited
            && picture(row) == self.picture
            && file
    }

    fn sent(&self) -> Option<u64> {
        match &self.state {
            State::Sent(sent) => Some(sent.request),
            _ => None,
        }
    }

    /// Whether the request is waiting for its answer.
    pub(crate) fn busy(&self) -> bool {
        self.sent().is_some()
    }

    pub(crate) fn visible(&self) -> bool {
        !matches!(&self.state, State::Sent(sent) if sent.hidden)
    }
}

fn picture(row: &Message) -> Option<PhotoId> {
    row.extra.picture.as_ref().map(|picture| picture.id())
}

fn admin(m: &Model, peer: PeerId) -> bool {
    let group = m.dialog(peer).and_then(|d| d.group.as_deref());
    matches!(group, Some(GroupInfo::Active(group)) if group.role == Some(GroupRole::Owner)
        || group.admin.contains(&GroupAction::DeleteMessages))
}

fn row(m: &Model, peer: PeerId, id: MessageId) -> Option<&Message> {
    let rows = &m.timelines.get(&peer)?.rows;
    let at = rows.binary_search_by_key(&id.0, |row| row.id.0).ok()?;
    Some(&rows[at])
}

/// Which messages of a chat can be deleted, from what is known without a
/// request. Only a hint for the menu: the worker asks Telegram and decides.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Rights {
    Nothing,
    Own,
    All,
}

impl Rights {
    pub(super) fn of(m: &Model, peer: PeerId) -> Self {
        let channel = peer.0 <= -1_000_000_000_000;
        match m.dialog(peer).map(|d| d.group.as_deref()) {
            Some(Some(GroupInfo::Active(group))) if group.kind != GroupKind::Community => {
                let owner = group.role == Some(GroupRole::Owner);
                let may = |action| owner || group.admin.contains(&action);
                if !channel || may(GroupAction::DeleteMessages) {
                    Self::All
                } else if group.kind != GroupKind::Broadcast || may(GroupAction::PostMessages) {
                    Self::Own
                } else {
                    Self::Nothing
                }
            }
            // The history of an ordinary group stays after its end.
            Some(None | Some(GroupInfo::Left | GroupInfo::Inactive | GroupInfo::Migrated))
                if !channel =>
            {
                Self::All
            }
            _ => Self::Nothing,
        }
    }

    pub(super) fn cover(self, row: &Message) -> bool {
        // The first line of a chat is the one which has created it.
        row.id.0 > 1
            && match self {
                Self::Nothing => false,
                Self::Own => row.outgoing && !content::service(row),
                Self::All => true,
            }
    }
}

/// Asks Telegram who can lose the message. Nothing is deleted yet.
pub(crate) fn ask(m: &mut Model, peer: PeerId, id: MessageId) {
    let (request, ticket) = (m.next_edit_request(), Arc::new(()));
    let Some(row) = row(m, peer, id) else { return };
    let check = Command::CheckDeletion {
        request,
        peer,
        ids: [id].into(),
        ticket: Arc::downgrade(&ticket),
    };
    let deletion = Deletion {
        scope: m.scope,
        peer,
        id,
        text: Zeroizing::new(row.text.clone()),
        kind: row.extra.kind.clone(),
        edited: row.edited,
        picture: picture(row),
        document: row.document.clone(),
        admin: admin(m, peer),
        state: State::Checking {
            request,
            _ticket: ticket,
            pause: Pause::default(),
        },
    };
    // The menu was drawn before this click changed anything.
    if m.deletion.is_some() || !deletion.current(m) {
        return;
    }
    // What was said about an earlier attempt does not answer this one.
    for text in [NOT_DELETED, CHANGED, GONE, REFUSED, UNPAID] {
        m.drop_notice(text);
    }
    m.drop_notice(&network(Failure::Changed));
    m.commands.push(check);
    m.deletion = Some(deletion);
}

/// The confirmed deletion of a message and its ticket.
#[cfg(all(test, feature = "lab"))]
pub(crate) fn confirmed(m: &mut Model, peer: PeerId, id: MessageId) -> (u64, std::sync::Weak<()>) {
    ask(m, peer, id);
    let Some(Command::CheckDeletion { request, .. }) = m.commands.pop() else {
        panic!("nothing to ask")
    };
    let offer = DeletionOffer {
        total: 1,
        album: false,
        reach: Reach::Everyone,
    };
    offered(m, request, peer, Ok(offer));
    accept(m);
    let Some(Command::DeleteMessages { ref ticket, .. }) = m.commands.pop() else {
        panic!("no request")
    };
    (request, ticket.clone())
}

/// Telegram has said who can lose the message, or why nobody can.
pub(crate) fn offered(
    m: &mut Model,
    request: u64,
    peer: PeerId,
    result: Result<DeletionOffer, Failure>,
) {
    let own = |d: &mut Deletion| {
        d.peer == peer && matches!(d.state, State::Checking { request: id, .. } if id == request)
    };
    // The answer to a question which was closed means nothing now.
    let Some(d) = m.deletion.take_if(own) else {
        return;
    };
    let offer = match result {
        Ok(offer) => offer,
        Err(Failure::Changed) => return m.warn(network(Failure::Changed)),
        // The text of a timeout advises checking the result of a write.
        Err(Failure::Timeout) => return refused(m, network(Failure::Slow)),
        Err(error) => return refused(m, network(error)),
    };
    let others = match offer.reach {
        Reach::Refused => return m.warn(REFUSED),
        Reach::Unpaid => return m.warn(UNPAID),
        Reach::Choice { others, .. } => others > 0,
        Reach::Everyone | Reach::Saved => false,
    };
    m.deletion = Some(Deletion {
        state: State::Asking {
            request,
            offer,
            others,
            pause: Pause::default(),
        },
        ..d
    });
}

fn refused(m: &mut Model, reason: impl std::fmt::Display) {
    m.warn(format!("{NOT_DELETED} {reason}"));
}

fn accept(m: &mut Model) {
    let Some(d) = m.deletion.take() else { return };
    let State::Asking {
        request, others, ..
    } = d.state
    else {
        return;
    };
    m.drop_notice(COPY_LEFT);
    // This message is about to have an answer of its own.
    settle(m, |_, peer, id| (peer, id) == (d.peer, d.id));
    let ticket = Arc::new(());
    m.commands.push(Command::DeleteMessages {
        request,
        peer: d.peer,
        others,
        ticket: Arc::downgrade(&ticket),
    });
    m.deletion = Some(Deletion {
        state: State::Sent(Sent::new(request, ticket)),
        ..d
    });
}

/// The message itself leaves the chat with an event of its own.
pub(crate) fn finished(
    m: &mut Model,
    request: u64,
    peer: PeerId,
    result: Result<Outcome, Failure>,
) {
    let own = |d: &mut Deletion| d.peer == peer && d.sent() == Some(request);
    // An answer from an earlier connection means nothing now.
    let Some(d) = m.deletion.take_if(own) else {
        return;
    };
    use Failure::*;
    match result {
        Ok(Outcome { left: 1.., .. }) => refused(m, "Оно осталось в чате."),
        Ok(outcome) if outcome.others_unknown => m.warn(COPY_LEFT),
        Ok(_) => (),
        Err(Stale) => refused(m, "Запрос отменён до отправки."),
        Err(Changed) => m.warn(CHANGED),
        Err(
            error @ (Denied | FloodWait(_) | Busy | Stopped | UnknownPeer | Input | Unsupported),
        ) => refused(m, network(error)),
        // Everything else can also happen after Telegram has done it.
        Err(_) => doubt(m, &d),
    }
}

fn doubt(m: &mut Model, d: &Deletion) {
    settle(m, |_, _, _| false);
    m.deletion_doubts.push(Some((d.peer, d.id)));
    m.warn(UNKNOWN);
}

/// The advice goes with the last message which it is about.
fn settle(m: &mut Model, known: impl Fn(&Model, PeerId, MessageId) -> bool) {
    if m.deletion_doubts.is_empty() {
        return;
    }
    let mut doubts = std::mem::take(&mut m.deletion_doubts);
    // The person can have closed it.
    if m.notice.as_deref().is_some_and(|s| s.contains(UNKNOWN)) {
        doubts.retain(|doubt| doubt.is_none_or(|(peer, id)| !known(m, peer, id)));
        if doubts.is_empty() {
            m.drop_advice(UNKNOWN);
        }
        m.deletion_doubts = doubts;
    }
}

/// Nobody knows the message after a lock, because its number is not kept.
pub(super) fn recalled(m: &mut Model) {
    m.deletion_doubts = vec![None];
    settle(m, |_, _, _| false);
}

pub(super) fn close(m: &mut Model) {
    if m.deletion.as_ref().is_some_and(|d| !d.busy()) {
        m.deletion = None;
    }
}

pub(super) fn withdraw(m: &mut Model) {
    close(m);
    if let Some(d) = &mut m.deletion
        && let State::Sent(sent) = &mut d.state
    {
        sent.withdraw();
    }
}

pub(super) fn cancel(m: &mut Model) {
    let Some(d) = m.deletion.take() else { return };
    let Some(request) = d.sent() else { return };
    let queued =
        |c: &Command| matches!(c, Command::DeleteMessages { request: id, .. } if *id == request);
    if !m.commands.iter().any(queued) {
        doubt(m, &d);
    }
}

pub(super) fn revoke(m: &mut Model) {
    let gone = |m: &Model, peer, id| m.timelines.get(&peer).is_some_and(|t| t.lacks(id));
    settle(m, gone);
    let stale = |d: &&Deletion| !d.busy() && !d.current(m);
    if let Some(d) = m.deletion.as_ref().filter(stale) {
        let gone = gone(m, d.peer, d.id);
        // Nothing on the screen would explain why the question never came.
        let checked = matches!(d.state, State::Checking { .. });
        let changed = checked && row(m, d.peer, d.id).is_some_and(|row| !d.shows(row));
        m.deletion = None;
        if gone {
            m.say(GONE);
        } else if changed {
            m.warn(network(Failure::Changed));
        }
    }
}

/// The words beside the box, if there is a choice.
fn choice(peer: PeerId, offer: DeletionOffer) -> Option<&'static str> {
    match offer.reach {
        Reach::Choice { others: 1.., .. } if peer.0 > 0 => Some("Также удалить у собеседника"),
        Reach::Choice { others: 1.., .. } => Some("Удалить у всех участников"),
        _ => None,
    }
}

fn consequences(
    peer: PeerId,
    offer: DeletionOffer,
    others: bool,
    broadcast: bool,
    own: bool,
) -> &'static str {
    match offer.reach {
        Reach::Choice { bot: true, .. } if !own => "Исчезнет только из вашей истории.",
        Reach::Choice { bot: true, .. } => "Исчезнет из вашей истории. Бот его уже получил.",
        Reach::Choice { .. } if peer.0 > 0 && others => "Исчезнет у вас и у собеседника.",
        Reach::Choice { .. } if peer.0 > 0 => {
            "Исчезнет из вашей истории на всех устройствах. У собеседника останется."
        }
        Reach::Choice { .. } if others => "Исчезнет у вас и у остальных участников.",
        Reach::Choice { .. } => "Исчезнет только у вас. У остальных участников останется.",
        Reach::Saved => "Исчезнет из «Избранного» на всех устройствах. Другой копии может не быть.",
        Reach::Everyone if broadcast => "Исчезнет у всех подписчиков канала.",
        Reach::Everyone => "Исчезнет у всех участников чата.",
        // Neither of them ever becomes a question.
        Reach::Unpaid => UNPAID,
        Reach::Refused => REFUSED,
    }
}

pub(crate) fn show(ctx: &Context, m: &mut Model, p: Palette) {
    revoke(m);
    if privacy_lost(ctx) {
        close(m);
    }
    let Some(mut d) = m.deletion.take_if(|d| d.visible()) else {
        return;
    };
    let chat = m.dialog(d.peer);
    let group = chat.and_then(|d| d.group.as_deref());
    let broadcast =
        matches!(group, Some(GroupInfo::Active(group)) if group.kind == GroupKind::Broadcast);
    let hide = p.streamer.elsewhere(d.peer, group);
    let title = chat.map_or("", |d| &d.title);
    let row = row(m, d.peer, d.id);
    let hide = Hide {
        text: row.is_none_or(|row| content::veiled(row, hide.text, &p)),
        ..hide
    };
    let shown = row.map(|row| short_line(&row.preview(), 128));
    let own = row.is_some_and(|row| row.outgoing);
    let (mut first, mut ready) = (false, true);
    if let State::Checking { pause, .. } | State::Asking { pause, .. } = &mut d.state {
        first = pause.first(ctx);
        ready = pause.ready;
    }
    let mut reply = Reply::Waits;
    let id = Id::unique(("message-deletion", d.scope, d.peer, d.id));
    let dialog = dialog(ctx, id, p, |ui| {
        ui.heading(if d.busy() {
            "Удаляем…"
        } else {
            "Удалить сообщение?"
        });
        name(ui, d.scope, title, hide);
        if d.busy() {
            if waiting(ui) {
                reply = Reply::Cancels;
            }
            return;
        }
        ui.label(hide.text(&shown.unwrap_or_default()));
        ui.separator();
        // Nobody could tell which message it would be.
        let hidden = hide.name || hide.text;
        let mut ticked = Click::No;
        let asking = if let State::Asking { offer, others, .. } = &mut d.state {
            if let Some(label) = choice(d.peer, *offer) {
                ticked = tick(ui, others, label);
            }
            ui.label(consequences(d.peer, *offer, *others, broadcast, own));
            if offer.album {
                ui.label("Остальные сообщения альбома останутся.");
            }
            ui.label("Отменить удаление нельзя.");
            if hidden {
                ui.label(HIDDEN);
            }
            true
        } else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Проверяем, у кого его можно удалить…");
            });
            false
        };
        let accept = (asking && !hidden).then_some(("Удалить", ready));
        reply = buttons(ui, id, p, first, accept);
        match (ticked, reply) {
            (_, Reply::Cancels) | (Click::No, _) | (Click::Own, Reply::Waits) => (),
            // Nobody can say which of the two came first.
            _ => {
                if let State::Asking { others, .. } = &mut d.state {
                    *others = false;
                }
                reply = Reply::Unclear;
            }
        }
    });
    let escape = ctx.input(|i| i.key_pressed(Key::Escape));
    match &mut d.state {
        State::Sent(sent) => sent.hidden = reply == Reply::Cancels || dialog.should_close(),
        // The same early click may land outside of the question.
        _ if reply == Reply::Cancels || dialog.should_close() && (ready || escape) => return,
        State::Checking { pause, .. } | State::Asking { pause, .. } => {
            if reply == Reply::Unclear {
                pause.again();
            }
        }
    }
    m.deletion = Some(d);
    if reply == Reply::Accepts {
        accept(m);
        ctx.request_repaint();
    }
}

/// What the stand answers instead of Telegram.
#[cfg(feature = "lab")]
pub(crate) fn stand(m: &mut Model, command: &Command) {
    let answer = match *command {
        Command::CheckDeletion {
            request,
            peer,
            ref ids,
            ref ticket,
        } => {
            let own = row(m, peer, ids[0]).is_some_and(|row| row.outgoing);
            let reach = match m.dialog(peer).and_then(|d| d.group.as_deref()) {
                None if m.saved_messages(peer) == Some(true) => Reach::Saved,
                None => Reach::Choice {
                    others: 1,
                    bot: false,
                },
                Some(_) if peer.0 <= -1_000_000_000_000 => Reach::Everyone,
                Some(_) => Reach::Choice {
                    others: own.into(),
                    bot: false,
                },
            };
            let offer = DeletionOffer {
                total: 1,
                album: false,
                reach,
            };
            let result = match ticket.strong_count() {
                0 => Err(Failure::Stale),
                _ => Ok(offer),
            };
            Event::DeletionOffer {
                request,
                peer,
                result,
            }
        }
        Command::DeleteMessages {
            request,
            peer,
            ref ticket,
            ..
        } => {
            let id = m.deletion.as_ref().map(|d| d.id);
            let result = match id.filter(|_| ticket.strong_count() > 0) {
                Some(id) => {
                    let gone = Event::Deleted {
                        peer: Some(peer),
                        ids: vec![id],
                    };
                    m.ingest(m.scope, gone);
                    Ok(Outcome {
                        gone: 1,
                        left: 0,
                        others_unknown: false,
                    })
                }
                None => Err(Failure::Stale),
            };
            Event::MessagesDeleted {
                request,
                peer,
                result,
            }
        }
        _ => return,
    };
    m.ingest(m.scope, answer);
}

#[cfg(test)]
mod tests;
