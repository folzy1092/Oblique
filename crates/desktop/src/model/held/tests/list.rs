// SPDX-License-Identifier: GPL-3.0-or-later
//! The list after the return: its rows stay and are described again in place.
use super::*;
use oblique_telegram::folder_projection::{DialogMetadata, Kind, Ticket};
use oblique_telegram::{GroupInfo, dialog_mute::DialogMute};

mod any_order;

const BEFORE: i32 = 1_000;

fn fact(peer: i64, id: i32, date: i32) -> DialogMetadata {
    DialogMetadata {
        peer: PeerId(peer),
        kind: Kind::Contact,
        has_unread_mention: Some(false),
        activity: Some((id, date)),
    }
}

/// Six chats in the order of their dates, the first one pinned, none open.
fn listed() -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 1,
    });
    fixture::load(&mut m, 6, 20);
    m.folders.book.activate(m.scope);
    let ticket = m.folders.book.begin(m.scope).unwrap();
    folders(&mut m, ticket);
    let facts = (1..=6).map(|peer| fact(peer, 20, BEFORE - peer as i32));
    let facts = facts.collect();
    tell(&mut m, Event::FolderMetadata(facts));
    m.apply_dialog_order();
    m.primary = None;
    m.commands.clear();
    m
}

fn order(m: &mut Model) -> Vec<i64> {
    m.apply_dialog_order();
    for (i, dialog) in m.dialogs.iter().enumerate() {
        assert_eq!(m.indices[&dialog.peer], i);
    }
    assert_eq!(m.indices.len(), m.dialogs.len());
    m.filtered.iter().map(|&i| m.dialogs[i].peer.0).collect()
}

/// The connection is back, and it is asked for the folders before the page.
fn back(m: &mut Model) -> Ticket {
    m.hold();
    tell(m, Event::Auth(Auth::Authorized));
    let [
        Command::Folders { ticket },
        Command::Dialogs { archived: false },
    ] = m.commands[..]
    else {
        panic!("first the folders, then a page");
    };
    m.commands.clear();
    ticket
}

fn folders(m: &mut Model, ticket: Ticket) {
    let result = Ok(lab_folders(&[]));
    let metadata = Vec::new();
    tell(
        m,
        Event::Folders {
            ticket,
            result,
            metadata,
        },
    );
}

fn page(m: &mut Model, rows: Vec<(Dialog, i32)>, more: bool) {
    let facts = rows
        .iter()
        .map(|(row, date)| fact(row.peer.0, row.top_message.0, *date));
    tell(m, Event::FolderMetadata(facts.collect()));
    let dialogs = rows.into_iter().map(|(row, _)| row).collect();
    tell(
        m,
        Event::Dialogs {
            archived: false,
            dialogs,
            more,
        },
    );
}

fn same(m: &Model, peer: i64) -> (Dialog, i32) {
    (
        m.dialog(PeerId(peer)).unwrap().clone(),
        BEFORE - peer as i32,
    )
}

fn unknown(peer: i64, date: i32) -> (Dialog, i32) {
    let mut row = fixture::contact_dialog(PeerId(900_001));
    row.peer = PeerId(peer);
    (row, date)
}

/// Asks for chats by themselves and answers with these rows.
fn asked(m: &mut Model) -> Option<(Ticket, Vec<PeerId>)> {
    asked_after(m, 0)
}

fn asked_after(m: &mut Model, seconds: u64) -> Option<(Ticket, Vec<PeerId>)> {
    m.request_folders_at(Instant::now() + Duration::from_secs(seconds));
    match &m.commands.pop()? {
        Command::FolderChats { ticket, peers } => Some((*ticket, peers.clone())),
        _ => panic!("only chats are asked for"),
    }
}

fn chats(m: &mut Model, ticket: Ticket, rows: Vec<(Dialog, i32)>) {
    let facts = rows
        .iter()
        .map(|(row, date)| fact(row.peer.0, row.top_message.0, *date));
    let facts = facts.collect();
    let rows = rows.into_iter().map(|(row, _)| row).collect();
    tell(
        m,
        Event::FolderChats {
            ticket,
            result: Ok((rows, facts)),
        },
    );
}

#[test]
fn the_first_page_renews_the_kept_rows_and_their_order() {
    let mut m = listed();
    assert_eq!(order(&mut m), [1, 2, 3, 4, 5, 6]);
    let ticket = back(&mut m);
    // Nothing is empty in the meantime.
    assert_eq!(order(&mut m), [1, 2, 3, 4, 5, 6]);
    folders(&mut m, ticket);
    let mut fifth = same(&m, 5);
    fifth.0.title = "Новое имя".into();
    fifth.0.preview = "Пропущенное сообщение".into();
    fifth.0.top_message = MessageId(25);
    fifth.0.unread = 2;
    fifth.1 = BEFORE + 50;
    let rows = vec![
        same(&m, 1),
        fifth,
        unknown(40, BEFORE + 10),
        same(&m, 2),
        same(&m, 3),
    ];
    page(&mut m, rows, true);
    assert_eq!(order(&mut m), [1, 5, 40, 2, 3, 4, 6]);
    let row = m.dialog(PeerId(5)).unwrap();
    assert_eq!((&*row.title, row.unread), ("Новое имя", 2));
    assert_eq!(row.preview, "Пропущенное сообщение");
    assert_eq!(m.untold, HashSet::from([PeerId(4), PeerId(6)]));
    // All rows of the page stand among its rows, wherever they were before.
    assert!([1, 5, 40, 2, 3].iter().all(|&peer| m.paged(PeerId(peer))));
}

#[test]
fn a_pin_which_was_changed_during_the_break_moves_its_chat() {
    let mut m = listed();
    let ticket = back(&mut m);
    folders(&mut m, ticket);
    let (mut first, mut third) = (same(&m, 1), same(&m, 3));
    (first.0.pinned, third.0.pinned) = (false, true);
    let rows = vec![third, first, same(&m, 2)];
    page(&mut m, rows, true);
    assert_eq!(order(&mut m), [3, 1, 2, 4, 5, 6]);
}

#[test]
fn the_first_visible_chat_stays_in_its_place_when_others_move() {
    let mut m = listed();
    // The fourth chat is at the top of the view, five points of it are hidden.
    m.capture_dialog_anchor(3. * 10. + 5., 10.);
    let ticket = back(&mut m);
    folders(&mut m, ticket);
    let mut sixth = same(&m, 6);
    sixth.0.top_message = MessageId(25);
    sixth.1 = BEFORE + 50;
    let rows = vec![same(&m, 1), sixth, unknown(40, BEFORE + 10), same(&m, 2)];
    page(&mut m, rows, true);
    assert_eq!(order(&mut m), [1, 6, 40, 2, 3, 4, 5]);
    assert_eq!(m.shifted_dialog_offset(10.), Some(5. * 10. + 5.));
}

#[test]
fn kept_rows_do_not_stop_the_paging() {
    let mut m = listed();
    let ticket = back(&mut m);
    folders(&mut m, ticket);
    let rows = vec![same(&m, 1), same(&m, 2)];
    page(&mut m, rows, true);
    assert_eq!(m.pages[0], DialogPage::More);
    // Their answer has come earlier, but no page has listed them yet.
    let (ticket, peers) = asked(&mut m).unwrap();
    assert_eq!(peers, [3, 4, 5, 6].map(PeerId));
    let rows = [3, 4, 5, 6].map(|peer| same(&m, peer)).to_vec();
    chats(&mut m, ticket, rows);
    assert!(m.untold.is_empty() && m.folders.order.outdated.is_empty());
    let rows = vec![same(&m, 3), same(&m, 4)];
    page(&mut m, rows.clone(), true);
    assert_eq!(m.pages[0], DialogPage::More);
    // The same page once more would go on for ever.
    page(&mut m, rows, true);
    assert_eq!(m.pages[0], DialogPage::Manual);
}

#[test]
fn a_chat_which_has_come_before_the_page_mixes_up_no_rows() {
    let mut m = listed();
    let before = m.dialogs.clone();
    let ticket = back(&mut m);
    folders(&mut m, ticket);
    // It is pinned, so it stands above the others until a page lists it.
    let mut pinned = unknown(90, BEFORE + 90);
    pinned.0.pinned = true;
    m.want_chat(PeerId(90), None);
    let (ticket, _) = asked(&mut m).unwrap();
    chats(&mut m, ticket, vec![pinned.clone()]);
    assert!(order(&mut m)[..2].contains(&90));
    let known = (1..=6).map(|peer| same(&m, peer));
    let rows = std::iter::once(pinned).chain(known).collect();
    page(&mut m, rows, true);
    assert_eq!(order(&mut m).len(), 7);
    for row in before {
        let now = m.dialog(row.peer).unwrap();
        assert_eq!((now.peer, &now.title), (row.peer, &row.title));
    }
}

/// A forward to the own notes can wait although nobody has written there yet.
#[test]
fn the_line_of_a_forward_brings_its_chat_into_the_list() {
    let line = |request| Event::ForwardPending {
        request,
        peer: PeerId(90),
        random_id: 7,
        left: 1,
        options: Default::default(),
    };
    // From an earlier start, of this connection, and none at all.
    for case in 0..3 {
        let mut m = listed();
        let ticket = back(&mut m);
        folders(&mut m, ticket);
        if case == 0 {
            tell(&mut m, line(None));
        }
        let rows = (1..=6).map(|peer| same(&m, peer)).collect();
        page(&mut m, rows, true);
        if case == 1 {
            tell(&mut m, line(Some(4)));
        }
        if case == 2 {
            m.want_chat(PeerId(90), None);
        }
        let (ticket, peers) = asked(&mut m).unwrap();
        assert_eq!(peers, [PeerId(90)]);
        let mut empty = unknown(90, 0);
        empty.0.top_message = MessageId(0);
        chats(&mut m, ticket, vec![empty]);
        m.open(PeerId(90));
        assert_eq!(m.primary == Some(PeerId(90)), case < 2, "{case}");
    }
}

#[test]
fn news_in_a_chat_which_an_answer_has_left_out_asks_about_it_again() {
    let mut m = listed();
    let ticket = back(&mut m);
    folders(&mut m, ticket);
    let rows = vec![same(&m, 1)];
    page(&mut m, rows, true);
    let (ticket, peers) = asked(&mut m).unwrap();
    assert_eq!(peers, [2, 3, 4, 5, 6].map(PeerId));
    let rows = [2, 3, 4, 6].map(|peer| same(&m, peer)).to_vec();
    chats(&mut m, ticket, rows);
    assert!(m.untold.contains(&PeerId(5)) && asked(&mut m).is_none());
    let mut news = super::freeze::message(PeerId(5), 30);
    news.date = BEFORE + 30;
    tell(&mut m, Event::Message(news));
    // The list ends without it.
    page(&mut m, Vec::new(), false);
    assert_eq!(m.dialog(PeerId(5)).unwrap().unread, 1);
    assert!(asked(&mut m).is_none());
    let (ticket, peers) = asked_after(&mut m, 600).unwrap();
    assert_eq!(peers, [PeerId(5)]);
    let row = same(&m, 5);
    chats(&mut m, ticket, vec![row]);
    assert!(m.untold.is_empty() && m.dialog(PeerId(5)).unwrap().unread == 1);
}

/// All questions about chats which may follow each other are refused.
fn refuse(m: &mut Model, now: &mut u64) {
    for _ in 0..3 {
        let (ticket, _) = asked_after(m, *now).unwrap();
        let result = Err(Failure::Slow);
        tell(m, Event::FolderChats { ticket, result });
        *now += 61;
    }
    // The window wakes up for the next one.
    assert!(asked_after(m, *now).is_none() && m.folders_due().is_some());
}

#[test]
fn a_muted_chat_stays_muted_and_is_asked_about_after_the_last_refusal() {
    use crate::notification_policy::{Chats, Place};
    use oblique_telegram::dialog_mute::MuteSetting;
    let place = |m: &Model| {
        let front = [None; 2];
        match (crate::model::notices::Seen { model: m, front }).place(PeerId(5)) {
            Place::Lost(muted) => (true, muted),
            _ => (false, None),
        }
    };
    let mut m = listed();
    m.clock.set(1_800_000_000, Instant::now());
    m.dialogs[4].mute = DialogMute::Explicit(MuteSetting::Forever);
    let ticket = back(&mut m);
    folders(&mut m, ticket);
    let defaults = oblique_telegram::NotifyDefaults {
        users: Some(MuteSetting::Audible),
        ..Default::default()
    };
    tell(&mut m, Event::NotifyDefaults(defaults));
    let rows = vec![same(&m, 1)];
    page(&mut m, rows, true);
    let mut now = 0;
    refuse(&mut m, &mut now);
    // The person has muted it before the break. By default it would call.
    assert_eq!(place(&m), (true, Some(true)));
    // A message is worth one more attempt.
    tell(
        &mut m,
        Event::Message(super::freeze::message(PeerId(5), 30)),
    );
    assert_eq!(place(&m), (false, None));
    let (ticket, _) = asked_after(&mut m, now).unwrap();
    let result = Err(Failure::Slow);
    tell(&mut m, Event::FolderChats { ticket, result });
    assert_eq!(place(&m), (true, Some(true)));
    // After that the questions go on by themselves, but seldom.
    assert!(asked_after(&mut m, 590).is_none());
    let (ticket, _) = asked_after(&mut m, 610).unwrap();
    let result = Err(Failure::Slow);
    tell(&mut m, Event::FolderChats { ticket, result });
    assert!(asked_after(&mut m, 590).is_none());
    let (ticket, peers) = asked_after(&mut m, 1300).unwrap();
    assert_eq!(peers, [2, 3, 4, 5, 6].map(PeerId));
    let rows = peers.iter().map(|peer| same(&m, peer.0)).collect();
    chats(&mut m, ticket, rows);
    assert!(m.untold.is_empty() && !place(&m).0);
}

#[test]
fn messages_repeated_after_the_return_are_counted_once() {
    let mut m = listed();
    let message = |id| Message {
        peer: PeerId(4),
        id: MessageId(id),
        text: "Пропущенное".into(),
        text_kind: oblique_telegram::TextKind::Plain,
        outgoing: false,
        edited: false,
        date: BEFORE + id,
        document: None,
        byline: Default::default(),
        extra: Default::default(),
    };
    tell(&mut m, Event::Message(message(21)));
    let unread = |m: &Model| m.dialog(PeerId(4)).unwrap().unread;
    assert_eq!(unread(&m), 1);
    let ticket = back(&mut m);
    // The difference brings an old one and a new one before the page.
    tell(&mut m, Event::RecoveredMessage(message(21)));
    tell(&mut m, Event::RecoveredMessage(message(22)));
    assert_eq!(unread(&m), 2);
    folders(&mut m, ticket);
    // One of them was read on another device in the meantime.
    let mut row = same(&m, 4);
    (row.0.top_message, row.1) = (MessageId(22), BEFORE + 22);
    row.0.read_inbox_max_id = MessageId(21);
    row.0.unread = 1;
    page(&mut m, vec![row], true);
    assert_eq!(unread(&m), 1);
    tell(&mut m, Event::Message(message(22)));
    assert_eq!(unread(&m), 1);
    tell(&mut m, Event::Message(message(23)));
    assert_eq!(unread(&m), 2);
}

/// Telegram may have counted it already in what it said about the chat.
#[test]
fn a_repeated_message_which_nobody_can_count_asks_for_the_number() {
    let mut m = listed();
    m.timelines.clear();
    let peer = PeerId(4);
    let message = |id| super::freeze::message(peer, id);
    let ticket = back(&mut m);
    folders(&mut m, ticket);
    let mut row = same(&m, 4);
    row.0.top_message = MessageId(25);
    row.0.read_inbox_max_id = MessageId(22);
    (row.0.unread, row.1) = (2, BEFORE + 25);
    let others = [1, 2, 3, 5, 6].map(|peer| same(&m, peer));
    page(&mut m, [vec![row.clone()], others.to_vec()].concat(), false);
    for id in [23, 25] {
        tell(&mut m, Event::RecoveredMessage(message(id)));
    }
    let read = Event::Inbox {
        peer,
        through: MessageId(22),
        unread: 2,
    };
    tell(&mut m, read);
    tell(&mut m, Event::RecoveredMessage(message(32)));
    assert_eq!(m.dialog(peer).unwrap().unread, 2);
    let (ticket, peers) = asked_after(&mut m, 60).unwrap();
    assert_eq!(peers, [peer]);
    row.0.top_message = MessageId(32);
    (row.0.unread, row.1) = (3, 1_700_000_000 + 32);
    chats(&mut m, ticket, vec![row]);
    assert_eq!(m.dialog(peer).unwrap().unread, 3);
    assert!(asked_after(&mut m, 600).is_none());
}

#[test]
fn a_chat_left_during_the_break_loses_its_messages_and_keeps_its_draft() {
    let mut m = listed();
    let (gone, vanished, open) = (PeerId(4), PeerId(5), PeerId(6));
    for peer in [gone, vanished, open] {
        m.open(peer);
        fixture::populate(&mut m, peer, 20);
        m.update_composer(&Default::default(), peer, "Черновик".into());
    }
    m.commands.clear();
    let ticket = back(&mut m);
    folders(&mut m, ticket);
    let rows = [1, 2, 3].map(|peer| same(&m, peer)).to_vec();
    page(&mut m, rows, true);
    let (ticket, peers) = asked(&mut m).unwrap();
    assert_eq!(peers, [open, gone, vanished]);
    // One was deleted. Nothing is known about another, but a page can still
    // bring it.
    let empty = |mut row: (Dialog, i32)| {
        row.0.top_message = MessageId(0);
        row.0.preview.clear();
        row
    };
    let rows = vec![empty(same(&m, 4)), empty(same(&m, 6))];
    chats(&mut m, ticket, rows);
    assert!(m.dialog(gone).is_none() && !m.timelines.contains_key(&gone));
    assert!(m.dialog(vanished).is_some());
    page(&mut m, Vec::new(), false);
    assert_eq!(order(&mut m), [1, 2, 3, 6]);
    assert!(!m.timelines.contains_key(&vanished));
    // Nobody takes the chat away in which the person is.
    assert_eq!(m.primary, Some(open));
    for peer in [gone, vanished, open] {
        assert_eq!(m.composer(peer), "Черновик");
    }
}

#[test]
fn the_new_facts_of_a_group_close_copying_with_the_first_answer() {
    use crate::chats::may_copy;
    let group = PeerId(-1_000_000_000_003);
    let info = |protected| {
        let details = oblique_telegram::GroupDetails {
            kind: oblique_telegram::GroupKind::Supergroup,
            members: None,
            role: Some(oblique_telegram::GroupRole::Member),
            protected,
            admin: Box::new([]),
            personal: None,
            defaults: None,
            community: false,
        };
        Some(std::sync::Arc::new(GroupInfo::Active(details)))
    };
    for by_page in [true, false] {
        for protected in [true, false] {
            let mut m = listed();
            let mut row = unknown(group.0, BEFORE + 1);
            row.0.group = info(false);
            page(&mut m, vec![row.clone()], true);
            m.apply_dialog_order();
            m.open(group);
            m.commands.clear();
            assert!(may_copy(&m, group));
            m.hold();
            // The last known facts still count.
            assert!(may_copy(&m, group));
            m.set_auth(Auth::Authorized);
            let ticket = back(&mut m);
            assert!(!may_copy(&m, group));
            // A photograph which is open there need not close.
            assert!(crate::chats::could_copy(&m, group));
            folders(&mut m, ticket);
            row.0.group = info(protected);
            if by_page {
                page(&mut m, vec![row], true);
            } else {
                page(&mut m, Vec::new(), true);
                let (ticket, peers) = asked(&mut m).unwrap();
                assert_eq!(peers[0], group);
                chats(&mut m, ticket, vec![row]);
            }
            assert_eq!(may_copy(&m, group), !protected, "by page: {by_page}");
        }
    }
}

#[test]
fn the_pane_asks_only_after_its_chat_was_told() {
    let mut m = listed();
    let (first, far) = (PeerId(2), PeerId(6));
    for peer in [first, far] {
        m.open(peer);
        fixture::populate(&mut m, peer, 20);
        m.split_pick = true;
    }
    m.split_pick = false;
    let history = |m: &mut Model| {
        let asked = m.commands.iter().filter_map(|command| match command {
            Command::History { peer, .. } => Some(*peer),
            _ => None,
        });
        let asked: Vec<_> = asked.collect();
        m.commands.clear();
        asked
    };
    m.commands.clear();
    let ticket = back(&mut m);
    m.request_history(first);
    m.timelines.get_mut(&first).unwrap().query = "чай".into();
    m.find(first, Find::First);
    assert!(m.commands.is_empty());
    folders(&mut m, ticket);
    let rows = vec![same(&m, 1), same(&m, 2)];
    page(&mut m, rows, true);
    assert_eq!(history(&mut m), [first]);
    // The other one is not on this page, so it is asked for at once.
    let (ticket, peers) = asked(&mut m).unwrap();
    assert_eq!(peers[0], far);
    let rows = vec![same(&m, 6)];
    chats(&mut m, ticket, rows);
    assert_eq!(history(&mut m), [far]);
}

#[test]
fn a_chat_which_is_opened_right_after_the_return_waits_for_no_pause() {
    let mut m = listed();
    let ticket = back(&mut m);
    folders(&mut m, ticket);
    page(&mut m, Vec::new(), true);
    let (ticket, _) = asked(&mut m).unwrap();
    // Telegram has answered, and the next question of the kind would wait.
    chats(&mut m, ticket, Vec::new());
    for peer in [3, 4] {
        m.folders.order.outdated.insert(PeerId(peer));
    }
    assert!(asked(&mut m).is_none());
    m.open(PeerId(4));
    assert!(m.commands.is_empty());
    let (ticket, peers) = asked(&mut m).unwrap();
    assert_eq!(peers[0], PeerId(4));
    let rows = vec![same(&m, 4)];
    chats(&mut m, ticket, rows);
    let asks =
        |command: &Command| matches!(command, Command::History { peer, .. } if *peer == PeerId(4));
    assert!(m.commands.iter().any(asks));
}

#[test]
fn a_group_which_nobody_describes_waits_for_the_person() {
    let group = PeerId(-1_000_000_000_003);
    let mut m = listed();
    let mut row = unknown(group.0, BEFORE + 1);
    row.0.group = Some(std::sync::Arc::new(GroupInfo::Partial));
    page(&mut m, vec![row.clone()], true);
    m.open(group);
    m.commands.clear();
    let ticket = back(&mut m);
    folders(&mut m, ticket);
    page(&mut m, Vec::new(), true);
    for _ in 0..2 {
        let (ticket, peers) = asked(&mut m).unwrap();
        assert_eq!(peers[0], group);
        chats(&mut m, ticket, Vec::new());
        let failed = |m: &Model| m.timelines[&group].older.failed;
        assert!(failed(&m) && !crate::chats::may_copy(&m, group));
        assert!(asked(&mut m).is_none());
        // This is the button above the messages.
        m.request_history(group);
        assert!(!failed(&m) && m.commands.is_empty());
    }
    let (ticket, _) = asked(&mut m).unwrap();
    chats(&mut m, ticket, vec![row]);
    assert!(matches!(m.commands[..], [Command::History { peer, .. }] if peer == group));
}

#[test]
fn a_group_which_became_unavailable_never_leaves_a_pane_loading() {
    let group = PeerId(-1_000_000_000_003);
    let mut m = listed();
    let mut row = unknown(group.0, BEFORE + 1);
    row.0.group = Some(std::sync::Arc::new(GroupInfo::Partial));
    page(&mut m, vec![row.clone()], true);
    m.open(group);
    fixture::populate(&mut m, group, 20);
    m.commands.clear();
    let ticket = back(&mut m);
    folders(&mut m, ticket);
    row.0.group = Some(std::sync::Arc::new(GroupInfo::Unavailable));
    page(&mut m, vec![row], true);
    let t = &m.timelines[&group];
    assert!(t.rows.is_empty() && !t.loading && m.commands.is_empty());
}

#[test]
fn the_open_folder_stays_open_through_a_break() {
    let mut m = listed();
    let set = || lab_folders(&[("Работа", &[PeerId(3), PeerId(5)], Rules::default())]);
    let ticket = m.folders.book.begin(m.scope).unwrap();
    let answer = |ticket| Event::Folders {
        ticket,
        result: Ok(set()),
        metadata: Vec::new(),
    };
    tell(&mut m, answer(ticket));
    let tab = m.folders.book.tabs(m.scope).last().unwrap().id();
    m.folder_action(crate::folder_view::Action::Choose(m.scope, tab));
    m.commands.clear();
    assert_eq!(order(&mut m), [3, 5]);
    let ticket = back(&mut m);
    assert_eq!(order(&mut m), [3, 5]);
    tell(&mut m, answer(ticket));
    let mut fifth = same(&m, 5);
    fifth.0.title = "Новое имя".into();
    page(&mut m, vec![fifth], true);
    assert_eq!(m.folders.book.selected(m.scope), Some(tab));
    assert_eq!(order(&mut m), [3, 5]);
    assert_eq!(m.dialog(PeerId(5)).unwrap().title, "Новое имя");
}

#[test]
fn the_defaults_of_the_notifications_wait_for_a_page_of_this_connection() {
    let mut m = listed();
    m.dialogs[1].mute = DialogMute::Unknown;
    let ticket = back(&mut m);
    m.request_notify_defaults();
    assert!(m.commands.is_empty() && !m.chats_listed());
    folders(&mut m, ticket);
    page(&mut m, vec![], true);
    assert!(m.chats_listed());
    m.request_notify_defaults();
    assert!(matches!(m.commands[..], [Command::NotifyDefaults]));
}
