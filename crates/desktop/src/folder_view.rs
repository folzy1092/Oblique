// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only folder tab surface. The integration owns the account worker,
//! request correlation, dialog metadata and the existing chat-list rendering.

use eframe::egui::{ScrollArea, Ui};
use oblique_telegram::dialog_mute::{MuteState, UnixTime};
use oblique_telegram::folder_projection::{
    DialogFacts, DialogMetadata, FolderBook, Kind, LoadStatus, MAX_DIALOGS, Tab, TabId, Visible,
};
use oblique_telegram::{Dialog, GroupInfo, GroupKind, NotifyDefaults, PeerId, Scope};
use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Refresh(Scope),
    Choose(Scope, TabId),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Surface {
    Hidden,
    Refresh,
    Empty,
    Loading,
    Failure,
    Tabs,
}

fn surface(book: &FolderBook, scope: Scope) -> Surface {
    match book.status(scope) {
        LoadStatus::Inactive => Surface::Hidden,
        LoadStatus::Idle => Surface::Refresh,
        LoadStatus::Loading => Surface::Loading,
        LoadStatus::Failed => Surface::Failure,
        LoadStatus::Ready if book.tabs(scope).len() > 1 => Surface::Tabs,
        LoadStatus::Ready => Surface::Empty,
    }
}

#[derive(Default)]
pub(crate) struct FolderState {
    pub book: FolderBook,
    metadata: HashMap<PeerId, DialogMetadata>,
    pub unknown: usize,
    pub limited: bool,
    mute_deadline: Option<i64>,
    pub(crate) dirty: bool,
    #[cfg(test)]
    pub(crate) rebuilds: usize,
}

impl FolderState {
    pub fn clear(&mut self, scope: Scope) {
        self.book.suspend(scope);
        self.metadata = HashMap::new();
        self.unknown = 0;
        self.limited = false;
        self.mute_deadline = None;
        self.dirty = false;
    }

    pub fn custom(&self, scope: Scope) -> bool {
        matches!(self.book.selected(scope), Some(TabId::Folder(_)))
    }

    pub fn update(&mut self, rows: Vec<DialogMetadata>) {
        for row in rows {
            if self.metadata.len() < MAX_DIALOGS || self.metadata.contains_key(&row.peer) {
                self.metadata.insert(row.peer, row);
            }
        }
    }

    pub fn history_reset(&mut self, scope: Scope, peer: Option<PeerId>) {
        if let Some(peer) = peer {
            if let Some(row) = self.metadata.get_mut(&peer) {
                row.has_unread_mention = None;
                row.activity = None;
                if self.custom(scope) {
                    self.dirty = true;
                }
            }
        } else {
            for row in self.metadata.values_mut() {
                row.has_unread_mention = None;
                row.activity = None;
            }
            // A common gap can also hide edits to the folder definitions.
            // Invalidate pending tickets, keep the explicit refresh affordance.
            self.book.invalidate(scope);
            self.unknown = 0;
            self.limited = false;
            self.mute_deadline = None;
            self.dirty = false;
        }
    }

    pub fn project(
        &mut self,
        scope: Scope,
        dialogs: &[Dialog],
        defaults: NotifyDefaults,
    ) -> Option<Visible> {
        self.project_at(scope, dialogs, defaults, current_time())
    }

    fn mute_expired_at(&self, now: Option<UnixTime>) -> bool {
        self.mute_deadline
            .zip(now)
            .is_some_and(|(deadline, now)| now.seconds() >= deadline)
    }

    pub fn mute_expired(&self) -> bool {
        self.mute_expired_at(current_time())
    }

    pub fn schedule_mute_refresh(&self, ctx: &eframe::egui::Context) {
        if let Some((deadline, now)) = self.mute_deadline.zip(current_time()) {
            let delay = u64::try_from(deadline.saturating_sub(now.seconds())).unwrap_or_default();
            ctx.request_repaint_after(Duration::from_secs(delay));
        }
    }

    fn project_at(
        &mut self,
        scope: Scope,
        dialogs: &[Dialog],
        defaults: NotifyDefaults,
        now: Option<UnixTime>,
    ) -> Option<Visible> {
        self.unknown = 0;
        self.limited = false;
        self.mute_deadline = None;
        self.dirty = false;
        #[cfg(test)]
        {
            self.rebuilds += 1;
        }
        if dialogs.len() > MAX_DIALOGS {
            self.limited = true;
            return None;
        }
        let mut next_expiry = None;
        let track_mute = self.book.filters_muted(scope);
        let facts: Vec<_> = dialogs
            .iter()
            .map(|d| {
                let metadata = self.metadata.get(&d.peer);
                let kind = match d.group.as_deref() {
                    Some(GroupInfo::Active(g)) => match g.kind {
                        GroupKind::Broadcast => Kind::Channel,
                        GroupKind::Community => Kind::Community,
                        _ => Kind::Group,
                    },
                    Some(_) => Kind::Unknown,
                    None => metadata.map_or(Kind::Unknown, |m| m.kind),
                };
                let state = now.map(|now| {
                    d.mute
                        .effective(defaults.of(d.peer, d.group.as_deref()), now)
                });
                // Hidden muted rows still have a deadline. An ordinary badge
                // can only request a repaint for rows already visible.
                if track_mute && let Some(MuteState::MutedUntil(at)) = state {
                    next_expiry =
                        Some(next_expiry.map_or(at.seconds(), |old: i64| old.min(at.seconds())));
                }
                let muted = state.and_then(MuteState::is_muted);
                let read = if d.unread > 0 || d.unread_mark == Some(true) {
                    Some(false)
                } else if d.unread_mark == Some(false) {
                    Some(true)
                } else {
                    None
                };
                DialogFacts {
                    peer: d.peer,
                    kind,
                    archived: Some(d.archived),
                    muted,
                    read,
                    has_unread_mention: metadata.and_then(|m| m.has_unread_mention),
                    activity_date: metadata
                        .and_then(|m| m.activity)
                        .filter(|(id, _)| *id == d.top_message.0)
                        .map(|(_, date)| date),
                }
            })
            .collect();
        self.mute_deadline = next_expiry;
        match self.book.visible(scope, &facts)? {
            Ok(visible) => {
                self.unknown = visible.unknown;
                Some(visible)
            }
            Err(_) => {
                self.limited = true;
                None
            }
        }
    }
}

fn current_time() -> Option<UnixTime> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .and_then(|n| UnixTime::new(n).ok())
}

/// Draw above the existing dialog list. A selection does not open a chat or
/// change its read state. A refresh is an explicit, read-only request.
/// Keep the ordinary All list accessible while loading/error; apply folder
/// visibility only from a ready, current snapshot.
pub fn show(ui: &mut Ui, book: &FolderBook, scope: Scope) -> Option<Action> {
    match surface(book, scope) {
        Surface::Hidden => None,
        Surface::Refresh => ui
            .small_button("Папки Telegram")
            .clicked()
            .then_some(Action::Refresh(scope)),
        Surface::Empty => {
            ui.horizontal(|ui| {
                ui.label("Нет пользовательских папок");
                ui.small_button("Обновить")
                    .clicked()
                    .then_some(Action::Refresh(scope))
            })
            .inner
        }
        Surface::Loading => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Загрузка папок…");
            });
            None
        }
        Surface::Failure => {
            ui.horizontal(|ui| {
                ui.label("Не удалось загрузить папки");
                ui.small_button("Повторить")
                    .clicked()
                    .then_some(Action::Refresh(scope))
            })
            .inner
        }
        Surface::Tabs => {
            let mut action = None;
            ScrollArea::horizontal()
                .id_salt(("telegram-folders", scope.account.0, scope.generation))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for tab in book.tabs(scope) {
                            let id = tab.id();
                            let title = match tab {
                                Tab::All => "Все чаты",
                                Tab::Folder(f) => f.title(),
                            };
                            let chosen = book.selected(scope) == Some(id);
                            let response = ui
                                .push_id(id, |ui| ui.selectable_label(chosen, title))
                                .inner;
                            if response.clicked() {
                                action = Some(Action::Choose(scope, id));
                            }
                        }
                        if ui.small_button("Обновить").clicked() {
                            action = Some(Action::Refresh(scope));
                        }
                    })
                });
            action
        }
    }
}

/// The folder list is only as complete as the locally loaded dialog pages.
/// A zero-row folder is not an authoritative empty server folder.
pub fn loaded_hint(ui: &mut Ui, unknown: usize, more_pages: bool, limited: bool) {
    if limited {
        ui.small("Слишком много загруженных чатов для безопасного фильтра");
    }
    if unknown > 0 {
        ui.small("Некоторые чаты не удалось отнести к папке");
    }
    if more_pages {
        ui.small("Показаны только загруженные чаты");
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
    fn only_active_scope_shows_real_loading_and_failure() {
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
        assert!(surface(&book, a) == Surface::Refresh);
        let pending = book.begin(a).unwrap();
        assert!(surface(&book, a) == Surface::Loading);
        assert!(book.complete(pending, Err(Invalid::Malformed)));
        assert!(surface(&book, a) == Surface::Failure);
        assert!(book.activate(b));
        assert!(surface(&book, a) == Surface::Hidden);
        assert!(surface(&book, b) == Surface::Refresh);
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
        folders.update(vec![DialogMetadata {
            peer,
            kind: Kind::Contact,
            has_unread_mention: Some(false),
            activity: None,
        }]);
        let now = |sec| Some(UnixTime::new(sec).unwrap());
        assert!(
            folders
                .project_at(
                    scope,
                    std::slice::from_ref(&dialog),
                    NotifyDefaults::default(),
                    now(100)
                )
                .unwrap()
                .peers
                .is_empty()
        );
        assert!(!folders.mute_expired_at(now(100)));
        assert!(folders.mute_expired_at(now(101)));
        assert_eq!(
            folders
                .project_at(scope, &[dialog], NotifyDefaults::default(), now(101))
                .unwrap()
                .peers,
            vec![peer]
        );
        assert!(!folders.mute_expired_at(now(101)));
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
        folders.update(vec![DialogMetadata {
            peer,
            kind: Kind::Contact,
            has_unread_mention: Some(false),
            activity: None,
        }]);
        let now = |sec| Some(UnixTime::new(sec).unwrap());
        let category = |users| NotifyDefaults {
            users,
            ..Default::default()
        };
        let rows = |folder: &mut FolderState, dialog: &Dialog, defaults, time| {
            folder
                .project_at(scope, std::slice::from_ref(dialog), defaults, time)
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
            1
        );
        let temporary = category(Some(MuteSetting::Until(UnixTime::new(101).unwrap())));
        assert!(
            rows(&mut folders, &dialog, temporary, now(100))
                .peers
                .is_empty()
        );
        assert!(folders.mute_expired_at(now(101)));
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
        model.folders.update(vec![DialogMetadata {
            peer,
            kind: Kind::Contact,
            has_unread_mention: Some(false),
            activity: None,
        }]);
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
            .project_at(scope, std::slice::from_ref(&dialog), defaults, now)
            .unwrap();
        assert!(visible.peers.is_empty());
        assert_eq!(visible.unknown, 1);
        dialog.mute = DialogMute::Explicit(MuteSetting::Audible);
        let visible = folders.project_at(scope, &[dialog], defaults, now).unwrap();
        assert_eq!(visible.peers, vec![peer]);
    }

    #[cfg(feature = "lab")]
    #[test]
    fn scoped_history_gap_removes_only_unconfirmed_mentions_and_all_gap_revokes_tabs() {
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
        model
            .folders
            .update(peers.iter().copied().map(data).collect());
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
            vec![b]
        );
        assert!(model.folders.custom(scope));
        assert!(model.folders.metadata[&a].activity.is_none());
        assert!(model.folders.metadata[&b].activity.is_some());

        let pending = model.folders.book.begin(scope).unwrap();
        model.commands.clear();
        model.ingest(scope, Event::HistoryReset { peer: None });
        assert!(surface(&model.folders.book, scope) == Surface::Refresh);
        assert!(!model.folders.custom(scope));
        assert!(
            model
                .folders
                .metadata
                .values()
                .all(|r| r.activity.is_none() && r.has_unread_mention.is_none())
        );
        assert!(
            !model
                .commands
                .iter()
                .any(|c| matches!(c, Command::Folders { .. }))
        );
        model.ingest(
            scope,
            Event::Folders {
                ticket: pending,
                result: Ok(make()),
                metadata: vec![data(a), data(b)],
            },
        );
        assert!(surface(&model.folders.book, scope) == Surface::Refresh);
        assert!(model.folders.metadata[&a].activity.is_none());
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
            model.folders.update(known.clone());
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
            let before = model.folders.rebuilds;
            let id = MessageId(999);
            model.ingest(
                scope,
                Event::Pending {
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
            // Old top ID with a very high date must still not promote this row.
            model.ingest(
                scope,
                Event::FolderMetadata(vec![DialogMetadata {
                    activity: Some((known[1].activity.unwrap().0, 900)),
                    ..known[1]
                }]),
            );
            if separate {
                model.prepare_folder_frame();
                assert_eq!(model.dialogs[model.filtered[0]].peer, a);
            }
            model.ingest(
                scope,
                Event::SentAt {
                    peer: b,
                    id,
                    date: 300,
                    byline: Default::default(),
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
