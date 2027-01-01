// SPDX-License-Identifier: GPL-3.0-or-later
//! Finding a person by a public name, adding and removing a contact
//! (OB-CONTACT-04). Typing asks nothing. Each request follows one action, has
//! one answer and is never repeated by itself. Held in memory only.
use super::*;
use eframe::egui::Id;
use oblique_telegram::contact_edit::{Card, Change, Outcome, Standing, name_part};
use oblique_telegram::people_search::{Answer, Ask, Found, Username};
use std::sync::Arc;

#[cfg(test)]
mod tests;

pub const UNCERTAIN: &str =
    "Изменение контактов не подтверждено. Обновите список контактов, чтобы проверить.";
const OUTDATED: &str = "Список контактов изменился. Проверьте его и повторите действие.";

#[derive(Default)]
pub struct People {
    search: Option<Search>,
    window: Option<Window>,
    /// The only change which may be under way in this account.
    sent: Option<Sent>,
    /// Nobody knows what became of the last change, which was about this
    /// person. A new list can tell, and so can a new look at the person.
    unsure: Option<Unsure>,
    /// Whether the user has asked for the list which is on its way.
    pub(super) asked: bool,
    /// Where the keyboard focus belongs after the window.
    focus: Option<Id>,
    /// What the offline stand has added or removed. None is a removal.
    #[cfg(feature = "lab")]
    pub stand: std::collections::BTreeMap<i64, Option<String>>,
}

struct Search {
    name: Username,
    progress: Progress,
}

pub enum Progress {
    Asking(u64),
    Found(Found),
    Nobody,
    Failed(Failure),
}

#[derive(Clone, Copy)]
struct Unsure {
    peer: PeerId,
    adding: bool,
}

struct Sent {
    request: u64,
    peer: PeerId,
    adding: bool,
    /// The worker submits nothing once this is gone.
    _ticket: Arc<()>,
}

/// The confirmation belongs to this person only. It disappears together with
/// the connection, the account or the list row it was opened for.
pub struct Window {
    pub peer: PeerId,
    pub name: Zeroizing<String>,
    pub stage: Stage,
    /// Not drawn in this stage yet.
    pub fresh: bool,
    /// When it was first drawn in this stage.
    pub shown: f64,
    opener: Id,
    /// Takes the focus instead when the change has removed the opener.
    fallback: Id,
}

pub enum Stage {
    /// Asking for the names and whether the phone number is hidden.
    Reading(u64),
    Unread(Failure),
    /// This person cannot be added.
    Barred(Standing),
    Add(Form),
    Remove(Option<Note>),
    /// Holds the form while its answer is awaited. None is a removal.
    Sending(Option<Form>),
    Unknown,
    /// The confirmed state was no longer true, so nothing was sent.
    Outdated,
}

/// Why the confirmed change certainly did not happen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Note {
    Unsent,
    Refused(Failure),
}

pub struct Form {
    pub first: Zeroizing<String>,
    pub last: Zeroizing<String>,
    /// These names are no longer only the ones from the card.
    pub typed: bool,
    pub share_phone: bool,
    /// Whether this choice exists for this person at all.
    pub asks_phone: bool,
    /// This look at the person has shown that the removal did happen.
    pub removed: bool,
    pub note: Option<Note>,
}

impl Form {
    fn new(card: Card, removed: bool) -> Self {
        Self {
            first: Zeroizing::new(card.first),
            last: Zeroizing::new(card.last),
            typed: false,
            share_phone: false,
            asks_phone: card.asks_phone,
            removed,
            note: None,
        }
    }

    fn change(&self) -> Change {
        Change::Add {
            first: name_part(&self.first),
            last: name_part(&self.last),
            asks_phone: self.asks_phone,
            share_phone: self.asks_phone && self.share_phone,
        }
    }

    pub fn complete(&self) -> bool {
        self.change().valid()
    }
}

impl Sent {
    fn unsure(&self) -> Unsure {
        Unsure {
            peer: self.peer,
            adding: self.adding,
        }
    }
}

impl People {
    /// No other change may be started until its answer or a new list arrives.
    pub fn blocked(&self) -> bool {
        self.sent.is_some() || self.unsure.is_some()
    }

    pub fn unsure(&self) -> bool {
        self.unsure.is_some()
    }

    /// Whether this person is being added or removed right now.
    pub fn changing(&self, peer: PeerId) -> Option<bool> {
        let sent = self.sent.as_ref().filter(|sent| sent.peer == peer)?;
        Some(sent.adding)
    }

    pub(crate) fn modal_open(&self) -> bool {
        self.window.is_some()
    }

    pub fn take_window(&mut self) -> Option<Window> {
        self.window.take()
    }

    pub fn put_window(&mut self, window: Window) {
        self.window = Some(window);
    }

    pub fn take_focus(&mut self) -> Option<Id> {
        self.focus.take()
    }

    /// Another page. A change already confirmed goes on and is reported there.
    pub(super) fn leave(&mut self) {
        self.search = None;
        self.window = None;
        self.focus = None;
    }

    /// The account, its connection or the unlocked profile is going away.
    pub fn revoke(&mut self) {
        self.leave();
        self.unsure = self.sent.take().map(|sent| sent.unsure()).or(self.unsure);
    }

    /// A complete new list shows what the last change has led to.
    pub(super) fn relisted(&mut self) {
        self.unsure = None;
    }

    fn close(&mut self, changed: bool) {
        if let Some(window) = self.window.take() {
            self.focus = Some(if changed {
                window.fallback
            } else {
                window.opener
            });
        }
    }
}

impl Contacts {
    pub fn listed(&self, peer: PeerId) -> Option<&ContactRow> {
        let rows = self.list.rows(self.scope);
        rows.iter().find(|row| row.peer == peer)
    }

    /// Whether this person is a contact, unless the list cannot tell now.
    pub fn certain(&self, peer: PeerId) -> Option<bool> {
        let sure = self.state() == State::Ready && !self.people.unsure();
        sure.then(|| self.listed(peer).is_some())
    }
}

impl Window {
    /// The list must not contradict what the user is confirming.
    fn current(&self, contacts: &Contacts) -> bool {
        let row = contacts.listed(self.peer);
        match self.stage {
            Stage::Reading(_) | Stage::Unread(_) | Stage::Add(_) => row.is_none(),
            Stage::Remove(_) => row.is_some_and(|row| row.name().unwrap_or_default() == *self.name),
            _ => true,
        }
    }
}

impl Model {
    /// What has become of the search for the name which is typed now.
    pub fn person_search(&self) -> Option<&Progress> {
        let name = Username::parse(&self.contacts.query)?;
        let search = self.contacts.people.search.as_ref()?;
        (search.name == name).then_some(&search.progress)
    }

    /// The explicit request to look for the typed name on the server.
    pub fn search_person(&mut self) {
        let Some(name) = Username::parse(&self.contacts.query) else {
            return;
        };
        if self.auth != Auth::Authorized
            || matches!(self.person_search(), Some(Progress::Asking(_)))
        {
            return;
        }
        let request = self.ask_person(Ask::Find(name.clone()));
        self.contacts.people.search = Some(Search {
            name,
            progress: Progress::Asking(request),
        });
    }

    fn ask_person(&mut self, ask: Ask) -> u64 {
        self.next_request += 1;
        let request = self.next_request;
        self.commands.push(Command::Person { request, ask });
        request
    }

    /// A list which is still on its way could contradict the window, or be
    /// taken for the proof of a later change.
    fn may_change_contact(&self, peer: PeerId) -> bool {
        self.may_ask_about(peer) && !self.contacts.people.blocked()
    }

    /// Looking at the person changes nothing. After an unknown result it is
    /// the only way out for an account whose list cannot be loaded.
    pub fn may_ask_about(&self, peer: PeerId) -> bool {
        let people = &self.contacts.people;
        self.auth == Auth::Authorized
            && peer.0 > 0
            && people.sent.is_none()
            && people.unsure.is_none_or(|unsure| unsure.peer == peer)
            && self.contacts.state() != State::Loading
    }

    /// Open the window of a new contact. It asks for the person's names first.
    pub fn begin_adding(&mut self, peer: PeerId, name: &str, opener: Id, fallback: Id) {
        if !self.may_ask_about(peer) || self.contacts.listed(peer).is_some() {
            return;
        }
        let request = self.ask_person(Ask::Card(peer));
        self.contacts.people.window = Some(Window {
            peer,
            name: Zeroizing::new(name.to_owned()),
            stage: Stage::Reading(request),
            fresh: true,
            shown: 0.,
            opener,
            fallback,
        });
    }

    /// Open the confirmation for a person in the shown list.
    pub fn begin_removing(&mut self, peer: PeerId, opener: Id, fallback: Id) {
        if !self.may_change_contact(peer) {
            return;
        }
        let Some(row) = self.contacts.listed(peer) else {
            return;
        };
        self.contacts.people.window = Some(Window {
            peer,
            name: Zeroizing::new(row.name().unwrap_or_default().to_owned()),
            stage: Stage::Remove(None),
            fresh: true,
            shown: 0.,
            opener,
            fallback,
        });
    }

    /// Close a window whose confirmation has lost its meaning.
    pub fn check_contact_window(&mut self) {
        let window = self.contacts.people.window.as_ref();
        if window.is_some_and(|window| !window.current(&self.contacts)) {
            self.contacts.people.close(false);
            self.warn(OUTDATED);
        }
    }

    pub fn close_contact_window(&mut self) {
        self.contacts.people.close(false);
    }

    /// The names could not be read. The user asks for them once more.
    pub fn reread_contact(&mut self) {
        let window = self.contacts.people.window.as_ref();
        let unread = window.filter(|window| matches!(window.stage, Stage::Unread(_)));
        let Some(peer) = unread.map(|window| window.peer) else {
            return;
        };
        if self.auth == Auth::Authorized {
            let request = self.ask_person(Ask::Card(peer));
            if let Some(window) = &mut self.contacts.people.window {
                window.stage = Stage::Reading(request);
                window.fresh = true;
            }
        }
    }

    /// The button in the window. Only this sends a change, and only once.
    pub fn confirm_contact(&mut self) {
        self.check_contact_window();
        let Some(mut window) = self.contacts.people.window.take() else {
            return;
        };
        if self.may_change_contact(window.peer) {
            let change = match &window.stage {
                Stage::Add(form) => Some(form.change()).filter(Change::valid),
                Stage::Remove(_) => Some(Change::Remove),
                _ => None,
            };
            if let Some(change) = change {
                let ticket = Arc::new(());
                let peer = window.peer;
                let adding = matches!(change, Change::Add { .. });
                let request = self.ask_person(Ask::Change {
                    peer,
                    change,
                    ticket: Arc::downgrade(&ticket),
                });
                self.contacts.people.sent = Some(Sent {
                    request,
                    peer,
                    adding,
                    _ticket: ticket,
                });
                window.stage = match window.stage {
                    Stage::Add(form) => Stage::Sending(Some(form)),
                    _ => Stage::Sending(None),
                };
                window.fresh = true;
            }
        }
        self.contacts.people.window = Some(window);
    }

    pub(in crate::model) fn person_answered(
        &mut self,
        request: u64,
        result: Result<Answer, Failure>,
    ) {
        let people = &mut self.contacts.people;
        let mut settled = false;
        if let Some(search) = &mut people.search
            && matches!(search.progress, Progress::Asking(asked) if asked == request)
        {
            search.progress = match result {
                Ok(Answer::Found(Some(found))) => Progress::Found(found),
                Ok(Answer::Found(None)) => Progress::Nobody,
                Ok(_) => Progress::Failed(Failure::Unsupported),
                Err(error) => Progress::Failed(error),
            };
        } else if let Some(window) = &mut people.window
            && matches!(window.stage, Stage::Reading(asked) if asked == request)
        {
            window.stage = match result {
                Ok(Answer::Card(card)) if card.peer == window.peer => {
                    let known = people.unsure.take_if(|unsure| unsure.peer == card.peer);
                    settled = known.is_some();
                    match card.standing {
                        Standing::Stranger => {
                            let removed = known.is_some_and(|unsure| !unsure.adding);
                            Stage::Add(Form::new(card, removed))
                        }
                        standing => Stage::Barred(standing),
                    }
                }
                Ok(_) => Stage::Unread(Failure::Unsupported),
                Err(error) => Stage::Unread(error),
            };
            window.fresh = true;
        } else if let Some(sent) = people.sent.take_if(|sent| sent.request == request) {
            self.contact_settled(sent, result);
        }
        if settled {
            self.drop_advice(UNCERTAIN);
        }
    }

    fn contact_settled(&mut self, sent: Sent, result: Result<Answer, Failure>) {
        // Only these say that the change certainly did not happen.
        let note = match result {
            Ok(Answer::Changed(Outcome::Done(contact))) if contact.peer == sent.peer => {
                self.contact_changed(contact, sent.adding);
                if self.contacts.people.changing_window(sent.peer).is_some() {
                    self.contacts.people.close(true);
                }
                let done = if sent.adding {
                    "Контакт добавлен."
                } else {
                    "Контакт удалён. Чат с ним остался."
                };
                // A change starts only when nothing about the last one is open.
                self.drop_advice(UNCERTAIN);
                self.say(done);
                return;
            }
            Ok(Answer::Changed(Outcome::Unsent)) => Some(Note::Unsent),
            Err(
                error @ (Failure::Stale
                | Failure::Changed
                | Failure::Denied
                | Failure::FloodWait(_)
                | Failure::Busy
                | Failure::Input
                | Failure::State
                | Failure::UnknownPeer
                | Failure::Unsupported),
            ) => Some(Note::Refused(error)),
            _ => None,
        };
        if note.is_none() {
            self.contacts.people.unsure = Some(sent.unsure());
        }
        let Some(window) = self.contacts.people.changing_window(sent.peer) else {
            // The window was closed, so the answer appears above the page.
            self.warn(match note {
                None => UNCERTAIN.into(),
                Some(note) => format!("{} {}", not_done(sent.adding), reason(note)),
            });
            return;
        };
        let form = match std::mem::replace(&mut window.stage, Stage::Unknown) {
            Stage::Sending(form) => form,
            _ => None,
        };
        window.stage = match (note, form) {
            (None, _) => Stage::Unknown,
            (Some(Note::Refused(Failure::Changed)), _) => Stage::Outdated,
            (note, Some(form)) => Stage::Add(Form { note, ..form }),
            (note, None) => Stage::Remove(note),
        };
        window.fresh = true;
    }

    /// The list, the found person and the chat show the confirmed state.
    fn contact_changed(&mut self, contact: Contact, adding: bool) {
        let Contact { peer, name } = contact;
        let scope = self.contacts.scope;
        let list = &mut self.contacts.list;
        let input = ContactInput {
            peer,
            display_name: &name,
            listed: true,
        };
        if adding {
            list.put(scope, input);
        } else {
            list.remove(scope, peer);
        }
        self.contacts.filter();
        self.refresh_group();
        if let Some(Search {
            progress: Progress::Found(found),
            ..
        }) = &mut self.contacts.people.search
            && found.peer == peer
            && !name.is_empty()
        {
            found.name.clone_from(&name);
        }
        if let Some(&index) = self.indices.get(&peer)
            && !name.is_empty()
        {
            self.dialogs[index].title = name;
            self.refresh_filter_row(index);
        }
    }

    /// The connection is gone, and with it every confirmation and answer.
    pub(in crate::model) fn suspend_contacts(&mut self) {
        self.revoke_contact_change();
        self.contacts.suspend();
    }

    /// The profile is about to be locked or left. A request which waits in the
    /// queue is not sent any more. One already sent stays unknown.
    pub fn revoke_contact_change(&mut self) {
        let people = &self.contacts.people;
        // A window which says so disappears, perhaps before it was read.
        let unread = |window: &Window| matches!(window.stage, Stage::Unknown);
        let unclear = people.sent.is_some() || people.window.as_ref().is_some_and(unread);
        self.contacts.people.revoke();
        if unclear {
            self.warn(UNCERTAIN);
        }
    }
}

impl People {
    /// The window which waits for the answer about this person.
    fn changing_window(&mut self, peer: PeerId) -> Option<&mut Window> {
        self.window
            .as_mut()
            .filter(|window| window.peer == peer && matches!(window.stage, Stage::Sending(_)))
    }
}

pub fn not_done(adding: bool) -> &'static str {
    if adding {
        "Контакт не добавлен."
    } else {
        "Контакт не удалён."
    }
}

pub fn reason(note: Note) -> String {
    match note {
        Note::Unsent => "Telegram не ответил на проверку перед изменением.".into(),
        Note::Refused(Failure::Changed) => OUTDATED.into(),
        Note::Refused(error) => crate::errors::network(error),
    }
}
