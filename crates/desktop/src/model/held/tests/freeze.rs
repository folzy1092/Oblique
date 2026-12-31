// SPDX-License-Identifier: GPL-3.0-or-later
//! What ends at the break, and what stays as the person has left it.
use super::super::{CUT_OFF, NOT_YET};
use super::*;
use crate::model::chat_menu::MARK_UNKNOWN;
use oblique_telegram::profile::Presence;

fn text(m: &mut Model, peer: PeerId, text: &str) {
    m.update_composer(&Default::default(), peer, text.into());
}

/// The request which leaves for the worker with the message.
fn send(m: &mut Model, peer: PeerId) -> u64 {
    m.request_send(peer);
    match m.commands.pop() {
        Some(Command::Send { request, .. }) => {
            assert!(m.composer(peer).is_empty());
            request
        }
        _ => panic!("{:?}", m.notice),
    }
}

pub(super) fn message(peer: PeerId, id: i32) -> Message {
    Message {
        byline: Default::default(),
        extra: Default::default(),
        peer,
        id: MessageId(id),
        outgoing: false,
        edited: false,
        date: 1_700_000_000 + id,
        text: "Новое".into(),
        document: None,
        text_kind: oblique_telegram::TextKind::Plain,
    }
}

fn stored(peer: PeerId, request: Option<u64>, text: &str) -> Event {
    Event::Pending {
        options: Default::default(),
        request,
        peer,
        random_id: 77,
        text: text.into(),
        reply_to: None,
    }
}

#[test]
fn a_send_cut_off_by_the_break_returns_to_the_editor_once() {
    let mut m = composed(false);
    let options = m.send_options(A);
    let request = send(&mut m, A);
    assert!(m.replies.is_empty() && m.send_options(A) == SendOptions::default());
    m.hold();
    assert!(m.send_requested.is_empty() && m.commands.is_empty());
    let mine = |m: &Model| {
        assert_eq!(m.composer(A), "Ещё не отправлено");
        assert_eq!(m.replies.get(&A), Some(&MessageId(3)));
        assert!(m.send_options(A) == options);
        assert_eq!(m.notice.as_deref(), Some(CUT_OFF));
    };
    mine(&m);
    // The worker refuses what it had not stored. That is no other news.
    let error = Failure::Offline;
    tell(
        &mut m,
        Event::SendFailed {
            peer: A,
            request,
            error,
        },
    );
    tell(&mut m, Event::Failed(error));
    tell(&mut m, Event::Repairing);
    mine(&m);
    tell(&mut m, Event::Auth(Auth::Authorized));
    m.send_next();
    mine(&m);
    let sent = |c: &Command| matches!(c, Command::Send { .. });
    assert!(!m.commands.iter().any(sent));
}

#[test]
fn a_message_which_was_begun_during_the_sending_stays_beside_the_first() {
    let mut m = composed(false);
    send(&mut m, A);
    text(&mut m, A, "Следующее");
    m.hold();
    assert_eq!(m.notice.as_deref(), Some(CUT_OFF));
    let pair = m.draft_pair(A).expect("both texts are kept");
    assert_eq!(pair, ("Ещё не отправлено", "Следующее"));
}

#[test]
fn the_outbox_told_again_adds_no_row() {
    let mut m = setup();
    text(&mut m, A, "раз");
    let request = send(&mut m, A);
    tell(&mut m, stored(A, Some(request), "раз"));
    assert_eq!(m.pending.len(), 1);
    m.hold();
    assert!(m.notice.is_none() && m.composer(A).is_empty());
    assert_eq!(m.pending.len(), 1);
    tell(&mut m, Event::Auth(Auth::Authorized));
    tell(&mut m, stored(A, None, "раз"));
    assert_eq!(m.pending.len(), 1);
}

#[test]
fn a_send_which_waited_for_another_is_forgotten_at_the_break() {
    let mut m = setup();
    text(&mut m, A, "раз");
    let request = send(&mut m, A);
    text(&mut m, A, "два");
    m.request_send(A);
    assert!(m.sends_next(A));
    // All of it can come between two frames.
    for event in [
        stored(A, Some(request), "раз"),
        Event::Repairing,
        Event::Auth(Auth::Authorized),
    ] {
        tell(&mut m, event);
    }
    m.send_next();
    assert!(m.send_requested.is_empty());
    let sent = |c: &Command| matches!(c, Command::Send { .. });
    assert!(!m.commands.iter().any(sent));
    assert_eq!(m.composer(A), "два");
    assert_eq!(m.notice.as_deref(), Some(CUT_OFF));
}

#[test]
fn a_question_before_the_sending_ends_with_a_word() {
    let mut m = setup();
    m.guard.enabled = true;
    text(&mut m, A, "pin=0000");
    m.request_send(A);
    assert!(m.guard.pending.is_some());
    m.hold();
    assert!(m.guard.pending.is_none() && m.send_requested.is_empty());
    assert_eq!(m.composer(A), "pin=0000");
    assert_eq!(m.notice.as_deref(), Some(CUT_OFF));
}

#[test]
fn each_unfinished_action_ends_at_the_break_and_its_late_answer_changes_nothing() {
    let mut m = setup();
    m.folders.book.activate(m.scope);
    m.request_folders();
    m.pages = [DialogPage::More; 2];
    m.request_dialogs();
    assert_eq!(m.pages[0], DialogPage::Loading);
    m.change_mute(A, oblique_telegram::MuteChange::Forever);
    m.mark_unread(B);
    m.open_profile(A, 0.);
    m.open_profile(A, 1.);
    m.timelines.get_mut(&A).unwrap().query = "чай".into();
    m.find(A, Find::First);
    unread_pane(&mut m, PeerId(4));
    m.dialogs[0].group = None;
    crate::chats::forward::begin(&mut m, B, MessageId(5));
    m.sync_delayed = true;
    let commands = std::mem::take(&mut m.commands);
    let asked = |wanted: fn(&Command) -> bool| commands.iter().any(wanted);
    assert!(asked(|c| matches!(c, Command::Folders { .. })));
    assert!(asked(|c| matches!(c, Command::Dialogs { .. })));
    assert!(asked(|c| matches!(c, Command::Mute { .. })));
    assert!(asked(|c| matches!(c, Command::MarkUnread { .. })));
    assert!(asked(|c| matches!(c, Command::Profile { .. })));
    assert!(asked(|c| matches!(c, Command::Search { .. })));
    assert!(asked(|c| matches!(c, Command::History { .. })));
    assert!(m.forward.is_some());
    let (dialogs, ids) = (m.dialogs.clone(), rows(&m));
    // This one has not left the window yet.
    m.commands.push(Command::Typing(A));

    m.hold();
    let ended = |m: &Model| {
        assert!(m.dialogs == dialogs && rows(m) == ids);
        assert!(m.muting.is_empty() && m.marking.is_empty() && m.reads.is_empty());
        assert!(m.forward.is_none() && !m.sync_delayed && m.commands.is_empty());
        assert_eq!(m.pages[0], DialogPage::Retry);
        assert!(!m.folders.book.loading(m.scope));
        assert!(m.timelines.values().all(|t| !t.loading && !t.finding));
        assert!(m.profile.details(A).is_none());
        // What may have been done is told once, and nothing is repeated.
        let told = m.notice.as_deref().unwrap();
        assert_eq!(
            told,
            format!("{} {}", crate::model::MUTE_UNKNOWN, MARK_UNKNOWN)
        );
    };
    ended(&m);
    // Each of them is refused, and no answer of theirs is taken any more.
    for command in &commands {
        tell(&mut m, command.failure_scope().failed(Failure::Offline));
        ended(&m);
    }
    for command in &commands {
        match *command {
            Command::History { peer, request, .. } => tell(&mut m, page(peer, request)),
            Command::Folders { ticket } => tell(
                &mut m,
                Event::Folders {
                    ticket,
                    result: Ok(lab_folders(&[])),
                    metadata: Vec::new(),
                },
            ),
            _ => (),
        }
        ended(&m);
    }
}

fn rows(m: &Model) -> Vec<(PeerId, Vec<MessageId>)> {
    let ids = |t: &Timeline| t.rows.iter().map(|row| row.id).collect();
    let mut all: Vec<_> = m.timelines.iter().map(|(p, t)| (*p, ids(t))).collect();
    all.sort_by_key(|(peer, _)| peer.0);
    all
}

/// A chat whose first page is on its way.
fn unread_pane(m: &mut Model, peer: PeerId) {
    m.offline_fixture = false;
    m.timelines.insert(peer, Default::default());
    m.request_history(peer);
}

/// A page with a message which nobody has seen yet.
fn page(peer: PeerId, request: u64) -> Event {
    let mut row = message(peer, 21);
    row.text = "Новая страница".into();
    Event::History {
        peer,
        request,
        head: None,
        next: None,
        messages: vec![row],
    }
}

#[test]
fn a_page_of_the_old_connection_cannot_fill_a_held_pane() {
    let mut m = setup();
    unread_pane(&mut m, A);
    let Some(Command::History { request, .. }) = m.commands.pop() else {
        panic!("a page is asked for");
    };
    m.hold();
    tell(&mut m, page(A, request));
    assert!(m.timelines[&A].rows.is_empty());
    tell(&mut m, Event::Auth(Auth::Authorized));
    tell(&mut m, page(A, request));
    assert!(m.timelines[&A].rows.is_empty());
}

#[test]
fn nobody_is_online_or_typing_without_a_connection() {
    let mut m = setup();
    let online = Presence::Online { expires: i32::MAX };
    tell(&mut m, Event::Presence(vec![(A, online)]));
    m.typing
        .sync(m.scope, Some(A), None, std::time::Instant::now());
    assert!(m.profile.presence(A).is_some());
    m.hold();
    assert!(m.profile.presence(A).is_none());
    // Nor does a late word about it count.
    tell(&mut m, Event::Presence(vec![(A, online)]));
    assert!(m.profile.presence(A).is_none());
}

#[test]
fn open_details_stay_and_are_read_again_after_their_chat_was_told() {
    let mut m = setup();
    let read = |m: &mut Model| {
        m.open_profile(A, 0.);
        m.open_profile(A, 1.);
        let sent = m.commands.iter().find_map(|c| match c {
            Command::Profile { request, .. } => Some(*request),
            _ => None,
        });
        m.commands.clear();
        sent
    };
    let request = read(&mut m).expect("a request");
    let result = crate::model::profile::stand::answer(A);
    let answer = Event::Profile {
        request,
        peer: A,
        result,
    };
    tell(&mut m, answer);
    m.hold();
    let shown = |m: &Model| {
        let details = m.profile.details(A).unwrap();
        (details.data().is_some(), details.loading())
    };
    assert_eq!((shown(&m), read(&mut m)), ((true, false), None));
    tell(&mut m, Event::Auth(Auth::Authorized));
    m.commands.clear();
    assert_eq!((shown(&m), read(&mut m)), ((true, true), None));
    let dialogs = vec![m.dialog(A).unwrap().clone()];
    let page = Event::Dialogs {
        archived: false,
        dialogs,
        more: true,
    };
    tell(&mut m, page);
    assert!(read(&mut m).is_some() && shown(&m) == (true, true));
}

#[test]
fn a_link_which_was_asked_for_ends_with_a_word() {
    let mut m = setup();
    m.offline_fixture = false;
    crate::chats::message_link::begin(&Default::default(), &mut m, A, MessageId(5));
    let command = m.commands.pop().expect("a request");
    text(&mut m, A, "Привет");
    send(&mut m, A);
    m.hold();
    tell(&mut m, command.failure_scope().failed(Failure::Offline));
    // The message which was cut off is told beside it.
    let notice = m.notice.as_deref().unwrap();
    assert!(
        notice.starts_with(CUT_OFF) && notice.contains("Ссылка не скопирована"),
        "{notice}"
    );
}

#[test]
fn nothing_is_sent_to_a_chat_before_it_is_described_again() {
    let mut m = setup();
    let dialogs = vec![m.dialog(A).unwrap().clone()];
    m.hold();
    tell(&mut m, Event::Auth(Auth::Authorized));
    m.commands.clear();
    text(&mut m, A, "Привет");
    m.request_send(A);
    assert!(m.send_requested.is_empty() && m.commands.is_empty());
    assert_eq!(m.composer(A), "Привет");
    assert_eq!(m.notice.as_deref(), Some(NOT_YET));
    let page = Event::Dialogs {
        archived: false,
        dialogs,
        more: true,
    };
    tell(&mut m, page);
    m.commands.clear();
    send(&mut m, A);
}

#[test]
fn the_answer_to_a_press_for_sending_goes_after_a_moment() {
    let mut m = setup();
    text(&mut m, A, "Привет");
    m.hold();
    m.request_send(A);
    let held = m.held.as_mut().unwrap();
    assert!(held.refusal().is_some());
    held.refused = Instant::now().checked_sub(Duration::from_secs(4));
    assert!(held.refusal().is_none());
}

#[test]
fn only_what_the_line_does_not_say_is_told_at_the_top() {
    use oblique_telegram::VaultError::Unavailable;
    let quiet = [
        Failure::Offline,
        Failure::Timeout,
        Failure::Proxy,
        Failure::Server,
        Failure::FloodWait(300),
    ];
    let failed = |m: &mut Model, error| {
        tell(m, Event::Failed(error));
        tell(
            m,
            Event::HistoryFailed {
                peer: A,
                request: 1,
                error,
            },
        );
    };
    for error in quiet {
        let mut m = setup();
        m.hold();
        failed(&mut m, error);
        assert_eq!(m.notice, None, "{error:?}");
        // The page for signing in has no line.
        tell(&mut m, Event::Auth(Auth::Offline));
        failed(&mut m, error);
        assert_eq!(m.notice, Some(crate::errors::network(error)));
    }
    for error in [Failure::Protocol, Failure::Vault(Unavailable)] {
        let mut m = setup();
        m.hold();
        failed(&mut m, error);
        assert_eq!(m.notice, Some(crate::errors::network(error)));
        assert!(m.held.is_some());
    }
}

#[test]
fn a_timer_removes_the_message_and_its_preview_during_a_break() {
    let mut m = setup();
    m.clock.set(1_900_000_000, Instant::now());
    let mut row = message(A, 21);
    row.text = "Скоро исчезнет".into();
    row.extra.expires = Some(1_900_000_100);
    tell(&mut m, Event::Message(row));
    m.hold();
    m.expire();
    assert!(m.timelines[&A].has(MessageId(21)));
    assert_eq!(m.dialog(A).unwrap().preview, "Скоро исчезнет");
    m.clock.set(1_900_000_100, Instant::now());
    m.expire();
    assert!(!m.timelines[&A].has(MessageId(21)));
    assert_ne!(m.dialog(A).unwrap().preview, "Скоро исчезнет");
}

#[test]
fn a_timer_counts_the_sleep_of_the_computer_during_a_break() {
    let day = 86_400;
    let mut m = setup();
    m.clock.set(1_900_000_000, Instant::now());
    let mut row = message(A, 21);
    row.extra.expires = Some(1_900_000_000 + 86_000);
    tell(&mut m, Event::Message(row));
    m.hold();
    // The clock which was set back says nothing.
    m.clock.sleep(-day);
    let wait = m.expire().unwrap();
    assert!(wait > Duration::from_secs(85_000));
    assert!(m.timelines[&A].has(MessageId(21)));
    // Only the clock of the computer has gone on.
    m.clock.sleep(2 * day);
    m.expire();
    assert!(!m.timelines[&A].has(MessageId(21)));
    // The next connection tells the time before it lets the chats go on. The
    // sleep is not counted twice.
    let now = 1_900_000_000 + 86_400;
    m.clock.set(now, Instant::now());
    let shown = m.server_now().unwrap().as_secs();
    assert!((now as u64..=now as u64 + 5).contains(&shown));
}

#[test]
fn a_timer_counts_a_sleep_before_the_break_is_noticed() {
    for held in [false, true] {
        let mut m = setup();
        m.clock.set(1_900_000_000, Instant::now());
        let mut row = message(A, 21);
        row.text = "Скоро исчезнет".into();
        row.extra.expires = Some(1_900_000_600);
        tell(&mut m, Event::Message(row));
        // The connection has died meanwhile, and nobody knows it yet.
        m.clock.sleep(3600);
        if held {
            m.hold();
        }
        m.expire();
        assert!(!m.timelines[&A].has(MessageId(21)), "held {held}");
        assert_ne!(m.dialog(A).unwrap().preview, "Скоро исчезнет");
    }
}

#[test]
fn a_loss_without_repairs_clears_exactly_as_before() {
    for held in [false, true] {
        let mut m = composed(held);
        let end = match held {
            true => Event::Auth(Auth::Offline),
            // Nothing is on the screen which could be kept.
            false => {
                tell(&mut m, Event::Auth(Auth::Offline));
                Event::Repairing
            }
        };
        tell(&mut m, end);
        assert!(m.auth == Auth::Offline && m.held.is_none() && !m.shows_chats());
        assert!(m.dialogs.is_empty() && m.indices.is_empty() && m.filtered.is_empty());
        assert!(m.timelines.is_empty() && m.timeline_order.is_empty());
        assert!(m.drafts.is_empty() && m.replies.is_empty() && m.send_options.is_empty());
        assert!(m.pending.is_empty() && m.send_requested.is_empty() && m.reads.is_empty());
        assert!(m.primary.is_none() && m.secondary.is_none() && m.details.is_none());
        assert!(m.live_heads.is_empty() && m.untold.is_empty() && m.unpaged.is_empty());
        assert!(m.change.is_none() && m.guard.pending.is_none() && !m.guard.has_transient());
        assert!(m.commands.is_empty() && m.muting.is_empty() && m.marking.is_empty());
        assert_eq!(m.pages, <[DialogPage; 2]>::default());
        assert_eq!(m.folders.book.selected(m.scope), None);
    }
}
