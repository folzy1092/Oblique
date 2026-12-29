//! Presentation state belongs to exactly one generation of one local account.
use crate::profile::Drafts;
use oblique_telegram::{Auth, Command, Dialog, Event, Message, MessageId, PeerId, QrImage, Scope};
use std::collections::HashMap;

pub struct Pending {
    pub peer: PeerId,
    pub id: i64,
    pub text: String,
}

#[derive(Default)]
pub struct Timeline {
    pub rows: Vec<Message>,
    pub heights: crate::heights::Heights,
    pub anchor: Option<(MessageId, f32)>,
    pub restore: bool,
    pub loading: bool,
    pub end: bool,
    pub last_read: i32,
    pub passive: bool,
    pub restore_cursor: Option<usize>,
    pub results: Vec<Message>,
    pub query: String,
    pub finding: bool,
}

impl Timeline {
    pub fn page(&mut self, peer: PeerId, mut incoming: Vec<Message>) {
        incoming.retain(|row| row.peer == peer);
        if incoming.is_empty() {
            return;
        }
        if !incoming.windows(2).all(|w| w[0].id.0 < w[1].id.0) {
            incoming.sort_by_key(|m| m.id.0);
            incoming.dedup_by_key(|m| m.id);
        }
        if self.rows.is_empty() {
            self.rows = incoming;
            return;
        }
        if incoming.last().is_some_and(|m| m.id.0 < self.rows[0].id.0) {
            incoming.append(&mut self.rows);
            self.rows = incoming;
            self.heights.invalidate();
            self.restore = true;
        } else {
            for item in incoming {
                self.upsert(item);
            }
        }
    }
    pub fn upsert(&mut self, m: Message) {
        match self.rows.binary_search_by_key(&m.id.0, |row| row.id.0) {
            Ok(index) => self.rows[index] = m,
            Err(index) => {
                if index < self.rows.len() {
                    self.heights.invalidate();
                    self.restore = true;
                }
                self.rows.insert(index, m);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DialogPage {
    #[default]
    Initial,
    Loading,
    More,
    // A page without any new rows must not trigger a fetch loop.
    Manual,
    Retry,
    End,
}

pub struct Model {
    pub scope: Scope,
    #[cfg(feature = "lab")]
    pub offline_fixture: bool,
    pub change: Option<crate::actions::Change>,
    pub save_document: Option<crate::attachment::Save>,
    pub auth: Auth,
    pub qr: Option<QrImage>,
    pub dialogs: Vec<Dialog>,
    pub indices: HashMap<PeerId, usize>,
    pub filter: String,
    pub archived: bool,
    pub filtered: Vec<usize>,
    pub timelines: HashMap<PeerId, Timeline>,
    pub primary: Option<PeerId>,
    pub secondary: Option<PeerId>,
    pub split_pick: bool,
    pub drafts: Drafts,
    pub resume: crate::view::Resume,
    pub drafts_ready: bool,
    pub draft_changed: bool,
    pub replies: HashMap<PeerId, MessageId>,
    pub pending: Vec<Pending>,
    pub notice: Option<String>,
    pub error: bool,
    pub pages: [DialogPage; 2],
    pub commands: Vec<Command>,
    pub send_requested: HashMap<PeerId, String>,
}

impl Model {
    pub fn new(scope: Scope) -> Self {
        Self {
            scope,
            #[cfg(feature = "lab")]
            offline_fixture: false,
            change: None,
            save_document: None,
            auth: Auth::Offline,
            qr: None,
            dialogs: vec![],
            indices: HashMap::new(),
            filter: String::new(),
            archived: false,
            filtered: vec![],
            timelines: HashMap::new(),
            primary: None,
            secondary: None,
            split_pick: false,
            drafts: Drafts::default(),
            resume: Default::default(),
            drafts_ready: false,
            draft_changed: false,
            replies: HashMap::new(),
            pending: vec![],
            notice: None,
            error: false,
            pages: Default::default(),
            commands: vec![],
            send_requested: HashMap::new(),
        }
    }
    pub fn dialog(&self, peer: PeerId) -> Option<&Dialog> {
        self.indices.get(&peer).map(|&i| &self.dialogs[i])
    }
    pub fn page(&self) -> DialogPage {
        self.pages[usize::from(self.archived)]
    }
    pub fn request_dialogs(&mut self) {
        if self.auth == Auth::Authorized
            && !matches!(self.page(), DialogPage::Loading | DialogPage::End)
        {
            self.pages[usize::from(self.archived)] = DialogPage::Loading;
            self.commands.push(Command::Dialogs {
                archived: self.archived,
            });
        }
    }
    pub fn select_folder(&mut self, archived: bool) {
        self.resume.cancel();
        self.archived = archived;
        self.refilter();
        self.primary = None;
        self.secondary = None;
        self.split_pick = false;
        if self.page() == DialogPage::Initial {
            self.request_dialogs();
        }
    }
    pub fn prefetch_dialogs(&mut self, visible_end: usize) {
        // A local search with few hits must not walk the entire account.
        if self.page() == DialogPage::More
            && self.filter.trim().is_empty()
            && visible_end >= self.filtered.len().saturating_sub(5)
        {
            self.request_dialogs();
        }
    }
    pub fn refilter(&mut self) {
        self.filtered.clear();
        self.extend_filter(0);
    }
    fn extend_filter(&mut self, start: usize) {
        let q = self.filter.trim().to_lowercase();
        self.filtered.extend(
            self.dialogs
                .iter()
                .enumerate()
                .skip(start)
                .filter(|(_, d)| {
                    d.archived == self.archived
                        && (q.is_empty()
                            || d.title.to_lowercase().contains(&q)
                            || d.preview.to_lowercase().contains(&q))
                })
                .map(|(i, _)| i),
        );
    }
    fn append_dialogs(&mut self, archived: bool, dialogs: Vec<Dialog>, more: bool) {
        const MAX_DIALOGS: usize = 100_000;
        let start = self.dialogs.len();
        let mut pinned = false;
        for dialog in dialogs {
            if self.dialogs.len() == MAX_DIALOGS {
                break;
            }
            // Overlapping pages must not undo a later live pin, move or edit.
            if dialog.archived != archived || self.indices.contains_key(&dialog.peer) {
                continue;
            }
            pinned |= dialog.pinned;
            self.indices.insert(dialog.peer, self.dialogs.len());
            self.dialogs.push(dialog);
        }
        self.pages[usize::from(archived)] = if !more || self.dialogs.len() == MAX_DIALOGS {
            DialogPage::End
        } else if self.dialogs.len() == start {
            DialogPage::Manual
        } else {
            DialogPage::More
        };
        if pinned {
            self.reorder();
        } else if archived == self.archived {
            self.extend_filter(start);
        }
    }
    fn reorder(&mut self) {
        self.dialogs.sort_by_key(|row| !row.pinned);
        for (i, dialog) in self.dialogs.iter().enumerate() {
            self.indices.insert(dialog.peer, i);
        }
        self.refilter();
    }
    pub fn open(&mut self, peer: PeerId) {
        if !self.indices.contains_key(&peer) {
            return;
        }
        self.resume.cancel();
        if self.split_pick && self.primary.is_some() && self.primary != Some(peer) {
            self.secondary = Some(peer);
        } else {
            if self.secondary == Some(peer) {
                self.secondary = None;
            }
            self.primary = Some(peer);
        }
        self.split_pick = false;
        let t = self.timelines.entry(peer).or_insert_with(|| Timeline {
            restore_cursor: self.resume.view.cursor(peer),
            ..Default::default()
        });
        t.passive = false;
        if t.rows.is_empty() && !t.loading {
            self.commands.push(Command::History { peer, before: None });
            t.loading = true;
        }
        if self.timelines.len() > 12 {
            let keep = [self.primary, self.secondary];
            if let Some(old) = self
                .timelines
                .keys()
                .find(|key| !keep.contains(&Some(**key)))
                .copied()
            {
                self.timelines.remove(&old);
            }
        }
    }
    pub fn fail(&mut self, message: impl Into<String>) {
        for page in &mut self.pages {
            if *page == DialogPage::Loading {
                *page = DialogPage::Retry;
            }
        }
        self.fail_action(message);
    }
    fn fail_action(&mut self, message: impl Into<String>) {
        self.save_document = None;
        self.error = true;
        self.notice = Some(message.into());
        self.send_requested.clear();
        for t in self.timelines.values_mut() {
            t.loading = false;
            t.finding = false;
        }
    }
    pub fn request_send(&mut self, peer: PeerId) {
        if self.auth != Auth::Authorized
            || !self.drafts_ready
            || self.send_requested.contains_key(&peer)
            || (self.primary != Some(peer) && self.secondary != Some(peer))
        {
            return;
        }
        let Some(text) = self
            .drafts
            .get(&peer.0)
            .filter(|t| !t.trim().is_empty())
            .cloned()
        else {
            return;
        };
        self.send_requested.insert(peer, text.clone());
        self.commands.push(Command::Send {
            peer,
            text,
            reply_to: self.replies.get(&peer).copied(),
        });
    }
    pub fn ingest(&mut self, scope: Scope, event: Event) {
        if self.scope != scope {
            return;
        }
        match event {
            Event::Auth(auth) => {
                if auth != Auth::Authorized {
                    self.suspend_view();
                }
                self.auth = auth;
                self.qr = None;
                if auth == Auth::Authorized {
                    if self.page() == DialogPage::Initial {
                        self.request_dialogs();
                    }
                } else {
                    self.pages = Default::default();
                    self.change = None;
                    self.dialogs.clear();
                    self.filtered.clear();
                    self.indices.clear();
                    self.timelines.clear();
                    self.pending.clear();
                    self.primary = None;
                    self.secondary = None;
                    self.send_requested.clear();
                    self.replies.clear();
                    self.commands.clear();
                }
            }
            Event::Qr(image) => {
                self.auth = Auth::Qr;
                self.qr = Some(image);
            }
            Event::Failed(err) => self.fail_action(crate::errors::network(err)),
            Event::DialogsFailed { archived, error } => {
                let page = &mut self.pages[usize::from(archived)];
                if *page == DialogPage::Loading {
                    *page = DialogPage::Retry;
                }
                self.error = true;
                self.notice = Some(crate::errors::network(error));
            }
            _ if self.auth != Auth::Authorized => (),
            Event::Dialogs {
                archived,
                dialogs,
                more,
            } => self.append_dialogs(archived, dialogs, more),
            Event::History { peer, messages } => {
                if let Some(t) = self.timelines.get_mut(&peer) {
                    t.loading = false;
                    t.end = messages.is_empty();
                    t.page(peer, messages);
                }
            }
            Event::Search { peer, messages } => {
                if let Some(t) = self.timelines.get_mut(&peer) {
                    t.results = messages.into_iter().filter(|m| m.peer == peer).collect();
                    t.finding = false;
                }
            }
            Event::DialogPinned { peer, pinned } => {
                if let Some(&i) = self.indices.get(&peer) {
                    self.dialogs[i].pinned = pinned;
                    self.reorder();
                }
            }
            Event::Archived { peer, archived } => {
                if let Some(&i) = self.indices.get(&peer)
                    && self.dialogs[i].archived != archived
                {
                    self.dialogs[i].archived = archived;
                    self.dialogs[i].pinned = false;
                    self.reorder();
                }
            }
            Event::Downloaded {
                document,
                ticket,
                bytes,
            } => crate::attachment::received(self, document, ticket, bytes),
            Event::Message(m) => {
                if let Some(&index) = self.indices.get(&m.peer) {
                    self.dialogs[index].preview = m.text.clone();
                    if !self.filter.is_empty() {
                        let q = self.filter.trim().to_lowercase();
                        let d = &self.dialogs[index];
                        let matches = d.archived == self.archived
                            && (d.title.to_lowercase().contains(&q)
                                || d.preview.to_lowercase().contains(&q));
                        match (matches, self.filtered.binary_search(&index)) {
                            (true, Err(at)) => self.filtered.insert(at, index),
                            (false, Ok(at)) => {
                                self.filtered.remove(at);
                            }
                            _ => (),
                        }
                    }
                }
                if let Some(t) = self.timelines.get_mut(&m.peer) {
                    t.results.retain(|r| r.id != m.id);
                    t.upsert(m);
                }
            }
            Event::Deleted { peer, ids } => {
                if self.change.as_ref().is_some_and(|v| {
                    peer.map_or(v.peer.0 > -1_000_000_000_000, |p| p == v.peer)
                        && ids.contains(&v.id)
                }) {
                    self.change = None;
                }
                for (id, t) in &mut self.timelines {
                    if peer.map_or(id.0 > -1_000_000_000_000, |peer| peer == *id) {
                        let before = t.rows.len();
                        t.rows.retain(|m| !ids.contains(&m.id));
                        if before != t.rows.len() {
                            t.heights.invalidate();
                            t.restore = true;
                        }
                        t.results.retain(|m| !ids.contains(&m.id));
                        if self.replies.get(id).is_some_and(|v| ids.contains(v)) {
                            self.replies.remove(id);
                        }
                    }
                }
                // A dialog projection has no message id. Invalidate ambiguous previews.
                for d in &mut self.dialogs {
                    if peer.map_or(d.peer.0 > -1_000_000_000_000, |peer| peer == d.peer) {
                        d.preview.clear();
                    }
                }
                self.refilter();
            }
            Event::Pending {
                peer,
                random_id,
                text,
            } => {
                if let Some(submitted) = self.send_requested.remove(&peer)
                    && submitted == text
                    && self.drafts.get(&peer.0) == Some(&text)
                {
                    self.drafts.remove(&peer.0);
                    self.resume.view.set_cursor(peer, None);
                    self.replies.remove(&peer);
                    self.draft_changed = true;
                }
                if !self.pending.iter().any(|p| p.id == random_id) {
                    self.pending.push(Pending {
                        peer,
                        id: random_id,
                        text,
                    });
                }
            }
            Event::Sent {
                peer,
                random_id,
                id,
            } => {
                if let Some(idx) = self
                    .pending
                    .iter()
                    .position(|p| p.id == random_id && p.peer == peer)
                {
                    let sent = self.pending.remove(idx);
                    if let Some(t) = self.timelines.get_mut(&peer)
                        && t.rows.binary_search_by_key(&id.0, |m| m.id.0).is_err()
                    {
                        t.upsert(Message {
                            document: None,
                            peer,
                            id,
                            text: sent.text,
                            outgoing: true,
                            date: 0,
                            edited: false,
                        });
                    }
                }
            }
            Event::Aborted(id) => self.pending.retain(|p| p.id != id),
        }
        self.restore_view();
        crate::attachment::revoke_if_stale(self);
    }
}

#[cfg(any(test, feature = "lab"))]
pub mod fixture {
    use super::*;
    #[cfg(test)]
    pub fn load(model: &mut Model, dialogs: usize, messages: usize) {
        load_at(model, dialogs, messages, PeerId(1));
    }
    pub fn load_at(model: &mut Model, dialogs: usize, messages: usize, peer: PeerId) {
        #[cfg(feature = "lab")]
        {
            model.offline_fixture = true;
        }
        let scope = model.scope;
        let names = [
            "Студия",
            "Елена",
            "Поход выходного дня",
            "Кирилл",
            "Фотоклуб",
            "Мастерская",
            "Дизайн-система",
            "Мария",
            "Книжный клуб",
            "Дежурная смена",
        ];
        let texts = [
            "Увидимся у северного входа?",
            "Да, в половине шестого.",
            "Я сохраню маршрут и карту.",
            "Захвачу термос. Какой чай взять?",
            "С чабрецом, спасибо!",
            "Мы рядом с парком.",
            "Отлично, скоро буду.",
            "Кто ещё идёт с нами?",
            "Саша и Лена тоже придут.",
            "Тогда до встречи!",
        ];
        let (archive, inbox): (Vec<_>, Vec<_>) = (0..dialogs)
            .map(|i| Dialog {
                peer: PeerId(i as i64 + 1),
                title: if i < names.len() {
                    names[i].into()
                } else {
                    format!("Группа №{}", i + 1)
                },
                preview: texts[i % texts.len()].into(),
                unread: if i % 3 == 2 { (i % 10 + 1) as u32 } else { 0 },
                pinned: i == 0,
                archived: i % 17 == 16,
            })
            .partition(|d| d.archived);
        model.auth = Auth::Authorized;
        model.drafts_ready = true;
        for (archived, dialogs) in [(false, inbox), (true, archive)] {
            model.ingest(
                scope,
                Event::Dialogs {
                    archived,
                    dialogs,
                    more: false,
                },
            );
        }
        if model.dialog(peer).is_some_and(|d| d.archived) {
            model.archived = true;
            model.refilter();
        }
        model.open(peer);
        model.commands.clear();
        populate(model, peer, messages);
    }
    pub fn populate(model: &mut Model, peer: PeerId, n: usize) {
        let words = [
            "Смена начинается в десять?",
            "Да, я уже собрал материалы.",
            "Утром посмотрим новые эскизы.",
            "Пришлёшь план встречи?",
            "Он в общем блокноте.",
            "Спасибо!",
            "Загляни в мастерскую после обеда.",
            "Буду в половине третьего.",
            "Забронировала переговорную на первом этаже.",
            "Договорились, до встречи.",
        ];
        let messages = (0..n)
            .map(|i| Message {
                document: None,
                peer,
                id: MessageId(i as i32 + 1),
                text: words[(i + peer.0 as usize) % words.len()].into(),
                date: 1_800_000_000 + (i as i32) * 45,
                outgoing: i % 5 == 1 || i % 5 == 2,
                edited: i % 17 == 5,
            })
            .collect();
        model.ingest(model.scope, Event::History { peer, messages });
        if let Some(t) = model.timelines.get_mut(&peer) {
            t.end = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oblique_telegram::AccountId;
    fn scope() -> Scope {
        Scope {
            account: AccountId(3),
            generation: 8,
        }
    }
    fn setup() -> Model {
        let mut m = Model::new(scope());
        fixture::load(&mut m, 10, 100);
        m
    }
    fn page(archived: bool, range: std::ops::RangeInclusive<i64>, more: bool) -> Event {
        Event::Dialogs {
            archived,
            dialogs: range
                .map(|id| Dialog {
                    peer: PeerId(id),
                    title: format!("Dialog {id}"),
                    preview: String::new(),
                    unread: 0,
                    pinned: id == 2,
                    archived,
                })
                .collect(),
            more,
        }
    }

    #[test]
    fn folder_switch_and_generation_change_cannot_consume_the_wrong_page() {
        let scope = scope();
        let mut m = Model::new(scope);
        m.ingest(scope, Event::Auth(Auth::Authorized));
        m.select_folder(true);
        m.select_folder(false);
        m.select_folder(true);
        assert!(matches!(
            m.commands.as_slice(),
            [
                Command::Dialogs { archived: false },
                Command::Dialogs { archived: true }
            ]
        ));
        m.commands.clear();
        m.ingest(
            Scope {
                generation: 7,
                ..scope
            },
            page(true, 9..=10, false),
        );
        m.ingest(
            Scope {
                account: AccountId(1),
                ..scope
            },
            page(true, 9..=10, false),
        );
        assert!(m.dialogs.is_empty());
        m.ingest(
            scope,
            Event::DialogsFailed {
                archived: false,
                error: oblique_telegram::Failure::Denied,
            },
        );
        assert_eq!(m.pages, [DialogPage::Retry, DialogPage::Loading]);
        m.select_folder(false);
        m.request_dialogs();
        m.commands.clear();
        m.select_folder(true);
        m.ingest(scope, page(false, 1..=3, true));
        assert_eq!(m.page(), DialogPage::Loading);
        assert!(m.filtered.is_empty());
        m.ingest(scope, page(true, 4..=5, false));
        assert_eq!(m.filtered.len(), 2);
        assert_eq!(m.page(), DialogPage::End);
        m.request_dialogs();
        m.select_folder(false);
        assert_eq!(m.page(), DialogPage::More);
        assert_eq!(m.dialogs[m.filtered[0]].peer, PeerId(2));
        assert!(m.commands.is_empty());
        m.ingest(scope, Event::Auth(Auth::Offline));
        m.ingest(scope, page(false, 1..=3, true));
        assert!(m.dialogs.is_empty());
        assert_eq!(m.pages, [DialogPage::Initial; 2]);
    }

    #[test]
    fn filtered_or_repeated_pages_need_explicit_load_and_preserve_newer_updates() {
        let mut m = Model::new(scope());
        m.ingest(m.scope, Event::Auth(Auth::Authorized));
        m.commands.clear();
        m.ingest(m.scope, page(false, 1..=3, true));
        m.ingest(
            m.scope,
            Event::Archived {
                peer: PeerId(2),
                archived: true,
            },
        );
        m.ingest(
            m.scope,
            Event::DialogPinned {
                peer: PeerId(3),
                pinned: true,
            },
        );
        m.filter = "dialog 4".into();
        m.refilter();
        m.prefetch_dialogs(1);
        assert!(m.commands.is_empty());
        m.request_dialogs();
        m.request_dialogs();
        assert_eq!(m.commands.len(), 1);
        m.commands.clear();
        m.ingest(m.scope, page(false, 2..=4, true));
        assert_eq!(m.filtered, [m.indices[&PeerId(4)]]);
        assert_eq!(m.dialogs.len(), 4);
        assert!(m.dialog(PeerId(2)).unwrap().archived);
        assert_eq!(m.dialogs[0].peer, PeerId(3));
        m.filter.clear();
        m.refilter();
        m.prefetch_dialogs(3);
        assert_eq!(m.commands.len(), 1);
        m.commands.clear();
        m.ingest(m.scope, page(false, 2..=4, true));
        m.prefetch_dialogs(3);
        assert!(m.commands.is_empty());
        assert_eq!(m.page(), DialogPage::Manual);
    }

    #[test]
    fn pin_and_archive_apply_only_confirmed_matching_events() {
        let mut m = setup();
        let peer = PeerId(4);
        m.ingest(
            Scope {
                account: AccountId(2),
                ..m.scope
            },
            Event::Archived {
                peer,
                archived: true,
            },
        );
        assert!(!m.dialog(peer).unwrap().archived);
        m.ingest(m.scope, Event::DialogPinned { peer, pinned: true });
        assert!(m.dialog(peer).unwrap().pinned);
        assert_eq!(m.dialogs[1].peer, peer);
        m.ingest(
            m.scope,
            Event::Archived {
                peer,
                archived: true,
            },
        );
        assert!(!m.dialog(peer).unwrap().pinned);
        assert!(!m.filtered.contains(&m.indices[&peer]));
        m.archived = true;
        m.refilter();
        assert_eq!(m.filtered, vec![m.indices[&peer]]);
    }
    #[test]
    fn duplicate_switch_and_out_of_order() {
        let mut m = setup();
        let peer = PeerId(1);
        let mut msg = m.timelines[&peer].rows[0].clone();
        msg.text = "edited".into();
        let other = Scope {
            generation: 7,
            ..m.scope
        };
        m.ingest(other, Event::Message(msg.clone()));
        assert_ne!(m.timelines[&peer].rows[0].text, "edited");
        m.ingest(m.scope, Event::Message(msg));
        assert_eq!(m.timelines[&peer].rows.len(), 100);
        assert_eq!(m.timelines[&peer].rows[0].text, "edited");
        m.ingest(
            m.scope,
            Event::Deleted {
                peer: Some(peer),
                ids: vec![MessageId(1)],
            },
        );
        assert_eq!(m.timelines[&peer].rows.len(), 99);
        assert!(m.dialog(peer).unwrap().preview.is_empty());
    }
    #[test]
    fn pending_never_clears_next_draft_and_no_double_send() {
        let mut m = setup();
        let peer = PeerId(1);
        m.drafts.insert(1, "first".into());
        m.request_send(peer);
        m.request_send(peer);
        assert_eq!(m.commands.len(), 1);
        m.drafts.insert(1, "second".into());
        m.ingest(
            m.scope,
            Event::Pending {
                peer,
                random_id: 1,
                text: "first".into(),
            },
        );
        assert_eq!(m.drafts[&1], "second");
        for _ in 0..2 {
            m.ingest(
                m.scope,
                Event::Sent {
                    peer,
                    random_id: 1,
                    id: MessageId(101),
                },
            );
        }
        assert_eq!(m.timelines[&peer].rows.len(), 101);
    }
    #[test]
    fn large_fixture() {
        let mut m = setup();
        fixture::load(&mut m, 10_000, 100_000);
        assert_eq!(m.dialogs.len(), 10_000);
        assert_eq!(m.timelines[&PeerId(1)].rows.len(), 100_000);
        m.filter = "фоток".into();
        m.refilter();
        assert_eq!(m.filtered.len(), 1);
    }
}
