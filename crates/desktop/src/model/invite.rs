// SPDX-License-Identifier: GPL-3.0-or-later
//! Adding contacts to one existing group: the choice, its confirmation and the
//! requests after it. Held in memory only. The next request is made only after
//! the answer to the previous one, and nothing is ever repeated by itself.
use super::{
    Model,
    contacts::State,
    new_group::{Focus, NewGroup},
};
use oblique_telegram::{
    Auth, Command, Failure, GroupInvitation, InviteRefusal, Invited, PeerId, invite_portion,
};
use std::fmt;
use std::sync::Arc;
use zeroize::Zeroizing;

#[cfg(test)]
mod tests;

pub const UNCERTAIN: &str = "Добавление людей в группу не подтверждено. Перед повтором проверьте участников группы в другом приложении Telegram.";
const PARTIAL: &str = "Telegram добавил в группу не всех выбранных людей.";
const ADDED: &str = "Все выбранные люди добавлены в группу.";
/// Results which a later error in the same line must not push out.
pub(super) const LINES: [&str; 3] = [UNCERTAIN, PARTIAL, ADDED];
/// Seconds before a new step takes presses, enough for a slow double click
/// made on the previous one.
const SETTLE: f64 = 0.5;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Step {
    #[default]
    Closed,
    People,
    /// Names the group and everyone. Only its button adds people.
    Confirm,
    Running,
    /// The page has nothing more to show. The report waits over the chats.
    Done,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fate {
    /// Not asked for yet, or never.
    Waiting,
    /// Asked for without an answer so far. After the end it stays unknown.
    Asked,
    Told(Invited),
    /// The whole request was turned down.
    Refused,
}

/// Why the rest was not asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    User,
    Declined(InviteRefusal),
    Failed(Failure),
    NoAnswer,
}

pub struct Row {
    peer: PeerId,
    pub name: Zeroizing<String>,
    pub fate: Fate,
}

/// Everything that one confirmation has allowed, and what became of it.
pub struct Series {
    group: PeerId,
    pub title: Zeroizing<String>,
    pub rows: Vec<Row>,
    pub stop: Option<Stop>,
    history: bool,
    portion: usize,
    request: u64,
    /// The user is still on the page and expects to return to the chats.
    open: bool,
}

#[derive(Default)]
pub struct Invite {
    step: Step,
    group: Option<PeerId>,
    /// The name of the group as it was drawn last.
    pub title: Zeroizing<String>,
    /// The people, chosen like those for a new group.
    pub pick: NewGroup,
    /// Not to show the last messages. MawGram shows them unless told not to.
    pub hidden: bool,
    running: Option<Series>,
    /// The worker checks it before every request of the series.
    ticket: Option<Arc<()>>,
    /// Unread results, the oldest first.
    reports: Vec<Series>,
    /// A request given up after a loss. A late receipt may still settle it.
    lost: Option<u64>,
    /// People of read reports about whom Telegram has not answered, by group.
    unsure: Vec<(PeerId, PeerId)>,
    /// The button in the details of a group has been pressed.
    asked: Option<PeerId>,
    /// The step has just changed, and the keyboard goes to its safe control.
    moved: bool,
    /// When the present content of the step was drawn first.
    since: Option<f64>,
    /// The pointer went down before the step was ready for it.
    early: bool,
}

// The stage and counts only. Neither names nor identifiers.
impl fmt::Debug for Invite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Invite")
            .field("step", &self.step)
            .field("chosen", &self.pick.chosen().len())
            .field("running", &self.running.is_some())
            .field("reports", &self.reports.len())
            .finish_non_exhaustive()
    }
}

/// Nobody was added by a request for this person, who may be asked for again.
/// That takes another confirmation.
fn untouched(fate: Fate) -> bool {
    matches!(fate, Fate::Waiting | Fate::Refused)
}

impl Series {
    fn count(&self, wanted: impl Fn(Fate) -> bool) -> usize {
        self.rows.iter().filter(|row| wanted(row.fate)).count()
    }

    pub fn added(&self) -> usize {
        self.count(|fate| fate == Fate::Told(Invited::Added))
    }

    pub fn untouched(&self) -> usize {
        self.count(untouched)
    }

    pub fn unknown(&self) -> bool {
        self.count(|fate| fate == Fate::Asked) > 0
    }

    /// People who are through, for the progress.
    pub fn done(&self) -> usize {
        self.count(|fate| !matches!(fate, Fate::Waiting | Fate::Asked))
    }

    fn mark(&mut self, fate: Fate) {
        let asked = self.rows.iter_mut().filter(|row| row.fate == Fate::Asked);
        asked.for_each(|row| row.fate = fate);
    }

    fn settle(&mut self, outcome: GroupInvitation) {
        match outcome {
            GroupInvitation::Answered(people) => {
                for row in &mut self.rows {
                    if row.fate == Fate::Asked
                        && let Some((_, told)) = people.iter().find(|(peer, _)| *peer == row.peer)
                    {
                        row.fate = Fate::Told(*told);
                    }
                }
            }
            // Stopped before the last request has left.
            GroupInvitation::Refused(Failure::Stale) if self.stop == Some(Stop::User) => {
                self.mark(Fate::Waiting);
            }
            GroupInvitation::Declined(reason) => {
                self.mark(Fate::Refused);
                self.stop = Some(Stop::Declined(reason));
            }
            GroupInvitation::Refused(error) => {
                self.mark(Fate::Refused);
                self.stop = Some(Stop::Failed(error));
            }
            GroupInvitation::Unknown => self.stop = Some(Stop::NoAnswer),
        }
    }
}

impl Invite {
    pub fn step(&self) -> Step {
        self.step
    }

    pub fn running(&self) -> Option<&Series> {
        self.running.as_ref()
    }

    pub fn report(&self) -> Option<&Series> {
        self.reports.first()
    }

    /// The details of a group ask the app to open the steps.
    pub fn ask(&mut self, group: PeerId) {
        self.asked = Some(group);
    }

    pub fn take_asked(&mut self) -> Option<PeerId> {
        self.asked.take()
    }

    pub fn take_moved(&mut self) -> bool {
        std::mem::take(&mut self.moved)
    }

    fn show(&mut self, step: Step) {
        self.step = step;
        self.moved = true;
        self.since = None;
        if step == Step::People {
            self.pick.focus = Some(Focus::Search);
        }
    }

    /// Whether a press on this step or report was meant for it. `pressing` is
    /// the frame in which a pointer button goes down, `down` one in which it
    /// is still held.
    pub fn settled(&mut self, now: f64, pressing: bool, down: bool) -> bool {
        let settled = now - *self.since.get_or_insert(now) >= SETTLE;
        if pressing {
            self.early = !settled;
        }
        let meant = settled && !self.early;
        if !down {
            self.early = false;
        }
        meant
    }

    pub fn ask_confirm(&mut self) {
        if self.step == Step::People && !self.pick.chosen().is_empty() {
            self.pick.trouble = None;
            self.show(Step::Confirm);
        }
    }

    /// Nothing more leaves. The answer to a request which has left still comes.
    pub fn stop(&mut self) {
        if let Some(series) = &mut self.running {
            self.ticket = None;
            series.stop.get_or_insert(Stop::User);
        }
    }

    /// Someone may be in the chosen group already without a word about it.
    pub fn unsure(&self) -> bool {
        let group = self.group;
        let read = self.unsure.iter().any(|(in_, _)| Some(*in_) == group);
        let unread = |series: &Series| Some(series.group) == group && series.unknown();
        read || self.reports.iter().any(unread)
    }

    /// Only an answer about the same person ends the doubt about an earlier
    /// attempt. A refusal of the whole request tells nothing about it.
    fn learn(&mut self, series: &Series) {
        for row in &series.rows {
            let about = (series.group, row.peer);
            match row.fate {
                Fate::Waiting | Fate::Refused => (),
                Fate::Told(Invited::Missed(InviteRefusal::Unreachable)) => (),
                Fate::Told(_) => self.unsure.retain(|known| *known != about),
                Fate::Asked if self.unsure.contains(&about) => (),
                Fate::Asked => self.unsure.push(about),
            }
        }
    }

    /// Results, read or not, do not depend on the present choice.
    fn forget(&mut self) {
        *self = Self {
            lost: self.lost,
            reports: std::mem::take(&mut self.reports),
            unsure: std::mem::take(&mut self.unsure),
            ..Self::default()
        };
    }

    /// Another page is opening. The choice waits, and a confirmed series goes
    /// on, but no longer decides which page the user looks at.
    pub fn leave(&mut self) {
        self.step = Step::Closed;
        self.pick.leave();
        self.moved = false;
        self.since = None;
        if let Some(series) = &mut self.running {
            series.open = false;
        }
    }

    /// Only those who have not been touched stay ticked.
    fn wind_up(&mut self) -> Option<Series> {
        let series = self.running.take()?;
        self.ticket = None;
        self.pick.chosen.retain(|person| {
            let mut rows = series.rows.iter();
            rows.any(|row| row.peer == person.peer && untouched(row.fate))
        });
        Some(series)
    }
}

impl Model {
    fn portion(&self, group: PeerId) -> Option<usize> {
        self.dialog(group)?
            .group
            .as_deref()
            .and_then(invite_portion)
    }

    /// The button in the details of a group, if there is one.
    pub fn invite_label(&self, group: PeerId) -> Option<&'static str> {
        if self.auth != Auth::Authorized {
            return None;
        }
        match &self.invite.running {
            Some(series) if series.group == group => Some("Добавление людей…"),
            _ => self.portion(group).map(|_| "Добавить участников"),
        }
    }

    /// Only an explicit press opens the steps. A running series comes first.
    pub fn invite_to(&mut self, group: PeerId) {
        if self.auth != Auth::Authorized {
            return;
        }
        if let Some(series) = &mut self.invite.running {
            series.open = true;
            self.invite.show(Step::Running);
        } else if self.portion(group).is_some() {
            if self.invite.group != Some(group) {
                self.invite.forget();
                self.invite.group = Some(group);
            }
            self.invite.pick.trouble = None;
            self.invite.show(Step::People);
            self.contacts.query = Default::default();
        }
    }

    /// Whether people can be added to the group right now. Its name is taken
    /// for drawing. A changed one has not been seen yet, like changed people.
    pub fn invite_target(&mut self) -> Option<usize> {
        let group = self.invite.group?;
        let title = self.dialog(group).map(|dialog| dialog.title.as_str());
        let title = title.unwrap_or_default();
        if *title != **self.invite.title {
            let title = Zeroizing::new(title.to_owned());
            self.invite.title = title;
            self.invite.pick.unseen = true;
            self.invite.since = None;
        }
        self.portion(group)
    }

    /// One step back with everything kept. False if the page itself is next.
    pub fn invite_back(&mut self) -> bool {
        let stays = self.invite.step == Step::Confirm;
        if stays {
            self.invite.show(Step::People);
            self.contacts.query = Default::default();
        }
        stays
    }

    pub fn cancel_invite(&mut self) {
        if self.invite.running.is_none() {
            self.contacts.query = Default::default();
            self.invite.forget();
            self.invite.step = Step::Done;
        }
    }

    /// The explicit «Добавить», for exactly the drawn group and people. A
    /// second press finds the first one running.
    pub fn send_invites(&mut self) {
        let portion = self.invite_target();
        let invite = &mut self.invite;
        let (Some(group), Some(portion)) = (invite.group, portion) else {
            return;
        };
        if self.auth != Auth::Authorized
            || invite.step != Step::Confirm
            || invite.running.is_some()
            || invite.pick.unseen
            || invite.pick.chosen().is_empty()
        {
            return;
        }
        let people = invite.pick.chosen().iter().map(|person| Row {
            peer: person.peer,
            name: person.name.clone(),
            fate: Fate::Waiting,
        });
        invite.running = Some(Series {
            group,
            title: invite.title.clone(),
            rows: people.collect(),
            stop: None,
            // Only an ordinary group has this choice.
            history: portion == 1 && !invite.hidden,
            portion,
            request: 0,
            open: true,
        });
        invite.ticket = Some(Arc::new(()));
        invite.pick.gone = 0;
        invite.show(Step::Running);
        self.next_invite();
    }

    fn next_invite(&mut self) {
        let Some(series) = &mut self.invite.running else {
            return;
        };
        let more = series.stop.is_none() && series.count(|fate| fate == Fate::Waiting) > 0;
        let Some(ticket) = self.invite.ticket.as_ref().filter(|_| more) else {
            self.finish_invite();
            return;
        };
        self.next_request += 1;
        series.request = self.next_request;
        let rows = series.rows.iter_mut();
        let people = rows
            .filter(|row| row.fate == Fate::Waiting)
            .take(series.portion)
            .map(|row| {
                row.fate = Fate::Asked;
                row.peer
            })
            .collect();
        self.commands.push(Command::InviteToGroup {
            request: series.request,
            scope: self.scope,
            group: series.group,
            people,
            history: series.history,
            ticket: Arc::downgrade(ticket),
        });
    }

    pub(super) fn group_invitation(&mut self, request: u64, outcome: GroupInvitation) {
        if let Some(series) = &mut self.invite.running
            && series.request == request
        {
            series.settle(outcome);
            self.next_invite();
            return;
        }
        // The connection was lost first, and then the worker reported what had
        // happened to the request.
        let late = self.invite.lost.take_if(|lost| *lost == request).is_some();
        let mut reports = self.invite.reports.iter();
        if late && let Some(index) = reports.position(|series| series.request == request) {
            let mut series = self.invite.reports.remove(index);
            series.settle(outcome);
            if series.added() < series.rows.len() && !series.unknown() {
                self.tell(PARTIAL, true);
            }
            self.conclude_invite(index, series);
        }
    }

    fn finish_invite(&mut self) {
        if let Some(series) = self.invite.wind_up() {
            if series.open {
                self.invite.show(Step::Done);
            }
            self.conclude_invite(self.invite.reports.len(), series);
            self.refresh_invite();
        }
    }

    /// Full success is one line. Anything else needs the names, and waits
    /// behind the reports which have not been read yet.
    fn conclude_invite(&mut self, place: usize, series: Series) {
        self.invite.learn(&series);
        if series.added() == series.rows.len() {
            self.tell(ADDED, false);
        } else {
            self.invite.reports.insert(place, series);
        }
        self.settle_advice();
    }

    pub fn close_invite_report(&mut self) {
        if self.invite.reports.is_empty() {
            return;
        }
        let series = self.invite.reports.remove(0);
        self.invite.learn(&series);
        self.invite.since = None;
        self.new_group.returning = Some(series.group);
    }

    /// Compare the choice with the contact list which has just arrived.
    pub(super) fn refresh_invite(&mut self) {
        if self.invite.running.is_none() && self.contacts.state() == State::Ready {
            self.invite.pick.prune(&self.contacts.names());
            if self.invite.pick.unseen {
                self.invite.since = None;
            }
        }
    }

    /// Why the account cannot be changed yet. The answer to the last request
    /// comes within the time limit of the worker.
    pub fn invite_unsettled(&self) -> Option<&'static str> {
        if self.auth != Auth::Authorized {
            None
        } else if self.invite.running.is_some() {
            Some(
                "Добавление людей в группу остановлено. Дождитесь ответа Telegram и выберите аккаунт ещё раз.",
            )
        } else if !self.invite.reports.is_empty() {
            Some(
                "Сначала посмотрите на странице чатов, кого Telegram не добавил в группу. Потом выберите аккаунт ещё раз.",
            )
        } else {
            None
        }
    }

    /// As for a new group: a mere loss keeps the choice and the reports for
    /// the same account, any other state ends the session.
    pub(super) fn suspend_invite(&mut self, auth: Auth) {
        self.give_up_invite();
        self.invite.leave();
        if auth != Auth::Offline {
            self.drop_invite();
            self.invite = Default::default();
        }
    }

    /// Lock, sign-out and exit: nobody may be added any more. The names go,
    /// and an unread result leaves one line without them.
    pub fn drop_invite(&mut self) {
        self.give_up_invite();
        self.invite.lost = None;
        for series in std::mem::take(&mut self.invite.reports) {
            self.invite.learn(&series);
            let line = if series.unknown() { UNCERTAIN } else { PARTIAL };
            self.tell(line, true);
        }
        self.invite.forget();
    }

    fn give_up_invite(&mut self) {
        if let Some(mut series) = self.invite.wind_up() {
            self.invite.lost = Some(series.request);
            series.stop = Some(Stop::NoAnswer);
            self.invite.reports.push(series);
            self.tell(UNCERTAIN, true);
        }
    }

    /// What this model still has to say when another one takes its place.
    pub fn invite_remains(&mut self) -> Option<String> {
        self.drop_invite();
        let shown = self.notice.as_deref()?;
        let lines: Vec<_> = LINES.into_iter().filter(|l| shown.contains(l)).collect();
        (!lines.is_empty()).then(|| format!("Прошлый сеанс. {}", lines.join(" ")))
    }

    /// An error stays until the user closes it. It may be the only word about
    /// another action with an unknown result.
    fn tell(&mut self, line: &str, error: bool) {
        let kept = self
            .notice
            .take()
            .filter(|shown| self.error || LINES.iter().any(|line| shown.contains(line)));
        self.error = error || (self.error && kept.is_some());
        self.notice = Some(match kept {
            Some(shown) if shown.contains(line) => shown,
            Some(shown) => format!("{shown} {line}"),
            None => line.into(),
        });
    }

    /// The advice goes together with the last doubt behind it.
    fn settle_advice(&mut self) {
        let doubt =
            !self.invite.unsure.is_empty() || self.invite.reports.iter().any(Series::unknown);
        if let Some(shown) = self
            .notice
            .as_ref()
            .filter(|s| !doubt && s.contains(UNCERTAIN))
        {
            let rest = shown.replace(UNCERTAIN, "");
            let rest = rest.split_whitespace().collect::<Vec<_>>().join(" ");
            self.error &= !rest.is_empty() && rest != ADDED;
            self.notice = (!rest.is_empty()).then_some(rest);
        }
    }
}

/// Why the series has ended before everyone was asked for.
pub fn explain(stop: Stop) -> String {
    match stop {
        Stop::User => "Вы остановили добавление.".into(),
        Stop::NoAnswer => "Ответ Telegram не получен. Перед повтором проверьте участников группы в другом приложении Telegram.".into(),
        Stop::Failed(Failure::Denied) => "Telegram отклонил запрос и не сообщил понятную причину.".into(),
        Stop::Failed(error) => crate::errors::network(error),
        Stop::Declined(reason) if reason.personal() => format!(
            "Telegram отклонил общий запрос из-за одного из этих людей, но не сообщил, из-за кого. Причина: {}",
            refusal(reason)
        ),
        Stop::Declined(reason) => refusal(reason).into(),
    }
}

/// What to tell about one person who may be missing in the group.
pub fn fate(fate: Fate) -> &'static str {
    match fate {
        Fate::Waiting => "Запрос не отправлялся.",
        Fate::Asked => "Ответа нет. Этот человек мог быть добавлен.",
        Fate::Refused => "Запрос не выполнен.",
        Fate::Told(Invited::Added) => "В группе.",
        Fate::Told(Invited::Unmentioned) => {
            "Telegram принял запрос, но не подтвердил добавление. Возможно, этот человек уже в группе."
        }
        Fate::Told(Invited::Missed(reason)) => refusal(reason),
    }
}

fn refusal(reason: InviteRefusal) -> &'static str {
    use InviteRefusal::*;
    match reason {
        Privacy => "Настройки приватности не разрешают добавлять этого человека.",
        Premium => "Можно добавить с подпиской Telegram Premium.",
        NotMutual => {
            "Этот человек вышел из группы. Вернуть его можно, только если вы есть друг у друга в контактах."
        }
        AlreadyMember => "Уже в группе.",
        Removed => "Этого человека удалили из группы. Вернуть его могут только администраторы.",
        Blocked => "Этот человек заблокирован.",
        TooManyChats => "Этот человек состоит в слишком большом числе групп и каналов.",
        DeletedAccount => "Аккаунт удалён.",
        Unreachable => "К этому человеку сейчас нельзя обратиться. Обновите контакты.",
        Limited => "Telegram временно не даёт вашему аккаунту добавлять людей.",
        NoRight => "У вас нет права добавлять людей в эту группу.",
        GroupFull => "В группе больше нет мест.",
        GroupChanged => "Группа или ваши права в ней изменились.",
    }
}
