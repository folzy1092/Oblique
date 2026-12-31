// SPDX-License-Identifier: GPL-3.0-or-later
//! The chats stay on the screen while the worker repairs the connection
//! (OB-RECONNECT-VIEW-01). `auth` is `Offline` all that time, so everything
//! which asks for `Authorized` stays closed. Only what the person reads or
//! writes for themselves asks for `shows_chats` instead.
use super::{Auth, DialogPage, Model, PeerId};
use oblique_telegram::Failure;
use std::time::{Duration, Instant, SystemTime};

/// Shown over what waits for the connection.
pub(crate) const OFFLINE: &str = "Нет соединения";
/// Told once, when the break has cut off a message on its way to the worker.
pub(crate) const CUT_OFF: &str =
    "Сообщение не отправлено: нет соединения. Текст остался в поле ввода.";
/// How long the answer to a press for sending stays on the screen.
const REFUSED: Duration = Duration::from_secs(4);

pub(crate) struct Held {
    pub(crate) since: Instant,
    wall: SystemTime,
    /// Telegram's time at the break.
    clock: Option<Duration>,
    /// Somebody has pressed for sending in vain.
    refused: Option<Instant>,
    /// Where the line about it is drawn: at the foot of the list, or of the
    /// only chat in a narrow window.
    pub(crate) place: Option<eframe::egui::Rect>,
}

impl Held {
    fn new(clock: Option<Duration>) -> Self {
        Self {
            since: Instant::now(),
            wall: SystemTime::now(),
            clock,
            refused: None,
            place: None,
        }
    }

    /// The time for which the answer to such a press is still shown.
    pub(crate) fn refusal(&self) -> Option<Duration> {
        REFUSED
            .checked_sub(self.refused?.elapsed())
            .filter(|left| !left.is_zero())
    }
}

impl Model {
    /// The connection takes commands.
    pub(crate) fn online(&self) -> bool {
        self.auth == Auth::Authorized
    }

    /// The chats are on the screen, with a connection or while it is repaired.
    pub(crate) fn shows_chats(&self) -> bool {
        self.online() || self.held.is_some()
    }

    /// Together with `freeze` the only way to another state of the account.
    /// None of these holds the chats, so nobody can forget to let them go.
    pub(super) fn set_auth(&mut self, auth: Auth) {
        self.held = None;
        if self.auth != auth {
            self.first_page = false;
        }
        self.auth = auth;
    }

    /// Whatever waits for an answer ends here, once and in this order. Nothing
    /// may be sent later by itself. What the person reads or writes stays.
    pub(super) fn freeze(&mut self) {
        let asked = self.guard.pending.take().is_some();
        let waiting = asked || self.next_sends.promised(self);
        self.auth = Auth::Offline;
        self.held = Some(Held::new(self.clock.now()));

        // What the worker had stored it has told before this, and it tells it
        // again after the return. It refuses everything else.
        self.settle_consumed(None);
        let cut_off = std::mem::take(&mut self.send_requested);
        let told = waiting || !cut_off.is_empty();
        for (peer, submitted) in cut_off {
            self.restore_submission(peer, submitted);
        }
        self.suspend_pairs(Auth::Offline);
        self.forget_next_sends();
        if told {
            self.fail_notice(CUT_OFF);
        }

        // Each of them tells what it leaves in doubt.
        crate::chats::forward::cancel(self);
        crate::chats::question::cancel(self);
        crate::chats::poll::cancel(self);
        crate::chats::message_link::cancel(self);
        crate::chats::shot::cancel(self);
        if let Some(left) = crate::attachment::abandon(self) {
            self.fail_notice(left);
        }
        crate::actions::interrupt(self);
        self.suspend_contacts();
        self.suspend_group(Auth::Offline);
        self.suspend_channel(Auth::Offline);
        self.suspend_invite(Auth::Offline);

        self.links.pause();
        self.profile.pause();
        self.folders.interrupt(self.scope);
        for page in &mut self.pages {
            if *page == DialogPage::Loading {
                *page = DialogPage::Retry;
            }
        }
        for timeline in self.timelines.values_mut() {
            timeline.interrupt();
        }
        self.reader = Default::default();
        self.muting.clear();
        self.marking.clear();
        for forward in self.pending.iter_mut().flat_map(|p| &mut p.forward) {
            forward.under_way = false;
        }
        self.reads.clear();
        self.typing.clear();
        self.sync_delayed = false;
        self.incoming_call = None;
        self.split_pick = false;
        // The last, because some of the above look for their own command here.
        self.commands = Vec::new();
    }

    /// The first of a frame wins, which is the list if there is one.
    pub(crate) fn line_at(&mut self, place: eframe::egui::Rect) {
        if let Some(held) = &mut self.held {
            held.place.get_or_insert(place);
        }
    }

    /// Somebody wants to send while there is no connection. The text stays.
    pub(super) fn refuse_send(&mut self, peer: PeerId) {
        let empty = self.composer(peer).trim().is_empty();
        if let Some(held) = self.held.as_mut().filter(|_| !empty) {
            held.refused = Some(Instant::now());
        }
    }

    /// The line beside the list already says so.
    pub(super) fn line_says(&self, error: Failure) -> bool {
        use Failure::{FloodWait, Offline, Proxy, Server, Timeout};
        self.held.is_some() && matches!(error, Offline | Timeout | Proxy | Server | FloodWait(_))
    }

    /// Telegram's time. The clock of a lost connection may stop while the
    /// computer sleeps, and nothing corrects it before the next one.
    pub(crate) fn server_now(&self) -> Option<Duration> {
        let slept = self.held.as_ref().and_then(|held| {
            let passed = held.wall.elapsed().unwrap_or_default();
            held.clock?.checked_add(passed)
        });
        self.clock.now().max(slept)
    }

    pub(crate) fn is_open(&self, peer: PeerId) -> bool {
        self.primary == Some(peer) || self.secondary == Some(peer)
    }

    /// The connection is back. The rows of the list stay where they are, and
    /// this connection describes each of them again.
    pub(super) fn renew_list(&mut self) {
        self.untold = self.dialogs.iter().map(|dialog| dialog.peer).collect();
        self.unpaged = self.untold.clone();
        self.contacts.paged_anew();
        self.profile.renew();
        self.renew_panes();
        for &peer in self.replies.keys() {
            self.reconnect.require_reply(peer);
        }
        self.pages = Default::default();
        self.reader = Default::default();
        self.notify_asked = false;
        self.notify_retry = Default::default();
        self.folders.history_reset(self.scope, None, &self.dialogs);
        self.folders.plan.revisit_now(Instant::now());
        // In this order, because the worker adds the dates to a page only after
        // it was asked for the folders. Without them the rows would jump.
        self.request_folders();
        self.request_dialogs();
    }

    /// Closed chats load again when somebody opens them. The open ones keep
    /// their rows until new pages have covered them.
    fn renew_panes(&mut self) {
        for peer in self.timeline_order.clone() {
            self.remember_unread(peer);
        }
        let open = [self.primary, self.secondary];
        self.timelines.retain(|peer, _| open.contains(&Some(*peer)));
        self.timeline_order
            .retain(|peer| open.contains(&Some(*peer)));
        for t in self.timelines.values_mut() {
            t.interrupt();
            if !t.refreshing_head {
                t.begin_renewal();
            }
        }
    }

    /// This connection has described the chat, so what an open one waits for
    /// can be asked now.
    pub(super) fn told(&mut self, peer: PeerId) {
        if self.untold.remove(&peer) && self.is_open(peer) {
            self.request_history(peer);
            if let Some(t) = self.timelines.get_mut(&peer) {
                t.seek_saved_place();
            }
        }
    }

    /// A break as the worker tells it.
    #[cfg(all(test, feature = "lab"))]
    pub(crate) fn hold(&mut self) {
        assert!(self.online());
        self.ingest(self.scope, oblique_telegram::Event::Repairing);
        assert!(self.held.is_some());
    }
}

#[cfg(all(test, feature = "lab"))]
mod tests;
