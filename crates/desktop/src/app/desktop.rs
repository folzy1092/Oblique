// SPDX-License-Identifier: GPL-3.0-or-later
//! The program while nobody looks at its window (OB-NOTIFY-01).
//!
//! eframe calls only `logic` for a minimised window. A window which is not
//! shown at all still gets whole frames, so being in the tray is a state of
//! our own.
use super::{AfterSave, App, Command, Page};
use crate::desktop_shell::Shell;
use crate::model::Model;
use crate::notices::{Act, Arrival, Notices};
use crate::notification_policy::{self as policy, Now};
use eframe::egui;
use oblique_telegram::{self as tg, PeerId, dialog_mute::UnixTime};
use std::collections::VecDeque;
use std::time::{Duration, Instant, SystemTime};

/// Seconds after which a message of an unlisted chat is no longer new.
const NEW: i64 = 120;

#[derive(Default)]
pub(super) struct Desk {
    /// Absent where the system has none, in the lab and in tests.
    pub(super) shell: Option<Box<dyn Shell>>,
    /// The window has been put away into the tray.
    pub(super) hidden: bool,
    pub(super) notices: Notices,
    /// Chats to ask for, one at a time.
    find: VecDeque<PeerId>,
    /// The account is signing out.
    leaving: bool,
}

impl Desk {
    /// The answer to a sign-out is only a lost connection.
    pub(super) fn submitted(&mut self, command: &Command) {
        self.leaving |= matches!(command, Command::Logout);
    }

    /// Give an event of the account to the model and hear what is new in it.
    pub(super) fn deliver(&mut self, model: &mut Model, event: tg::Event) {
        let news = self.overhear(model, &event);
        model.ingest(model.scope, event);
        self.hear(model, news);
    }

    /// Before the model takes an event: afterwards nobody can tell a new
    /// message from another version of an old one.
    fn overhear(&mut self, model: &Model, event: &tg::Event) -> Option<News> {
        self.shell.as_ref()?;
        let (message, recovered) = match event {
            tg::Event::Message(message) => (message, false),
            tg::Event::RecoveredMessage(message) => (message, true),
            tg::Event::Deleted { peer, ids } => {
                self.notices.deleted(*peer, ids);
                return None;
            }
            tg::Event::ChatRemoved {
                peer,
                result: Ok(_),
                ..
            } => {
                self.notices.forget(*peer);
                return None;
            }
            tg::Event::Auth(auth) => {
                // A lost connection takes nothing back, its messages are still
                // unread. The end of the session does.
                if *auth != tg::Auth::Authorized {
                    self.find.clear();
                    if *auth != tg::Auth::Offline || self.leaving {
                        self.notices.clear();
                    }
                }
                self.leaving &= *auth != tg::Auth::Authorized;
                return None;
            }
            _ => return None,
        };
        let (peer, id) = (message.peer, message.id);
        if message.outgoing {
            return None;
        }
        let edited = || policy::content(message);
        self.notices.edited(peer, id, edited);
        if message.edited && !recovered {
            return None;
        }
        Some(News {
            arrival: Arrival {
                peer,
                id,
                content: policy::content(message),
                recovered,
            },
            date: message.date,
            old: model.counted(peer, id),
        })
    }

    /// And after it.
    fn hear(&mut self, model: &Model, news: Option<News>) {
        let Some(News { arrival, date, old }) = news else {
            return;
        };
        let (peer, id) = (arrival.peer, arrival.id);
        let new = if model.withdrawn(peer, id) {
            false
        } else if arrival.recovered {
            true
        } else if model.dialog(peer).is_some() {
            !old && model.counted(peer, id)
        } else {
            // Only the date can tell here.
            server_time(model).seconds() - i64::from(date) <= NEW
        };
        if new {
            self.notices.arrived(model.scope, arrival, Instant::now());
        }
    }
}

/// Seconds since 1970 by Telegram's clock, or by this computer's until a
/// connection has told it.
fn server_time(model: &Model) -> UnixTime {
    let local = || {
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .ok()
    };
    let now = model.clock.now().or_else(local).unwrap_or_default();
    let seconds = i64::try_from(now.as_secs()).unwrap_or(i64::MAX);
    UnixTime::new(seconds).expect("not negative")
}

/// A message as it was before the model has taken it.
pub(super) struct News {
    arrival: Arrival,
    date: i32,
    /// The model has counted it already.
    old: bool,
}

impl App {
    /// `focused` and the time of a skipped frame are old, the viewport is not.
    fn unseen(&self, ctx: &egui::Context) -> bool {
        self.desk.hidden || ctx.input(|i| i.viewport().visible() == Some(false))
    }

    /// The lock closes the connection, so there is nothing to tell either.
    fn locked(&self) -> bool {
        #[cfg(feature = "lab")]
        let open = self.local.is_some() || self.startup.lab;
        #[cfg(not(feature = "lab"))]
        let open = self.local.is_some();
        !open
            || self.protection.is_some()
            || self.shield.is_some()
            || self.joining
            || matches!(self.pending, Some(AfterSave::Lock | AfterSave::Close))
    }

    /// Show, correct and take back notifications.
    pub(super) fn notify(&mut self, ctx: &egui::Context) {
        if self.desk.shell.is_none() {
            return;
        }
        let now = Now {
            choices: self.settings.notices,
            time: server_time(&self.model),
            locked: self.locked(),
            streamer: self.settings.theme.streamer.on(),
        };
        // The focus of a skipped frame is known only to the raw input.
        let active = !self.unseen(ctx) && ctx.input(|i| i.raw.focused);
        let front = if active && self.page == Page::Chats {
            self.model.drawn
        } else {
            [None; 2]
        };
        let at = Instant::now();
        let model = &self.model;
        let listed = model.chats_listed();
        let chat = |peer| model.notice_chat(peer, front);
        let acts = self.desk.notices.tick(model.scope, at, &now, listed, chat);
        let Some(shell) = &mut self.desk.shell else {
            return;
        };
        for act in acts {
            match act {
                Act::Show(notice) => shell.show(notice),
                Act::Remove(key) => shell.remove(key),
                Act::Clear => shell.clear(),
                Act::Find(peer) => self.desk.find.push_back(peer),
                Act::Flash if !active => {
                    let call = egui::UserAttentionType::Informational;
                    ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(call));
                }
                Act::Flash => (),
            }
        }
        if let Some(&peer) = self.desk.find.front()
            && self.model.find_for_notice(peer)
        {
            self.desk.find.pop_front();
        }
        if let Some(due) = self.desk.notices.due(at) {
            ctx.request_repaint_after(due - at);
        }
    }

    /// Nothing leaves behind the cover of a lock or of closing.
    fn covered(&self) -> bool {
        self.pending.is_some() || self.protection.is_some() || self.shield.is_some() || self.joining
    }

    /// A drawn frame sends its commands at the end. Without a picture the
    /// account must go on as well: lists after a reconnect, drafts, and people
    /// who were confirmed for a group are not left until the window returns.
    pub(super) fn work_unseen(&mut self, ctx: &egui::Context) {
        if self.covered() {
            return;
        }
        let unseen = self.unseen(ctx);
        if unseen {
            // Nobody is on the screen, so no visit has to wake the window.
            if std::mem::take(&mut self.model.drawn) != [None; 2] {
                self.tell_drawn();
            }
            self.model.request_notify_defaults();
            self.model
                .commands
                .retain(|command| !matches!(command, Command::Typing(_)));
        }
        let ready = |command: &mut Command| match command {
            Command::InviteToGroup { .. } => true,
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
        self.tell_drawn();
        if self.job.is_some() || self.wizard.busy() {
            // A panicking worker may not get to issue a repaint.
            ctx.request_repaint_after(Duration::from_millis(150));
        }
        true
    }
}
