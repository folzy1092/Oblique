// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic chats and messages only.
use super::*;
use crate::model::fixture;
use oblique_telegram::folder_projection::Ticket;
use oblique_telegram::{AccountId, Author, Brief, Byline, Extra, GroupInfo, Once, Scope, TextKind};
use std::sync::Weak;
use std::time::{Duration, Instant};

const SCOPE: Scope = Scope {
    account: AccountId(1),
    generation: 1,
};
const CHANNEL: i64 = -1_000_000_000_077;
const GROUP: i64 = -900_001;
/// Long after every clock of a test machine.
const LATER: i32 = i32::MAX - 60;

fn model() -> Model {
    let mut m = Model::new(SCOPE);
    fixture::load(&mut m, 3, 10);
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    m.commands.clear();
    m
}

fn message(peer: i64, id: i32, text: &str) -> Message {
    Message {
        peer: PeerId(peer),
        id: MessageId(id),
        text: text.into(),
        text_kind: TextKind::Other,
        outgoing: false,
        date: 1_800_000_000 + id,
        edited: false,
        document: None,
        byline: Byline::default(),
        extra: Extra::default(),
    }
}

fn found(peer: i64, id: i32) -> FoundMessage {
    FoundMessage {
        title: format!("Чат {peer}"),
        message: message(peer, id, "зелёный чай"),
    }
}

/// The only request for a search among the commands.
fn asked(m: &mut Model) -> (u64, String, Option<Cursor>, Weak<()>) {
    let commands = std::mem::take(&mut m.commands);
    let mut asked = commands.iter().filter_map(|command| match command {
        Command::GlobalSearch {
            request,
            query,
            after,
            ticket,
            ..
        } => Some((*request, query.clone(), *after, ticket.clone())),
        _ => None,
    });
    let first = asked.next().expect("a search");
    assert!(asked.next().is_none());
    first
}

fn search(m: &mut Model, query: &str) -> u64 {
    m.global_search.open();
    *m.global_search.query = query.into();
    m.global_search.edited();
    m.search_everywhere();
    asked(m).0
}

fn answer(m: &mut Model, request: u64, rows: Vec<FoundMessage>, end: GlobalSearchEnd) {
    let answer = Event::GlobalSearch {
        redactions: Default::default(),
        request,
        rows,
        end,
        hidden: false,
        count: None,
    };
    m.ingest(SCOPE, answer);
}

fn keys(m: &Model) -> Vec<(i64, i32)> {
    let rows = m.global_search.rows.iter();
    rows.map(|row| (row.key.0.0, row.key.1.0)).collect()
}

fn next(peer: i64, id: i32) -> Cursor {
    Cursor {
        rate: 7,
        peer: PeerId(peer),
        id: MessageId(id),
    }
}

/// Two messages of people, one of a channel.
fn results() -> Model {
    let mut m = model();
    let request = search(&mut m, "чай");
    let rows = vec![found(1, 3), found(2, 7), found(CHANNEL, 3)];
    answer(&mut m, request, rows, GlobalSearchEnd::Complete);
    m
}

#[test]
fn ten_chats_of_which_one_is_loaded_give_ten_rows() {
    let mut m = model();
    let request = search(&mut m, "чай");
    let rows = (1..=10).map(|n| found(n * 100, 1)).collect();
    answer(&mut m, request, rows, GlobalSearchEnd::Complete);
    assert_eq!(m.global_search.rows.len(), 10);
    let row = &m.global_search.rows[9];
    assert_eq!((&*row.title, &*row.line), ("Чат 1000", "зелёный чай"));
    assert!(matches!(m.global_search.stage, Stage::Complete));
}

/// A malformed hit can be a deletion of any displayed result. It cannot
/// identify a channel by the message ID alone.
#[test]
fn nameless_page_withdraws_only_the_active_query_and_pending_open() {
    let mut m = model();
    let request = search(&mut m, "чай");
    let rows = vec![found(1, 40), found(CHANNEL, 40)];
    answer(
        &mut m,
        request,
        rows,
        GlobalSearchEnd::More(next(CHANNEL, 40)),
    );
    let key = (PeerId(CHANNEL), MessageId(40));
    m.open_found(key);
    assert_eq!(m.global_search.opening, Some(key));
    let history = m.timelines[&PeerId(1)].rows.len();
    m.search_on();
    let later = asked(&mut m).0;
    answer(&mut m, request, vec![], GlobalSearchEnd::Invalidated);
    assert_eq!(keys(&m), [(1, 40), (CHANNEL, 40)], "late page is inert");
    answer(&mut m, later, vec![], GlobalSearchEnd::Invalidated);
    assert!(matches!(m.global_search.stage, Stage::Outdated));
    assert!(m.global_search.rows.is_empty() && m.global_search.ends.is_empty());
    assert_eq!(
        (
            m.global_search.chosen,
            m.global_search.opening,
            m.global_search.count
        ),
        (None, None, None)
    );
    assert_eq!(m.auth, Auth::Authorized);
    assert_eq!(m.timelines[&PeerId(1)].rows.len(), history);
    assert_eq!(*m.global_search.query, "чай");
    m.search_on();
    assert!(m.commands.is_empty(), "no read, retry, or continuation");
}

/// Restricted, deleted and revoked IDs beat older rows, siblings and future
/// stale pages, but an identical message number in another channel stays.
#[test]
fn stricter_continuation_removes_earlier_selection_without_crossing_namespaces() {
    let mut m = model();
    let req = search(&mut m, "чай");
    let other = CHANNEL - 1;
    let key = (PeerId(CHANNEL), MessageId(7));
    let old = vec![found(CHANNEL, 7), found(other, 7), found(1, 40)];
    answer(&mut m, req, old, GlobalSearchEnd::More(next(other, 7)));
    m.open_found(key);
    m.search_on();
    let req = asked(&mut m).0;
    m.ingest(
        SCOPE,
        Event::GlobalSearch {
            request: req,
            rows: vec![found(CHANNEL, 7), found(1, 41)],
            redactions: SearchRedactions {
                messages: vec![key],
                peers: vec![PeerId(1)],
            },
            end: GlobalSearchEnd::More(next(other, 6)),
            hidden: true,
            count: None,
        },
    );
    assert_eq!(keys(&m), [(other, 7)]);
    assert_eq!(
        (m.global_search.chosen, m.global_search.opening),
        (None, None)
    );
    m.search_on();
    let req = asked(&mut m).0;
    answer(
        &mut m,
        req,
        vec![found(CHANNEL, 7), found(1, 40), found(other, 6)],
        GlobalSearchEnd::Complete,
    );
    assert_eq!(keys(&m), [(other, 7), (other, 6)]);
    let fresh = search(&mut m, "новое");
    answer(
        &mut m,
        fresh,
        vec![found(CHANNEL, 7)],
        GlobalSearchEnd::Complete,
    );
    assert_eq!(keys(&m), [(CHANNEL, 7)], "not a global deletion");
}

#[test]
fn live_negative_evidence_survives_future_pages_but_not_the_next_query() {
    let mut m = model();
    let req = search(&mut m, "чай");
    let other = CHANNEL - 1;
    let rows = vec![
        found(1, 7),
        found(CHANNEL, 7),
        found(other, 7),
        found(other, 8),
        found(3, 10),
    ];
    answer(&mut m, req, rows, GlobalSearchEnd::More(next(3, 10)));
    let chosen = (PeerId(other), MessageId(8));
    m.open_found(chosen);
    m.search_on();
    let req = asked(&mut m).0;
    m.ingest(
        SCOPE,
        Event::Deleted {
            peer: None,
            ids: vec![MessageId(7)],
        },
    );
    m.ingest(
        SCOPE,
        Event::HistoryReset {
            peer: Some(PeerId(CHANNEL)),
        },
    );
    let mut strict = message(other, 8, "");
    strict.extra.kind = Kind::Once {
        of: Once::Photo,
        gone: true,
    };
    m.ingest(SCOPE, Event::Message(strict));
    let mut restricted = message(3, 10, "");
    restricted.extra.kind = Kind::Unavailable;
    m.ingest(SCOPE, Event::RecoveredMessage(restricted));
    assert_eq!(keys(&m), [(other, 7)]);
    assert_eq!(
        (m.global_search.chosen, m.global_search.opening),
        (None, None)
    );
    answer(
        &mut m,
        req,
        vec![
            found(1, 7),
            found(2, 7),
            found(CHANNEL, 7),
            found(CHANNEL, 9),
            found(other, 8),
            found(3, 10),
            found(other, 6),
        ],
        GlobalSearchEnd::Complete,
    );
    assert_eq!(keys(&m), [(other, 7), (other, 6)]);
    m.open_found(chosen);
    assert!(!m.global_search.opens());
    let req = search(&mut m, "другой");
    answer(
        &mut m,
        req,
        vec![found(other, 8)],
        GlobalSearchEnd::Complete,
    );
    assert_eq!(keys(&m), [(other, 8)]);
}

#[test]
fn a_flood_of_distinct_deletions_invalidates_only_the_bounded_search() {
    let mut m = model();
    let req = search(&mut m, "чай");
    let ids = (1..=MAX_NEGATIVES as i32 + 1)
        .map(MessageId)
        .collect::<Vec<_>>();
    m.global_search.deleted(None, &ids);
    assert!(m.global_search.negatives.is_empty());
    assert!(matches!(m.global_search.stage, Stage::Outdated));
    answer(&mut m, req, vec![found(1, 1)], GlobalSearchEnd::Complete);
    assert!(keys(&m).is_empty() && m.auth == Auth::Authorized);
}

#[test]
fn line_breaks_in_a_query_become_spaces_and_an_empty_one_is_not_sent() {
    let mut m = model();
    m.global_search.open();
    *m.global_search.query = " \t\n".into();
    m.search_everywhere();
    assert!(m.commands.is_empty());
    *m.global_search.query = " зелёный\r\n\tчай ".into();
    m.search_everywhere();
    assert_eq!(asked(&mut m).1, "зелёный чай");
}

#[test]
fn a_query_which_is_too_long_is_not_sent() {
    let mut m = model();
    m.global_search.open();
    *m.global_search.query = "ж".repeat(GLOBAL_QUERY / 2);
    assert!(m.global_search.ready() && !m.global_search.too_long());
    m.global_search.query.push('ж');
    m.search_everywhere();
    assert!(m.commands.is_empty() && m.global_search.too_long());
}

#[test]
fn only_the_answer_to_the_last_request_is_shown() {
    let mut m = model();
    let first = search(&mut m, "чай");
    let second = search(&mut m, "кофе");
    answer(&mut m, first, vec![found(1, 3)], GlobalSearchEnd::Complete);
    assert_eq!(keys(&m), []);
    answer(&mut m, second, vec![found(2, 7)], GlobalSearchEnd::Complete);
    // Nobody waits for it any more.
    answer(&mut m, second, vec![found(1, 3)], GlobalSearchEnd::Complete);
    assert_eq!(keys(&m), [(2, 7)]);
}

#[test]
fn another_query_and_closing_end_the_wait_of_the_worker() {
    let mut m = model();
    m.global_search.open();
    *m.global_search.query = "чай".into();
    m.search_everywhere();
    let first = asked(&mut m).3;
    assert_eq!(first.strong_count(), 1);
    m.global_search.query.push('!');
    m.global_search.edited();
    assert_eq!(first.strong_count(), 0);
    m.search_everywhere();
    let second = asked(&mut m).3;
    m.global_search.close();
    assert_eq!(second.strong_count(), 0);
    assert!(m.global_search.query.is_empty() && !m.global_search.is_open());
}

#[test]
fn the_next_page_begins_at_its_place_and_keeps_a_row_which_comes_again() {
    let mut m = model();
    let request = search(&mut m, "чай");
    let place = next(2, 7);
    let rows = vec![found(1, 3), found(2, 7)];
    answer(&mut m, request, rows, GlobalSearchEnd::More(place));
    // The words in the field are not the ones which have been sent.
    *m.global_search.query = "кофе".into();
    m.search_on();
    let (request, query, after, _) = asked(&mut m);
    assert_eq!((&*query, after), ("чай", Some(place)));
    let rows = vec![found(2, 7), found(3, 1)];
    answer(&mut m, request, rows, GlobalSearchEnd::Partial);
    assert_eq!(keys(&m), [(1, 3), (2, 7), (3, 1)]);
    m.search_on();
    assert!(m.commands.is_empty(), "there is no other page");
}

#[test]
fn a_page_which_did_not_come_can_be_asked_for_again_unless_it_is_refused() {
    use Failure::*;
    let retry = [Busy, FloodWait(30), Server, Slow].map(|error| (error, true));
    // Unsupported is an answer which nobody can read.
    let refused = [Changed, Denied, Protocol, UnknownPeer, Unsupported];
    let refused = refused.map(|error| (error, false));
    for (error, again) in retry.into_iter().chain(refused) {
        let mut m = model();
        let request = search(&mut m, "чай");
        let rows = vec![found(1, 3)];
        answer(&mut m, request, rows, GlobalSearchEnd::More(next(1, 3)));
        m.search_on();
        let request = asked(&mut m).0;
        m.ingest(SCOPE, Event::GlobalSearchFailed { request, error });
        assert_eq!(keys(&m), [(1, 3)], "what was found stays");
        assert!(m.global_search.ready(), "a new search is always possible");
        m.search_on();
        assert_eq!(m.commands.len(), usize::from(again), "{error:?}");
        if again {
            assert_eq!(asked(&mut m).2, Some(next(1, 3)));
        }
    }
}

#[test]
fn a_search_does_not_go_on_for_ever() {
    let mut m = model();
    let mut request = search(&mut m, "чай");
    let last = MAX_PAGES as i32;
    for page in 1..=last {
        assert!(!matches!(m.global_search.stage, Stage::Partial));
        let end = GlobalSearchEnd::More(next(1, page));
        answer(&mut m, request, vec![found(1, page)], end);
        m.search_on();
        if page < last {
            request = asked(&mut m).0;
        }
    }
    assert!(matches!(m.global_search.stage, Stage::Partial));
    assert!(m.commands.is_empty());
}

/// The worker sees only that a page ends where it has begun.
#[test]
fn pages_which_lead_in_a_circle_end_the_search() {
    let mut m = model();
    let mut request = search(&mut m, "чай");
    for (id, ends) in [(3, false), (2, false), (3, true)] {
        let end = GlobalSearchEnd::More(next(1, id));
        answer(&mut m, request, vec![found(1, id)], end);
        assert_eq!(matches!(m.global_search.stage, Stage::Partial), ends);
        m.search_on();
        if !ends {
            request = asked(&mut m).0;
        }
    }
    assert!(m.commands.is_empty());
    assert_eq!(keys(&m), [(1, 3), (1, 2)], "each row stands here once");
}

#[test]
fn an_edit_changes_a_found_row_and_adds_no_other() {
    let mut m = results();
    let mut edited = message(2, 7, "чёрный чай");
    edited.edited = true;
    m.ingest(SCOPE, Event::Message(edited));
    m.ingest(SCOPE, Event::Message(message(2, 8, "чай")));
    assert_eq!(keys(&m), [(1, 3), (2, 7), (CHANNEL, 3)]);
    let row = &m.global_search.rows[1];
    assert_eq!((&*row.title, &*row.line), ("Чат 2", "чёрный чай"));
}

/// A message whose chat shows who has written it.
fn signed(peer: i64, name: &str) -> Message {
    let mut row = message(peer, 4, "чай");
    row.byline.brief = Brief::Speaker(name.len() as u16);
    row.byline.speaker = Some(Author {
        name: name.into(),
        color: 0,
    });
    row
}

fn authors(m: &Model) -> Vec<Option<&str>> {
    let rows = m.global_search.rows.iter();
    rows.map(|row| row.head.who.name()).collect()
}

fn signed_results() -> Model {
    let mut m = model();
    let request = search(&mut m, "чай");
    let rows = [CHANNEL, -5].map(|peer| FoundMessage {
        title: "Поход".into(),
        message: signed(peer, "Анна"),
    });
    answer(&mut m, request, rows.into(), GlobalSearchEnd::Complete);
    assert_eq!(authors(&m), [Some("Анна"); 2]);
    m
}

#[test]
fn a_short_packet_about_a_found_message_keeps_the_name_of_its_author() {
    let mut m = signed_results();
    m.ingest(SCOPE, Event::Message(signed(-5, "")));
    assert_eq!(authors(&m), [Some("Анна"); 2]);
}

#[test]
fn a_channel_which_hides_its_authors_takes_them_from_the_found_posts() {
    let mut m = signed_results();
    let channel = Author {
        name: "Канал".into(),
        color: 4,
    };
    m.ingest(SCOPE, Event::Unsigned(vec![(PeerId(CHANNEL), channel)]));
    assert_eq!(authors(&m), [None, Some("Анна")]);
    // A later packet without a name does not bring the old one back.
    m.ingest(SCOPE, Event::Message(signed(CHANNEL, "")));
    assert_eq!(authors(&m), [None, Some("Анна")]);
}

#[test]
fn deleted_messages_leave_the_results_and_channels_count_for_themselves() {
    let mut m = results();
    let ids = vec![MessageId(3)];
    m.ingest(SCOPE, Event::Deleted { peer: None, ids });
    assert_eq!(keys(&m), [(2, 7), (CHANNEL, 3)]);
    let ids = vec![MessageId(3), MessageId(7)];
    let peer = Some(PeerId(CHANNEL));
    m.ingest(SCOPE, Event::Deleted { peer, ids });
    assert_eq!(keys(&m), [(2, 7)]);
}

#[test]
fn a_chat_which_is_lost_takes_its_rows_along() {
    // A left group stays in the list, where it can be read. A channel does not.
    for (peer, info, stays) in [
        (CHANNEL, GroupInfo::Left, false),
        (CHANNEL, GroupInfo::Unavailable, false),
        (CHANNEL, GroupInfo::Migrated, true),
        (GROUP, GroupInfo::Left, true),
        (GROUP, GroupInfo::Unavailable, false),
    ] {
        let mut m = model();
        let request = search(&mut m, "чай");
        let rows = vec![found(1, 3), found(peer, 3)];
        answer(&mut m, request, rows, GlobalSearchEnd::Complete);
        m.ingest(SCOPE, Event::Groups(vec![(PeerId(peer), info.into())]));
        assert_eq!(keys(&m).contains(&(peer, 3)), stays);
        assert_eq!(keys(&m)[0], (1, 3));
        assert_eq!(m.global_search.hidden, !stays);
    }
    let mut m = results();
    m.forget_chat(PeerId(2));
    assert_eq!(keys(&m), [(1, 3), (CHANNEL, 3)]);
}

/// Enter would lead to a message which nobody sees in the list any more.
#[test]
fn a_chosen_row_which_goes_is_chosen_no_more() {
    let key = (PeerId(2), MessageId(7));
    let mut once = message(2, 7, "");
    once.extra.kind = Kind::Once {
        of: Once::Photo,
        gone: false,
    };
    for event in [
        Event::Message(once),
        Event::HistoryReset { peer: None },
        Event::Deleted {
            peer: None,
            ids: vec![key.1],
        },
    ] {
        let mut m = results();
        m.global_search.chosen = Some(key);
        m.ingest(SCOPE, event);
        assert!(!keys(&m).contains(&(2, 7)));
        assert_eq!(m.global_search.chosen, None);
    }
}

#[test]
fn a_gap_takes_only_the_rows_of_its_chat_and_a_new_history_all_of_them() {
    let mut m = results();
    let peer = Some(PeerId(CHANNEL));
    m.ingest(SCOPE, Event::HistoryReset { peer });
    assert_eq!(keys(&m), [(1, 3), (2, 7)]);
    assert!(m.global_search.hidden, "nobody may think that this is all");
    m.ingest(SCOPE, Event::HistoryReset { peer: None });
    assert_eq!(keys(&m), []);
    assert!(matches!(m.global_search.stage, Stage::Outdated));
    assert_eq!(*m.global_search.query, "чай", "it only has to be repeated");
    m.search_everywhere();
    assert_eq!(asked(&mut m).1, "чай");
}

#[test]
fn an_event_during_a_request_does_not_end_the_search() {
    let mut m = model();
    let request = search(&mut m, "чай");
    m.ingest(SCOPE, Event::Message(message(2, 8, "привет")));
    m.ingest(SCOPE, Event::Sharing(vec![(PeerId(1), true)]));
    answer(
        &mut m,
        request,
        vec![found(1, 3)],
        GlobalSearchEnd::Complete,
    );
    // What has happened since the answer comes behind it.
    let ids = vec![MessageId(3)];
    assert_eq!(keys(&m), [(1, 3)]);
    m.ingest(SCOPE, Event::Deleted { peer: None, ids });
    assert_eq!(keys(&m), []);
}

#[test]
fn reset_before_first_page_discards_late_rows_without_disconnecting() {
    let mut m = model();
    let req = search(&mut m, "чай");
    m.ingest(SCOPE, Event::HistoryReset { peer: None });
    answer(
        &mut m,
        req,
        vec![found(1, 40)],
        GlobalSearchEnd::More(next(1, 40)),
    );
    assert!(matches!(m.global_search.stage, Stage::Outdated));
    assert!(keys(&m).is_empty() && m.global_search.ends.is_empty());
    assert_eq!(m.auth, Auth::Authorized);
    m.search_on();
    assert!(
        !m.commands
            .iter()
            .any(|cmd| matches!(cmd, Command::GlobalSearch { .. }))
    );
}

#[test]
fn captured_click_after_terminal_page_deletion_cannot_open_a_removed_hit() {
    let mut m = results();
    let key = (PeerId(2), MessageId(7));
    assert!(m.global_search.rows.iter().any(|r| r.key == key));
    m.ingest(
        SCOPE,
        Event::Deleted {
            peer: Some(key.0),
            ids: vec![key.1],
        },
    );
    let active = m.primary;
    m.commands.clear();
    m.open_found(key);
    assert_eq!(m.primary, active);
    assert_eq!(
        (m.global_search.chosen, m.global_search.opening),
        (None, None)
    );
    assert!(m.commands.is_empty());
}

/// The second page alone would look like everything there is.
#[test]
fn a_new_history_during_the_next_page_makes_the_search_out_of_date() {
    let mut m = model();
    let request = search(&mut m, "чай");
    let end = GlobalSearchEnd::More(next(1, 3));
    answer(&mut m, request, vec![found(1, 3)], end);
    m.search_on();
    let request = asked(&mut m).0;
    m.ingest(SCOPE, Event::HistoryReset { peer: None });
    let end = GlobalSearchEnd::Complete;
    answer(&mut m, request, vec![found(2, 7)], end);
    assert_eq!(keys(&m), []);
    assert!(matches!(m.global_search.stage, Stage::Outdated));
}

#[test]
fn a_message_which_can_be_seen_once_is_no_result() {
    let mut m = results();
    let mut once = message(1, 3, "");
    once.extra.kind = Kind::Once {
        of: Once::Photo,
        gone: false,
    };
    m.ingest(SCOPE, Event::Message(once));
    assert_eq!(keys(&m), [(2, 7), (CHANNEL, 3)]);
}

#[test]
fn a_break_keeps_the_words_and_the_rows_of_the_chats_on_the_screen() {
    let mut m = results();
    m.global_search.chosen = Some((PeerId(2), MessageId(7)));
    m.hold();
    assert!(m.global_search.is_open() && *m.global_search.query == "чай");
    assert_eq!(keys(&m), [(1, 3), (2, 7)], "the channel is in no list");
    assert!(matches!(m.global_search.stage, Stage::Outdated));
    assert_eq!(m.global_search.chosen, None, "Enter repeats the search");
    m.search_everywhere();
    assert!(m.commands.is_empty());
    let notice = m.notice.take().expect("an answer to the press");
    assert!(notice.contains("Нет соединения"));
    m.open_found((PeerId(2), MessageId(7)));
    assert_eq!(m.primary, Some(PeerId(2)), "it can still be read");
    assert!(m.commands.is_empty() && !m.global_search.opens());
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    assert_eq!(keys(&m), [(1, 3), (2, 7)]);
    m.search_everywhere();
    assert_eq!(asked(&mut m).1, "чай");
}

#[test]
fn a_break_ends_a_page_on_its_way_and_leaves_unsent_words_alone() {
    let mut m = model();
    let request = search(&mut m, "чай");
    m.hold();
    let rows = vec![found(1, 3)];
    answer(&mut m, request, rows, GlobalSearchEnd::Complete);
    assert_eq!(keys(&m), []);
    assert!(matches!(m.global_search.stage, Stage::Outdated));
    let mut m = model();
    m.global_search.open();
    *m.global_search.query = "ча".into();
    m.hold();
    assert!(matches!(m.global_search.stage, Stage::Idle));
    assert_eq!(*m.global_search.query, "ча");
}

/// The list tells it after the return, or a page of the open chat.
#[test]
fn what_has_gone_during_a_break_leaves_the_results() {
    let mut m = results();
    m.open(PeerId(1));
    m.hold();
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    m.leave_list(&[PeerId(2)].into());
    assert_eq!(keys(&m), [(1, 3)]);
    m.commands.clear();
    m.told(PeerId(1));
    let request = m.commands.iter().find_map(|command| match command {
        Command::History { request, .. } => Some(*request),
        _ => None,
    });
    let page = Event::History {
        peer: PeerId(1),
        request: request.expect("the messages of the open chat"),
        head: None,
        next: None,
        messages: vec![message(1, 10, "последнее")],
    };
    m.ingest(SCOPE, page);
    assert_eq!(keys(&m), []);
}

#[test]
fn a_found_chat_of_the_archive_opens_from_the_main_list() {
    let mut m = results();
    let archived = m.dialogs.iter_mut().find(|d| d.peer == PeerId(2)).unwrap();
    archived.archived = true;
    m.open_found((PeerId(2), MessageId(7)));
    assert_eq!(m.primary, Some(PeerId(2)));
    assert!(m.timelines[&PeerId(2)].finding);
}

#[test]
fn a_found_message_with_a_timer_leaves_in_time() {
    let mut m = model();
    let request = search(&mut m, "чай");
    let mut rows = vec![found(1, 3), found(2, 7), found(3, 1)];
    rows[0].message.extra.expires = Some(1);
    rows[1].message.extra.expires = Some(LATER);
    answer(&mut m, request, rows, GlobalSearchEnd::Complete);
    let wait = m.expire().expect("the second one has its time as well");
    assert!(wait > Duration::ZERO);
    assert_eq!(keys(&m), [(2, 7), (3, 1)]);
}

#[test]
fn the_line_begins_shortly_before_the_found_word() {
    const END: &str = "Чай уже готов";
    let far = format!("{} {END}", "слово за слово ".repeat(10));
    let shown = |text: &str, query: &str| line(&message(1, 1, text), query);
    let last = |letters: usize| {
        let before = far.chars().count() - letters;
        format!("…{}", far.chars().skip(before).collect::<String>())
    };
    assert_eq!(shown(END, "чай"), END);
    assert_eq!(shown(&far, "чай"), last(BEFORE + END.chars().count()));
    // The words can stand apart, and Telegram knows other forms of them.
    assert_eq!(
        shown(&far, "готов чай"),
        last(BEFORE + "готов".chars().count())
    );
    assert_eq!(shown(&far, "чаем"), message(1, 1, &far).preview());
}

#[cfg(feature = "lab")]
#[test]
fn a_spoiler_stays_closed_in_the_results() {
    use oblique_telegram::{Mark, Marks, Style};
    // Near the beginning, and so far behind it that the line is cut.
    for before in ["", "слово за словом, и ещё одно, а здесь "] {
        let mut row = message(1, 1, &format!("{before}тайна и чай"));
        let hidden = before.len()..before.len() + "тайна".len();
        row.extra.marks = Marks::lab(vec![Mark::lab(hidden, Style::Spoiler)]);
        for query in ["чай", "тайна"] {
            assert!(!line(&row, query).contains("тайна"));
        }
        assert!(line(&row, "чай").ends_with(" и чай"));
    }
}

#[test]
fn the_keys_choose_a_row_and_stop_at_both_ends() {
    let mut m = results();
    let search = &mut m.global_search;
    let steps = [true, true, true, true, false].map(|down| search.step(down));
    assert_eq!(steps, [Some(0), Some(1), Some(2), Some(2), Some(1)]);
    assert_eq!(search.chosen, Some((PeerId(2), MessageId(7))));
    search.chosen = None;
    assert_eq!(search.step(false), Some(2));
    search.rows.clear();
    assert_eq!(search.step(true), None);
}

/// A visible search hit in a chat that has not been loaded in the list yet.
fn unopened_result(peer: PeerId) -> Model {
    let mut m = model();
    let req = search(&mut m, "чай");
    answer(
        &mut m,
        req,
        vec![found(peer.0, 35)],
        GlobalSearchEnd::Complete,
    );
    m
}

/// The request for the chat which stands in no page of the list.
/// Nobody can read the folders themselves here.
fn chats_asked(m: &mut Model, now: Instant) -> Option<(Ticket, Vec<PeerId>)> {
    loop {
        m.request_folders_at(now);
        let index = m.commands.iter().position(|command| {
            matches!(
                command,
                Command::Folders { .. } | Command::FolderChats { .. }
            )
        })?;
        match m.commands.remove(index) {
            Command::FolderChats { ticket, ref peers } => return Some((ticket, peers.clone())),
            Command::Folders { ticket } => {
                let refused = Event::Folders {
                    ticket,
                    result: Err(Failure::Server),
                    metadata: vec![],
                };
                m.ingest(SCOPE, refused);
            }
            _ => unreachable!(),
        }
    }
}

/// The request for this chat alone.
fn chat_asked(m: &mut Model, peer: PeerId) -> Ticket {
    let (ticket, peers) = chats_asked(m, Instant::now()).expect("a request");
    assert_eq!(peers, [peer]);
    ticket
}

/// The message for which the open chat asks.
fn sought(m: &Model) -> Option<i32> {
    m.commands.iter().find_map(|command| match command {
        Command::SearchContext { around, .. } => Some(around.0),
        _ => None,
    })
}

#[test]
fn a_found_message_opens_its_chat_and_marks_nothing_as_read() {
    let mut m = results();
    m.open_found((PeerId(2), MessageId(7)));
    assert_eq!(m.primary, Some(PeerId(2)));
    assert!(m.timelines[&PeerId(2)].passive);
    let asks = |c: &Command| matches!(c, Command::SearchContext { peer: PeerId(2), around, .. } if around.0 == 7);
    assert!(m.commands.iter().any(asks));
    // The second time nothing has to be asked for, and it is no reading either.
    m.open_found((PeerId(2), MessageId(7)));
    assert!(m.timelines[&PeerId(2)].passive);
    assert!(!m.commands.iter().any(|c| matches!(c, Command::Read { .. })));
    assert_eq!(
        m.global_search.rows.len(),
        3,
        "the other results are still wanted"
    );
}

#[test]
fn a_chat_which_no_page_has_brought_is_read_and_opened_at_the_message() {
    let peer = PeerId(900_001);
    let mut m = unopened_result(peer);
    m.open_found((peer, MessageId(35)));
    assert_eq!(m.global_search.awaits(), Some(peer));
    let ticket = chat_asked(&mut m, peer);
    let result = Ok((vec![fixture::contact_dialog(peer)], vec![]));
    m.ingest(SCOPE, Event::FolderChats { ticket, result });
    assert_eq!(m.primary, Some(peer));
    assert_eq!(sought(&m), Some(35));
    assert_eq!(m.global_search.awaits(), None);
}

fn listed(m: &Model, peer: PeerId) -> bool {
    m.filtered_position(m.indices[&peer]).is_some()
}

/// Two rows with the same title would stand there otherwise.
#[test]
fn a_group_which_has_become_a_supergroup_leaves_the_list() {
    let peer = PeerId(GROUP);
    for (before, seen) in [(GroupInfo::Partial, true), (GroupInfo::Migrated, false)] {
        let mut m = model();
        let row = oblique_telegram::Dialog {
            peer,
            group: Some(before.into()),
            ..fixture::contact_dialog(peer)
        };
        let page = Event::Dialogs {
            archived: false,
            dialogs: vec![row],
            more: false,
        };
        m.ingest(SCOPE, page);
        assert_eq!(listed(&m, peer), seen);
        m.open(peer);
        let news = vec![(peer, GroupInfo::Migrated.into())];
        m.ingest(SCOPE, Event::Groups(news));
        // What was written there can still be read.
        assert!(!listed(&m, peer) && m.primary == Some(peer));
    }
}

#[test]
fn a_message_from_before_the_supergroup_opens_in_the_old_group() {
    let peer = PeerId(GROUP);
    let moved = || oblique_telegram::Dialog {
        peer,
        group: Some(GroupInfo::Migrated.into()),
        ..fixture::contact_dialog(peer)
    };
    let mut m = unopened_result(peer);
    m.open_found((peer, MessageId(35)));
    let ticket = chat_asked(&mut m, peer);
    let result = Ok((vec![moved()], vec![]));
    m.ingest(SCOPE, Event::FolderChats { ticket, result });
    assert_eq!((m.primary, sought(&m)), (Some(peer), Some(35)));
    assert!(!listed(&m, peer));
    // Without such a wish the old group is not even kept.
    let mut m = unopened_result(peer);
    m.open_found((peer, MessageId(35)));
    let ticket = chat_asked(&mut m, peer);
    m.open(PeerId(1));
    let result = Ok((vec![moved()], vec![]));
    m.ingest(SCOPE, Event::FolderChats { ticket, result });
    assert!(m.dialog(peer).is_none());
}

/// Soon after a return the list is on the screen, but only an answer of this
/// connection tells what can be read there.
#[test]
fn a_chat_which_is_not_described_yet_opens_at_the_message_as_soon_as_it_is() {
    let peer = PeerId(2);
    let returned = || {
        let mut m = results();
        m.hold();
        m.ingest(SCOPE, Event::Auth(Auth::Authorized));
        m.open_found((peer, MessageId(7)));
        assert_eq!((m.primary, sought(&m)), (Some(peer), None));
        assert!(m.notice.is_none() && m.global_search.opens());
        m
    };
    // The answer about this chat alone.
    let mut m = returned();
    let ticket = chat_asked(&mut m, peer);
    let row = m.dialog(peer).unwrap().clone();
    let result = Ok((vec![row.clone()], vec![]));
    m.ingest(SCOPE, Event::FolderChats { ticket, result });
    assert_eq!(sought(&m), Some(7));
    assert!(!m.global_search.opens());
    // Or a page of the list.
    let mut m = returned();
    m.told(peer);
    assert_eq!(sought(&m), Some(7));
    // The chat has been closed in the meantime.
    let mut m = returned();
    let ticket = chat_asked(&mut m, peer);
    m.primary = None;
    let result = Ok((vec![row], vec![]));
    m.ingest(SCOPE, Event::FolderChats { ticket, result });
    assert_eq!((m.primary, sought(&m)), (None, None));
    assert!(!m.global_search.opens());
}

#[test]
fn a_chat_which_cannot_be_described_now_is_told_once() {
    let mut m = results();
    m.hold();
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    m.open_found((PeerId(2), MessageId(7)));
    let ticket = chat_asked(&mut m, PeerId(2));
    let result = Err(Failure::FloodWait(30));
    m.ingest(SCOPE, Event::FolderChats { ticket, result });
    let notice = m.notice.clone().unwrap_or_default();
    assert!(notice.contains("Telegram просит подождать"));
    assert!(!m.global_search.opens());
}

#[test]
fn a_result_in_the_second_pane_leaves_the_first_one_where_it_is() {
    let mut m = results();
    m.split_fits = true;
    m.open(PeerId(1));
    m.split_pick = true;
    m.open(PeerId(2));
    m.open_found((PeerId(2), MessageId(7)));
    assert_eq!((m.primary, m.secondary), (Some(PeerId(1)), Some(PeerId(2))));
    assert!(!m.split_pick && m.timelines[&PeerId(2)].passive);
    assert_eq!(sought(&m), Some(7));
}

/// Nobody has told of the deletion before.
#[test]
fn a_result_which_turns_out_to_be_deleted_leaves_the_list() {
    let mut m = results();
    m.open_found((PeerId(2), MessageId(7)));
    let request = m.commands.iter().find_map(|command| match command {
        Command::SearchContext { request, .. } => Some(*request),
        _ => None,
    });
    let around = Event::Search {
        peer: PeerId(2),
        request: request.unwrap(),
        next: None,
        messages: vec![message(2, 8, "рядом")],
    };
    m.ingest(SCOPE, around);
    assert_eq!(keys(&m), [(1, 3), (CHANNEL, 3)]);
}

#[test]
fn a_found_chat_which_cannot_be_read_is_told_and_asked_for_only_by_a_person() {
    let answers = [
        (Ok((vec![], vec![])), "Чат недоступен"),
        (Err(Failure::FloodWait(30)), "Telegram просит подождать"),
        // There is no result of it which could be looked at.
        (Err(Failure::Timeout), "отвечает слишком медленно"),
    ];
    for (result, words) in answers {
        let mut m = unopened_result(PeerId(900_001));
        let before = m.primary;
        m.open_found((PeerId(900_001), MessageId(35)));
        let ticket = chat_asked(&mut m, PeerId(900_001));
        m.ingest(SCOPE, Event::FolderChats { ticket, result });
        assert_eq!((m.primary, m.global_search.awaits()), (before, None));
        assert!(m.notice.as_deref().unwrap_or_default().contains(words));
        m.request_folders_at(Instant::now());
        assert!(m.commands.is_empty());
        // Neither the refusal nor its pause stands in the way of a new choice.
        m.open_found((PeerId(900_001), MessageId(35)));
        let ticket = chat_asked(&mut m, PeerId(900_001));
        let result = Ok((vec![fixture::contact_dialog(PeerId(900_001))], vec![]));
        m.ingest(SCOPE, Event::FolderChats { ticket, result });
        assert_eq!(m.primary, Some(PeerId(900_001)));
    }
}

/// The chats of the list are read with the same requests.
#[test]
fn a_refused_result_does_not_hold_back_the_chats_of_the_list() {
    for error in [Failure::Timeout, Failure::FloodWait(30), Failure::Denied] {
        let mut m = unopened_result(PeerId(900_001));
        for _ in 0..3 {
            m.open_found((PeerId(900_001), MessageId(35)));
            let ticket = chat_asked(&mut m, PeerId(900_001));
            let result = Err(error);
            m.ingest(SCOPE, Event::FolderChats { ticket, result });
        }
        m.commands.clear();
        let news = [PeerId(5_000), PeerId(5_001)];
        for peer in news {
            m.ingest(SCOPE, Event::Message(message(peer.0, 1, "привет")));
        }
        let (_, mut asked) = chats_asked(&mut m, Instant::now()).expect("at once");
        asked.sort_unstable_by_key(|peer| peer.0);
        assert_eq!(asked, news, "{error:?}");
    }
}

#[test]
fn who_goes_on_somewhere_else_is_not_taken_away_from_there() {
    let steps: [fn(&mut Model); 2] = [
        |m| m.open(PeerId(3)),
        |m| m.update_composer(&Default::default(), PeerId(1), "при".into()),
    ];
    for step in steps {
        let mut m = unopened_result(PeerId(900_001));
        m.open_found((PeerId(900_001), MessageId(35)));
        step(&mut m);
        assert_eq!(m.global_search.awaits(), None);
    }
}

#[test]
fn another_folder_and_the_end_of_the_connection_close_the_search() {
    let mut m = results();
    m.select_folder(true);
    assert!(!m.global_search.is_open() && m.global_search.query.is_empty());
    let mut m = results();
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    assert!(!m.global_search.is_open() && m.global_search.rows.is_empty());
    // And right after the next one it can be used again.
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    let request = search(&mut m, "чай");
    answer(
        &mut m,
        request,
        vec![found(1, 3)],
        GlobalSearchEnd::Complete,
    );
    assert_eq!(keys(&m), [(1, 3)]);
}

/// The worker tells the end of the connection before its reason.
#[test]
fn a_session_which_has_ended_is_named_when_a_search_learns_it() {
    for error in [Failure::Revoked, Failure::ConflictingSession] {
        for inside in [false, true] {
            let mut m = model();
            let request = search(&mut m, "чай");
            m.ingest(SCOPE, Event::Auth(Auth::Offline));
            assert!(m.notice.is_none());
            let peer = PeerId(1);
            m.ingest(
                SCOPE,
                match inside {
                    false => Event::GlobalSearchFailed { request, error },
                    true => Event::SearchFailed {
                        peer,
                        request,
                        error,
                    },
                },
            );
            assert!(m.notice.is_some(), "{error:?} {inside}");
        }
    }
}

/// The list can still be on its way, or its first page has failed.
#[test]
fn a_result_asks_for_its_chat_also_without_the_list() {
    for failed in [false, true] {
        let mut m = Model::new(SCOPE);
        m.ingest(SCOPE, Event::Auth(Auth::Authorized));
        let request = search(&mut m, "чай");
        answer(
            &mut m,
            request,
            vec![found(2, 7)],
            GlobalSearchEnd::Complete,
        );
        if failed {
            let refused = Event::DialogsFailed {
                archived: false,
                error: Failure::Server,
            };
            m.ingest(SCOPE, refused);
        }
        let later = Instant::now() + Duration::from_secs(600);
        assert!(chats_asked(&mut m, later).is_none());
        m.open_found((PeerId(2), MessageId(7)));
        assert!(m.global_search.opens());
        assert!(chats_asked(&mut m, later).is_some(), "{failed}");
    }
}
