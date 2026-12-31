// SPDX-License-Identifier: GPL-3.0-or-later
//! The title and the description of one new private channel. As for a new
//! group, the draft is held in memory only, one press sends one request, and
//! nothing repeats it.
use super::{Model, new_group::Sending};
use oblique_telegram::{
    Auth, ChannelCreation, ChannelRefusal, Command, Failure, PeerId, channel_about, group_title,
};
use std::fmt;
use std::sync::Arc;
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

pub const UNCERTAIN: &str = "Прошлая попытка создать канал не подтверждена. Переподключитесь и проверьте список чатов, прежде чем повторять.";
pub const NOT_CREATED: &str = "Канал не создан.";
/// The new channel looks like any other one, so this is said at once.
pub const CREATED: &str =
    "Канал создан. Он частный. Ссылку-приглашение Oblique не создаёт и людей в канал не добавляет.";
pub const NO_ROOM: &str = "Канал создан, но в списке чатов нет места для него.";

/// Another account cannot be opened before the answer.
pub const WAIT: &str = "Дождитесь ответа о создании канала и выберите аккаунт ещё раз.";

/// As for a group: everything that a notice may say about a channel.
const NEWS: [&str; 4] = [UNCERTAIN, NOT_CREATED, CREATED, NO_ROOM];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Step {
    /// The contact page itself. An unfinished draft may wait behind it.
    #[default]
    Closed,
    Form,
    /// The last request has no known result. Repeating it is not offered.
    Unknown,
}

/// The control that receives the keyboard after a step changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Open,
    Title,
    About,
    Create,
    Chats,
}

/// Why the last press did not work. Only the user can try again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    NoName,
    Declined(ChannelRefusal),
    Refused(Failure),
}

#[derive(Default)]
pub struct NewChannel {
    step: Step,
    /// Changes whenever other buttons appear, even in the same place.
    turn: u64,
    focus: Option<Focus>,
    pub title: Zeroizing<String>,
    pub about: Zeroizing<String>,
    /// The two fields on the page may still remember dropped texts.
    pub(crate) stale: bool,
    trouble: Option<Trouble>,
    /// The answer waits in the open step and has not been drawn yet.
    unread: bool,
    sending: Option<Sending>,
    /// Requests given up after a loss. A late receipt may still settle them.
    lost: Vec<u64>,
    /// Earlier attempts, each of which may have created a channel already.
    unsure: Vec<u64>,
    ready: Option<PeerId>,
}

// The stage only. Neither the title nor the description.
impl fmt::Debug for NewChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewChannel")
            .field("step", &self.step)
            .field("sending", &self.sending.is_some())
            .field("trouble", &self.trouble)
            .finish_non_exhaustive()
    }
}

impl NewChannel {
    pub fn step(&self) -> Step {
        self.step
    }

    pub fn busy(&self) -> bool {
        self.sending.is_some()
    }

    pub fn trouble(&self) -> Option<Trouble> {
        self.trouble
    }

    pub fn unsure(&self) -> bool {
        !self.unsure.is_empty()
    }

    pub fn turn(&self) -> u64 {
        self.turn
    }

    /// The created channel, once, if its page has not been left meanwhile.
    pub fn take_ready(&mut self) -> Option<PeerId> {
        self.ready.take()
    }

    pub fn take_focus(&mut self, target: Focus) -> bool {
        self.focus.take_if(|focus| *focus == target).is_some()
    }

    #[cfg(all(test, feature = "lab"))]
    pub fn focus_title(&mut self) {
        self.focus = Some(Focus::Title);
    }

    /// The current step has been drawn.
    pub fn seen(&mut self) {
        self.unread = false;
    }

    fn show(&mut self, step: Step, focus: Focus) {
        self.turn += 1;
        self.step = step;
        self.focus = Some(focus);
    }

    fn forget(&mut self) {
        *self = Self {
            turn: self.turn + 1,
            stale: true,
            lost: std::mem::take(&mut self.lost),
            ..Self::default()
        };
    }
}

impl Model {
    /// Only an explicit press opens the form, with the draft left there.
    pub fn new_channel(&mut self) {
        if self.auth != Auth::Authorized {
            return;
        }
        // A contact chosen before must not open in place of the channel.
        self.contacts.leave();
        let channel = &mut self.new_channel;
        channel.trouble = None;
        channel.show(Step::Form, Focus::Title);
        if let Some(sending) = &mut channel.sending {
            sending.open = true;
        }
    }

    /// Back to the contacts with the draft kept. False if the page itself is
    /// next.
    pub fn channel_back(&mut self) -> bool {
        let channel = &mut self.new_channel;
        if channel.step != Step::Form || channel.busy() {
            return false;
        }
        channel.trouble = None;
        channel.show(Step::Closed, Focus::Open);
        true
    }

    /// The user has dropped the draft. That does not answer what became of an
    /// earlier attempt.
    pub fn cancel_channel(&mut self) {
        let channel = &mut self.new_channel;
        if !channel.busy() {
            let unsure = std::mem::take(&mut channel.unsure);
            channel.forget();
            channel.unsure = unsure;
            channel.focus = Some(Focus::Open);
        }
    }

    /// Enter in the title leads to the description, but not without a title.
    pub fn titled_channel(&mut self) {
        let channel = &mut self.new_channel;
        channel.focus = Some(if group_title(&channel.title).is_some() {
            Focus::About
        } else {
            channel.trouble = Some(Trouble::NoName);
            Focus::Title
        });
    }

    /// The explicit «Создать». A second press finds the first one running.
    pub fn create_channel(&mut self) {
        let channel = &mut self.new_channel;
        if self.auth != Auth::Authorized || channel.step != Step::Form || channel.busy() {
            return;
        }
        let Some(title) = group_title(&channel.title) else {
            channel.trouble = Some(Trouble::NoName);
            channel.focus = Some(Focus::Title);
            return;
        };
        channel.trouble = None;
        channel.turn += 1;
        self.next_request += 1;
        let request = self.next_request;
        let ticket = Arc::new(());
        self.commands.push(Command::CreateChannel {
            request,
            scope: self.scope,
            title,
            about: channel_about(&channel.about),
            ticket: Arc::downgrade(&ticket),
        });
        channel.sending = Some(Sending {
            request,
            ticket: Some(ticket),
            open: true,
        });
        // These were visible up to this press. An unknown attempt stays unknown.
        self.end_news(&NEWS[1..]);
    }

    pub(super) fn channel_creation(&mut self, request: u64, outcome: ChannelCreation) {
        let channel = &mut self.new_channel;
        // The permission to send ends with the answer.
        let Some(sending) = channel.sending.take_if(|sent| sent.request == request) else {
            if let Some(index) = channel.lost.iter().position(|lost| *lost == request) {
                channel.lost.remove(index);
                self.late_channel(request, outcome);
            }
            return;
        };
        self.end_news(&[WAIT]);
        let channel = &mut self.new_channel;
        let trouble = match outcome {
            ChannelCreation::Created(dialog) => {
                let peer = dialog.peer;
                channel.forget();
                self.end_news(&NEWS[..2]);
                if !self.insert_group(*dialog) {
                    self.say(NO_ROOM);
                    return;
                }
                self.new_channel.ready = sending.open.then_some(peer);
                self.say(CREATED);
                return;
            }
            ChannelCreation::Unknown => {
                channel.unsure.push(request);
                if sending.open {
                    channel.show(Step::Unknown, Focus::Chats);
                    channel.unread = true;
                } else {
                    self.warn(UNCERTAIN);
                }
                return;
            }
            ChannelCreation::Declined(reason) => Trouble::Declined(reason),
            ChannelCreation::Refused(error) => Trouble::Refused(error),
        };
        if sending.open {
            channel.trouble = Some(trouble);
            let focus = match trouble {
                Trouble::Declined(ChannelRefusal::Title) => Focus::Title,
                Trouble::Declined(ChannelRefusal::About) => Focus::About,
                _ => Focus::Create,
            };
            channel.show(Step::Form, focus);
            channel.unread = true;
        } else {
            self.warn(explain(trouble));
        }
    }

    /// The connection was lost first, and then the worker reported what had
    /// happened to the request.
    fn late_channel(&mut self, request: u64, outcome: ChannelCreation) {
        let trouble = match outcome {
            ChannelCreation::Created(dialog) => {
                self.new_channel.unsure.clear();
                if self.auth == Auth::Authorized {
                    self.insert_group(*dialog);
                }
                self.end_news(&NEWS[..2]);
                self.say(CREATED);
                return;
            }
            ChannelCreation::Declined(reason) => Trouble::Declined(reason),
            ChannelCreation::Refused(error) => Trouble::Refused(error),
            ChannelCreation::Unknown => return,
        };
        // Only this attempt is settled. An earlier one stays unknown.
        self.new_channel.unsure.retain(|unsure| *unsure != request);
        if !self.new_channel.unsure() {
            self.end_news(&NEWS[..1]);
        }
        self.warn(explain(trouble));
    }

    /// An answer which nobody has seen in its step goes to the notice.
    fn tell_channel(&mut self) {
        let channel = &mut self.new_channel;
        if !std::mem::take(&mut channel.unread) {
            return;
        }
        if channel.step == Step::Unknown {
            self.warn(UNCERTAIN);
        } else if let Some(trouble) = channel.trouble {
            self.warn(explain(trouble));
        }
    }

    /// Another page is opening. The draft waits, and a running request keeps
    /// running, but its channel will no longer replace what the user looks at.
    pub fn leave_channel(&mut self) {
        self.tell_channel();
        let channel = &mut self.new_channel;
        channel.step = Step::Closed;
        channel.focus = None;
        channel.trouble = None;
        channel.ready = None;
        if let Some(sending) = &mut channel.sending {
            sending.open = false;
        }
    }

    /// As for a group: a mere loss keeps the draft for the same account, any
    /// other state ends the session.
    pub(super) fn suspend_channel(&mut self, auth: Auth) {
        if auth == Auth::Offline {
            self.give_up_channel();
            self.leave_channel();
        } else {
            self.drop_channel();
        }
    }

    /// Another account is requested. What waits in the queue is not sent any
    /// more, but the answer still comes to the same place.
    pub fn revoke_channel(&mut self) {
        if let Some(sending) = &mut self.new_channel.sending {
            sending.ticket = None;
        }
    }

    /// Lock, sign-out and exit: nothing may be sent any more, or be left here.
    /// Only the result remains in the notice, without the title.
    pub fn drop_channel(&mut self) {
        self.give_up_channel();
        self.tell_channel();
        if self.new_channel.unsure() {
            self.warn(UNCERTAIN);
        }
        self.new_channel.forget();
    }

    fn give_up_channel(&mut self) {
        if let Some(sending) = self.new_channel.sending.take() {
            self.new_channel.lost.push(sending.request);
            self.new_channel.unsure.push(sending.request);
            self.warn(UNCERTAIN);
        }
    }
}

/// What to tell about a press that has not worked.
pub fn explain(trouble: Trouble) -> String {
    let reason = match trouble {
        Trouble::NoName => return "Введите название канала.".into(),
        Trouble::Declined(ChannelRefusal::TooMany) => {
            "Достигнут предел числа групп и каналов. Выйдите из ненужных и нажмите «Создать» снова."
                .into()
        }
        Trouble::Declined(ChannelRefusal::Restricted) => {
            "Telegram ограничил ваш аккаунт, и сейчас он не может создавать каналы.".into()
        }
        Trouble::Declined(ChannelRefusal::Title) => {
            "Telegram не принял название. Измените его и нажмите «Создать» снова.".into()
        }
        Trouble::Declined(ChannelRefusal::About) => {
            "Telegram не принял описание. Сократите его и нажмите «Создать» снова.".into()
        }
        // Only a revoked permission. The worker checks it before sending.
        Trouble::Refused(Failure::Stale) => {
            "Запрос отменён до отправки. Если канал ещё нужен, нажмите «Создать» снова.".into()
        }
        Trouble::Refused(Failure::Denied) => "Telegram отклонил запрос.".into(),
        Trouble::Refused(error) => crate::errors::network(error),
    };
    format!("{NOT_CREATED} {reason}")
}
