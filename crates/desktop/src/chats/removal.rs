// SPDX-License-Identifier: GPL-3.0-or-later
//! The question before a chat is left or deleted (OB-CHAT-MENU-01). MawGram
//! 005e8da8, boxes/moderate_messages_box.cpp. One answer belongs to one chat of
//! one connection and is used once. Nothing is ever repeated by itself.
use super::active_window;
use crate::{model::Model, theme::Palette};
use eframe::egui::{self, Button, Context, Id, Key, PointerButton, Response, RichText};
use oblique_telegram::{
    Auth, ChatRemoval, Command, Dialog, Failure, GroupInfo, GroupKind, GroupRole, PeerId, Scope,
};
use std::sync::Arc;
use zeroize::Zeroizing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Person,
    /// An ordinary group. The account keeps its history after leaving.
    Group,
    Supergroup,
    Channel,
}

impl Kind {
    pub(super) fn item(self) -> &'static str {
        match self {
            Self::Person => "Удалить чат…",
            Self::Group | Self::Supergroup => "Выйти из группы…",
            Self::Channel => "Выйти из канала…",
        }
    }

    pub(super) fn working(self) -> &'static str {
        match self {
            Self::Person => "Удаляем чат…",
            Self::Group | Self::Supergroup => "Выходим из группы…",
            Self::Channel => "Выходим из канала…",
        }
    }

    fn question(self) -> &'static str {
        match self {
            Self::Person => "Удалить чат у себя?",
            Self::Group | Self::Supergroup => "Выйти из группы?",
            Self::Channel => "Выйти из канала?",
        }
    }

    fn consequences(self) -> &'static str {
        match self {
            Self::Person => {
                "Вся переписка удалится из вашего аккаунта на всех устройствах. \
                 Вернуть её нельзя. На другой стороне она останется, и вам смогут \
                 написать снова."
            }
            Self::Group => {
                "Новые сообщения группы перестанут приходить. Прежняя переписка \
                 останется в списке чатов."
            }
            Self::Supergroup => {
                "Группа исчезнет из списка чатов на всех устройствах. В закрытую \
                 группу нельзя вернуться без приглашения."
            }
            Self::Channel => {
                "Канал исчезнет из списка чатов на всех устройствах. В закрытый \
                 канал нельзя вернуться без приглашения."
            }
        }
    }

    fn accept(self) -> &'static str {
        match self {
            Self::Person => "Удалить у себя",
            _ => "Выйти",
        }
    }

    fn done(self, gone: bool) -> &'static str {
        match self {
            Self::Person => "Чат удалён у вас.",
            Self::Channel => "Вы вышли из канала.",
            _ if gone => "Вы вышли из группы.",
            _ => "Вы вышли из группы. Переписка осталась в списке чатов.",
        }
    }

    fn unknown(self) -> &'static str {
        match self {
            Self::Person => DELETE_UNKNOWN,
            _ => LEAVE_UNKNOWN,
        }
    }
}

const LEAVE_UNKNOWN: &str =
    "Неизвестно, вышли ли вы из чата. Проверьте список чатов, прежде чем повторять.";
const DELETE_UNKNOWN: &str = "Неизвестно, удалился ли чат. Часть переписки могла исчезнуть. \
                              Проверьте чат, прежде чем повторять.";
const UNSENT: &str = "В чате есть неотправленные сообщения. Сначала отправьте или удалите их.";

/// The advice at the end of a notice which has to survive later errors.
pub(crate) fn advice(notice: Option<&str>) -> Option<&'static str> {
    let all = [super::forward::UNCERTAIN, LEAVE_UNKNOWN, DELETE_UNKNOWN];
    all.into_iter()
        .find(|text| notice.is_some_and(|n| n.ends_with(text)))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Offer {
    Ask(Kind),
    /// Telegram hands the group of an owner who leaves to somebody else.
    Owner,
}

/// Nothing at all while it is not certain what the action would do.
pub(super) fn offer(m: &Model, d: &Dialog) -> Option<Offer> {
    // The question has to say whether a draft is lost too.
    if m.auth != Auth::Authorized || !m.drafts_ready {
        return None;
    }
    let Some(group) = d.group.as_deref() else {
        let other = m.saved_messages(d.peer) == Some(false);
        return (d.peer.0 > 0 && other).then_some(Offer::Ask(Kind::Person));
    };
    let GroupInfo::Active(group) = group else {
        return None;
    };
    let kind = match group.kind {
        GroupKind::Group => Kind::Group,
        GroupKind::Supergroup | GroupKind::Forum | GroupKind::Gigagroup => Kind::Supergroup,
        GroupKind::Broadcast => Kind::Channel,
        GroupKind::Community => return None,
    };
    Some(match group.role? {
        GroupRole::Owner => Offer::Owner,
        GroupRole::Admin | GroupRole::Member => Offer::Ask(kind),
    })
}

enum State {
    Asking {
        opened: Option<f64>,
        ready: bool,
    },
    Sent {
        request: u64,
        /// The only strong one. The worker stops when it is gone.
        ticket: Option<Arc<()>>,
        hidden: bool,
    },
}

pub(crate) struct Removal {
    scope: Scope,
    peer: PeerId,
    kind: Kind,
    title: Zeroizing<String>,
    /// Another loaded chat has the same name.
    twin: bool,
    state: State,
}

impl Removal {
    /// The chat is still the one that the question names.
    fn current(&self, m: &Model) -> bool {
        self.scope == m.scope
            && m.auth == Auth::Authorized
            && m.dialog(self.peer).is_some_and(|d| {
                d.title == *self.title && offer(m, d) == Some(Offer::Ask(self.kind))
            })
    }

    fn sent(&self) -> Option<u64> {
        match self.state {
            State::Sent { request, .. } => Some(request),
            State::Asking { .. } => None,
        }
    }

    /// Whether a request about this chat is waiting for its answer.
    pub(crate) fn pending(&self, peer: PeerId) -> bool {
        self.peer == peer && self.sent().is_some()
    }

    pub(crate) fn visible(&self) -> bool {
        !matches!(self.state, State::Sent { hidden: true, .. })
    }
}

pub(super) fn ask(m: &mut Model, peer: PeerId, kind: Kind) {
    let Some(d) = m.dialog(peer) else { return };
    // The menu was drawn before this click changed anything.
    if m.removal.is_some() || offer(m, d) != Some(Offer::Ask(kind)) {
        return;
    }
    let title = Zeroizing::new(d.title.clone());
    if m.unsent(peer) {
        m.tell(true, UNSENT);
        return;
    }
    let mut others = m.dialogs.iter().filter(|other| other.peer != peer);
    let twin = others.any(|other| other.title == *title);
    m.removal = Some(Removal {
        scope: m.scope,
        peer,
        kind,
        title,
        twin,
        state: State::Asking {
            opened: None,
            ready: false,
        },
    });
}

fn accept(m: &mut Model) {
    let Some(r) = m.removal.take() else { return };
    if r.sent().is_some() || !r.current(m) {
        return;
    }
    if m.unsent(r.peer) {
        m.tell(true, UNSENT);
        return;
    }
    // This request is going to have an answer of its own.
    let old = advice(m.notice.as_deref());
    if [LEAVE_UNKNOWN, DELETE_UNKNOWN].map(Some).contains(&old) {
        m.error = false;
        m.notice = None;
    }
    let (request, ticket) = (m.next_edit_request(), Arc::new(()));
    m.commands.push(Command::RemoveChat {
        request,
        peer: r.peer,
        removal: match r.kind {
            Kind::Person => ChatRemoval::Delete,
            _ => ChatRemoval::Leave,
        },
        ticket: Arc::downgrade(&ticket),
    });
    m.removal = Some(Removal {
        state: State::Sent {
            request,
            ticket: Some(ticket),
            hidden: false,
        },
        ..r
    });
}

/// Another page is shown. A question is withdrawn, but a request goes on.
pub(crate) fn close(m: &mut Model) {
    if m.removal.as_ref().is_some_and(|r| r.sent().is_none()) {
        m.removal = None;
    }
}

/// The screen is being locked or the account changed. This also stops a request
/// which has not been sent yet, and the worker says whether it was in time.
pub(crate) fn withdraw(m: &mut Model) {
    close(m);
    if let Some(r) = &mut m.removal
        && let State::Sent { ticket, hidden, .. } = &mut r.state
    {
        *ticket = None;
        *hidden = true;
    }
}

/// The connection is gone, and with it the answer.
pub(crate) fn cancel(m: &mut Model) {
    let Some(r) = m.removal.take() else { return };
    let Some(request) = r.sent() else { return };
    let queued =
        |c: &Command| matches!(c, Command::RemoveChat { request: id, .. } if *id == request);
    if !m.commands.iter().any(queued) {
        m.tell(true, r.kind.unknown());
    }
}

pub(crate) fn revoke(m: &mut Model) {
    let stale = |r: &Removal| r.sent().is_none() && !r.current(m);
    if m.removal.as_ref().is_some_and(stale) {
        m.removal = None;
    }
}

pub(crate) fn finished(m: &mut Model, request: u64, peer: PeerId, result: Result<bool, Failure>) {
    let own = |r: &mut Removal| r.peer == peer && r.sent() == Some(request);
    // An answer from an earlier connection means nothing now.
    let Some(Removal { kind, .. }) = m.removal.take_if(own) else {
        return;
    };
    if result == Ok(true) {
        m.forget_chat(peer);
    }
    use Failure::*;
    let text = match result {
        Ok(gone) => kind.done(gone).into(),
        Err(Stale | State) => "Запрос не отправлен: подключение изменилось.".into(),
        Err(Changed) => "Чат изменился, поэтому ничего не сделано.".into(),
        Err(Pending) => UNSENT.into(),
        Err(Unsupported) if kind != Kind::Person => {
            "Выйти из этого чата здесь нельзя. Владельцу сначала нужно передать права \
             в другом клиенте Telegram."
                .into()
        }
        Err(
            error @ (Denied | FloodWait(_) | Busy | Stopped | Server | UnknownPeer | Input
            | Unsupported),
        ) => crate::errors::network(error),
        // Everything else can also happen after Telegram has done it.
        Err(_) => kind.unknown().into(),
    };
    m.tell(result.is_err(), text);
}

/// Long enough for the second click of a double click on the menu item, and to
/// see what the question is about.
const SETTLE: f64 = 0.5;

/// A held key repeats, and a repeated press is not an answer.
fn pressed(ctx: &Context, response: &Response) -> bool {
    let held = || {
        ctx.input(|i| {
            let mut presses = i.events.iter().filter_map(|event| match event {
                egui::Event::Key {
                    key: Key::Enter | Key::Space,
                    pressed: true,
                    repeat,
                    ..
                } => Some(*repeat),
                _ => None,
            });
            presses
                .next()
                .is_some_and(|first| first && presses.all(|repeat| repeat))
        })
    };
    response.clicked() && (response.clicked_by(PointerButton::Primary) || !held())
}

pub(crate) fn show(ctx: &Context, m: &mut Model, p: Palette) {
    revoke(m);
    if !ctx.input(active_window) {
        close(m);
    }
    let draft = m
        .removal
        .as_ref()
        .is_some_and(|r| r.kind != Kind::Group && !m.stored_composer(r.peer).is_empty());
    let Some(r) = m.removal.as_mut().filter(|r| r.visible()) else {
        return;
    };
    let mut first = false;
    if let State::Asking { opened, ready } = &mut r.state {
        let (now, held) = ctx.input(|i| {
            let keys = i.key_down(Key::Enter) || i.key_down(Key::Space);
            (i.time, keys || i.pointer.any_down())
        });
        first = opened.is_none();
        *ready |= !held && now - *opened.get_or_insert(now) >= SETTLE;
        if !*ready {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
    }
    let (mut cancelled, mut accepted) = (false, false);
    let id = Id::unique(("chat-removal", r.scope, r.peer));
    let dialog = egui::Modal::new(id).show(ctx, |ui| {
        ui.set_width((ctx.content_rect().width() - 64.).clamp(210., 396.));
        ui.heading(match r.state {
            State::Asking { .. } => r.kind.question(),
            State::Sent { .. } => r.kind.working(),
        });
        // The only place in this file which shows the name of a chat.
        ui.strong(format!(
            "Аккаунт №{} · {}",
            r.scope.account.0,
            crate::model::short_line(&r.title, 60)
        ));
        if r.twin {
            ui.weak(format!(
                "Есть другой чат с таким названием. ID этого: {}",
                r.peer.0
            ));
        }
        let State::Asking { ready, .. } = r.state else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Ждём ответа Telegram.");
            });
            ui.label("Закрытие окна не отменит запрос.");
            cancelled = ui.button("Закрыть").clicked();
            return;
        };
        ui.label(r.kind.consequences());
        if draft {
            ui.colored_label(p.danger, "Черновик этого чата тоже удалится.");
        }
        ui.horizontal_wrapped(|ui| {
            let cancel = ui.button("Отмена");
            if first {
                cancel.request_focus();
            }
            cancelled = pressed(ctx, &cancel);
            let label = RichText::new(r.kind.accept()).color(p.danger);
            let accept = ui.add_enabled(ready, Button::new(label));
            // The clicks before this one were meant for something else.
            let repeated = accept.double_clicked() || accept.triple_clicked();
            accepted = pressed(ctx, &accept) && !repeated;
        });
    });
    match &mut r.state {
        State::Asking { ready, .. } => {
            // The same early click may land outside of the question.
            let escape = ctx.input(|i| i.key_pressed(Key::Escape));
            cancelled |= dialog.should_close() && (*ready || escape);
            if cancelled {
                m.removal = None;
            } else if accepted {
                accept(m);
                ctx.request_repaint();
            }
        }
        State::Sent { hidden, .. } => *hidden = cancelled || dialog.should_close(),
    }
}
