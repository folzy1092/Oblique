// SPDX-License-Identifier: GPL-3.0-or-later
//! The program while nobody looks at its window (OB-NOTIFY-01).
//!
//! eframe calls only `logic` for a minimised window. A window which is not
//! shown at all still gets whole frames, so being in the tray is a state of
//! our own.
use super::{AfterSave, App, Command, Page};
use crate::desktop_shell::{Link, Look, Shell, Signal, farewell};
use crate::model::{Model, Seen};
use crate::notices::{Act, Arrival, Notices};
use crate::notification_policy::{self as policy, Call, Now};
use eframe::egui;
use oblique_telegram::{self as tg, PeerId, dialog_mute::UnixTime};
use std::time::{Duration, Instant, SystemTime};

/// The chat of a notification may still be loading after a reconnect.
const OPENING: Duration = Duration::from_secs(30);
/// Between two counts of a long chat list, and the longest time for which an
/// expired mute setting may go unnoticed.
const COUNTING: Duration = Duration::from_millis(250);
const RECOUNT: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct Desk {
    /// Absent where the system has none, in the lab and in tests.
    pub(super) shell: Option<Box<dyn Shell>>,
    /// The window has been put away into the tray.
    pub(super) hidden: bool,
    /// Windows itself shows its lock screen.
    pub(super) screen_locked: bool,
    pub(super) notices: Notices,
    /// Everything up to `here` belongs to this account and connection.
    scope: Option<tg::Scope>,
    pub(super) link: Link,
    parting: Option<Parting>,
    /// The connection has ended for good, and nobody was looking.
    alarm: bool,
    /// Until this second by Telegram's clock the person is or was active on
    /// another device, and before this window.
    elsewhere: Option<i32>,
    here: Option<i64>,
    /// A second start has been told to wait for the end of this one.
    ending: bool,
    /// What the shell has been told last.
    look: Option<Look>,
    /// The question about a failed save has been brought to the person.
    asked: bool,
    pub(super) count: Count,
    /// The choice of the open profile. It holds behind the lock too, but a
    /// program which was never unlocked closes at once.
    pub(super) to_tray: Option<bool>,
    /// The chat of a notification which was pressed.
    pub(super) wanted: Option<(tg::Scope, PeerId, Instant)>,
    #[cfg(feature = "lab")]
    pub(super) stand: (u8, Option<Instant>),
}

#[derive(Default)]
pub(super) struct Count {
    /// Events have come since the last count.
    pub(super) changed: bool,
    last: Option<(Instant, bool)>,
    /// A chat gets its sound back then, and counts.
    due: Option<Instant>,
    result: (u32, bool),
    /// What each chat had before a break, until the list has been read again.
    before: Vec<(PeerId, u32, bool)>,
}

/// What the person has asked for ends the connection too.
#[derive(Clone, Copy, PartialEq)]
enum Parting {
    Disconnect,
    SignOut,
}

/// The session itself is over or belongs to somebody else now. A full disk is
/// no such end.
fn ends_session(error: tg::Failure) -> bool {
    use tg::{Failure::*, VaultError::*};
    matches!(
        error,
        Revoked | ConflictingSession | Identity | Credentials | Vault(Corrupt | Locked)
    )
}

impl Desk {
    /// The answer to a sign-out is only a lost connection.
    pub(super) fn submitted(&mut self, command: &Command) {
        match command {
            Command::Logout => self.parting = Some(Parting::SignOut),
            Command::Disconnect => self.parting = Some(Parting::Disconnect),
            _ => (),
        }
    }

    /// A sign-out is on its way.
    pub(super) fn signs_out(&self) -> bool {
        self.parting == Some(Parting::SignOut)
    }

    /// Another account, or this one opened again.
    fn enter(&mut self, model: &Model) {
        if self.scope.replace(model.scope) != Some(model.scope) {
            self.link = match model.auth {
                tg::Auth::Authorized => Link::Up,
                _ => Link::Idle,
            };
            (self.alarm, self.parting) = (false, None);
            (self.elsewhere, self.here) = (None, None);
            self.count = Default::default();
        }
    }

    /// Give an event of the account to the model and hear what is new in it.
    pub(super) fn deliver(&mut self, model: &mut Model, mut event: tg::Event) {
        self.enter(model);
        self.follow(&event);
        let news = self.overhear(model, &mut event);
        self.count.changed = true;
        if matches!(event, tg::Event::Auth(tg::Auth::Offline)) && model.shows_chats() {
            let now = server_time(model);
            let missing = |(peer, ..): &(PeerId, u32, bool)| model.dialog(*peer).is_none();
            self.count.before.retain(missing);
            self.count.before.extend(model.unread_chats(now));
        }
        model.ingest(model.scope, event);
        self.hear(model, news);
    }

    fn lose(&mut self) {
        self.link = Link::Lost;
        self.alarm = true;
    }

    /// The worker itself knows best whether a break is over without the
    /// person. Such a one is no reason to disturb anybody.
    fn repaired(&mut self, by_itself: bool) {
        match (self.link, by_itself) {
            (Link::Broken, false) => self.lose(),
            (Link::Lost, true) => self.link = Link::Broken,
            _ => (),
        }
    }

    /// What becomes of the connection.
    fn follow(&mut self, event: &tg::Event) {
        use tg::Auth::*;
        if let tg::Event::Auth(auth) = event {
            let parting = self.parting.take();
            match (auth, self.link) {
                (Authorized, _) => self.link = Link::Up,
                (RestoreRejected, _) => self.lose(),
                (Offline, _) if parting.is_some() => self.link = Link::Idle,
                (Offline, Link::Up) => self.link = Link::Broken,
                (Offline, _) => (),
                _ => self.link = Link::Idle,
            }
            // A lost connection takes nothing back, its messages are still
            // unread. The end of the session does.
            let over = !matches!(auth, Authorized | Offline);
            if over || parting == Some(Parting::SignOut) {
                self.notices.clear();
            }
        } else if matches!(event, tg::Event::Repairing) {
            if self.link == Link::Up {
                self.link = Link::Broken;
            }
            // The worker has refused a sign-out which was on its way. The end
            // of this break must not pass for it.
            self.parting.take_if(|p| *p == Parting::SignOut);
        } else if let Some(error) = event.failure() {
            use tg::Failure::{Busy, FloodWait, Pending};
            let general = matches!(event, tg::Event::Failed(_));
            if self.link != Link::Up && ends_session(error) {
                self.notices.clear();
            } else if general && matches!(error, Busy | FloodWait(_) | Pending) {
                // The sign-out has been refused, and the account stays.
                self.parting = None;
            }
        }
    }

    /// Before the model takes an event: only the event itself tells whether a
    /// message has just been delivered.
    fn overhear(&mut self, model: &Model, event: &mut tg::Event) -> Option<Arrival> {
        use tg::Event::{Message, RecoveredMessage};
        let message = match event {
            Message(message) | RecoveredMessage(message) => message,
            tg::Event::Deleted { peer, ids } => {
                self.notices.deleted(*peer, ids);
                return None;
            }
            tg::Event::Unsigned(news) => {
                for (channel, author) in news {
                    let name = policy::author_name(author);
                    self.notices.unsigned(*channel, name.as_deref());
                }
                return None;
            }
            tg::Event::ChatRemoved {
                peer,
                result: Ok(_),
                ..
            } => {
                self.notices.forget(*peer);
                self.count.before.retain(|(left, ..)| left != peer);
                return None;
            }
            tg::Event::Elsewhere(date) => {
                self.elsewhere = Some(*date);
                return None;
            }
            _ => return None,
        };
        let news = message.extra.delivery.take();
        self.shell.as_ref()?;
        let (peer, id, expires) = (message.peer, message.id, message.extra.expires);
        let content = || policy::content(message);
        self.notices.edited(peer, id, expires, content);
        let news = news?;
        let now = server_time(model).seconds();
        Some(Arrival {
            peer,
            id,
            date: message.date,
            content: policy::content(message),
            call: Call {
                silent: news.silent,
                mention: news.mention,
                scheduled: message.extra.scheduled,
            },
            expires,
            wait: (!news.missed).then(|| policy::ripening(now, self.elsewhere, self.here)),
        })
    }

    /// And after it.
    fn hear(&mut self, model: &Model, arrival: Option<Arrival>) {
        // It may have been deleted before it could be delivered.
        if let Some(arrival) = arrival
            && !model.withdrawn(arrival.peer, arrival.id)
        {
            self.notices.arrived(model.scope, arrival, Instant::now());
        }
    }
}

/// Seconds since 1970 by Telegram's clock, or by this computer's until a
/// connection has told it.
pub(super) fn server_time(model: &Model) -> UnixTime {
    let local = || {
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .ok()
    };
    let now = model.server_now().or_else(local).unwrap_or_default();
    let seconds = i64::try_from(now.as_secs()).unwrap_or(i64::MAX);
    UnixTime::new(seconds).expect("not negative")
}

impl App {
    /// `focused` and the time of a skipped frame are old, the viewport is not.
    pub(super) fn unseen(&self, ctx: &egui::Context) -> bool {
        self.desk.hidden || ctx.input(|i| i.viewport().visible() == Some(false))
    }

    /// The lock or the end has begun.
    fn protecting(&self) -> bool {
        self.protection.is_some()
            || self.shield.is_some()
            || self.joining
            || matches!(self.pending, Some(AfterSave::Lock | AfterSave::Close))
    }

    /// The lock closes the connection, so there is nothing to tell either.
    fn locked(&self) -> bool {
        #[cfg(feature = "lab")]
        let open = self.local.is_some() || self.startup.lab;
        #[cfg(not(feature = "lab"))]
        let open = self.local.is_some();
        !open || self.protecting()
    }

    /// Bring the window up from wherever it is. The order matters: Windows
    /// gives the focus only to a window which is shown.
    fn reveal(&mut self, ctx: &egui::Context) {
        use egui::ViewportCommand::{Focus, Minimized, Visible};
        self.desk.hidden = false;
        for command in [Visible(true), Minimized(false), Focus] {
            ctx.send_viewport_cmd(command);
        }
        ctx.request_repaint();
    }

    fn hide(&mut self, ctx: &egui::Context) {
        if self.desk.shell.as_ref().is_some_and(|shell| shell.tray()) {
            self.photo_viewer_revoke = true;
            crate::chats::revoke_inline_copy(ctx);
            crate::chats::global_search::cancel_with_context(&mut self.model, ctx);
            crate::chats::pinned_bar::close_all(&mut self.model);
            self.desk.hidden = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
    }

    /// The close button puts the window away. False if the program has to end:
    /// without an icon nothing could bring the window back, and only another
    /// program or Windows itself can close a hidden window.
    pub(super) fn close_to_tray(&mut self, ctx: &egui::Context) -> bool {
        let asked = ctx.input(|i| i.viewport().close_requested());
        if !asked || self.desk.hidden || self.protecting() || self.desk.to_tray != Some(true) {
            return false;
        }
        self.hide(ctx);
        if !self.desk.hidden {
            return false;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        if !self.locked() && !self.settings.notices.tray_told {
            self.settings.notices.tray_told = true;
            self.dirty(ctx);
            let (link, notices) = (self.desk.link, self.settings.notices.enabled);
            if let Some(shell) = &mut self.desk.shell {
                let tells = notices && shell.obstacle().is_none();
                shell.stays(&farewell(link, tells));
            }
        }
        true
    }

    /// What the person did in the tray, with a notification or by starting the
    /// program again.
    pub(super) fn follow_signals(&mut self, ctx: &egui::Context) {
        let Some(shell) = &mut self.desk.shell else {
            return;
        };
        for signal in shell.signals() {
            match signal {
                Signal::Come => self.reveal(ctx),
                // Behind another window it comes up first.
                Signal::Icon { front: true } if !self.unseen(ctx) => self.hide(ctx),
                Signal::Icon { .. } => self.reveal(ctx),
                Signal::Window if self.unseen(ctx) => self.reveal(ctx),
                Signal::Window => self.hide(ctx),
                Signal::Pressed(key, turn) => {
                    let peer = self.desk.notices.answered(key, turn);
                    let scope = self.model.scope;
                    self.desk.wanted = peer.map(|peer| (scope, peer, Instant::now()));
                    self.reveal(ctx);
                }
                Signal::Dismissed(key, turn) => {
                    self.desk.notices.answered(key, turn);
                }
                Signal::Notices if !self.locked() => {
                    self.settings.notices.enabled ^= true;
                    self.dirty(ctx);
                }
                Signal::Streamer if !self.locked() => {
                    self.photo_viewer_revoke = true;
                    crate::chats::revoke_inline_copy(ctx);
                    let on = self.settings.theme.streamer.on();
                    let mode = crate::streamer::MODE;
                    self.settings.theme.streamer.set(mode, !on);
                    if !on {
                        crate::chats::global_search::cancel_with_context(&mut self.model, ctx);
                        crate::chats::pinned_bar::close_all(&mut self.model);
                    }
                    self.dirty(ctx);
                }
                Signal::Notices | Signal::Streamer => (),
                Signal::Locked(on) => {
                    self.photo_viewer_revoke |= on;
                    if on {
                        crate::chats::revoke_inline_copy(ctx);
                        crate::chats::global_search::cancel_with_context(&mut self.model, ctx);
                        crate::chats::pinned_bar::close_all(&mut self.model);
                    }
                    self.desk.screen_locked = on;
                }
                Signal::Quit => self.request_protection(ctx, AfterSave::Close),
            }
        }
        self.tell_ending();
    }

    /// While the program closes, a second start waits for its end. A window
    /// which comes up only to vanish would be no answer.
    fn tell_ending(&mut self) {
        let close = Some(AfterSave::Close);
        let ending = self.protection == close || self.pending == close;
        if let Some(shell) = &mut self.desk.shell
            && std::mem::replace(&mut self.desk.ending, ending) != ending
        {
            shell.ending(ending);
        }
    }

    /// Open the chat of a pressed notification. An open question of the window
    /// keeps its place until it is answered.
    fn open_wanted(&mut self, ctx: &egui::Context) {
        let Some((scope, peer, at)) = self.desk.wanted else {
            return;
        };
        if scope != self.model.scope || self.locked() || at.elapsed() > OPENING {
            self.desk.wanted = None;
            return;
        }
        // An open photograph is no question. It closes and shows the chat.
        let modal = ctx.memory(|m| m.top_modal_layer().is_some());
        let busy = self.model.change.is_some() || modal && !self.photo_viewer.is_open();
        if busy || self.model.dialog(peer).is_none() {
            return;
        }
        self.desk.wanted = None;
        self.photo_viewer_revoke = true;
        if self.page != Page::Chats {
            self.go(Page::Chats);
        }
        if self.page == Page::Chats
            && ![self.model.primary, self.model.secondary].contains(&Some(peer))
        {
            self.model.open_contact(peer);
        }
    }

    /// The number of unread messages, counted only after something has changed.
    fn unread(&mut self, ctx: &egui::Context, now: &Now, at: Instant) -> (u32, bool) {
        let with_muted = now.choices.count_muted;
        let count = &mut self.desk.count;
        if let Some((last, same)) = count.last
            && same == with_muted
        {
            let wait = if count.changed { COUNTING } else { RECOUNT };
            let passed = at.saturating_duration_since(last);
            let next = if count.changed {
                Some(wait.saturating_sub(passed))
            } else {
                count.due.map(|due| due.saturating_duration_since(at))
            };
            if passed < wait && next.is_none_or(|next| !next.is_zero()) {
                if let Some(next) = next {
                    ctx.request_repaint_after(next);
                }
                return count.result;
            }
        }
        count.changed = false;
        count.last = Some((at, with_muted));
        let sound = self.model.next_sound(now.time);
        count.due = sound.and_then(|rest| at.checked_add(rest));
        if let Some(due) = count.due {
            ctx.request_repaint_after(due - at);
        }
        if self.model.list_read() {
            count.before.clear();
        }
        // After a break the list comes in parts. A chat which has not come yet
        // keeps what it had.
        let model = &self.model;
        let before = count.before.iter().copied();
        let before = before.filter(|(peer, ..)| model.dialog(*peer).is_none());
        count.result = Model::unread_sum(model.unread_chats(now.time).chain(before), with_muted);
        count.result
    }

    /// Show, correct and take back notifications, and the number of unread
    /// messages.
    pub(super) fn notify(&mut self, ctx: &egui::Context) {
        let ask = self.shield.is_some();
        if ask && !std::mem::replace(&mut self.desk.asked, ask) && self.unseen(ctx) {
            // Only the person can decide about changes which were not saved.
            self.reveal(ctx);
        }
        self.desk.asked = ask;
        self.tell_ending();
        if self.joining {
            // A second start now waits for the end instead of calling a window
            // which is about to close.
            self.desk.shell = None;
        }
        if self.desk.shell.is_none() {
            return;
        }
        self.desk.enter(&self.model);
        // While the chats are held the worker has said so itself. What it does
        // at this moment can already belong to the next event.
        if self.model.auth == tg::Auth::Offline && self.model.held.is_none() {
            let by_itself = self.repairs();
            self.desk.repaired(by_itself);
        }
        self.open_wanted(ctx);
        let now = Now {
            choices: self.settings.notices,
            time: server_time(&self.model),
            locked: self.locked(),
            // Others can read the lock screen of the computer.
            streamer: self.settings.theme.streamer.on() || self.desk.screen_locked,
        };
        let unseen = self.unseen(ctx);
        // The focus of a skipped frame is known only to the raw input.
        let active = !unseen && ctx.input(|i| i.raw.focused) && !self.model.away;
        if active {
            self.desk.here = Some(now.time.seconds());
        }
        let front = if active && self.page == Page::Chats {
            self.model.drawn
        } else {
            [None; 2]
        };
        let at = Instant::now();
        if !now.locked {
            self.desk.to_tray = Some(now.choices.to_tray);
        }
        let link = self.desk.link;
        // The window itself tells about the end of the connection.
        self.desk.alarm &= unseen && link == Link::Lost;
        let (unread, muted) = if now.locked || matches!(link, Link::Idle | Link::Lost) {
            // Nobody knows the number of an account which is not connected.
            self.desk.count = Default::default();
            (0, false)
        } else {
            self.unread(ctx, &now, at)
        };
        let look = Look {
            unread,
            muted,
            unlocked: !now.locked,
            unseen,
            notices: now.choices.enabled,
            streamer: self.settings.theme.streamer.on(),
            link,
        };
        let model = &self.model;
        let listed = model.chats_listed();
        let chats = Seen { model, front };
        let desk = &mut self.desk;
        let acts = desk
            .notices
            .tick(model.scope, at, &now, listed, desk.alarm, &chats);
        let Some(shell) = &mut self.desk.shell else {
            return;
        };
        if self.desk.look.as_ref() != Some(&look) {
            shell.look(&look);
            self.desk.look = Some(look);
        }
        for act in acts {
            match act {
                Act::Show(notice) => shell.show(notice),
                Act::Remove(key) => shell.remove(key),
                Act::Clear => shell.clear(),
                Act::Find(peer) => self.model.find_for_notice(peer),
                Act::Flash if !active => {
                    let call = egui::UserAttentionType::Informational;
                    ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(call));
                }
                Act::Flash => (),
            }
        }
        if let Some(due) = self.desk.notices.due(at, now.time) {
            ctx.request_repaint_after(due - at);
        }
    }

    /// What nobody has asked for: the settings which chats inherit, the
    /// folders, chats with news outside the list and the rest of the list.
    pub(super) fn ask_about_chats(&mut self, ctx: &egui::Context) {
        self.model.request_notify_defaults();
        self.model.request_folders();
        let list = match self.desk.shell {
            Some(_) => self.model.read_list(),
            None => None,
        };
        for wait in list.into_iter().chain(self.model.chats_due()) {
            ctx.request_repaint_after(wait);
        }
    }

    /// Nothing leaves behind the cover of a lock or of closing.
    fn covered(&self) -> bool {
        self.pending.is_some() || self.protection.is_some() || self.shield.is_some() || self.joining
    }

    /// A drawn frame sends its commands at the end. Without a picture the
    /// account must go on as well: lists after a reconnect and drafts. People
    /// who were confirmed for a group do not wait for any window, nor does a
    /// message whose key was pressed while the one before it was prepared.
    pub(super) fn work_unseen(&mut self, ctx: &egui::Context) {
        if self.covered() {
            self.model.forget_next_sends();
            return;
        }
        if self.save_error {
            self.model.forget_next_sends();
        }
        self.model.send_next();
        let unseen = self.unseen(ctx);
        if unseen {
            // Nobody is on the screen, so no visit has to wake the window.
            if std::mem::take(&mut self.model.drawn) != [None; 2] {
                self.tell_drawn(ctx);
            }
            self.ask_about_chats(ctx);
            self.model
                .commands
                .retain(|command| !matches!(command, Command::Typing(_)));
        }
        let ready = |command: &mut Command| match command {
            Command::InviteToGroup { .. } | Command::Send { .. } => true,
            // A receipt says that the person has seen the chat.
            Command::Read { .. } | Command::Typing(_) => false,
            _ => unseen,
        };
        let next: Vec<_> = self.model.commands.extract_if(.., ready).collect();
        for command in next {
            self.submit(command);
        }
        if unseen && !self.save_error && self.model.draft_changed && self.save_at.is_none() {
            self.dirty(ctx);
        }
    }

    /// A hidden window has no picture. True if there is nothing to draw.
    pub(super) fn skip_picture(&mut self, ctx: &egui::Context) -> bool {
        if !self.desk.hidden {
            return false;
        }
        self.tell_drawn(ctx);
        if self.job.is_some() || self.wizard.busy() {
            // A panicking worker may not get to issue a repaint.
            ctx.request_repaint_after(Duration::from_millis(150));
        }
        true
    }
}

/// `--lab-notify`: synthetic messages for a look at the real desktop.
#[cfg(feature = "lab")]
impl App {
    /// F7 brings the next of them five seconds later, which leaves the time to
    /// hide the window.
    pub(super) fn stand_calls(&mut self, ctx: &egui::Context) {
        if !self.startup.lab || self.desk.shell.is_none() {
            return;
        }
        // A skipped frame still has the keys of the last picture.
        if !self.unseen(ctx) && ctx.input(|i| i.focused && i.key_pressed(egui::Key::F7)) {
            self.desk.stand.1 = Some(Instant::now() + Duration::from_secs(5));
        }
        let (step, Some(due)) = self.desk.stand else {
            return;
        };
        let left = due.saturating_duration_since(Instant::now());
        if !left.is_zero() {
            ctx.request_repaint_after(left);
            return;
        }
        self.desk.stand = ((step + 1) % 4, None);
        for event in self.stand_events(step) {
            self.desk.deliver(&mut self.model, event);
        }
        ctx.request_repaint();
    }

    fn stand_events(&self, step: u8) -> Vec<tg::Event> {
        use tg::dialog_mute::{DialogMute, MuteSetting};
        const PEERS: [PeerId; 3] = [PeerId(2), PeerId(4), PeerId(8)];
        // Marked as the worker marks what it has just received.
        let message = |peer, later: i32, text: &str, missed| {
            let last = self.model.dialog(peer).map_or(0, |d| d.top_message.0);
            let news = tg::News {
                missed,
                ..Default::default()
            };
            tg::Message {
                peer,
                id: tg::MessageId(last + later),
                text: text.into(),
                text_kind: tg::TextKind::Plain,
                outgoing: false,
                date: 0,
                edited: false,
                document: None,
                byline: Default::default(),
                extra: tg::Extra {
                    delivery: tg::Delivery::new(news),
                    ..Default::default()
                },
            }
        };
        let [first, ..] = PEERS;
        match step {
            0 => {
                let mute = DialogMute::Explicit(MuteSetting::Audible);
                let heard = PEERS.map(|peer| tg::Event::DialogMute { peer, mute });
                let new = message(first, 1, "Синтетическое сообщение", false);
                heard.into_iter().chain([tg::Event::Message(new)]).collect()
            }
            1 => ["Ещё одно", "И <третье> & последнее"]
                .into_iter()
                .zip(1..)
                .map(|(text, later)| tg::Event::Message(message(first, later, text, false)))
                .collect(),
            2 => PEERS
                .map(|peer| tg::Event::Message(message(peer, 1, "Пропущенное", true)))
                .into(),
            _ => PEERS
                .map(|peer| {
                    let last = message(peer, 0, "", false).id.0;
                    tg::Event::Deleted {
                        peer: Some(peer),
                        ids: (last - 3..=last).map(tg::MessageId).collect(),
                    }
                })
                .into(),
        }
    }
}
