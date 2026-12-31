// SPDX-License-Identifier: GPL-3.0-or-later
//! The line and the number of a chat in the list after a message has gone or
//! has become stricter.
use super::*;
use oblique_telegram::Auth;

fn chat(peer: PeerId, top: i32, unread: u32, expires: Option<i32>) -> oblique_telegram::Dialog {
    let mut d = fixture::contact_dialog(PeerId(900_001));
    d.peer = peer;
    d.title = format!("Чат {}", peer.0);
    d.top_message = MessageId(top);
    d.read_inbox_max_id = MessageId(top - unread as i32);
    d.unread = unread;
    d.preview = "секрет на минуту".into();
    d.head = text(peer, top, expires).head();
    d
}

fn listed(dialogs: Vec<oblique_telegram::Dialog>) -> Model {
    let mut m = Model::new(m_scope());
    m.auth = Auth::Authorized;
    m.clock.set(NOW, Instant::now());
    let page = Event::Dialogs {
        archived: false,
        dialogs,
        more: false,
    };
    m.ingest(m.scope, page);
    m
}

fn text(peer: PeerId, id: i32, expires: Option<i32>) -> Message {
    let mut row = row(id, Kind::Text);
    row.peer = peer;
    row.text = format!("строка {id}");
    row.extra.expires = expires;
    row
}

/// The whole history of this chat.
fn history(m: &mut Model, peer: PeerId, messages: Vec<Message>) {
    let request = m.timelines[&peer].history_request;
    let page = Event::History {
        peer,
        request,
        head: messages.last().map(|row| row.id),
        next: None,
        messages,
    };
    m.ingest(m.scope, page);
}

fn deleted(m: &mut Model, peer: Option<PeerId>, id: i32) {
    let ids = vec![MessageId(id)];
    m.ingest(m.scope, Event::Deleted { peer, ids });
}

fn at(m: &mut Model, date: i32) {
    m.clock.set(date, Instant::now());
    m.expire();
}

#[test]
fn a_chat_which_comes_by_its_own_answer_loses_its_preview_in_time() {
    let mut m = listed(vec![chat(PEER, 5, 0, None)]);
    let person = PeerId(900_001);
    assert!(!m.open_contact(person));
    let Some(Command::PeerDialog { request, .. }) = m.commands.pop() else {
        panic!("no request for the chat")
    };
    let dialog = chat(person, 40, 1, Some(NOW + 60));
    m.ingest(m.scope, Event::PeerDialog { request, dialog });
    assert!(m.expire().is_some());
    at(&mut m, NOW + 60);
    assert_eq!(state(&m, person), (String::new(), 0));
}

#[test]
fn a_deleted_message_takes_its_own_unit_and_no_other_later() {
    // Loaded, so the row stands for the unit. The timer must not count again.
    let mut m = listed(vec![chat(PEER, 5, 3, Some(NOW + 60))]);
    m.open(PEER);
    let ends = |id| (id == 5).then_some(NOW + 60);
    let rows = (1..=5).map(|id| text(PEER, id, ends(id))).collect();
    history(&mut m, PEER, rows);
    deleted(&mut m, None, 5);
    assert_eq!(state(&m, PEER), ("строка 4".into(), 2));
    at(&mut m, NOW + 60);
    assert_eq!(state(&m, PEER), ("строка 4".into(), 2));

    // Never loaded: the unit is only in the server's number.
    for peer in [None, Some(PEER)] {
        for (read, counts, left) in [(2, true, 2), (5, true, 3), (2, false, 3)] {
            let mut dialog = chat(PEER, 5, 3, Some(NOW + 60));
            dialog.read_inbox_max_id = MessageId(read);
            dialog.head.counts = counts;
            let mut m = listed(vec![dialog]);
            deleted(&mut m, peer, 5);
            assert_eq!(state(&m, PEER), (String::new(), left));
            at(&mut m, NOW + 60);
            assert_eq!(state(&m, PEER).1, left);
        }
    }
}

#[test]
fn a_gap_forgets_the_timer_of_the_message_in_the_list() {
    for peer in [None, Some(PEER)] {
        let mut m = listed(vec![chat(PEER, 5, 3, Some(NOW + 60))]);
        m.ingest(m.scope, Event::HistoryReset { peer });
        // The server counts anew, without the message that has gone meanwhile.
        let count = Event::Inbox {
            peer: PEER,
            through: MessageId(2),
            unread: 2,
        };
        m.ingest(m.scope, count);
        at(&mut m, NOW + 60);
        assert_eq!(state(&m, PEER), (String::new(), 2));
    }
}

#[test]
fn the_list_follows_a_stricter_copy_from_a_page_or_an_answer() {
    let closed = |id| {
        let mut row = row(id, Kind::Unavailable);
        row.extra.expires = Some(NOW + 10);
        row
    };
    let mut m = listed(vec![chat(PEER, 5, 0, None)]);
    m.open(PEER);
    history(&mut m, PEER, vec![text(PEER, 4, None), closed(5)]);
    assert_eq!(state(&m, PEER).0, "Сообщение недоступно");
    // Its time is known to the list as well.
    m.timelines.remove(&PEER);
    at(&mut m, NOW + 10);
    assert_eq!(state(&m, PEER).0, "");

    let mut m = setup();
    live(&mut m, text(PEER, 6, None));
    m.filter = "строка".into();
    m.edit_filter();
    assert!(m.filtered.contains(&0));
    let request = find(&mut m, Find::First);
    answer(&mut m, request, vec![closed(6)]);
    assert_eq!(state(&m, PEER).0, "Сообщение недоступно");
    assert!(!m.filtered.contains(&0));
}

#[test]
fn the_last_message_which_is_left_stands_in_the_list() {
    let mut m = setup();
    live(&mut m, text(PEER, 6, None));
    live(&mut m, text(PEER, 7, Some(NOW + 20)));
    live(&mut m, text(PEER, 8, Some(NOW + 10)));
    at(&mut m, NOW + 10);
    assert_eq!(state(&m, PEER), ("строка 7".into(), 2));
    // An edit of that message is shown, one of an earlier message is not.
    for (id, line) in [(6, "строка 7"), (7, "правка")] {
        let mut edit = text(PEER, id, Some(NOW + 20));
        (edit.text, edit.edited) = ("правка".into(), true);
        live(&mut m, edit);
        assert_eq!(state(&m, PEER).0, line);
    }
    assert_eq!(m.dialogs[0].top_message, MessageId(8));
    // Its timer works in the list even without the rows.
    m.timelines.remove(&PEER);
    at(&mut m, NOW + 20);
    assert_eq!(state(&m, PEER).0, "");
}

#[test]
fn after_a_gap_the_list_shows_what_has_arrived_since() {
    let mut m = setup();
    m.ingest(m.scope, Event::HistoryReset { peer: Some(PEER) });
    for id in [6, 7] {
        live(&mut m, text(PEER, id, None));
    }
    deleted(&mut m, None, 7);
    assert_eq!(state(&m, PEER).0, "строка 6");
    // The page after the gap has a newer revision of it.
    let mut newer = text(PEER, 6, None);
    newer.text = "правка".into();
    history(&mut m, PEER, vec![text(PEER, 4, None), newer]);
    assert_eq!(state(&m, PEER).0, "правка");
    let mut m = setup();
    m.ingest(m.scope, Event::HistoryReset { peer: Some(PEER) });
    live(&mut m, text(PEER, 7, None));
    deleted(&mut m, None, 7);
    assert_eq!(state(&m, PEER).0, "");
}

#[test]
fn a_filter_finds_the_chat_by_the_message_which_is_left() {
    let mut m = setup();
    live(&mut m, text(PEER, 6, None));
    live(&mut m, text(PEER, 7, None));
    m.filter = "строка 6".into();
    m.edit_filter();
    assert!(!m.filtered.contains(&0));
    deleted(&mut m, None, 7);
    assert!(m.filtered.contains(&0));
}

#[test]
fn until_the_server_names_its_time_the_clock_of_this_computer_decides() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i32;
    let mut m = listed(vec![
        chat(PEER, 5, 1, Some(now - 5)),
        chat(OTHER, 5, 1, Some(now + 600)),
    ]);
    m.clock = Default::default();
    let wait = m.expire().unwrap();
    assert!(wait > Duration::from_secs(500) && wait <= Duration::from_secs(600));
    assert_eq!(state(&m, PEER), (String::new(), 0));
    assert_eq!(state(&m, OTHER), ("секрет на минуту".into(), 1));
    // The server's time counts as soon as it is known.
    at(&mut m, now + 600);
    assert_eq!(state(&m, OTHER), (String::new(), 0));
}

/// The view asks after each frame in which the person uses the chat.
fn look(m: &mut Model) -> Vec<i32> {
    m.timelines.get_mut(&PEER).unwrap().passive = false;
    m.read_missing(PEER, false);
    let reads = m.commands.drain(..).filter_map(|command| match command {
        Command::Read { through, .. } => Some(through.0),
        _ => None,
    });
    reads.collect()
}

#[test]
fn the_number_goes_when_every_unread_message_has_expired() {
    let mut m = listed(vec![chat(PEER, 9, 5, Some(NOW + 60))]);
    at(&mut m, NOW + 60);
    assert_eq!(state(&m, PEER), (String::new(), 4));
    m.open(PEER);
    // Not before the history is known.
    assert!(look(&mut m).is_empty());
    let mut own = text(PEER, 5, None);
    own.outgoing = true;
    history(&mut m, PEER, vec![text(PEER, 4, None), own]);
    assert_eq!(look(&mut m), [9]);
    // One request is enough, and it is not repeated by itself after a failure.
    assert!(look(&mut m).is_empty());
    let request = m.reads[&PEER].request;
    let failed = Event::ReadFailed {
        peer: PEER,
        request,
        through: MessageId(9),
        error: oblique_telegram::Failure::Busy,
    };
    m.ingest(m.scope, failed);
    assert!(look(&mut m).is_empty());
    m.read_missing(PEER, true);
    let request = m.reads[&PEER].request;
    let done = Event::Read {
        peer: PEER,
        request,
        through: MessageId(9),
    };
    m.ingest(m.scope, done);
    assert_eq!(state(&m, PEER).1, 0);
    m.commands.clear();
    assert!(look(&mut m).is_empty());
}

#[test]
fn a_number_with_unread_rows_is_not_cleared_by_looking() {
    let open = |rows: Vec<Message>, next: Option<i32>| {
        let mut m = listed(vec![chat(PEER, 9, 5, None)]);
        m.open(PEER);
        let request = m.timelines[&PEER].history_request;
        let page = Event::History {
            peer: PEER,
            request,
            head: Some(MessageId(9)),
            next: next.map(MessageId),
            messages: rows,
        };
        m.ingest(m.scope, page);
        m
    };
    let own = |id| {
        let mut row = text(PEER, id, None);
        row.outgoing = true;
        row
    };
    // An unread row is there, perhaps outside of the view.
    let mut m = open(vec![text(PEER, 6, None), own(9)], None);
    assert!(look(&mut m).is_empty());
    // Or it can be on a page which is not loaded.
    let mut m = open(vec![own(8), own(9)], Some(8));
    assert!(look(&mut m).is_empty());
    let mut m = open(vec![own(5), own(9)], Some(5));
    assert_eq!(look(&mut m), [9]);
    // Nobody looks at a pane which has only been restored.
    let mut m = open(vec![own(9)], None);
    m.timelines.get_mut(&PEER).unwrap().passive = true;
    m.read_missing(PEER, false);
    assert!(!m.reads.contains_key(&PEER));
    // The number alone is wrong if the server has nothing left to confirm.
    m.dialogs[0].read_inbox_max_id = MessageId(9);
    assert!(look(&mut m).is_empty());
    assert_eq!(state(&m, PEER).1, 0);
}

#[test]
fn the_context_of_a_result_corrects_the_other_results() {
    let mut m = setup();
    let hit = |id: i32| {
        let mut row = row(id, Kind::Text);
        row.text = format!("закат {id}");
        row
    };
    let request = find(&mut m, Find::First);
    answer(
        &mut m,
        request,
        vec![hit(900), hit(903), hit(905), hit(907)],
    );
    let request = find(&mut m, Find::Around(MessageId(900)));
    let mut protected = hit(905);
    protected.extra.protected = true;
    let mut edited = hit(907);
    edited.text = "другое".into();
    answer(&mut m, request, vec![hit(900), hit(903), protected, edited]);
    let t = &m.timelines[&PEER];
    assert!(t.search.context.is_some());
    let left: Vec<_> = t.results.iter().map(|row| row.id.0).collect();
    assert_eq!(left, [903, 900]);
}

#[test]
fn a_private_chat_closes_and_opens_as_the_worker_says() {
    let mut m = setup();
    m.primary = Some(PEER);
    let may = |m: &Model| crate::chats::may_copy(m, PEER);
    let told = |m: &mut Model, closed| {
        m.ingest(m.scope, Event::Sharing(vec![(PEER, closed)]));
    };
    assert!(may(&m));
    told(&mut m, true);
    assert!(!may(&m));
    told(&mut m, false);
    assert!(may(&m));
    // The worker remembers it across a connection and does not say it again.
    told(&mut m, true);
    for auth in [Auth::Offline, Auth::Authorized] {
        m.ingest(m.scope, Event::Auth(auth));
    }
    assert!(m.closed_sharing.contains(&PEER));
    m.ingest(m.scope, Event::Auth(Auth::Login));
    assert!(m.closed_sharing.is_empty());
    // It can come before the window knows that the sign-in is complete.
    told(&mut m, true);
    assert!(m.closed_sharing.contains(&PEER));
}
