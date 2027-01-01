// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only folder tab surface. The integration owns the account worker,
//! request correlation, dialog metadata and the existing chat-list rendering.

use crate::chats::plural;
use crate::model::dialog_order::Order;
use crate::model::folders::Plan;
use crate::theme::{Palette, Theme};
use crate::unread_badge::{UnreadBadge, badge, is_unread};
use eframe::egui::{
    Align, Atom, FontId, Id, Layout, Response, Role, ScrollArea, Stroke, StrokeKind, Ui, UiBuilder,
    WidgetInfo, scroll_area::ScrollBarVisibility, style::ScrollAnimation, vec2,
};
use oblique_telegram::dialog_mute::{DialogMute, MuteState, UnixTime};
use oblique_telegram::folder_projection::{
    Count, DialogFacts, DialogMetadata, FolderBook, Kind, LoadStatus, MAX_DIALOGS, Tab, TabId,
    Visible,
};
use oblique_telegram::{Dialog, GroupInfo, GroupKind, NotifyDefaults, PeerId, Scope};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

mod mention;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Refresh(Scope),
    Choose(Scope, TabId),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Surface {
    Hidden,
    Failure,
    Tabs,
}

fn surface(book: &FolderBook, scope: Scope) -> Surface {
    match book.status(scope) {
        LoadStatus::Failed => Surface::Failure,
        LoadStatus::Ready if book.tabs(scope).len() > 1 => Surface::Tabs,
        _ => Surface::Hidden,
    }
}

/// The chats with something unread, for each tab.
#[derive(Default)]
struct Counts {
    tabs: Vec<Count>,
    /// Nothing has happened since.
    fresh: bool,
    /// Without an event they change then, because a chat gets its sound back.
    due: Option<i64>,
    timeless: bool,
}

/// What a chat tells the folders.
struct Described {
    facts: DialogFacts,
    own: DialogMute,
    state: Option<MuteState>,
    /// Whether it is muted depends on the time, which is not known.
    timeless: bool,
}

#[derive(Default)]
pub(crate) struct FolderState {
    pub book: FolderBook,
    metadata: HashMap<PeerId, DialogMetadata>,
    pub unknown: usize,
    /// Chats of which only Telegram can tell whether they belong to it.
    pub(crate) uncertain: Vec<PeerId>,
    /// The mention of these chats is the last known one and may be read.
    mentions: HashSet<PeerId>,
    // Display-only reset fence, bounded by the existing metadata keys.
    mention_badge_doubt: HashSet<PeerId>,
    mention_badge_owner: Option<PeerId>,
    mention_badge_owner_conflict: bool,
    /// Open chats which had something unread when they were opened. As in
    /// MawGram, reading them does not take them out of a folder.
    held: Vec<PeerId>,
    mute_deadline: Option<i64>,
    /// The last selection had to do without the time.
    timeless: bool,
    counts: Counts,
    /// The tab with all chats is not shown, so another one has to be open.
    pub(crate) hide_all: bool,
    pub(crate) dirty: bool,
    pub(crate) plan: Plan,
    pub(crate) order: Order,
    #[cfg(test)]
    pub(crate) rebuilds: usize,
}

impl FolderState {
    pub fn clear(&mut self, scope: Scope) {
        self.book.suspend(scope);
        self.metadata = HashMap::new();
        self.unknown = 0;
        self.uncertain = Vec::new();
        self.mentions = HashSet::new();
        self.mention_badge_doubt.clear();
        self.mention_badge_owner = None;
        self.mention_badge_owner_conflict = false;
        self.held = Vec::new();
        self.mute_deadline = None;
        self.counts = Counts::default();
        self.dirty = false;
        self.plan.disconnected();
        self.order = Order::default();
    }

    /// Only the requests end. What is on the screen stays there.
    pub(crate) fn interrupt(&mut self, scope: Scope) {
        self.mention_badges_reset(None);
        self.book.interrupt(scope);
        self.plan.disconnected();
    }

    /// A chat is being opened.
    pub fn hold(&mut self, dialog: &Dialog) {
        let known = self.metadata.get(&dialog.peer);
        let mention = known.is_some_and(|row| row.has_unread_mention == Some(true));
        let unread = crate::unread_badge::is_unread(dialog.unread, dialog.unread_mark);
        if (unread || mention) && !self.held.contains(&dialog.peer) {
            self.held.push(dialog.peer);
        }
    }

    /// These chats are open, no others.
    pub fn release(&mut self, open: &[Option<PeerId>]) {
        let before = self.held.len();
        self.held.retain(|peer| open.contains(&Some(*peer)));
        self.dirty |= self.held.len() != before;
    }

    /// The account has left or deleted this chat.
    pub fn forget(&mut self, peer: PeerId) {
        self.metadata.remove(&peer);
        self.uncertain.retain(|p| *p != peer);
        self.mentions.remove(&peer);
        self.mention_badge_doubt.remove(&peer);
        self.held.retain(|p| *p != peer);
        self.order.forget(peer);
        self.plan.forget(peer);
    }

    pub fn custom(&self, scope: Scope) -> bool {
        matches!(self.book.selected(scope), Some(TabId::Folder(_)))
    }

    /// A person, a mention or a last message which the worker does not know
    /// any more stays as it was until Telegram has told it again. `top` is the
    /// last message of a row.
    pub fn update(&mut self, rows: Vec<DialogMetadata>, top: impl Fn(PeerId) -> Option<i32>) {
        for mut row in rows {
            let old = self.metadata.get(&row.peer);
            if old.is_some() || self.metadata.len() < MAX_DIALOGS {
                let kind = old.map_or(row.kind, |old| old.kind);
                let mention = old.and_then(|old| old.has_unread_mention);
                let old = old.and_then(|old| old.activity);
                let top = top(row.peer);
                row.activity = self.order.settle(row.peer, old, row.activity, top);
                if row.has_unread_mention.is_some() {
                    self.mentions.remove(&row.peer);
                    self.mention_badge_doubt.remove(&row.peer);
                } else if mention.is_some() {
                    row.has_unread_mention = mention;
                    self.mentions.insert(row.peer);
                }
                if row.kind == Kind::Unknown && kind != row.kind {
                    row.kind = kind;
                    self.order.outdated.insert(row.peer);
                }
                self.metadata.insert(row.peer, row);
            }
        }
    }

    pub(crate) fn facts(&self, peer: PeerId) -> Option<DialogMetadata> {
        self.metadata.get(&peer).copied()
    }

    /// The date of the last message, even if it has been deleted since.
    pub fn date(&self, peer: PeerId) -> Option<i32> {
        Some(self.metadata.get(&peer)?.activity?.1)
    }

    fn activity(&mut self, peer: PeerId) -> &mut Option<(i32, i32)> {
        let unknown = DialogMetadata {
            peer,
            kind: Kind::Unknown,
            has_unread_mention: None,
            activity: None,
        };
        &mut self.metadata.entry(peer).or_insert(unknown).activity
    }

    pub fn arrived(&mut self, peer: PeerId, id: i32, date: i32) {
        let old = *self.activity(peer);
        if date > 0 && id > old.map_or(0, |(id, _)| id) {
            self.order.happened(peer, old);
            *self.activity(peer) = Some((id, date));
        }
    }

    /// Until the message has an ID, the chat goes by the present time.
    pub fn sending(&mut self, peer: PeerId, now: i32) {
        let old = *self.activity(peer);
        self.order.happened(peer, old);
        let (id, date) = old.unwrap_or_default();
        *self.activity(peer) = Some((id, now.max(date)));
    }

    /// After a deletion a chat can be older than those which come only now.
    pub fn page_reaches(&mut self, newest: i32) {
        self.order.place_below(newest, &self.metadata);
    }

    /// Nobody will tell what has happened in the meantime, in one chat or in
    /// all these rows.
    pub fn history_reset(&mut self, scope: Scope, peer: Option<PeerId>, rows: &[Dialog]) {
        self.mention_badges_reset(peer);
        let rows = rows.iter().map(|row| row.peer);
        let lost = rows.filter(|row| peer.is_none_or(|peer| peer == *row));
        self.order.outdated.extend(lost);
        if peer.is_none() {
            // A common gap can also hide edits to the folder definitions.
            self.plan.outdated();
        }
        self.dirty |= self.custom(scope);
    }

    /// Whether the clock alone changes which chats belong to the folder.
    pub fn time_changes(&self, now: Option<UnixTime>) -> bool {
        now.is_some_and(|now| {
            self.timeless || self.mute_deadline.is_some_and(|at| now.seconds() >= at)
        })
    }

    /// The chats may have become others, or the tabs.
    pub fn recount(&mut self) {
        self.counts.fresh = false;
    }

    pub fn counts_change(&self, now: Option<UnixTime>) -> bool {
        let counts = &self.counts;
        let passed =
            |now: UnixTime| counts.timeless || counts.due.is_some_and(|due| now.seconds() >= due);
        !counts.fresh || now.is_some_and(passed)
    }

    /// The numbers on the tabs.
    pub fn count(
        &mut self,
        scope: Scope,
        dialogs: &[Dialog],
        defaults: NotifyDefaults,
        now: Option<UnixTime>,
    ) {
        let mut counts = Counts {
            fresh: true,
            ..Default::default()
        };
        if surface(&self.book, scope) == Surface::Tabs {
            let unread = dialogs.iter().enumerate().filter(|(_, dialog)| {
                let group = dialog.group.as_deref();
                let gone = matches!(group, Some(GroupInfo::Unavailable | GroupInfo::Migrated));
                !gone && is_unread(dialog.unread, dialog.unread_mark)
            });
            let mut near = 0;
            let facts = unread.map(|(place, dialog)| {
                near += usize::from(place < MAX_DIALOGS);
                let chat = self.describe(dialog, defaults, now);
                counts.timeless |= chat.timeless;
                if let Some(MuteState::MutedUntil(end)) = chat.state {
                    let end = end.seconds();
                    counts.due = Some(counts.due.map_or(end, |due| due.min(end)));
                }
                chat.facts
            });
            let facts: Vec<_> = facts.collect();
            counts.tabs = self.book.count(scope, &facts, near);
        }
        self.counts = counts;
    }

    pub fn schedule_mute_refresh(
        &self,
        ctx: &eframe::egui::Context,
        scope: Scope,
        now: Option<UnixTime>,
    ) {
        let folder = self.mute_deadline.filter(|_| self.custom(scope));
        let next = folder.into_iter().chain(self.counts.due).min();
        if let Some((deadline, now)) = next.zip(now) {
            let delay = u64::try_from(deadline.saturating_sub(now.seconds())).unwrap_or_default();
            ctx.request_repaint_after(Duration::from_secs(delay));
        }
    }

    pub fn project(
        &mut self,
        scope: Scope,
        dialogs: &[Dialog],
        defaults: NotifyDefaults,
        now: Option<UnixTime>,
    ) -> Option<Visible> {
        self.unknown = 0;
        self.mute_deadline = None;
        self.dirty = false;
        #[cfg(test)]
        {
            self.rebuilds += 1;
        }
        let mut next_expiry = None;
        let track_mute = self.book.filters_muted(scope);
        let mut timeless = false;
        // What only Telegram can tell. Neither the time nor an account-wide
        // setting comes with a chat.
        let mut missing = HashSet::new();
        let facts: Vec<_> = dialogs
            .iter()
            .take(MAX_DIALOGS)
            .map(|d| {
                let chat = self.describe(d, defaults, now);
                timeless |= track_mute && chat.timeless;
                // Hidden muted rows still have a deadline. An ordinary badge
                // can only request a repaint for rows already visible.
                if track_mute && let Some(MuteState::MutedUntil(at)) = chat.state {
                    next_expiry =
                        Some(next_expiry.map_or(at.seconds(), |old: i64| old.min(at.seconds())));
                }
                let facts = chat.facts;
                if facts.kind == Kind::Unknown
                    || facts.has_unread_mention.is_none()
                    || facts.read.is_none()
                    || facts.muted.is_none() && chat.own == DialogMute::Unknown
                {
                    missing.insert(d.peer);
                }
                facts
            })
            .collect();
        self.timeless = timeless;
        self.mute_deadline = next_expiry;
        let visible = self.book.visible(scope, &facts)?.ok()?;
        self.unknown = visible.unknown.len();
        self.uncertain = visible.unknown.clone();
        self.uncertain.retain(|peer| missing.contains(peer));
        let doubted = facts.iter().filter(|f| self.mentions.contains(&f.peer));
        let doubted = doubted.filter(|f| self.book.needs_mention(scope, **f));
        self.uncertain.extend(doubted.map(|f| f.peer));
        Some(visible)
    }

    fn describe(&self, d: &Dialog, defaults: NotifyDefaults, now: Option<UnixTime>) -> Described {
        let metadata = self.metadata.get(&d.peer);
        let group = d.group.as_deref();
        let lost = matches!(group, Some(GroupInfo::Unavailable));
        let kind = match group {
            Some(GroupInfo::Active(g)) => match g.kind {
                GroupKind::Broadcast => Kind::Channel,
                GroupKind::Community => Kind::Community,
                _ => Kind::Group,
            },
            // The number of an ordinary group is enough.
            _ if (-999_999_999_999..0).contains(&d.peer.0) => Kind::Group,
            _ => metadata.map_or(Kind::Unknown, |m| m.kind),
        };
        let category = match (group, kind) {
            (None | Some(GroupInfo::Active(_)), _) => defaults.of(d.peer, group),
            (_, Kind::Group) => defaults.groups,
            (_, Kind::Channel) => defaults.channels,
            _ => None,
        };
        let mention = metadata.and_then(|m| m.has_unread_mention);
        // Without the time only a temporary silence is uncertain.
        let at = now.or_else(|| UnixTime::new(0).ok());
        let own = if lost { DialogMute::Inherit } else { d.mute };
        let state = at.map(|at| own.effective(category, at));
        let timeless = now.is_none() && matches!(state, Some(MuteState::MutedUntil(_)));
        let state = state.filter(|_| !timeless);
        let muted = if defaults.without_badge(d.peer) {
            Some(false)
        } else {
            state.and_then(MuteState::is_muted)
        };
        let held = self.held.contains(&d.peer);
        let read = if d.unread > 0 || d.unread_mark == Some(true) || held {
            Some(false)
        } else if d.unread_mark == Some(false) || lost {
            Some(true)
        } else {
            None
        };
        // Nothing can be read there any more.
        let mention = if closed(d) { Some(false) } else { mention };
        let facts = DialogFacts {
            peer: d.peer,
            kind,
            archived: Some(d.archived),
            muted,
            read,
            has_unread_mention: mention,
            activity_date: metadata.and_then(|m| m.activity).map(|(_, date)| date),
        };
        Described {
            facts,
            own,
            state,
            timeless,
        }
    }
}

/// Nobody can tell more about a group which this account has left or lost, so
/// what is missing there is not uncertain.
pub(crate) fn closed(dialog: &Dialog) -> bool {
    let group = dialog.group.as_deref();
    !matches!(
        group,
        None | Some(GroupInfo::Active(_) | GroupInfo::Partial)
    )
}

/// Draw above the existing dialog list. A selection does not open a chat or
/// change its read state. As in MawGram, nothing is shown without folders.
pub fn show(
    ui: &mut Ui,
    folders: &FolderState,
    scope: Scope,
    theme: &Theme,
    p: Palette,
) -> Option<Action> {
    match surface(&folders.book, scope) {
        Surface::Hidden => None,
        Surface::Failure => {
            ui.horizontal(|ui| {
                ui.label("Не удалось загрузить папки");
                ui.small_button("Повторить")
                    .clicked()
                    .then_some(Action::Refresh(scope))
            })
            .inner
        }
        // The known folders stay and may be old. Nobody will ask Telegram again
        // without the user.
        Surface::Tabs if folders.plan.refused() => {
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let again = ui
                        .small_button("Повторить")
                        .on_hover_text("Не удалось обновить папки")
                        .clicked();
                    let left = Layout::left_to_right(Align::Center);
                    let chosen = ui.with_layout(left, |ui| strip(ui, folders, scope, theme, p));
                    chosen.inner.or(again.then_some(Action::Refresh(scope)))
                })
                .inner
            })
            .inner
        }
        Surface::Tabs => strip(ui, folders, scope, theme, p),
    }
}

fn strip(
    ui: &mut Ui,
    folders: &FolderState,
    scope: Scope,
    theme: &Theme,
    p: Palette,
) -> Option<Action> {
    // The button beside the strip must take neither its place nor the
    // focus away, so its IDs do not depend on what surrounds it.
    let salt = ("telegram-folders", scope.account.0, scope.generation);
    let strip = Id::unique(salt);
    let centred = strip.with("centred");
    let selected = folders.book.selected(scope);
    // The open tab also stays in view when the button takes some room.
    let shown = (selected, ui.available_width() as i32);
    let moved = ui.data(|data| data.get_temp(centred)) != Some(shown);
    // Where the open tab and the focused one stood in the strip if they were
    // seen. The numbers in front of them may not push them out of view.
    let places = strip.with("places");
    let before: [Option<[i32; 2]>; 2] = ui.data(|data| data.get_temp(places)).unwrap_or_default();
    let mut places_now = [None; 2];
    ui.scope_builder(UiBuilder::new().scope_id(strip), |ui| {
        // The ordinary wheel turns the strip too, there is no bar.
        ui.style_mut().always_scroll_the_only_direction = true;
        let mut action = None;
        ScrollArea::horizontal()
            .id_salt(salt)
            .scroll_bar_visibility(ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (i, tab) in folders.book.tabs(scope).iter().enumerate() {
                        let id = tab.id();
                        if id == TabId::All && theme.hide_all_chats {
                            continue;
                        }
                        let title = match tab {
                            Tab::All => "Все чаты",
                            Tab::Folder(f) => f.title(),
                        };
                        let count = folders.counts.tabs.get(i).copied().unwrap_or_default();
                        let chosen = selected == Some(id);
                        let own = UiBuilder::new().scope_id(Id::unique((salt, id)));
                        let response = ui
                            .scope_builder(own, |ui| label(ui, chosen, title, count, theme, p))
                            .inner;
                        if response.gained_focus() {
                            response.scroll_to_me(None);
                        }
                        let start = ui.min_rect().left();
                        let place = [response.rect.left(), response.rect.right()];
                        let place = place.map(|x| (x - start).round() as i32);
                        let view = ui.clip_rect().x_range().expand(0.5);
                        let seen = view.contains(response.rect.left())
                            && view.contains(response.rect.right());
                        for (i, held) in [chosen, response.has_focus()].into_iter().enumerate() {
                            if held {
                                let pushed = before[i].is_some_and(|old| old != place);
                                if pushed && !seen {
                                    response.scroll_to_me_animation(None, ScrollAnimation::none());
                                }
                                places_now[i] = (seen || pushed).then_some(place);
                            }
                        }
                        if chosen && moved {
                            response.scroll_to_me(Some(Align::Center));
                            ui.data_mut(|data| data.insert_temp(centred, shown));
                        }
                        if response.clicked() {
                            action = Some(Action::Choose(scope, id));
                        }
                    }
                })
            });
        ui.data_mut(|data| data.insert_temp(places, places_now));
        action
    })
    .inner
}

/// A tab with the number of its unread chats. MawGram (window/
/// window_filters_menu.cpp, prepareButton) makes it grey if all are muted. Here
/// it also loses its fill, because the accent of a theme can look grey, too.
fn label(
    ui: &mut Ui,
    chosen: bool,
    title: &str,
    count: Count,
    theme: &Theme,
    p: Palette,
) -> Response {
    let quiet = !theme.loud_folders && count.muted == count.chats;
    let chats = count.chats - if theme.loud_folders { count.muted } else { 0 };
    let UnreadBadge::Count(number) = badge(chats, None, theme.disable_number_rounding) else {
        return ui.selectable_label(chosen, title);
    };
    let text = match quiet {
        // On the fill of the open tab grey would be harder to read.
        true if chosen => p.text,
        true => p.muted,
        false => p.on_primary,
    };
    let font = FontId::proportional(12.);
    let number = ui.painter().layout_no_wrap(number, font, text);
    let size = vec2((number.size().x + 10.).max(18.), 18.);
    let pill = Atom::paint(size, move |ui, place| {
        let at = place.rect.center() - number.size() * 0.5;
        if quiet {
            let line = Stroke::new(1., text);
            let inside = StrokeKind::Inside;
            ui.painter().rect_stroke(place.rect, 9, line, inside);
        } else {
            ui.painter().rect_filled(place.rect, 9, p.primary);
        }
        ui.painter().galley(at, number.clone(), text);
    });
    let response = ui.selectable_label(chosen, (title, pill));
    let forms = [
        "непрочитанный чат",
        "непрочитанных чата",
        "непрочитанных чатов",
    ];
    let spoken = format!("{title}, {chats} {}", plural(chats, forms));
    response.widget_info(|| WidgetInfo::selected(Role::Button, ui.is_enabled(), chosen, &spoken));
    response
}

/// Three folders over the synthetic chats of the lab.
#[cfg(feature = "lab")]
pub(crate) fn fixture(
    dialogs: &[Dialog],
) -> (
    oblique_telegram::folder_projection::FolderSet,
    Vec<DialogMetadata>,
) {
    use oblique_telegram::folder_projection::{Rules, lab_folders};
    let rules = Rules {
        exclude_archived: true,
        ..Rules::default()
    };
    let people = Rules {
        contacts: true,
        ..rules
    };
    let unread = Rules {
        contacts: true,
        groups: true,
        channels: true,
        exclude_read: true,
        ..rules
    };
    let groups = Rules {
        groups: true,
        channels: true,
        ..rules
    };
    let folders = lab_folders(&[
        ("Личные", &[PeerId(4)], people),
        ("Группы и каналы", &[], groups),
        ("Новые", &[], unread),
    ]);
    let facts = |dialog: &Dialog| DialogMetadata {
        peer: dialog.peer,
        kind: Kind::Contact,
        has_unread_mention: Some(false),
        activity: Some((dialog.top_message.0, 1)),
    };
    (folders, dialogs.iter().map(facts).collect())
}

/// Why the open folder may lack chats. `waits`: some which it names have not
/// come, and nothing is being asked for the moment.
pub fn hint(ui: &mut Ui, unknown: usize, limited: bool, waits: bool) {
    if limited {
        ui.small("Слишком много чатов, показаны не все");
    }
    if waits {
        ui.small("Часть чатов папки ещё не загружена");
    }
    if unknown > 0 {
        ui.small("Некоторые чаты пока не удалось отнести к папке");
    }
}

/// The ordinary tab keeps the exact historical scroll-ID hash. A custom
/// folder adds its own ID without changing global/archive scroll restoration.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ScrollSalt {
    pub scope: Scope,
    pub archived: bool,
    pub filter: crate::model::DialogFilter,
    pub custom: Option<TabId>,
}

impl std::hash::Hash for ScrollSalt {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        match self.custom {
            Some(id) => std::hash::Hash::hash(
                &("dialogs-folder", self.scope, self.archived, self.filter, id),
                state,
            ),
            None => {
                std::hash::Hash::hash(&("dialogs", self.scope, self.archived, self.filter), state)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oblique_telegram::{AccountId, folder_projection::Invalid};

    #[test]
    fn only_the_active_scope_shows_folders_and_failures() {
        let a = Scope {
            account: AccountId(1),
            generation: 1,
        };
        let b = Scope {
            account: AccountId(2),
            generation: 2,
        };
        let mut book = FolderBook::default();
        assert!(surface(&book, a) == Surface::Hidden);
        assert!(book.activate(a));
        // Nothing jumps while the first answer is on its way.
        assert!(surface(&book, a) == Surface::Hidden);
        let pending = book.begin(a).unwrap();
        assert!(surface(&book, a) == Surface::Hidden);
        assert!(book.complete(pending, Err(Invalid::Malformed)));
        assert!(surface(&book, a) == Surface::Failure);
        assert!(book.activate(b));
        assert!(surface(&book, a) == Surface::Hidden);
        assert!(surface(&book, b) == Surface::Hidden);
    }
    #[cfg(feature = "lab")]
    #[test]
    fn the_strip_turns_with_the_wheel_and_shows_the_open_folder_whole() {
        use eframe::egui::{self, Event, Pos2, Rect, Vec2, vec2};
        use oblique_telegram::folder_projection::{Rules, lab_folders};
        let scope = Scope {
            account: AccountId(1),
            generation: 1,
        };
        let mut folders = FolderState::default();
        folders.book.activate(scope);
        let ticket = folders.book.begin(scope).unwrap();
        let titles: Vec<_> = (0..12).map(|i| format!("Папка {i:02}")).collect();
        let named: Vec<_> = titles
            .iter()
            .map(|title| (title.as_str(), &[][..], Rules::default()))
            .collect();
        assert!(folders.book.complete(ticket, Ok(lab_folders(&named))));
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(300., 200.));
        // The places of the titles which are inside the strip.
        let frame = |folders: &FolderState, events: Vec<Event>| {
            let mut places = Vec::new();
            for events in [events, vec![], vec![], vec![]] {
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    predicted_dt: 1.,
                    events,
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    let theme = Theme::default();
                    show(ui, folders, scope, &theme, theme.palette(false));
                });
                output.textures_delta.clear();
                places = output
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) => {
                            Some((text.galley.text().to_owned(), text.visual_bounding_rect()))
                        }
                        _ => None,
                    })
                    .filter(|(_, rect)| screen.contains_rect(*rect))
                    .collect();
            }
            places
        };
        let whole =
            |places: &[(String, Rect)], title: &str| places.iter().any(|(text, _)| text == title);
        let start = frame(&folders, vec![]);
        assert!(whole(&start, "Все чаты") && !whole(&start, "Папка 11"));
        // It is chosen by a key or comes back after a reconnection.
        let last = folders.book.tabs(scope).last().unwrap().id();
        assert!(folders.book.choose(scope, last));
        let end = frame(&folders, vec![]);
        assert!(whole(&end, "Папка 11") && !whole(&end, "Все чаты"));
        let wheel = |delta: f32| {
            vec![
                Event::PointerMoved(Pos2::new(100., 12.)),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: Vec2::new(0., delta),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: Default::default(),
                },
            ]
        };
        // An ordinary wheel, and the choice does not pull the strip back.
        let turned = frame(&folders, wheel(5000.));
        assert!(whole(&turned, "Все чаты") && !whole(&turned, "Папка 11"));
    }

    #[cfg(feature = "lab")]
    #[test]
    fn hidden_temporarily_muted_dialog_reappears_at_exact_deadline() {
        use oblique_telegram::{
            dialog_mute::{DialogMute, MuteSetting},
            folder_projection::{Rules, lab_rule_folder},
        };
        let scope = Scope {
            account: AccountId(1),
            generation: 1,
        };
        let mut model = crate::model::Model::new(scope);
        crate::model::fixture::load(&mut model, 2, 20);
        let mut dialog = model.dialogs[0].clone();
        dialog.group = None;
        dialog.archived = false;
        let peer = dialog.peer;
        dialog.mute = DialogMute::Explicit(MuteSetting::Until(UnixTime::new(101).unwrap()));
        let mut folders = FolderState::default();
        folders.book.activate(scope);
        let ticket = folders.book.begin(scope).unwrap();
        folders.book.complete(
            ticket,
            Ok(lab_rule_folder(Rules {
                contacts: true,
                exclude_muted: true,
                ..Default::default()
            })),
        );
        folders.book.choose(scope, TabId::Folder(2));
        folders.update(
            vec![DialogMetadata {
                peer,
                kind: Kind::Contact,
                has_unread_mention: Some(false),
                activity: None,
            }],
            |_| None,
        );
        let now = |sec| Some(UnixTime::new(sec).unwrap());
        assert!(
            folders
                .project(
                    scope,
                    std::slice::from_ref(&dialog),
                    NotifyDefaults::default(),
                    now(100)
                )
                .unwrap()
                .peers
                .is_empty()
        );
        assert!(!folders.time_changes(now(100)));
        assert!(folders.time_changes(now(101)));
        assert_eq!(
            folders
                .project(scope, &[dialog], NotifyDefaults::default(), now(101))
                .unwrap()
                .peers,
            vec![peer]
        );
        assert!(!folders.time_changes(now(101)));
    }

    #[cfg(feature = "lab")]
    #[test]
    fn archive_selection_during_folder_refresh_stays_archive_on_reply() {
        use oblique_telegram::{Command, Event, folder_projection::lab_ordered_folder};
        let scope = Scope {
            account: AccountId(1),
            generation: 1,
        };
        let mut model = crate::model::Model::new(scope);
        crate::model::fixture::load(&mut model, 2, 20);
        model.folders.book.activate(scope);
        let first = model.folders.book.begin(scope).unwrap();
        let first_peer = model.dialogs[0].peer;
        model
            .folders
            .book
            .complete(first, Ok(lab_ordered_folder(&[first_peer])));
        model.folder_action(Action::Choose(scope, TabId::Folder(2)));
        assert!(model.folders.custom(scope));
        model.commands.clear();
        model.folder_action(Action::Refresh(scope));
        model.request_folders();
        let refresh = model
            .commands
            .iter()
            .find_map(|command| match command {
                Command::Folders { ticket } => Some(*ticket),
                _ => None,
            })
            .unwrap();
        model.select_folder(true);
        assert!(model.archived);
        model.ingest(
            scope,
            Event::Folders {
                ticket: refresh,
                result: Ok(lab_ordered_folder(&[first_peer])),
                metadata: vec![],
            },
        );
        assert!(model.archived);
        assert!(!model.folders.custom(scope));
        assert_eq!(model.folders.book.selected(scope), Some(TabId::All));
    }
    #[cfg(feature = "lab")]
    #[test]
    fn large_custom_folder_coalesces_hundreds_of_events_before_frame() {
        use oblique_telegram::{
            Event, Message, MessageId, TextKind, folder_projection::lab_ordered_folder,
        };
        let scope = Scope {
            account: AccountId(1),
            generation: 1,
        };
        let mut model = crate::model::Model::new(scope);
        crate::model::fixture::load(&mut model, 10_000, 20);
        assert_eq!(model.dialogs.len(), 10_000);
        let peer = PeerId(2);
        model.folders.book.activate(scope);
        let ticket = model.folders.book.begin(scope).unwrap();
        model
            .folders
            .book
            .complete(ticket, Ok(lab_ordered_folder(&[peer])));
        model.folder_action(Action::Choose(scope, TabId::Folder(2)));
        let before = model.folders.rebuilds;
        for id in 21..=320 {
            model.ingest(
                scope,
                Event::Message(Message {
                    extra: Default::default(),
                    peer,
                    id: MessageId(id),
                    text: "Синтетика".into(),
                    text_kind: TextKind::Plain,
                    outgoing: false,
                    date: 50_000 + id,
                    edited: false,
                    document: None,
                    byline: Default::default(),
                }),
            );
        }
        assert_eq!(model.folders.rebuilds, before);
        assert!(model.folders.dirty);
        model.prepare_folder_frame();
        assert_eq!(model.folders.rebuilds, before + 1);
        assert!(!model.folders.dirty);
        assert_eq!(model.dialogs[model.filtered[0]].peer, peer);
        model.prepare_folder_frame();
        assert_eq!(model.folders.rebuilds, before + 1);
    }
    #[cfg(feature = "lab")]
    #[test]
    fn inherited_defaults_are_authoritative_and_explicit_override_wins() {
        use oblique_telegram::{
            dialog_mute::{DialogMute, MuteSetting},
            folder_projection::{Rules, lab_rule_folder},
        };
        let scope = Scope {
            account: AccountId(1),
            generation: 1,
        };
        let mut model = crate::model::Model::new(scope);
        crate::model::fixture::load(&mut model, 2, 20);
        let mut dialog = model.dialogs[0].clone();
        dialog.group = None;
        dialog.archived = false;
        dialog.mute = DialogMute::Inherit;
        let peer = dialog.peer;
        let mut folders = FolderState::default();
        folders.book.activate(scope);
        let ticket = folders.book.begin(scope).unwrap();
        folders.book.complete(
            ticket,
            Ok(lab_rule_folder(Rules {
                contacts: true,
                exclude_muted: true,
                ..Default::default()
            })),
        );
        folders.book.choose(scope, TabId::Folder(2));
        folders.update(
            vec![DialogMetadata {
                peer,
                kind: Kind::Contact,
                has_unread_mention: Some(false),
                activity: None,
            }],
            |_| None,
        );
        let now = |sec| Some(UnixTime::new(sec).unwrap());
        let category = |users| NotifyDefaults {
            users,
            ..Default::default()
        };
        let rows = |folder: &mut FolderState, dialog: &Dialog, defaults, time| {
            folder
                .project(scope, std::slice::from_ref(dialog), defaults, time)
                .unwrap()
        };
        assert_eq!(
            rows(
                &mut folders,
                &dialog,
                category(Some(MuteSetting::Audible)),
                now(100)
            )
            .peers,
            vec![peer]
        );
        assert!(
            rows(
                &mut folders,
                &dialog,
                category(Some(MuteSetting::Forever)),
                now(100)
            )
            .peers
            .is_empty()
        );
        assert_eq!(
            rows(&mut folders, &dialog, category(None), now(100)).unknown,
            [peer]
        );
        let temporary = category(Some(MuteSetting::Until(UnixTime::new(101).unwrap())));
        assert!(
            rows(&mut folders, &dialog, temporary, now(100))
                .peers
                .is_empty()
        );
        assert!(folders.time_changes(now(101)));
        assert_eq!(
            rows(&mut folders, &dialog, temporary, now(101)).peers,
            vec![peer]
        );
        dialog.mute = DialogMute::Explicit(MuteSetting::Forever);
        assert!(
            rows(
                &mut folders,
                &dialog,
                category(Some(MuteSetting::Audible)),
                now(100)
            )
            .peers
            .is_empty()
        );
        dialog.mute = DialogMute::Explicit(MuteSetting::Audible);
        assert_eq!(
            rows(
                &mut folders,
                &dialog,
                category(Some(MuteSetting::Forever)),
                now(100)
            )
            .peers,
            vec![peer]
        );
    }

    #[cfg(feature = "lab")]
    #[test]
    fn authoritative_default_event_marks_custom_folder_dirty_before_frame() {
        use oblique_telegram::{
            Event,
            dialog_mute::{DialogMute, MuteSetting},
            folder_projection::{Rules, lab_rule_folder},
        };
        let scope = Scope {
            account: AccountId(1),
            generation: 1,
        };
        let mut model = crate::model::Model::new(scope);
        crate::model::fixture::load(&mut model, 2, 20);
        let peer = model.dialogs[0].peer;
        model.dialogs[0].group = None;
        model.dialogs[0].mute = DialogMute::Inherit;
        model.folders.update(
            vec![DialogMetadata {
                peer,
                kind: Kind::Contact,
                has_unread_mention: Some(false),
                activity: None,
            }],
            |_| None,
        );
        model.folders.book.activate(scope);
        let ticket = model.folders.book.begin(scope).unwrap();
        model.folders.book.complete(
            ticket,
            Ok(lab_rule_folder(Rules {
                contacts: true,
                exclude_muted: true,
                ..Default::default()
            })),
        );
        model.folder_action(Action::Choose(scope, TabId::Folder(2)));
        assert!(
            !model
                .filtered
                .iter()
                .any(|&i| model.dialogs[i].peer == peer)
        );
        let before = model.folders.rebuilds;
        let audible = NotifyDefaults {
            users: Some(MuteSetting::Audible),
            ..Default::default()
        };
        model.ingest(scope, Event::NotifyDefaults(audible));
        assert!(model.folders.dirty);
        assert_eq!(model.folders.rebuilds, before);
        model.prepare_folder_frame();
        assert!(
            model
                .filtered
                .iter()
                .any(|&i| model.dialogs[i].peer == peer)
        );
        assert_eq!(model.folders.rebuilds, before + 1);
        model.ingest(scope, Event::NotifyDefaults(audible));
        assert!(!model.folders.dirty);
        // A different account or connection, even with the same peer ID,
        // cannot change the confirmed category or trigger a projection.
        for stale in [
            Scope {
                account: AccountId(2),
                ..scope
            },
            Scope {
                generation: 2,
                ..scope
            },
        ] {
            model.ingest(
                stale,
                Event::NotifyDefaults(NotifyDefaults {
                    users: Some(MuteSetting::Forever),
                    owner: Some(peer),
                    ..Default::default()
                }),
            );
            assert!(!model.folders.dirty);
        }
        model.ingest(
            scope,
            Event::NotifyDefaultsFailed(oblique_telegram::Failure::Busy),
        );
        assert!(!model.folders.dirty);
        model.prepare_folder_frame();
        assert_eq!(model.folders.rebuilds, before + 1);
        assert!(
            model
                .filtered
                .iter()
                .any(|&i| model.dialogs[i].peer == peer)
        );
        model.ingest(
            scope,
            Event::NotifyDefaults(NotifyDefaults {
                users: Some(MuteSetting::Forever),
                ..Default::default()
            }),
        );
        model.prepare_folder_frame();
        assert!(
            !model
                .filtered
                .iter()
                .any(|&i| model.dialogs[i].peer == peer)
        );
    }

    #[cfg(feature = "lab")]
    #[test]
    fn community_child_inherits_unknown_until_its_own_setting_is_known() {
        use oblique_telegram::{
            GroupDetails,
            dialog_mute::{DialogMute, MuteSetting},
            folder_projection::{Rules, lab_rule_folder},
        };
        let scope = Scope {
            account: AccountId(1),
            generation: 1,
        };
        let mut model = crate::model::Model::new(scope);
        crate::model::fixture::load(&mut model, 2, 20);
        let mut dialog = model.dialogs[0].clone();
        dialog.archived = false;
        dialog.mute = DialogMute::Inherit;
        dialog.peer = PeerId(-1_000_000_000_007);
        dialog.group = Some(
            GroupInfo::Active(GroupDetails {
                kind: GroupKind::Broadcast,
                members: None,
                role: None,
                protected: false,
                admin: Box::new([]),
                personal: None,
                defaults: None,
                community: true,
            })
            .into(),
        );
        let peer = dialog.peer;
        let mut folders = FolderState::default();
        folders.book.activate(scope);
        let ticket = folders.book.begin(scope).unwrap();
        folders.book.complete(
            ticket,
            Ok(lab_rule_folder(Rules {
                channels: true,
                exclude_muted: true,
                ..Default::default()
            })),
        );
        folders.book.choose(scope, TabId::Folder(2));
        let defaults = NotifyDefaults {
            channels: Some(MuteSetting::Audible),
            ..Default::default()
        };
        let now = Some(UnixTime::new(100).unwrap());
        let visible = folders
            .project(scope, std::slice::from_ref(&dialog), defaults, now)
            .unwrap();
        assert!(visible.peers.is_empty());
        assert_eq!(visible.unknown, [peer]);
        dialog.mute = DialogMute::Explicit(MuteSetting::Audible);
        let visible = folders.project(scope, &[dialog], defaults, now).unwrap();
        assert_eq!(visible.peers, vec![peer]);
    }

    #[cfg(feature = "lab")]
    #[test]
    fn a_history_gap_keeps_the_known_facts_and_a_common_one_reads_the_folders_again() {
        use oblique_telegram::{
            Command, Event,
            dialog_mute::{DialogMute, MuteSetting},
            folder_projection::{Rules, lab_rule_folder},
        };
        let scope = Scope {
            account: AccountId(1),
            generation: 1,
        };
        let mut model = crate::model::Model::new(scope);
        crate::model::fixture::load(&mut model, 2, 20);
        let peers: Vec<_> = model
            .dialogs
            .iter_mut()
            .map(|d| {
                d.group = None;
                d.archived = false;
                d.mute = DialogMute::Explicit(MuteSetting::Forever);
                d.peer
            })
            .collect();
        let data = |peer| DialogMetadata {
            peer,
            kind: Kind::Contact,
            has_unread_mention: Some(true),
            activity: Some((20, 100)),
        };
        let lost = |peer| DialogMetadata {
            has_unread_mention: None,
            activity: None,
            ..data(peer)
        };
        model
            .folders
            .update(peers.iter().copied().map(data).collect(), |_| None);
        let make = || {
            lab_rule_folder(Rules {
                contacts: true,
                exclude_muted: true,
                ..Default::default()
            })
        };
        model.folders.book.activate(scope);
        let ticket = model.folders.book.begin(scope).unwrap();
        model.folders.book.complete(ticket, Ok(make()));
        model.folder_action(Action::Choose(scope, TabId::Folder(2)));
        assert_eq!(model.filtered.len(), 2);
        let a = peers[0];
        let b = peers[1];
        let stale = Scope {
            generation: 2,
            ..scope
        };
        model.ingest(stale, Event::HistoryReset { peer: Some(a) });
        assert!(!model.folders.dirty);
        model.ingest(scope, Event::HistoryReset { peer: Some(a) });
        assert!(model.folders.dirty);
        model.prepare_folder_frame();
        assert_eq!(
            model
                .filtered
                .iter()
                .map(|&i| model.dialogs[i].peer)
                .collect::<Vec<_>>(),
            vec![a, b]
        );
        assert!(model.folders.custom(scope));
        // The date is only in doubt, the chat keeps its place by it.
        assert_eq!(model.folders.order.outdated, [a].into());
        assert_eq!(model.folders.date(a), Some(100));

        let pending = model.folders.book.begin(scope).unwrap();
        model.commands.clear();
        model.ingest(scope, Event::HistoryReset { peer: None });
        // The last known folders stay on the screen, and so do their chats.
        assert!(surface(&model.folders.book, scope) == Surface::Tabs);
        assert!(model.folders.custom(scope));
        model.prepare_folder_frame();
        assert_eq!((model.filtered.len(), model.folders.unknown), (2, 0));
        assert_eq!(model.folders.order.outdated, [a, b].into());
        model.ingest(
            scope,
            Event::Folders {
                ticket: pending,
                result: Ok(make()),
                metadata: vec![lost(a), lost(b)],
            },
        );
        assert_eq!(model.folders.order.outdated, [a, b].into());
        model.commands.clear();
        // That answer may be older than the gap.
        model.request_folders();
        assert!(matches!(&model.commands[..], [Command::Folders { ticket }] if *ticket != pending));
    }

    #[cfg(feature = "lab")]
    #[test]
    fn accepted_sent_head_uses_only_matching_date_metadata_and_one_rebuild_per_frame() {
        use oblique_telegram::{
            Event, MessageId,
            folder_projection::{Rules, lab_rule_folder},
        };
        for separate in [false, true] {
            let scope = Scope {
                account: AccountId(1),
                generation: 1,
            };
            let mut model = crate::model::Model::new(scope);
            crate::model::fixture::load(&mut model, 2, 20);
            let known: Vec<_> = model
                .dialogs
                .iter_mut()
                .enumerate()
                .map(|(i, d)| {
                    d.group = None;
                    d.archived = false;
                    DialogMetadata {
                        peer: d.peer,
                        kind: Kind::Contact,
                        has_unread_mention: Some(false),
                        activity: Some((d.top_message.0, if i == 0 { 200 } else { 100 })),
                    }
                })
                .collect();
            let a = known[0].peer;
            let b = known[1].peer;
            model.folders.update(known.clone(), |_| None);
            model.folders.book.activate(scope);
            let ticket = model.folders.book.begin(scope).unwrap();
            model.folders.book.complete(
                ticket,
                Ok(lab_rule_folder(Rules {
                    contacts: true,
                    ..Default::default()
                })),
            );
            model.folder_action(Action::Choose(scope, TabId::Folder(2)));
            assert_eq!(model.dialogs[model.filtered[0]].peer, a);
            // Another date of the same message does not promote its chat.
            model.ingest(
                scope,
                Event::FolderMetadata(vec![DialogMetadata {
                    activity: Some((known[1].activity.unwrap().0, 900)),
                    ..known[1]
                }]),
            );
            model.prepare_folder_frame();
            assert_eq!(model.dialogs[model.filtered[0]].peer, a);
            let before = model.folders.rebuilds;
            let id = MessageId(999);
            model.ingest(
                scope,
                Event::Pending {
                    reply_to: None,
                    peer: b,
                    random_id: 17,
                    request: None,
                    text: "Синтетика".into(),
                    options: Default::default(),
                },
            );
            model.ingest(
                scope,
                Event::Sent {
                    peer: b,
                    random_id: 17,
                    id,
                },
            );
            assert_eq!(model.dialog(b).unwrap().top_message, id);
            if separate {
                model.prepare_folder_frame();
                assert_eq!(model.dialogs[model.filtered[0]].peer, b);
            }
            model.ingest(
                scope,
                Event::SentAt {
                    peer: b,
                    id,
                    date: 300,
                    byline: Default::default(),
                    marks: Default::default(),
                },
            );
            model.ingest(
                scope,
                Event::FolderMetadata(vec![DialogMetadata {
                    activity: Some((id.0, 300)),
                    ..known[1]
                }]),
            );
            assert_eq!(model.folders.rebuilds, before + usize::from(separate));
            model.prepare_folder_frame();
            assert_eq!(model.dialogs[model.filtered[0]].peer, b);
            assert_eq!(model.folders.date(b), Some(300));
            assert_eq!(model.folders.rebuilds, before + usize::from(separate) + 1);
            // Same peer ID from another generation cannot replace the date.
            let stale = Scope {
                generation: 2,
                ..scope
            };
            model.ingest(
                stale,
                Event::FolderMetadata(vec![DialogMetadata {
                    activity: Some((id.0, 1)),
                    ..known[1]
                }]),
            );
            model.prepare_folder_frame();
            assert_eq!(model.dialogs[model.filtered[0]].peer, b);
            assert_eq!(model.folders.rebuilds, before + usize::from(separate) + 1);
        }
    }
}
