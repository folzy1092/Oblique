// SPDX-License-Identifier: GPL-3.0-or-later
//! What remains of a chat which the account no longer has.
use super::super::fixture;
use super::*;
use oblique_telegram::{AccountId, Dialog, Event, Message, Scope, SendOptions, TextKind};

const A: PeerId = PeerId(1);
const B: PeerId = PeerId(2);
const C: PeerId = PeerId(3);

fn model() -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 1,
    });
    fixture::load(&mut m, 6, 4);
    m.commands.clear();
    m
}

fn consistent(m: &Model) {
    assert_eq!(m.indices.len(), m.dialogs.len());
    for (i, dialog) in m.dialogs.iter().enumerate() {
        assert_eq!(m.indices[&dialog.peer], i);
    }
    let shown = m.filtered.iter().map(|&i| m.dialogs[i].peer);
    let expected = m.dialogs.iter().filter(|d| !d.archived).map(|d| d.peer);
    assert!(shown.eq(expected));
}

fn message(peer: PeerId, id: i32) -> Message {
    Message {
        document: None,
        peer,
        id: MessageId(id),
        text: "Новое".into(),
        date: 1_800_000_000,
        outgoing: false,
        text_kind: TextKind::Plain,
        edited: false,
        byline: Default::default(),
        extra: Default::default(),
    }
}

#[test]
fn nothing_of_a_gone_chat_is_left_behind() {
    let mut m = model();
    m.split_pick = true;
    m.open(B);
    fixture::populate(&mut m, B, 4);
    for peer in [A, B, C] {
        m.drafts.insert(peer.0, format!("Черновик {}", peer.0));
        m.resume.view.set_cursor(peer, Some(2));
        m.replies.insert(peer, MessageId(3));
        m.set_send_options(
            peer,
            SendOptions {
                silent: true,
                ..Default::default()
            },
        );
    }
    m.resume.view.set_second(B, "Второй черновик".into());
    m.capture_view();
    m.commands.clear();
    m.mark_unread(B);
    m.dialogs[1].unread = 2;
    m.mark_read(B, MessageId(4));
    m.change_mute(B, oblique_telegram::MuteChange::Off);
    m.request_history(B);
    m.mark_unread(C);
    m.details = Some((B, eframe::egui::Id::NULL));
    m.draft_changed = false;

    m.forget_chat(B);
    consistent(&m);
    assert_eq!((m.primary, m.secondary), (Some(A), None));
    assert!(m.dialog(B).is_none() && !m.timelines.contains_key(&B));
    assert!(m.details.is_none() && !m.timeline_order.contains(&B));
    assert!(!m.marking(B) && !m.muting.contains_key(&B));
    assert!(!m.replies.contains_key(&B) && m.send_options(B) == SendOptions::default());
    assert!(m.stored_composer(B).is_empty() && !m.drafts.contains_key(&B.0));
    assert!(m.resume.view.second(B).is_none() && m.resume.view.cursor(B).is_none());
    assert!(m.draft_changed && m.resume.view.valid(&m.drafts));
    // Nothing about it is asked any more, and the others keep everything.
    assert!(matches!(
        m.commands[..],
        [Command::MarkUnread { peer: C, .. }]
    ));
    for peer in [A, C] {
        assert_eq!(m.drafts[&peer.0], format!("Черновик {}", peer.0));
        assert!(m.replies.contains_key(&peer) && m.send_options(peer).silent);
    }
    // The next start does not wait for it either.
    let saved = serde_json::to_string(&m.resume.view).unwrap();
    assert!(!saved.contains("\"peer\":2"), "{saved}");
}

#[test]
fn a_gone_main_pane_leaves_the_other_one() {
    let mut m = model();
    m.split_pick = true;
    m.open(B);
    m.forget_chat(A);
    consistent(&m);
    assert_eq!((m.primary, m.secondary), (Some(B), None));
    m.forget_chat(B);
    consistent(&m);
    assert_eq!((m.primary, m.secondary), (None, None));
}

/// Late updates find no chat. A later page brings it back as a new one.
#[test]
fn a_chat_returns_only_with_a_page_of_the_list() {
    let mut m = model();
    m.dialogs[1].unread = 7;
    let old = m.dialogs[1].clone();
    m.forget_chat(B);
    let scope = m.scope;
    for event in [
        Event::Message(message(B, 5)),
        Event::DialogUnreadMark {
            peer: B,
            marked: Some(true),
        },
        Event::Inbox {
            peer: B,
            through: MessageId(5),
            unread: 1,
        },
        Event::Deleted {
            peer: None,
            ids: vec![MessageId(3)],
        },
        Event::HistoryReset { peer: Some(B) },
    ] {
        m.ingest(scope, event);
        consistent(&m);
        assert!(m.dialog(B).is_none());
    }
    let returned = Dialog {
        unread: 1,
        top_message: MessageId(5),
        ..old
    };
    let page = Event::Dialogs {
        archived: false,
        dialogs: vec![returned],
        more: false,
    };
    m.ingest(scope, page);
    consistent(&m);
    assert_eq!(m.dialog(B).unwrap().unread, 1);
    m.ingest(scope, Event::Message(message(B, 6)));
    assert_eq!(m.dialog(B).unwrap().unread, 2);
}

/// The answer to a read request has no count of its own.
#[test]
fn a_read_chat_without_loaded_messages_keeps_only_what_came_later() {
    for later in 0..3 {
        let mut m = model();
        m.dialogs[1].unread = 9;
        m.mark_read(B, MessageId(4));
        let Some(Command::Read { request, .. }) = m.commands.pop() else {
            panic!("expected a request")
        };
        for id in 0..later {
            m.ingest(m.scope, Event::Message(message(B, 5 + id)));
        }
        assert_eq!(m.dialog(B).unwrap().unread, 9 + later as u32);
        let answer = |request| Event::Read {
            peer: B,
            request,
            through: MessageId(4),
        };
        m.ingest(m.scope, answer(request - 1));
        assert_eq!(m.dialog(B).unwrap().unread, 9 + later as u32);
        m.ingest(m.scope, answer(request));
        assert_eq!(m.dialog(B).unwrap().unread, later as u32);
        assert!(!m.marking(B));
    }
}

/// A receipt older than the position which is already read asks for nothing.
#[test]
fn reading_is_asked_once_and_only_when_there_is_something_to_read() {
    let mut m = model();
    m.dialogs[1].unread = 2;
    m.dialogs[1].read_inbox_max_id = MessageId(3);
    m.mark_read(B, MessageId(3));
    assert!(m.commands.is_empty());
    m.dialogs[1].read_inbox_max_id = MessageId(0);
    m.mark_read(B, MessageId(4));
    m.mark_read(B, MessageId(4));
    assert_eq!(m.commands.len(), 1);
    // A failure offers it again, but never repeats it.
    let Some(Command::Read { request, .. }) = m.commands.pop() else {
        panic!("expected a request")
    };
    let failed = Event::ReadFailed {
        peer: B,
        request,
        through: MessageId(4),
        error: Failure::Denied,
    };
    m.ingest(m.scope, failed);
    assert!(m.error && m.commands.is_empty() && !m.marking(B));
    assert_eq!(m.dialog(B).unwrap().unread, 2);
    m.mark_read(B, MessageId(4));
    assert_eq!(m.commands.len(), 1);
}

/// The server says that everything is read, but its count says otherwise.
#[test]
fn a_count_without_unread_messages_is_cleared_here_alone() {
    let stale = |m: &mut Model| {
        m.dialogs[1].unread = 3;
        m.dialogs[1].read_inbox_max_id = m.dialogs[1].top_message;
    };
    let mut m = model();
    stale(&mut m);
    let top = m.dialogs[1].top_message;
    assert!(m.can_read(m.dialog(B).unwrap()));
    m.mark_read(B, top);
    assert!(m.dialog(B).unwrap().unread == 0 && m.commands.is_empty());

    // A page of the list has brought newer messages since the menu opened.
    let mut m = model();
    stale(&mut m);
    m.dialogs[1].top_message = MessageId(top.0 + 5);
    m.mark_read(B, top);
    assert!(m.dialog(B).unwrap().unread == 3 && m.commands.is_empty());

    // After a gap nobody knows whether newer ones exist.
    let mut m = model();
    m.ingest(m.scope, Event::HistoryReset { peer: Some(B) });
    m.commands.clear();
    stale(&mut m);
    assert!(!m.can_read(m.dialog(B).unwrap()));
    m.mark_read(B, top);
    assert!(m.dialog(B).unwrap().unread == 3 && m.commands.is_empty());
}

fn listed(id: i64) -> Dialog {
    Dialog {
        group: None,
        peer: PeerId(id),
        title: "Чат".into(),
        preview: String::new(),
        top_message: MessageId(4),
        read_inbox_max_id: MessageId(4),
        unread: 0,
        head: Default::default(),
        unread_mark: Some(false),
        pinned: false,
        mute: oblique_telegram::dialog_mute::DialogMute::Unknown,
        archived: false,
    }
}

fn page(m: &mut Model, peers: &[i64]) {
    let page = Event::Dialogs {
        archived: false,
        dialogs: peers.iter().copied().map(listed).collect(),
        more: true,
    };
    m.ingest(m.scope, page);
}

fn looked_up(m: &Model) -> Vec<(u64, PeerId)> {
    let asked = m.commands.iter().filter_map(|command| match command {
        Command::PeerDialog { request, peer } => Some((*request, *peer)),
        _ => None,
    });
    asked.collect()
}

const FOUND: PeerId = PeerId(77);
const NEXT: PeerId = PeerId(78);

/// A chat outside the pages, asked for by a choice in the contacts.
fn asked() -> (Model, u64) {
    let mut m = model();
    m.pages = Default::default();
    m.open_contact(FOUND);
    let [(request, FOUND)] = looked_up(&m)[..] else {
        panic!("expected a request")
    };
    (m, request)
}

#[test]
fn a_gone_chat_does_not_wait_behind_the_pages_when_it_returns() {
    let (mut m, request) = asked();
    m.commands.clear();
    let dialog = listed(FOUND.0);
    m.ingest(m.scope, Event::PeerDialog { request, dialog });
    assert!(m.dialog(FOUND).is_some());
    m.forget_chat(FOUND);
    // Nor is it opened any more.
    assert_eq!(m.contacts.take_ready(), None);
    page(&mut m, &[77, 78]);
    page(&mut m, &[79, 80]);
    let order = m.dialogs.iter().map(|d| d.peer.0).filter(|id| *id > 70);
    assert_eq!(order.collect::<Vec<_>>(), [77, 78, 79, 80]);
    consistent(&m);
}

/// A refused choice has nothing to say about a chat which is gone.
#[test]
fn an_older_refusal_goes_with_its_chat() {
    let (mut m, request) = asked();
    let error = Failure::Denied;
    m.ingest(m.scope, Event::PeerDialogFailed { request, error });
    page(&mut m, &[77, 78]);
    m.forget_chat(NEXT);
    assert_eq!(m.contacts.refused(), Some((FOUND, error)));
    m.forget_chat(FOUND);
    assert_eq!(m.contacts.refused(), None);
}

/// A page brought the chat first, so the answer is not needed any more.
#[test]
fn a_request_for_a_gone_chat_neither_waits_nor_blocks_the_next_one() {
    for (sent, next) in [(false, None), (false, Some(NEXT)), (true, None)] {
        let (mut m, request) = asked();
        if sent {
            m.commands.clear();
        }
        page(&mut m, &[77]);
        if let Some(next) = next {
            m.open_contact(next);
        }
        m.forget_chat(FOUND);
        assert_eq!(m.contacts.opening(), next);
        let asked: Vec<_> = looked_up(&m).into_iter().map(|(_, peer)| peer).collect();
        assert_eq!(asked, Vec::from_iter(next));
        // A late answer does not bring it back.
        let dialog = listed(FOUND.0);
        m.ingest(m.scope, Event::PeerDialog { request, dialog });
        assert!(m.dialog(FOUND).is_none() && m.contacts.refused().is_none());
        assert_eq!(m.contacts.opening(), next);
        // The contacts can still be used.
        m.open_contact(NEXT);
        assert_eq!(m.contacts.opening(), Some(NEXT));
        assert!(looked_up(&m).iter().any(|(_, peer)| *peer == NEXT));
    }
}
