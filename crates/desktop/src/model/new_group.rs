// SPDX-License-Identifier: GPL-3.0-or-later
//! The choice of people and the name for one new ordinary group. The draft is
//! held in memory only. One press sends one request, and nothing repeats it.
use super::{MAX_DIALOGS, Model, contacts::State};
use oblique_telegram::{
    Auth, Command, Dialog, Failure, GroupCreation, MAX_GROUP_PEOPLE, NotAdded, PeerId, group_title,
};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

pub const UNCERTAIN: &str =
    "Создание группы не подтверждено. Перед повтором проверьте список чатов.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Step {
    /// The contact list itself. An unfinished choice may wait behind it.
    #[default]
    Closed,
    People,
    Name,
    /// The last request has no known result. Repeating it is not offered.
    Unknown,
}

/// The control that receives the keyboard after a step changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Open,
    Search,
    Title,
    Create,
    Chats,
}

/// Why the last action did not work. Only the user can try again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    Full,
    NoName,
    /// The marked people cannot be addressed.
    Unreachable,
    Refused(Failure),
}

pub struct Person {
    pub peer: PeerId,
    /// The name from the contact list, empty if it has none.
    pub name: Zeroizing<String>,
    pub unreachable: bool,
}

struct Sending {
    request: u64,
    /// The worker checks it right before the request leaves.
    ticket: Arc<()>,
    /// The user is still on the page and expects the group to open.
    open: bool,
}

/// People whom Telegram did not add to a created group.
pub struct Report {
    pub group: PeerId,
    pub people: Vec<(Zeroizing<String>, NotAdded)>,
}

#[derive(Default)]
pub struct NewGroup {
    step: Step,
    pub(super) focus: Option<Focus>,
    pub(super) chosen: Vec<Person>,
    pub title: Zeroizing<String>,
    pub(super) trouble: Option<Trouble>,
    /// How many chosen people have left the contact list.
    pub(super) gone: usize,
    /// The choice has changed by itself since it was last drawn.
    pub(super) unseen: bool,
    sending: Option<Sending>,
    /// A request given up after a loss. A late receipt may still settle it.
    lost: Option<u64>,
    /// An earlier attempt may have created a group already.
    unsure: bool,
    ready: Option<PeerId>,
    report: Option<Report>,
    /// The opened group which gets the keyboard back after its report.
    pub(super) returning: Option<PeerId>,
}

// The stage and counts only. Neither names nor identifiers.
impl fmt::Debug for NewGroup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewGroup")
            .field("step", &self.step)
            .field("chosen", &self.chosen.len())
            .field("sending", &self.sending.is_some())
            .field("trouble", &self.trouble)
            .finish_non_exhaustive()
    }
}

impl NewGroup {
    pub fn step(&self) -> Step {
        self.step
    }

    pub fn chosen(&self) -> &[Person] {
        &self.chosen
    }

    pub fn is_chosen(&self, peer: PeerId) -> bool {
        self.chosen.iter().any(|person| person.peer == peer)
    }

    pub fn busy(&self) -> bool {
        self.sending.is_some()
    }

    pub fn trouble(&self) -> Option<Trouble> {
        self.trouble
    }

    pub fn gone(&self) -> usize {
        self.gone
    }

    pub fn unsure(&self) -> bool {
        self.unsure
    }

    pub fn report(&self) -> Option<&Report> {
        self.report.as_ref()
    }

    pub fn close_report(&mut self) {
        self.returning = self.report.take().map(|report| report.group);
    }

    pub fn take_returning(&mut self) -> Option<PeerId> {
        self.returning.take()
    }

    /// The created group, once, if its page has not been left meanwhile.
    pub fn take_ready(&mut self) -> Option<PeerId> {
        self.ready.take()
    }

    pub fn take_focus(&mut self, target: Focus) -> bool {
        self.focus.take_if(|focus| *focus == target).is_some()
    }

    /// The current choice has been drawn. A press can mean only this one.
    pub fn seen(&mut self) {
        self.unseen = false;
    }

    fn show(&mut self, step: Step, focus: Focus) {
        self.step = step;
        self.focus = Some(focus);
    }

    /// Tick or untick one person. The choice of a running request is fixed.
    pub fn toggle(&mut self, peer: PeerId, name: &str) {
        if self.busy() {
            return;
        }
        self.trouble = None;
        self.gone = 0;
        if let Some(index) = self.chosen.iter().position(|person| person.peer == peer) {
            self.chosen.remove(index);
        } else if self.chosen.len() >= MAX_GROUP_PEOPLE {
            self.trouble = Some(Trouble::Full);
        } else {
            self.chosen.push(Person {
                peer,
                name: Zeroizing::new(name.to_owned()),
                unreachable: false,
            });
        }
    }

    pub fn ask_name(&mut self) {
        if self.step == Step::People && !self.chosen.is_empty() {
            self.trouble = None;
            self.show(Step::Name, Focus::Title);
        }
    }

    fn back(&mut self) -> bool {
        match self.step {
            _ if self.busy() => false,
            Step::Closed | Step::Unknown => false,
            Step::Name => {
                self.trouble = None;
                self.show(Step::People, Focus::Search);
                true
            }
            Step::People => {
                self.trouble = None;
                self.show(Step::Closed, Focus::Open);
                true
            }
        }
    }

    fn forget(&mut self) {
        *self = Self {
            lost: self.lost,
            report: self.report.take(),
            ..Self::default()
        };
    }

    /// Another page is opening. The draft waits, and a running request keeps
    /// running, but its group will no longer replace what the user looks at.
    pub fn leave(&mut self) {
        self.step = Step::Closed;
        self.focus = None;
        self.trouble = None;
        self.ready = None;
        self.returning = None;
        if let Some(sending) = &mut self.sending {
            sending.open = false;
        }
    }

    /// People who are no longer contacts leave the choice, visibly.
    pub(super) fn prune(&mut self, names: &HashMap<PeerId, &str>) {
        if self.busy() {
            return;
        }
        let before = self.chosen.len();
        self.chosen.retain_mut(|person| {
            let Some(name) = names.get(&person.peer) else {
                return false;
            };
            if **name != **person.name {
                person.name = Zeroizing::new((*name).to_owned());
            }
            true
        });
        let gone = before - self.chosen.len();
        if gone > 0 {
            self.gone += gone;
            self.unseen = true;
        }
    }
}

/// Later errors of the same loss must not hide this advice.
pub(super) fn warned(notice: Option<&str>, mut message: String) -> String {
    if notice.is_some_and(|shown| shown.contains(UNCERTAIN)) && !message.contains(UNCERTAIN) {
        message.push(' ');
        message.push_str(UNCERTAIN);
    }
    for line in super::invite::LINES {
        if notice.is_some_and(|shown| shown.contains(line)) && !message.contains(line) {
            message.push(' ');
            message.push_str(line);
        }
    }
    message
}

impl Model {
    /// Only an explicit press opens the steps, with the choice left there.
    pub fn new_group(&mut self) {
        if self.auth != Auth::Authorized {
            return;
        }
        let group = &mut self.new_group;
        if let Some(sending) = &mut group.sending {
            sending.open = true;
            group.show(Step::Name, Focus::Title);
        } else if self.contacts.state() == State::Ready && self.contacts.total() > 0 {
            group.trouble = None;
            group.show(Step::People, Focus::Search);
            // The search of the page and of this step share one field.
            self.contacts.query = Default::default();
        }
    }

    /// One step back with everything kept. False if the page itself is next.
    pub fn group_back(&mut self) -> bool {
        let stayed = self.new_group.back();
        if stayed {
            self.contacts.query = Default::default();
        }
        stayed
    }

    /// The user has dropped the choice and the name.
    pub fn cancel_group(&mut self) {
        if !self.new_group.busy() {
            self.contacts.query = Default::default();
            self.new_group.forget();
            self.new_group.focus = Some(Focus::Open);
        }
    }

    /// The explicit «Создать». A second press finds the first one running.
    pub fn create_group(&mut self) {
        let group = &mut self.new_group;
        if self.auth != Auth::Authorized
            || group.step != Step::Name
            || group.busy()
            || group.unseen
            || group.chosen.is_empty()
        {
            return;
        }
        let Some(title) = group_title(&group.title) else {
            group.trouble = Some(Trouble::NoName);
            group.focus = Some(Focus::Title);
            return;
        };
        group.trouble = None;
        group.gone = 0;
        for person in &mut group.chosen {
            person.unreachable = false;
        }
        self.next_request += 1;
        let request = self.next_request;
        let ticket = Arc::new(());
        self.commands.push(Command::CreateGroup {
            request,
            scope: self.scope,
            people: group.chosen.iter().map(|person| person.peer).collect(),
            title,
            ticket: Arc::downgrade(&ticket),
        });
        group.sending = Some(Sending {
            request,
            ticket,
            open: true,
        });
    }

    pub(super) fn group_creation(&mut self, request: u64, outcome: GroupCreation) {
        let group = &mut self.new_group;
        let Some(sending) = group.sending.take_if(|sent| sent.request == request) else {
            if group.lost.take_if(|lost| *lost == request).is_some() {
                self.late_group(outcome);
            }
            return;
        };
        // The answer is here, so the permission to send ends with it.
        drop(sending.ticket);
        let trouble = match outcome {
            GroupCreation::Created(created) => {
                let peer = created.dialog.peer;
                let people = named(&group.chosen, created.missing);
                group.forget();
                group.report = (!people.is_empty()).then_some(Report {
                    group: peer,
                    people,
                });
                if !self.insert_group(created.dialog) {
                    self.say("Группа создана, но в списке чатов нет места для неё.");
                } else if sending.open {
                    self.new_group.ready = Some(peer);
                } else {
                    self.say("Группа создана. Она в списке чатов.");
                }
                return;
            }
            GroupCreation::Unknown => {
                group.unsure = true;
                if sending.open {
                    group.show(Step::Unknown, Focus::Chats);
                } else {
                    self.warn();
                }
                return;
            }
            GroupCreation::Unreachable(people) => {
                for person in &mut group.chosen {
                    person.unreachable = people.contains(&person.peer);
                }
                Trouble::Unreachable
            }
            GroupCreation::Refused(error) => Trouble::Refused(error),
        };
        if sending.open {
            group.trouble = Some(trouble);
            group.focus = Some(Focus::Create);
        } else {
            self.error = true;
            self.notice = Some(explain(trouble));
        }
        self.refresh_group();
    }

    /// The connection was lost first, and then the worker reported what had
    /// happened to the request.
    fn late_group(&mut self, outcome: GroupCreation) {
        match outcome {
            GroupCreation::Created(created) => {
                let complete = created.missing.is_empty();
                self.new_group.unsure = false;
                if self.auth == Auth::Authorized {
                    self.insert_group(created.dialog);
                }
                // The names have been dropped together with the draft.
                self.say(if complete {
                    "Группа создана."
                } else {
                    "Группа создана, но Telegram добавил в неё не всех."
                });
            }
            GroupCreation::Refused(error) => {
                self.new_group.unsure = false;
                self.error = true;
                self.notice = Some(explain(Trouble::Refused(error)));
            }
            // It cannot be told from here whether anything has left.
            GroupCreation::Unreachable(_) | GroupCreation::Unknown => (),
        }
    }

    fn say(&mut self, message: &str) {
        self.error = false;
        self.notice = Some(message.into());
    }

    fn warn(&mut self) {
        self.error = true;
        self.notice = Some(UNCERTAIN.into());
    }

    /// The newest chat goes above the others, but below the pins. The state of
    /// the pages and the server's offsets do not change.
    fn insert_group(&mut self, dialog: Dialog) -> bool {
        if self.indices.contains_key(&dialog.peer) {
            return true;
        }
        if self.dialogs.len() >= MAX_DIALOGS {
            return false;
        }
        let pins = self.dialogs.iter().take_while(|row| row.pinned).count();
        self.dialogs.insert(pins, dialog);
        self.reorder();
        true
    }

    /// Compare the choice with the contact list which has just arrived.
    pub(super) fn refresh_group(&mut self) {
        if self.new_group.chosen.is_empty() || self.contacts.state() != State::Ready {
            return;
        }
        self.new_group.prune(&self.contacts.names());
    }

    /// The connection is gone, and with it the permission to send. A mere loss
    /// keeps the draft for the same account. Any other state ends the session.
    pub(super) fn suspend_group(&mut self, auth: Auth) {
        self.give_up_group();
        self.new_group.leave();
        if auth != Auth::Offline {
            self.new_group.forget();
            self.new_group.report = None;
        }
    }

    /// Lock, sign-out and exit: nothing may be sent any more, or be left here.
    pub fn drop_group(&mut self) {
        self.give_up_group();
        self.new_group.forget();
        self.new_group.report = None;
    }

    fn give_up_group(&mut self) {
        if let Some(sending) = self.new_group.sending.take() {
            self.new_group.lost = Some(sending.request);
            self.new_group.unsure = true;
            self.warn();
        }
    }
}

fn named(chosen: &[Person], missing: Vec<NotAdded>) -> Vec<(Zeroizing<String>, NotAdded)> {
    missing
        .into_iter()
        .filter_map(|missed| {
            let person = chosen.iter().find(|person| person.peer == missed.peer)?;
            Some((person.name.clone(), missed))
        })
        .collect()
}

/// What to tell about an action that has not worked.
pub fn explain(trouble: Trouble) -> String {
    match trouble {
        Trouble::Full => format!(
            "За один раз можно выбрать не больше {MAX_GROUP_PEOPLE} человек. Остальных можно добавить позже."
        ),
        Trouble::NoName => "Введите название группы.".into(),
        Trouble::Unreachable => "Группа не создана. К отмеченным людям сейчас нельзя обратиться. Уберите их из выбора или обновите контакты.".into(),
        Trouble::Refused(Failure::Denied) => "Группа не создана: Telegram отклонил запрос. Возможно, выбранные люди запретили добавлять себя в группы или ваш аккаунт временно ограничен.".into(),
        Trouble::Refused(error) => {
            format!("Группа не создана. {}", crate::errors::network(error))
        }
    }
}
