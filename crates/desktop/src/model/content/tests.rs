// SPDX-License-Identifier: GPL-3.0-or-later
use crate::model::{Find, Model, content::row_bytes, fixture};
use oblique_telegram::{
    AccountId, Command, Event, Extra, GroupDetails, GroupInfo, GroupKind, Head, Kind, Message,
    MessageId, Once, PeerId, Scope, TextKind,
};
use std::{sync::Arc, time::Duration, time::Instant};

mod preview;
#[cfg(feature = "lab")]
mod sent;

const PEER: PeerId = PeerId(1);
const OTHER: PeerId = PeerId(2);
const NOW: i32 = 1_900_000_000;

/// Five read rows of an open chat, and the time of the server.
fn setup() -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 1,
    });
    fixture::load(&mut m, 3, 5);
    #[cfg(feature = "lab")]
    {
        m.offline_fixture = false;
    }
    let d = &mut m.dialogs[0];
    d.unread = 0;
    d.read_inbox_max_id = MessageId(5);
    m.timelines.get_mut(&PEER).unwrap().passive = false;
    m.clock.set(NOW, Instant::now());
    m.commands.clear();
    m
}

fn row(id: i32, kind: Kind) -> Message {
    Message {
        peer: PEER,
        id: MessageId(id),
        text: String::new(),
        text_kind: TextKind::Other,
        outgoing: false,
        edited: false,
        date: NOW - 60,
        document: None,
        byline: Default::default(),
        extra: Extra {
            kind,
            ..Default::default()
        },
    }
}

fn ends(id: i32, date: i32) -> Message {
    let mut row = row(id, Kind::Photo);
    row.extra.expires = Some(date);
    row
}

fn live(m: &mut Model, row: Message) {
    m.ingest(m.scope, Event::Message(row));
}

fn ids(m: &Model) -> Vec<i32> {
    m.timelines[&PEER].rows.iter().map(|row| row.id.0).collect()
}

fn state(m: &Model, peer: PeerId) -> (String, u32) {
    let d = m.dialog(peer).unwrap();
    (d.preview.clone(), d.unread)
}

fn group(info: GroupInfo) -> Option<Arc<GroupInfo>> {
    Some(info.into())
}

fn active(protected: bool) -> GroupInfo {
    GroupInfo::Active(GroupDetails {
        kind: GroupKind::Supergroup,
        members: None,
        role: None,
        protected,
        admin: Box::new([]),
        personal: None,
        defaults: None,
        community: false,
    })
}

/// Read up to this row. The answer of the server has no count.
fn acknowledge(m: &mut Model, id: i32) -> u32 {
    m.timelines.get_mut(&PEER).unwrap().passive = false;
    m.request_read(PEER, MessageId(id), false);
    let Some(Command::Read {
        peer,
        request,
        through,
    }) = m.commands.pop()
    else {
        panic!("nothing was read")
    };
    m.ingest(
        m.scope,
        Event::Read {
            peer,
            request,
            through,
        },
    );
    state(m, PEER).1
}

#[test]
fn a_message_without_text_moves_the_preview_and_the_number_and_can_be_read() {
    let mut m = setup();
    for (id, kind, line) in [
        (6, Kind::Photo, "Фотография"),
        (7, Kind::Voice { seconds: 12 }, "Голосовое сообщение 0:12"),
        (
            8,
            Kind::Service("Анна теперь в группе".into()),
            "Анна теперь в группе",
        ),
        (9, Kind::Empty, "Пустое сообщение"),
    ] {
        live(&mut m, row(id, kind));
        assert_eq!(state(&m, PEER), (line.into(), id as u32 - 5));
    }
    let mut captioned = row(10, Kind::Photo);
    captioned.text = "Закат".into();
    live(&mut m, captioned);
    assert_eq!(state(&m, PEER), ("Фотография, Закат".into(), 5));
    assert_eq!(ids(&m), (1..=10).collect::<Vec<_>>());

    assert_eq!(acknowledge(&mut m, 10), 0);
}

#[test]
fn own_messages_count_only_after_a_scheduled_delivery() {
    let mut m = setup();
    let mut own = row(6, Kind::Service("Анна закрепляет сообщение".into()));
    own.outgoing = true;
    live(&mut m, own.clone());
    assert_eq!(state(&m, PEER).1, 0);
    own.id = MessageId(7);
    own.extra.scheduled = true;
    live(&mut m, own.clone());
    assert_eq!(state(&m, PEER).1, 1);

    // Own notes are read at once. The server does not mark them as own.
    m.notify_defaults.owner = Some(PEER);
    live(&mut m, row(8, Kind::Photo));
    assert_eq!(state(&m, PEER).1, 1);
    own.id = MessageId(9);
    own.outgoing = false;
    live(&mut m, own);
    assert_eq!(state(&m, PEER).1, 2);
    m.notify_defaults.owner = Some(OTHER);
    live(&mut m, row(10, Kind::Photo));
    assert_eq!(state(&m, PEER).1, 3);

    // The supergroup shows the unread messages of the group which it replaced.
    m.dialogs[0].group = group(GroupInfo::Migrated);
    live(&mut m, row(11, Kind::Photo));
    assert_eq!(state(&m, PEER).1, 3);
}

#[test]
fn an_own_scheduled_message_gives_its_unit_back() {
    let own = |id| {
        let mut own = row(id, Kind::Photo);
        own.outgoing = true;
        own.extra.scheduled = true;
        own
    };
    // Read up to it, with an unread photo below.
    let mut m = setup();
    live(&mut m, own(6));
    live(&mut m, row(7, Kind::Photo));
    assert_eq!(state(&m, PEER).1, 2);
    assert_eq!(acknowledge(&mut m, 6), 1);

    // Deleted after the pane has gone. The server gave the number, and only
    // the loaded rows said which message it was about.
    let mut m = setup();
    m.dialogs[0].top_message = MessageId(6);
    fixture::history(&mut m, PEER, None, vec![row(5, Kind::Photo), own(6)]);
    m.ingest(
        m.scope,
        Event::Inbox {
            peer: PEER,
            through: MessageId(5),
            unread: 1,
        },
    );
    m.remember_unread(PEER);
    m.timelines.remove(&PEER);
    m.ingest(
        m.scope,
        Event::Deleted {
            peer: Some(PEER),
            ids: vec![MessageId(6)],
        },
    );
    assert_eq!(state(&m, PEER).1, 0);
}

#[test]
fn reading_clears_more_messages_than_one_page_holds() {
    let messages = |first: i32| -> Vec<_> {
        let mut rows: Vec<_> = (first..=100).map(|id| row(id, Kind::Photo)).collect();
        // An own line at the end keeps the position below the newest message.
        rows.last_mut().unwrap().outgoing = true;
        rows
    };
    let read = |m: &mut Model, first: i32, whole: bool| {
        m.timelines.get_mut(&PEER).unwrap().reset_search();
        *m.timelines.get_mut(&PEER).unwrap() = Default::default();
        let d = &mut m.dialogs[0];
        d.unread = 80;
        d.top_message = MessageId(100);
        d.read_inbox_max_id = MessageId(5);
        let next = (!whole).then_some(MessageId(first));
        fixture::history(m, PEER, next, messages(first));
    };
    let mut m = setup();
    read(&mut m, 51, false);
    assert_eq!(acknowledge(&mut m, 90), 9, "91 to 99 stay unread");
    assert_eq!(acknowledge(&mut m, 99), 0);
    // The whole interval is loaded, so each unit belongs to a known row.
    read(&mut m, 51, true);
    assert_eq!(acknowledge(&mut m, 90), 80 - 40);
    // After a gap the rows may not reach the newest message.
    read(&mut m, 51, false);
    m.timelines.get_mut(&PEER).unwrap().refreshing_head = true;
    assert_eq!(acknowledge(&mut m, 90), 80 - 40);
    // The total can already contain a message which has not arrived yet.
    read(&mut m, 51, false);
    m.ingest(
        m.scope,
        Event::Inbox {
            peer: PEER,
            through: MessageId(5),
            unread: 80,
        },
    );
    assert_eq!(acknowledge(&mut m, 99), 80 - 49);
}

#[test]
fn a_row_leaves_every_place_at_its_time() {
    let mut m = setup();
    live(&mut m, ends(6, NOW - 1));
    live(&mut m, ends(7, NOW + 90));
    live(&mut m, ends(8, NOW + 3600));
    let t = m.timelines.get_mut(&PEER).unwrap();
    t.results = vec![ends(6, NOW - 1), ends(3, NOW - 1)];
    t.results[1].extra.expires = None;
    t.search.neighbors = t.results.clone();
    m.replies.insert(PEER, MessageId(6));
    assert_eq!(state(&m, PEER), ("Фотография".into(), 3));

    let wait = m.expire().unwrap();
    assert!((85..=90).contains(&wait.as_secs()), "{wait:?}");
    assert_eq!(ids(&m), [1, 2, 3, 4, 5, 7, 8]);
    let t = &m.timelines[&PEER];
    for rows in [&t.results, &t.search.neighbors] {
        assert!(rows.iter().map(|row| row.id.0).eq([3]));
    }
    assert!(m.replies.is_empty());
    // The newest message is still there, and so are its line and its unit.
    assert_eq!(state(&m, PEER), ("Фотография".into(), 2));

    m.clock.set(NOW + 90, Instant::now());
    let wait = m.expire().unwrap();
    assert!((3500..=3510).contains(&wait.as_secs()), "{wait:?}");
    assert_eq!(ids(&m), [1, 2, 3, 4, 5, 8]);
    m.clock.set(NOW + 3600, Instant::now());
    assert_eq!(m.expire(), None);
    assert_eq!(ids(&m), [1, 2, 3, 4, 5]);
    let left = loaded(&m, 5).text.clone();
    assert_eq!(state(&m, PEER), (left, 0));
}

#[test]
fn a_found_row_and_an_open_panel_expire_too() {
    let mut m = setup();
    let request = find(&mut m, Find::First);
    let mut hit = ends(900, NOW + 5);
    hit.text = "вдалеке".into();
    answer(&mut m, request, vec![hit]);
    assert!(m.expire().is_some());
    m.clock.set(NOW + 5, Instant::now());
    assert_eq!(m.expire(), None);
    assert!(m.timelines[&PEER].results.is_empty());
}

#[test]
fn the_rows_of_a_page_and_the_preview_it_gives_expire_too() {
    let mut m = setup();
    m.ingest(m.scope, Event::HistoryReset { peer: Some(PEER) });
    let request = m.timelines[&PEER].history_request;
    m.ingest(
        m.scope,
        Event::History {
            peer: PEER,
            request,
            head: Some(MessageId(7)),
            next: None,
            messages: vec![ends(6, NOW + 10), ends(7, NOW + 20)],
        },
    );
    assert_eq!(ids(&m), [6, 7]);
    assert!(m.dialogs[0].head.expires == Some(NOW + 20));
    m.clock.set(NOW + 10, Instant::now());
    m.expire();
    assert_eq!(ids(&m), [7]);
    assert_eq!(state(&m, PEER).0, "Фотография");
    m.clock.set(NOW + 20, Instant::now());
    assert_eq!(m.expire(), None);
    assert!(ids(&m).is_empty());
    assert_eq!(state(&m, PEER).0, "");
}

#[test]
fn a_preview_expires_in_a_chat_which_was_never_opened() {
    let mut m = Model::new(m_scope());
    m.auth = oblique_telegram::Auth::Authorized;
    let mut source = setup();
    let mut dialogs = std::mem::take(&mut source.dialogs);
    for (d, expires) in dialogs.iter_mut().zip([NOW + 10, NOW + 20, NOW + 30]) {
        d.top_message = MessageId(5);
        d.read_inbox_max_id = MessageId(3);
        d.unread = 2;
        d.preview = "Фотография".into();
        d.head = Head {
            id: Some(d.top_message),
            expires: Some(expires),
            people: false,
            counts: true,
            outgoing: false,
            ..Default::default()
        };
    }
    dialogs[1].head.counts = false;
    dialogs[2].read_inbox_max_id = MessageId(5);
    dialogs[2].unread = 0;
    m.ingest(
        m.scope,
        Event::Dialogs {
            archived: false,
            dialogs,
            more: false,
        },
    );
    assert!(m.expire().is_some());
    assert_eq!(state(&m, PEER), ("Фотография".into(), 2));
    m.clock.set(NOW + 10, Instant::now());
    let wait = m.expire().unwrap();
    assert!(wait > Duration::from_secs(5) && wait <= Duration::from_secs(10));
    assert_eq!(state(&m, PEER), (String::new(), 1));
    assert_eq!(state(&m, OTHER), ("Фотография".into(), 2));
    m.clock.set(NOW + 30, Instant::now());
    assert_eq!(m.expire(), None);
    assert_eq!(state(&m, OTHER), (String::new(), 2));
    assert_eq!(state(&m, PeerId(3)), (String::new(), 0));
    // Nothing is subtracted twice.
    m.clock.set(NOW + 60, Instant::now());
    assert_eq!(m.expire(), None);
    assert_eq!(state(&m, PEER), (String::new(), 1));
}

#[test]
fn a_timer_does_not_wait_for_a_connection() {
    let mut m = setup();
    live(&mut m, ends(6, NOW + 10));
    let mut elsewhere = ends(6, NOW + 10);
    elsewhere.peer = OTHER;
    live(&mut m, elsewhere);
    m.replies.insert(PEER, MessageId(6));
    m.clock.set(NOW + 10, Instant::now());
    // Whatever the state is, what is still here has to go in time.
    m.auth = oblique_telegram::Auth::Offline;
    assert_eq!(m.expire(), None);
    assert_eq!(ids(&m), [1, 2, 3, 4, 5]);
    assert!(m.replies.is_empty());
    assert_eq!(state(&m, PEER).1, 0);
    assert_eq!(state(&m, OTHER).0, "");
}

#[test]
fn a_message_deleted_before_its_time_does_not_expire_again() {
    let mut m = setup();
    let i = m.indices[&OTHER];
    m.dialogs[i].read_inbox_max_id = MessageId(5);
    m.dialogs[i].unread = 0;
    let mut arrival = ends(6, NOW + 10);
    arrival.peer = OTHER;
    live(&mut m, arrival);
    m.ingest(
        m.scope,
        Event::Deleted {
            peer: Some(OTHER),
            ids: vec![MessageId(6)],
        },
    );
    assert_eq!(state(&m, OTHER), (String::new(), 0));
    // The server's number after the deletion, and its own evidence has aged.
    m.dialogs[i].unread = 3;
    m.recent.reset(Some(OTHER));
    m.clock.set(NOW + 10, Instant::now());
    m.expire();
    assert_eq!(state(&m, OTHER), (String::new(), 3));
}

fn m_scope() -> Scope {
    Scope {
        account: AccountId(1),
        generation: 1,
    }
}

#[test]
fn a_live_unit_of_an_unopened_chat_is_subtracted_once() {
    let mut m = setup();
    let i = m.indices[&OTHER];
    m.dialogs[i].unread = 0;
    m.dialogs[i].read_inbox_max_id = MessageId(5);
    let mut arrival = ends(6, NOW + 10);
    arrival.peer = OTHER;
    live(&mut m, arrival);
    assert_eq!(state(&m, OTHER), ("Фотография".into(), 1));
    m.dialogs[i].unread = 4;
    m.clock.set(NOW + 10, Instant::now());
    m.expire();
    assert_eq!(state(&m, OTHER), (String::new(), 3));
}

fn find(m: &mut Model, intent: Find) -> u64 {
    m.timelines.get_mut(&PEER).unwrap().query = "закат".into();
    m.find(PEER, intent);
    match m.commands.pop() {
        Some(Command::Search { request, .. } | Command::SearchContext { request, .. }) => request,
        _ => panic!("no search"),
    }
}

fn answer(m: &mut Model, request: u64, messages: Vec<Message>) {
    m.ingest(
        m.scope,
        Event::Search {
            peer: PEER,
            request,
            next: None,
            messages,
        },
    );
}

fn loaded(m: &Model, id: i32) -> &Message {
    let rows = &m.timelines[&PEER].rows;
    rows.iter().find(|row| row.id.0 == id).unwrap()
}

#[test]
fn a_search_answer_and_the_history_share_the_strictest_limits() {
    let mut m = setup();
    let open = |id: i32| {
        let mut row = row(id, Kind::Text);
        row.text = "закат".into();
        row.text_kind = TextKind::Plain;
        row
    };
    let closed = |id: i32| {
        let mut row = open(id);
        row.text_kind = TextKind::Other;
        row.extra.protected = true;
        row
    };
    let withheld = |id: i32| row(id, Kind::Unavailable);
    let mut timed = closed(9);
    timed.extra.protected = false;
    timed.extra.expires = Some(NOW + 50);
    let mut both = timed.clone();
    both.id = MessageId(12);
    for row in [
        open(6),
        closed(7),
        open(8),
        open(9),
        withheld(10),
        open(11),
        both,
    ] {
        live(&mut m, row);
    }
    let request = find(&mut m, Find::First);
    let mut later = open(11);
    later.text = "закат на море".into();
    answer(
        &mut m,
        request,
        vec![
            closed(6),
            open(7),
            withheld(8),
            timed,
            open(10),
            later,
            closed(12),
        ],
    );
    for id in [6, 7] {
        let copies = m.timelines[&PEER].results.iter().find(|r| r.id.0 == id);
        for copy in [copies.unwrap(), loaded(&m, id)] {
            assert!(copy.extra.protected && copy.text_kind == TextKind::Other);
        }
    }
    for id in [8, 10] {
        let found = m.timelines[&PEER].results.iter().find(|r| r.id.0 == id);
        for copy in [found.unwrap(), loaded(&m, id)] {
            assert!(copy.extra.kind == Kind::Unavailable && copy.text.is_empty());
        }
    }
    assert_eq!(loaded(&m, 9).extra.expires, Some(NOW + 50));
    assert!(loaded(&m, 9).text_kind == TextKind::Other);
    // One copy named the timer and the other one the protection.
    let found = m.timelines[&PEER].results.iter().find(|r| r.id.0 == 12);
    for copy in [found.unwrap(), loaded(&m, 12)] {
        assert!(copy.extra.protected && copy.extra.expires == Some(NOW + 50));
    }
    // A search can lag behind an edit. That is no reason to replace the row.
    assert_eq!(loaded(&m, 11).text, "закат");
    assert!(m.expire().is_some());
}

#[test]
fn a_result_is_not_offered_after_its_limits_have_changed() {
    let mut m = setup();
    let mut hit = row(900, Kind::Photo);
    hit.text = "закат".into();
    let request = find(&mut m, Find::First);
    answer(&mut m, request, vec![hit.clone()]);
    let request = find(&mut m, Find::Around(MessageId(900)));
    hit.extra.protected = true;
    answer(&mut m, request, vec![hit.clone()]);
    let t = &m.timelines[&PEER];
    assert!(t.results.is_empty() && t.search.unavailable && t.search.neighbors.is_empty());

    // The same for a page of the history.
    let mut free = hit.clone();
    free.extra.protected = false;
    let request = find(&mut m, Find::First);
    answer(&mut m, request, vec![free]);
    assert_eq!(m.timelines[&PEER].results.len(), 1);
    m.timelines.get_mut(&PEER).unwrap().page(PEER, vec![hit]);
    assert!(m.timelines[&PEER].results.is_empty());
}

#[test]
fn a_page_after_a_gap_keeps_the_limits_of_a_live_edit() {
    let mut m = setup();
    m.ingest(m.scope, Event::HistoryReset { peer: Some(PEER) });
    let request = m.timelines[&PEER].history_request;
    let mut edit = row(6, Kind::Photo);
    edit.edited = true;
    edit.extra.protected = true;
    live(&mut m, edit.clone());
    let mut old = edit.clone();
    old.edited = false;
    old.extra = Extra::default();
    old.text = "до правки".into();
    old.text_kind = TextKind::Plain;
    m.ingest(
        m.scope,
        Event::History {
            peer: PEER,
            request,
            head: Some(MessageId(6)),
            next: None,
            messages: vec![old],
        },
    );
    assert!(loaded(&m, 6) == &edit);
    assert_eq!(state(&m, PEER).0, "Фотография");
}

#[cfg(feature = "lab")]
#[test]
fn an_older_page_does_not_bring_back_the_photograph_before_an_edit() {
    let mut m = setup();
    let mut edit = row(6, Kind::Photo);
    edit.edited = true;
    // A page which knows no edit is older than one. Between two edits the
    // page decides.
    for (edited, shown) in [(false, Kind::Photo), (true, Kind::Gif)] {
        m.ingest(m.scope, Event::HistoryReset { peer: Some(PEER) });
        let request = m.timelines[&PEER].history_request;
        edit.extra = Extra {
            protected: true,
            picture: Some(oblique_telegram::Picture::lab(800, 600, &[], false)),
            ..row(6, Kind::Photo).extra
        };
        live(&mut m, edit.clone());
        let mut page = row(6, Kind::Gif);
        page.edited = edited;
        page.extra.expires = Some(i32::MAX);
        m.ingest(
            m.scope,
            Event::History {
                peer: PEER,
                request,
                head: Some(MessageId(6)),
                next: None,
                messages: vec![page],
            },
        );
        let row = loaded(&m, 6);
        assert!(row.extra.kind == shown);
        assert_eq!(row.extra.picture.is_some(), shown == Kind::Photo);
        assert!(row.extra.protected && row.extra.expires == Some(i32::MAX));
    }
}

#[test]
fn names_and_titles_belong_to_the_budget_of_closed_chats() {
    let mut m = setup();
    let named = |id: i32, n: usize| {
        let name = "ф".repeat(n).into();
        row(id, Kind::File { name })
    };
    let sum = |m: &Model| {
        let t = &m.timelines[&PEER];
        (t.text_bytes, t.rows.iter().map(row_bytes).sum::<usize>())
    };
    let before = sum(&m).0;
    live(&mut m, named(6, 1000));
    live(&mut m, named(7, 10));
    assert_eq!(sum(&m).0, before + 2020);
    // A replaced row, a page before the first one and a deletion.
    live(&mut m, named(6, 300));
    let t = m.timelines.get_mut(&PEER).unwrap();
    t.page(PEER, vec![named(-3, 40), named(-2, 50)]);
    m.ingest(
        m.scope,
        Event::Deleted {
            peer: Some(PEER),
            ids: vec![MessageId(7), MessageId(-3)],
        },
    );
    let (kept, exact) = sum(&m);
    assert_eq!((kept, exact), (before + 700, before + 700));
}

#[test]
fn a_protected_group_shows_its_preview_and_a_closed_one_does_not() {
    let mut m = setup();
    m.dialogs[0].group = group(active(false));
    m.dialogs[0].preview = "Привет".into();
    let change = |m: &mut Model, info: GroupInfo| {
        m.ingest(m.scope, Event::Groups(vec![(PEER, info.into())]));
    };
    change(&mut m, active(true));
    assert_eq!(state(&m, PEER).0, "Привет");
    assert!(!crate::chats::may_copy(&m, PEER));
    let mut arrival = row(
        6,
        Kind::Sticker {
            emoji: "😀".into()
        },
    );
    arrival.extra.protected = true;
    live(&mut m, arrival);
    assert_eq!(state(&m, PEER).0, "Стикер 😀");
    change(&mut m, GroupInfo::Left);
    assert_eq!(state(&m, PEER).0, "");
    live(&mut m, row(7, Kind::Photo));
    assert_eq!(state(&m, PEER).0, "");
}

#[test]
fn one_time_media_is_withheld_like_paid_and_restricted_content() {
    let once = Kind::Once {
        of: Once::Photo,
        gone: false,
    };
    for kind in [once, Kind::Paid, Kind::Story, Kind::Unavailable] {
        assert!(kind.withheld());
    }
    for kind in [Kind::Text, Kind::Photo, Kind::Service("Строка".into())] {
        assert!(!kind.withheld());
    }
}

#[cfg(feature = "lab")]
#[test]
fn the_stand_has_an_example_of_every_header() {
    let mut rows: Vec<_> = (1..=35).map(|id| row(id, Kind::Text)).collect();
    let m = setup();
    super::stand::mix(&mut rows, &m.clock);
    let loaded = |id: MessageId| rows.iter().find(|row| row.id == id);
    let mut seen = Vec::new();
    for row in &rows {
        let Some(above) = &row.extra.above else {
            continue;
        };
        if let Some(author) = &above.forward {
            seen.push(author.name.to_string());
            continue;
        }
        let id = row.extra.answers().unwrap();
        let quote = above.reply.as_ref().unwrap().quote.as_deref();
        seen.push(match (loaded(id), quote) {
            (Some(to), Some(quote)) => {
                assert!(to.text.contains(quote));
                "quote".into()
            }
            (Some(to), None) => {
                assert!(to.id.0 < row.id.0);
                to.answered().author.unwrap().name.to_string()
            }
            (None, _) => match m.stand_answers(&[id]).remove(0) {
                (_, Some(_)) => "unloaded".into(),
                (_, None) => "deleted".into(),
            },
        });
    }
    let names = ["Пётр Ильин", "Новости гор (Мария)", "Борис"];
    assert_eq!(seen[..4], ["Анна", "unloaded", "deleted", "quote"]);
    assert_eq!(seen[4..], names);
}
