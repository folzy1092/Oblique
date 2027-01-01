// SPDX-License-Identifier: GPL-3.0-or-later
//! The choice of people and the name for one new ordinary group. The draft is
//! held in memory only. One press sends one request, and nothing repeats it.
use super::{MAX_DIALOGS, Model, contacts::State};
use oblique_telegram::{
    Auth, Command, Dialog, Failure, GroupCreation, MAX_GROUP_PEOPLE, NotAdded, PeerId, group_title,
};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::Arc;
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

/// The chat list shows a group from an unusable answer only after a new
/// connection, so the list alone would be a wrong advice.
pub const UNCERTAIN: &str = "Прошлая попытка создать группу не подтверждена. Переподключитесь и проверьте список чатов, прежде чем повторять.";
pub const NOT_CREATED: &str = "Группа не создана.";
pub const CREATED: &str = "Группа создана. Она в списке чатов.";
pub const PARTLY: &str = "Группа создана, но Telegram добавил в неё не всех.";
pub const NO_ROOM: &str = "Группа создана, но в списке чатов нет места для неё.";

/// Said to whoever wants another account or the import before the answer.
pub const WAIT: &str = "Сначала дождитесь ответа о создании группы.";

/// Everything that a notice may say about a group. `Model::with_advice` keeps
/// these sentences when another message arrives, `end_news` takes them back.
const NEWS: [&str; 5] = [UNCERTAIN, NOT_CREATED, CREATED, PARTLY, NO_ROOM];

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

pub(super) struct Sending {
    pub(super) request: u64,
    /// The worker checks it right before the request leaves. Without it, only
    /// a request which has already left can still create the group.
    pub(super) ticket: Option<Arc<()>>,
    /// The user is still on the page and expects the group to open.
    pub(super) open: bool,
}

/// People whom Telegram did not add to a created group.
pub struct Report {
    pub group: PeerId,
    pub people: Vec<(Zeroizing<String>, NotAdded)>,
}

#[derive(Default)]
pub struct NewGroup {
    step: Step,
    /// Changes whenever other buttons appear, even in the same place.
    turn: u64,
    pub(super) focus: Option<Focus>,
    pub(super) chosen: Vec<Person>,
    pub title: Zeroizing<String>,
    /// The field on the page may still remember a dropped title.
    pub(crate) stale: bool,
    pub(super) trouble: Option<Trouble>,
    /// How many chosen people have left the contact list.
    pub(super) gone: usize,
    /// The choice has changed by itself since it was last drawn.
    pub(super) unseen: bool,
    /// People who may be in the chosen existing group already.
    pub(super) doubt: Vec<PeerId>,
    /// The answer waits in the open step and has not been drawn yet.
    unread: bool,
    sending: Option<Sending>,
    /// Requests given up after a loss. A late receipt may still settle them.
    lost: Vec<u64>,
    /// Earlier attempts, each of which may have created a group already.
    unsure: Vec<u64>,
    ready: Option<PeerId>,
    /// One for each group, the oldest first.
    reports: VecDeque<Report>,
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

    pub fn in_doubt(&self, peer: PeerId) -> bool {
        self.doubt.contains(&peer)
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
        !self.unsure.is_empty()
    }

    pub fn turn(&self) -> u64 {
        self.turn
    }

    /// The first report that has not been closed yet.
    pub fn report(&self) -> Option<&Report> {
        self.reports.front()
    }

    pub fn close_report(&mut self) {
        self.returning = self.reports.pop_front().map(|report| report.group);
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
        self.unread = false;
    }

    fn show(&mut self, step: Step, focus: Focus) {
        self.turn += 1;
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
            turn: self.turn + 1,
            stale: true,
            lost: std::mem::take(&mut self.lost),
            reports: std::mem::take(&mut self.reports),
            ..Self::default()
        };
    }

    /// Another page is opening. The draft waits, and a running request keeps
    /// running, but its group will no longer replace what the user looks at.
    pub fn leave(&mut self) {
        self.step = Step::Closed;
        self.focus = None;
        self.trouble = None;
        self.unread = false;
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
        let mut renamed = false;
        self.chosen.retain_mut(|person| {
            let Some(name) = names.get(&person.peer) else {
                return false;
            };
            if **name != **person.name {
                person.name = Zeroizing::new((*name).to_owned());
                renamed = true;
            }
            true
        });
        self.unseen |= renamed;
        let gone = before - self.chosen.len();
        if gone > 0 {
            self.gone += gone;
            self.unseen = true;
        }
    }
}

impl Model {
    /// Only an explicit press opens the steps, with the choice left there.
    pub fn new_group(&mut self) {
        if self.auth != Auth::Authorized {
            return;
        }
        // A contact chosen before must not open in place of the group.
        self.contacts.leave();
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
            // An earlier attempt remains as unknown as it was.
            let unsure = std::mem::take(&mut self.new_group.unsure);
            self.new_group.forget();
            self.new_group.unsure = unsure;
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
        group.turn += 1;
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
            ticket: Some(ticket),
            open: true,
        });
        // These were visible up to this press. An unknown attempt stays unknown.
        self.end_news(&NEWS[1..]);
    }

    pub(super) fn group_creation(&mut self, request: u64, outcome: GroupCreation) {
        let group = &mut self.new_group;
        // The permission to send ends with the answer.
        let Some(sending) = group.sending.take_if(|sent| sent.request == request) else {
            if let Some(index) = group.lost.iter().position(|lost| *lost == request) {
                group.lost.remove(index);
                self.late_group(request, outcome);
            }
            return;
        };
        self.end_news(&[WAIT]);
        let group = &mut self.new_group;
        let trouble = match outcome {
            GroupCreation::Created(created) => {
                let peer = created.dialog.peer;
                let people = named(&group.chosen, created.missing);
                group.forget();
                if !people.is_empty() {
                    group.reports.push_back(Report {
                        group: peer,
                        people,
                    });
                }
                self.end_news(&NEWS[..2]);
                if !self.insert_group(created.dialog) {
                    self.say(NO_ROOM);
                } else if sending.open {
                    self.new_group.ready = Some(peer);
                } else {
                    self.say(CREATED);
                }
                return;
            }
            GroupCreation::Unknown => {
                group.unsure.push(request);
                if sending.open {
                    group.show(Step::Unknown, Focus::Chats);
                    group.unread = true;
                } else {
                    self.warn(UNCERTAIN);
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
            group.show(Step::Name, Focus::Create);
            group.unread = true;
        } else {
            self.warn(explain(trouble));
        }
        self.refresh_group();
    }

    /// The connection was lost first, and then the worker reported what had
    /// happened to the request.
    fn late_group(&mut self, request: u64, outcome: GroupCreation) {
        let trouble = match outcome {
            GroupCreation::Created(created) => {
                let complete = created.missing.is_empty();
                self.new_group.unsure.clear();
                if self.auth == Auth::Authorized {
                    self.insert_group(created.dialog);
                }
                self.end_news(&NEWS[..2]);
                // The names have been dropped together with the draft.
                self.say(if complete { CREATED } else { PARTLY });
                return;
            }
            GroupCreation::Refused(error) => Trouble::Refused(error),
            GroupCreation::Unreachable(_) => Trouble::Unreachable,
            GroupCreation::Unknown => return,
        };
        // Only this attempt is settled. An earlier one stays unknown.
        self.new_group.unsure.retain(|unsure| *unsure != request);
        if !self.new_group.unsure() {
            self.end_news(&NEWS[..1]);
        }
        self.warn(explain(trouble));
    }

    /// Take sentences about a new chat back once they are no longer true.
    pub(super) fn end_news(&mut self, over: &[&str]) {
        let Some(shown) = self.notice.as_deref() else {
            return;
        };
        if !over.iter().any(|news| shown.contains(news)) {
            return;
        }
        // Such a notice was only about this chat, whatever else it explained.
        let ours = over.iter().any(|news| shown.starts_with(news));
        let mut rest = if ours {
            self.with_advice(String::new())
        } else {
            shown.to_owned()
        };
        for news in over {
            rest = rest.replace(&format!(" {news}"), "").replace(news, "");
        }
        let rest = rest.trim();
        self.error &= !rest.is_empty();
        self.notice = (!rest.is_empty()).then(|| rest.to_owned());
    }

    /// An answer which nobody has seen in its step goes to the notice.
    fn tell_group(&mut self) {
        let group = &mut self.new_group;
        let unread = std::mem::take(&mut group.unread);
        if group.ready.take().is_some() {
            self.say(CREATED);
        } else if unread && group.step == Step::Unknown {
            self.warn(UNCERTAIN);
        } else if unread && let Some(trouble) = group.trouble {
            self.warn(explain(trouble));
        }
    }

    /// Another page is opening, see `NewGroup::leave`.
    pub fn leave_group(&mut self) {
        self.tell_group();
        self.new_group.leave();
    }

    /// The newest chat goes above the others, but below the pins. The state of
    /// the pages and the server's offsets do not change.
    pub(super) fn insert_group(&mut self, dialog: Dialog) -> bool {
        if self.indices.contains_key(&dialog.peer) {
            return true;
        }
        if self.dialogs.len() >= MAX_DIALOGS {
            return false;
        }
        self.watch_preview(dialog.head.expires);
        self.dialogs.insert(0, dialog);
        // Puts the pins back on top.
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
        if auth == Auth::Offline {
            self.give_up_group();
            self.leave_group();
        } else {
            self.drop_group();
        }
    }

    /// Another account is requested. What waits in the queue is not sent any
    /// more, but the answer still comes to the same place.
    pub fn revoke_group(&mut self) {
        if let Some(sending) = &mut self.new_group.sending {
            sending.ticket = None;
        }
    }

    /// Lock, sign-out and exit: nothing may be sent any more, or be left here.
    /// Only the results remain in the notice, without a single name.
    pub fn drop_group(&mut self) {
        self.give_up_group();
        self.tell_group();
        if self.new_group.unsure() {
            self.warn(UNCERTAIN);
        }
        if !self.new_group.reports.is_empty() {
            self.say(PARTLY);
        }
        self.new_group.forget();
        self.new_group.reports.clear();
    }

    /// The model is about to be replaced. What its user must still learn about
    /// this account, if anything.
    pub fn last_advice(&mut self) -> Option<String> {
        self.drop_group();
        self.drop_channel();
        self.drop_invite();
        let advice = self.with_advice(String::new());
        (!advice.is_empty()).then(|| advice.trim_start().to_owned())
    }

    /// The same account is open again.
    pub fn recall_advice(&mut self, advice: String) {
        self.error = Self::doubtful(&advice);
        self.notice = Some(advice);
        crate::chats::question::recalled(self);
    }

    fn give_up_group(&mut self) {
        if let Some(sending) = self.new_group.sending.take() {
            self.new_group.lost.push(sending.request);
            self.new_group.unsure.push(sending.request);
            self.warn(UNCERTAIN);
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
        // Only a revoked permission. The worker checks it before sending.
        Trouble::Refused(Failure::Stale) => "Группа не создана. Запрос отменён до отправки. Если группа ещё нужна, нажмите «Создать» снова.".into(),
        Trouble::Refused(Failure::Denied) => "Группа не создана. Telegram отклонил запрос. Возможно, выбранные люди запретили добавлять себя в группы или ваш аккаунт временно ограничен.".into(),
        Trouble::Refused(error) => {
            format!("{NOT_CREATED} {}", crate::errors::network(error))
        }
    }
}
