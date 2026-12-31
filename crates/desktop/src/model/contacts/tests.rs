use super::*;
use crate::model::{DialogPage, fixture};
use oblique_telegram::{AccountId, Event, contact_projection::MAX_CONTACTS};

const SCOPE: Scope = Scope {
    account: AccountId(2),
    generation: 3,
};

fn model() -> Model {
    let mut m = Model::new(SCOPE);
    fixture::load(&mut m, 40, 3);
    m
}

fn contact(id: i64, name: &str) -> Contact {
    Contact {
        peer: PeerId(id),
        name: name.into(),
    }
}

/// The one queued request.
fn asked(m: &mut Model) -> u64 {
    let commands = std::mem::take(&mut m.commands);
    let [Command::Contacts { request }] = commands[..] else {
        panic!("expected one contact request");
    };
    request
}

fn answer(m: &mut Model, request: u64, contacts: Vec<Contact>) {
    m.ingest(SCOPE, Event::Contacts { request, contacts });
}

fn names(m: &mut Model) -> Vec<Option<String>> {
    (0..m.contacts.matching())
        .map(|i| m.contacts.row(i).unwrap().name().map(str::to_owned))
        .collect()
}

#[test]
fn the_page_asks_once_and_shows_the_whole_sorted_reply() {
    let mut m = model();
    m.open_contacts();
    m.open_contacts();
    m.request_contacts();
    let request = asked(&mut m);
    assert_eq!(m.contacts.state(), State::Loading);
    // More than two of the core's pages.
    let mut rows: Vec<_> = (0..1_100)
        .map(|i| contact(10_000 - i, &format!("Контакт {i:04}")))
        .collect();
    rows.push(contact(5, "Анна"));
    rows.push(contact(6, ""));
    answer(&mut m, request, rows);
    assert_eq!(m.contacts.state(), State::Ready);
    let names = names(&mut m);
    assert_eq!(names.len(), 1_102);
    assert_eq!(names[0].as_deref(), Some("Анна"));
    assert_eq!(names[1].as_deref(), Some("Контакт 0000"));
    assert_eq!(names[1_101], None);
    m.open_contacts();
    assert!(m.commands.is_empty());
}

#[test]
fn an_empty_answer_differs_from_a_refusal_and_only_the_user_retries() {
    let mut m = model();
    m.open_contacts();
    let request = asked(&mut m);
    let error = Failure::FloodWait(9);
    m.ingest(SCOPE, Event::ContactsFailed { request, error });
    assert_eq!(m.contacts.state(), State::Failed(error));
    m.open_contacts();
    assert!(m.commands.is_empty());

    m.request_contacts();
    let request = asked(&mut m);
    answer(&mut m, request, vec![]);
    assert_eq!(m.contacts.state(), State::Ready);
    assert_eq!(m.contacts.total(), 0);
}

#[test]
fn late_replies_never_reach_a_newer_request_or_another_account() {
    let mut m = model();
    m.open_contacts();
    let first = asked(&mut m);
    // The connection drops and returns within the same model.
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    assert_eq!(m.contacts.state(), State::Idle);
    m.open_contacts();
    assert!(m.commands.is_empty(), "nothing is asked without a session");
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    m.commands.clear();
    m.open_contacts();
    let second = asked(&mut m);
    assert!(second > first);
    answer(&mut m, first, vec![contact(5, "Старый")]);
    m.ingest(
        SCOPE,
        Event::ContactsFailed {
            request: first,
            error: Failure::Denied,
        },
    );
    assert_eq!(m.contacts.state(), State::Loading);
    let other = Scope {
        generation: 4,
        ..SCOPE
    };
    m.ingest(
        other,
        Event::Contacts {
            request: second,
            contacts: vec![contact(5, "Чужой")],
        },
    );
    assert_eq!(m.contacts.state(), State::Loading);
    answer(&mut m, second, vec![contact(5, "Свой")]);
    assert_eq!(names(&mut m), [Some("Свой".to_owned())]);
    // A repeated reply changes nothing.
    answer(&mut m, second, vec![]);
    assert_eq!(m.contacts.total(), 1);
}

#[test]
fn losing_the_session_drops_names_search_and_errors() {
    let mut m = model();
    m.open_contacts();
    let request = asked(&mut m);
    answer(&mut m, request, vec![contact(5, "Анна")]);
    m.contacts.query.push_str("ан");
    assert_eq!(m.contacts.matching(), 1);
    m.ingest(SCOPE, Event::Auth(Auth::Login));
    assert_eq!(m.contacts.state(), State::Idle);
    assert_eq!(m.contacts.total(), 0);
    assert_eq!(m.contacts.matching(), 0);
    assert!(m.contacts.row(0).is_none());
    assert!(m.contacts.query.is_empty());
}

#[test]
fn a_failure_which_ends_the_connection_is_still_explained() {
    let mut m = model();
    m.open_contacts();
    let request = asked(&mut m);
    m.notice = None;
    // The worker reports the lost connection first.
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    let error = Failure::Timeout;
    m.ingest(SCOPE, Event::ContactsFailed { request, error });
    assert_eq!(m.notice, Some(crate::errors::network(error).to_owned()));
    assert_eq!(m.contacts.state(), State::Idle);
}

#[test]
fn an_oversized_reply_is_an_error_and_never_a_partial_list() {
    let mut m = model();
    m.open_contacts();
    let request = asked(&mut m);
    let rows = (0..=MAX_CONTACTS as i64)
        .map(|i| contact(i + 1, "Имя"))
        .collect();
    answer(&mut m, request, rows);
    assert_eq!(m.contacts.state(), State::Failed(Failure::Unsupported));
    assert_eq!(m.contacts.total(), 0);
}

#[test]
fn search_ignores_case_and_follows_a_refreshed_list() {
    let mut m = model();
    m.open_contacts();
    let request = asked(&mut m);
    answer(
        &mut m,
        request,
        vec![contact(5, "Анна Тест"), contact(6, "Борис"), contact(7, "")],
    );
    m.contacts.query.push_str("  ТЕСТ ");
    assert_eq!(names(&mut m), [Some("Анна Тест".to_owned())]);
    m.request_contacts();
    assert_eq!(m.contacts.matching(), 0);
    let request = asked(&mut m);
    answer(
        &mut m,
        request,
        vec![contact(6, "Борис"), contact(8, "Тестовый")],
    );
    assert_eq!(names(&mut m), [Some("Тестовый".to_owned())]);
    m.contacts.query.clear();
    assert_eq!(m.contacts.matching(), 2);
}

#[test]
fn a_loaded_contact_opens_at_once_in_its_own_folder() {
    let mut m = model();
    m.open(PeerId(1));
    m.commands.clear();
    m.split_pick = true;
    assert!(m.open_contact(PeerId(2)));
    assert_eq!((m.primary, m.secondary), (Some(PeerId(2)), None));

    // The fixture archives every seventeenth chat.
    assert!(m.open_contact(PeerId(17)));
    assert!(m.archived);
    assert_eq!(m.primary, Some(PeerId(17)));
    assert!(m.open_contact(PeerId(2)));
    assert!(!m.archived);
    let lookup = |c: &Command| matches!(c, Command::PeerDialog { .. });
    assert!(!m.commands.iter().any(lookup));
}

const FAR: PeerId = PeerId(900_001);
const EMPTY: PeerId = PeerId(900_002);

fn row(id: i64) -> Dialog {
    Dialog {
        peer: PeerId(id),
        title: format!("Чат {id}"),
        ..fixture::contact_dialog(FAR)
    }
}

fn page(m: &mut Model, archived: bool, ids: &[i64], more: bool) {
    let dialogs = ids
        .iter()
        .map(|&id| Dialog {
            archived,
            ..row(id)
        })
        .collect();
    m.ingest(
        SCOPE,
        Event::Dialogs {
            archived,
            dialogs,
            more,
        },
    );
}

/// An account whose main list has one page of three and more to load.
fn paged() -> Model {
    let mut m = Model::new(SCOPE);
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    page(&mut m, false, &[1, 2, 3], true);
    m.commands.clear();
    m
}

/// The one queued lookup of this person.
fn lookup(m: &mut Model, expected: PeerId) -> u64 {
    let commands = std::mem::take(&mut m.commands);
    let [Command::PeerDialog { request, peer }] = commands[..] else {
        panic!("expected one lookup");
    };
    assert_eq!(peer, expected);
    request
}

fn find(m: &mut Model, request: u64, dialog: Dialog) {
    m.ingest(SCOPE, Event::PeerDialog { request, dialog });
}

fn refuse(m: &mut Model, request: u64, error: Failure) {
    m.ingest(SCOPE, Event::PeerDialogFailed { request, error });
}

/// The peers of the current folder in the order of the list.
fn listed(m: &Model) -> Vec<i64> {
    // Every row must be reachable by its own index.
    for (i, dialog) in m.dialogs.iter().enumerate() {
        assert_eq!(m.indices[&dialog.peer], i);
    }
    assert_eq!(m.indices.len(), m.dialogs.len());
    m.filtered.iter().map(|&i| m.dialogs[i].peer.0).collect()
}

#[test]
fn an_unloaded_contact_is_requested_once_and_then_opens() {
    let mut m = paged();
    assert!(!m.open_contact(FAR));
    assert!(!m.open_contact(FAR));
    assert_eq!(m.contacts.opening(), Some(FAR));
    let request = lookup(&mut m, FAR);
    assert!(m.primary.is_none());
    find(&mut m, request, row(FAR.0));
    assert!(m.contacts.opening().is_none());
    // Only the page opens the chat, and only once.
    assert!(m.primary.is_none());
    assert_eq!(m.contacts.take_ready(), Some(FAR));
    assert_eq!(m.contacts.take_ready(), None);
    assert!(m.open_contact(FAR));
    assert_eq!(m.primary, Some(FAR));
    let [Command::History { peer: FAR, .. }] = m.commands[..] else {
        panic!("the chat must load its history");
    };
    // A repeated answer changes nothing.
    find(&mut m, request, row(FAR.0));
    assert_eq!(m.contacts.take_ready(), None);
    assert_eq!(listed(&m), [1, 2, 3, FAR.0]);
}

#[test]
fn a_contact_without_messages_opens_an_empty_chat_ready_for_the_first_one() {
    let mut m = paged();
    m.drafts_ready = true;
    m.open_contact(EMPTY);
    let request = lookup(&mut m, EMPTY);
    find(&mut m, request, fixture::contact_dialog(EMPTY));
    assert_eq!(m.contacts.take_ready(), Some(EMPTY));
    assert!(m.open_contact(EMPTY));
    fixture::history(&mut m, EMPTY, None, vec![]);
    let timeline = &m.timelines[&EMPTY];
    assert!(timeline.rows.is_empty() && timeline.end && !timeline.loading);
    m.commands.clear();
    m.drafts.insert(EMPTY.0, "Привет".into());
    m.request_send(EMPTY);
    assert!(matches!(
        &m.commands[..],
        [Command::Send { peer: EMPTY, text, .. }] if text == "Привет"
    ));
}

#[test]
fn an_archived_contact_opens_in_the_archive() {
    let mut m = paged();
    m.open_contact(FAR);
    let request = lookup(&mut m, FAR);
    let dialog = Dialog {
        archived: true,
        unread: 4,
        ..row(FAR.0)
    };
    find(&mut m, request, dialog);
    assert_eq!(listed(&m), [1, 2, 3]);
    assert!(m.open_contact(FAR));
    assert!(m.archived);
    assert_eq!((m.primary, listed(&m)), (Some(FAR), vec![FAR.0]));
    assert_eq!(m.dialog(FAR).unwrap().unread, 4);
    // The archive still asks for its own first page.
    assert!(matches!(
        m.commands[..],
        [Command::Dialogs { archived: true }, Command::History { .. }]
    ));
    page(&mut m, true, &[50, FAR.0, 51], false);
    assert_eq!(listed(&m), [50, FAR.0, 51]);
    m.select_folder(false);
    assert_eq!(listed(&m), [1, 2, 3]);
}

#[test]
fn later_pages_put_the_chat_in_its_place_without_a_gap_or_a_copy() {
    let mut m = paged();
    for peer in [FAR, EMPTY] {
        m.open_contact(peer);
        let request = lookup(&mut m, peer);
        let before = m.pages;
        find(&mut m, request, row(peer.0));
        assert_eq!(m.pages, before);
        m.contacts.take_ready();
    }
    m.open_contact(FAR);
    m.commands.clear();
    // Something happens to the chat before its page arrives.
    m.ingest(
        SCOPE,
        Event::DialogUnreadMark {
            peer: FAR,
            marked: Some(true),
        },
    );
    // Chats of the next page come before those opened out of order.
    m.request_dialogs();
    page(&mut m, false, &[4, 5], true);
    assert_eq!(listed(&m), [1, 2, 3, 4, 5, FAR.0, EMPTY.0]);
    assert_eq!(m.page(), DialogPage::More);
    // This page lists only the opened chat. It is progress, not a repeat.
    page(&mut m, false, &[FAR.0], true);
    assert_eq!(listed(&m), [1, 2, 3, 4, 5, FAR.0, EMPTY.0]);
    assert_eq!(m.page(), DialogPage::More);
    page(&mut m, false, &[6, 7], true);
    assert_eq!(listed(&m), [1, 2, 3, 4, 5, FAR.0, 6, 7, EMPTY.0]);
    // The live mark survives and the open chat stays the same one.
    assert_eq!(m.dialog(FAR).unwrap().unread_mark, Some(true));
    assert_eq!(m.primary, Some(FAR));
    page(&mut m, false, &[FAR.0, 7], true);
    assert_eq!(m.page(), DialogPage::Manual);
    page(&mut m, false, &[8], false);
    assert_eq!(listed(&m), [1, 2, 3, 4, 5, FAR.0, 6, 7, 8, EMPTY.0]);
    assert_eq!(m.page(), DialogPage::End);
}

#[test]
fn an_early_lookup_keeps_pins_filters_and_the_first_page() {
    let mut m = Model::new(SCOPE);
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    m.commands.clear();
    m.open_contact(FAR);
    let request = lookup(&mut m, FAR);
    find(&mut m, request, row(FAR.0));
    assert_eq!(m.page(), DialogPage::Loading);
    page(&mut m, false, &[1, 2], true);
    assert_eq!(listed(&m), [1, 2, FAR.0]);
    m.ingest(
        SCOPE,
        Event::DialogPinned {
            peer: FAR,
            pinned: true,
        },
    );
    page(&mut m, false, &[3], true);
    assert_eq!(listed(&m), [FAR.0, 1, 2, 3]);
    m.filter = format!("чат {}", FAR.0);
    m.edit_filter();
    assert_eq!(listed(&m), [FAR.0]);
    page(&mut m, false, &[4, FAR.0], true);
    assert_eq!(listed(&m), [FAR.0]);
    m.ingest(
        SCOPE,
        Event::Archived {
            peer: FAR,
            archived: true,
        },
    );
    assert!(listed(&m).is_empty());
}

#[test]
fn a_found_chat_with_a_known_date_goes_straight_to_its_place() {
    use oblique_telegram::folder_projection::{DialogMetadata, Kind};
    let facts = |dates: &[(i64, i32)]| {
        let fact = |&(peer, date): &(i64, i32)| DialogMetadata {
            peer: PeerId(peer),
            kind: Kind::Contact,
            has_unread_mention: Some(false),
            activity: Some((35, date)),
        };
        Event::FolderMetadata(dates.iter().map(fact).collect())
    };
    let mut m = paged();
    m.ingest(SCOPE, facts(&[(1, 900), (2, 800), (3, 700), (FAR.0, 750)]));
    m.ingest(SCOPE, facts(&[(EMPTY.0, 500), (4, 600), (5, 400)]));
    wait_behind(&mut m, FAR);
    wait_behind(&mut m, EMPTY);
    m.apply_dialog_order();
    assert_eq!(listed(&m), [1, 2, FAR.0, 3, EMPTY.0]);
    page(&mut m, false, &[4, 5], true);
    m.apply_dialog_order();
    assert_eq!(listed(&m), [1, 2, FAR.0, 3, 4, EMPTY.0, 5]);
}

#[test]
fn a_page_may_bring_the_chat_first_and_its_live_row_wins() {
    let mut m = paged();
    m.open_contact(FAR);
    let request = lookup(&mut m, FAR);
    page(&mut m, false, &[FAR.0, 4], true);
    m.ingest(
        SCOPE,
        Event::DialogUnreadMark {
            peer: FAR,
            marked: Some(true),
        },
    );
    // Even a refusal does not matter any more.
    let mut refused = paged();
    refused.open_contact(FAR);
    let other = lookup(&mut refused, FAR);
    page(&mut refused, false, &[FAR.0], true);
    refuse(&mut refused, other, Failure::Denied);
    assert_eq!(refused.contacts.take_ready(), Some(FAR));

    find(&mut m, request, row(FAR.0));
    assert_eq!(m.contacts.take_ready(), Some(FAR));
    assert_eq!(listed(&m), [1, 2, 3, FAR.0, 4]);
    assert_eq!(m.dialog(FAR).unwrap().unread_mark, Some(true));
}

#[test]
fn a_late_answer_never_overrides_another_choice() {
    // A loaded chat was opened instead.
    let mut m = paged();
    m.open_contact(FAR);
    let request = lookup(&mut m, FAR);
    assert!(m.open_contact(PeerId(2)));
    m.commands.clear();
    find(&mut m, request, row(FAR.0));
    assert_eq!(m.contacts.take_ready(), None);
    assert_eq!((m.primary, listed(&m)), (Some(PeerId(2)), vec![1, 2, 3]));

    // The page was left, even if the user has already come back.
    m.open_contact(FAR);
    let request = lookup(&mut m, FAR);
    m.contacts.leave();
    refuse(&mut m, request, Failure::Denied);
    assert_eq!(m.contacts.refused(), None);
    m.open_contact(FAR);
    let request = lookup(&mut m, FAR);
    find(&mut m, request, row(FAR.0));
    m.contacts.leave();
    assert_eq!(m.contacts.take_ready(), None);

    // Nor does the reason of a refusal wait for the next visit.
    m.open_contact(EMPTY);
    let request = lookup(&mut m, EMPTY);
    refuse(&mut m, request, Failure::Denied);
    assert!(m.contacts.refused().is_some());
    m.contacts.leave();
    assert_eq!(m.contacts.refused(), None);
}

#[test]
fn a_second_choice_which_a_page_has_listed_opens_without_a_request() {
    let mut m = paged();
    m.open_contact(FAR);
    let request = lookup(&mut m, FAR);
    m.open_contact(EMPTY);
    page(&mut m, false, &[EMPTY.0], true);
    find(&mut m, request, row(FAR.0));
    assert!(m.commands.is_empty());
    assert_eq!(m.contacts.take_ready(), Some(EMPTY));
}

/// The chat arrives and waits behind the loaded pages.
fn wait_behind(m: &mut Model, peer: PeerId) {
    assert!(!m.open_contact(peer));
    let request = lookup(m, peer);
    find(m, request, row(peer.0));
    assert_eq!(m.contacts.take_ready(), Some(peer));
}

fn pin(m: &mut Model, id: i64, pinned: bool) {
    let peer = PeerId(id);
    m.ingest(SCOPE, Event::DialogPinned { peer, pinned });
}

#[test]
fn a_page_never_renumbers_the_pins() {
    let mut m = paged();
    wait_behind(&mut m, FAR);
    for id in [3, FAR.0, 1] {
        pin(&mut m, id, true);
    }
    assert_eq!(listed(&m), [1, FAR.0, 3, 2]);
    page(&mut m, false, &[4, 5], true);
    assert_eq!(listed(&m), [1, FAR.0, 3, 2, 4, 5]);
    // This page was sent before the chat was pinned.
    page(&mut m, false, &[6, FAR.0, 7], true);
    assert_eq!(listed(&m), [1, FAR.0, 3, 2, 4, 5, 6, 7]);
    // It has been listed now and no longer waits behind the pages.
    pin(&mut m, FAR.0, false);
    page(&mut m, false, &[8], true);
    assert_eq!(listed(&m), [1, 3, FAR.0, 2, 4, 5, 6, 7, 8]);
}

#[test]
fn the_first_page_brings_the_order_of_the_pins() {
    let mut m = Model::new(SCOPE);
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    m.commands.clear();
    wait_behind(&mut m, FAR);
    pin(&mut m, FAR.0, true);
    let pinned = |id| Dialog {
        pinned: true,
        ..row(id)
    };
    let dialogs = vec![pinned(1), pinned(FAR.0), pinned(3), row(4)];
    m.ingest(
        SCOPE,
        Event::Dialogs {
            archived: false,
            dialogs,
            more: true,
        },
    );
    assert_eq!(listed(&m), [1, FAR.0, 3, 4]);
}

#[test]
fn the_view_does_not_follow_a_waiting_row_behind_the_next_page() {
    const STRIDE: f32 = 10.;
    let mut m = paged();
    wait_behind(&mut m, FAR);
    wait_behind(&mut m, EMPTY);
    assert_eq!(listed(&m), [1, 2, 3, FAR.0, EMPTY.0]);
    // The first visible row is the waiting one.
    m.capture_dialog_anchor(3. * STRIDE + 4., STRIDE);
    page(&mut m, false, &[4, 5], true);
    assert_eq!(listed(&m), [1, 2, 3, 4, 5, FAR.0, EMPTY.0]);
    assert_eq!(m.shifted_dialog_offset(STRIDE), None);

    // An ordinary row is still followed when a waiting one leaves its place
    // above it.
    pin(&mut m, FAR.0, true);
    pin(&mut m, FAR.0, false);
    assert_eq!(listed(&m)[..3], [FAR.0, 1, 2]);
    m.capture_dialog_anchor(2. * STRIDE + 4., STRIDE);
    page(&mut m, false, &[6], true);
    assert_eq!(listed(&m)[..3], [1, 2, 3]);
    assert_eq!(m.shifted_dialog_offset(STRIDE), Some(STRIDE + 4.));
}

#[test]
fn a_page_of_one_folder_leaves_the_waiting_rows_of_the_other() {
    let mut m = paged();
    wait_behind(&mut m, FAR);
    let archived = true;
    m.ingest(
        SCOPE,
        Event::Archived {
            peer: FAR,
            archived,
        },
    );
    // Sent before the chat was archived.
    page(&mut m, false, &[FAR.0, 4], true);
    assert_eq!(listed(&m), [1, 2, 3, 4]);
    m.select_folder(true);
    page(&mut m, true, &[50, FAR.0, 51], true);
    assert_eq!(listed(&m), [50, FAR.0, 51]);
}

#[test]
fn waiting_rows_count_towards_the_limit_of_the_list() {
    let mut m = paged();
    wait_behind(&mut m, FAR);
    let ids: Vec<_> = (4..=MAX_DIALOGS as i64 - 2).collect();
    page(&mut m, false, &ids, true);
    assert_eq!(
        (m.dialogs.len(), m.page()),
        (MAX_DIALOGS - 1, DialogPage::More)
    );
    // One place is left for two rows.
    let last = 200_000;
    page(&mut m, false, &[last, last + 1], true);
    assert_eq!((m.dialogs.len(), m.page()), (MAX_DIALOGS, DialogPage::End));
    assert!(listed(&m).ends_with(&[last, FAR.0]));
    // None is left for a found one, which must say so.
    m.open_contact(EMPTY);
    let request = lookup(&mut m, EMPTY);
    find(&mut m, request, row(EMPTY.0));
    let expected = Some((EMPTY, Failure::Unsupported));
    assert_eq!(m.contacts.refused(), expected);
    assert_eq!(m.dialogs.len(), MAX_DIALOGS);
}

/// The last page fills the list and also brings the order of waiting rows.
#[test]
fn a_full_list_still_takes_the_order_of_its_last_page() {
    let mut m = paged();
    wait_behind(&mut m, EMPTY);
    wait_behind(&mut m, FAR);
    let ids: Vec<_> = (4..=MAX_DIALOGS as i64 - 3).collect();
    page(&mut m, false, &ids, true);
    assert_eq!(m.dialogs.len(), MAX_DIALOGS - 1);
    assert!(listed(&m).ends_with(&[EMPTY.0, FAR.0]));
    let new = 200_000;
    page(&mut m, false, &[new, FAR.0, new + 1, EMPTY.0], true);
    assert_eq!((m.dialogs.len(), m.page()), (MAX_DIALOGS, DialogPage::End));
    assert!(listed(&m).ends_with(&[new, FAR.0, EMPTY.0]));
}

#[test]
fn the_latest_choice_waits_for_the_only_outstanding_request() {
    let mut m = paged();
    m.open_contact(FAR);
    let first = lookup(&mut m, FAR);
    m.open_contact(EMPTY);
    assert_eq!(m.contacts.opening(), Some(EMPTY));
    assert!(m.commands.is_empty());
    find(&mut m, first, row(FAR.0));
    assert_eq!(m.contacts.take_ready(), None);
    let second = lookup(&mut m, EMPTY);
    assert!(second > first);
    refuse(&mut m, first, Failure::Denied);
    assert_eq!(m.contacts.opening(), Some(EMPTY));
    find(&mut m, second, fixture::contact_dialog(EMPTY));
    assert_eq!(m.contacts.take_ready(), Some(EMPTY));
    assert_eq!(listed(&m), [1, 2, 3, EMPTY.0]);
}

#[test]
fn a_refusal_or_a_full_queue_waits_for_an_explicit_retry() {
    for error in [
        Failure::Busy,
        Failure::Stale,
        Failure::UnknownPeer,
        Failure::Unsupported,
        Failure::FloodWait(30),
    ] {
        let mut m = paged();
        m.open_contact(FAR);
        let request = lookup(&mut m, FAR);
        // The desktop answers a rejected submission the same way.
        let scope = Command::PeerDialog { request, peer: FAR }.failure_scope();
        m.ingest(SCOPE, scope.failed(error));
        assert_eq!(m.contacts.refused(), Some((FAR, error)));
        assert!(m.contacts.opening().is_none() && m.commands.is_empty());
        assert!(m.notice.is_none() && listed(&m) == [1, 2, 3]);
        m.open_contact(FAR);
        assert_eq!(m.contacts.refused(), None);
        assert!(lookup(&mut m, FAR) > request);
    }
}

#[test]
fn a_lookup_which_ends_the_connection_is_still_explained() {
    let mut m = paged();
    m.open_contact(FAR);
    let request = lookup(&mut m, FAR);
    m.notice = None;
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    refuse(&mut m, request, Failure::Timeout);
    let expected = crate::errors::network(Failure::Timeout);
    assert_eq!(m.notice, Some(expected));
    assert_eq!(m.contacts.refused(), None);
}

#[test]
fn an_answer_about_someone_else_is_refused() {
    let mut m = paged();
    m.open_contact(FAR);
    let request = lookup(&mut m, FAR);
    find(&mut m, request, row(EMPTY.0));
    let expected = Some((FAR, Failure::Unsupported));
    assert_eq!(m.contacts.refused(), expected);
    assert_eq!(listed(&m), [1, 2, 3]);
}

#[test]
fn another_account_or_connection_never_receives_the_chat() {
    let mut m = paged();
    m.open_contact(FAR);
    let request = lookup(&mut m, FAR);
    for other in [
        Scope {
            account: AccountId(9),
            ..SCOPE
        },
        Scope {
            generation: 4,
            ..SCOPE
        },
    ] {
        let dialog = row(FAR.0);
        m.ingest(other, Event::PeerDialog { request, dialog });
        assert_eq!(m.contacts.opening(), Some(FAR));
        assert_eq!(listed(&m), [1, 2, 3]);
    }

    // The same account reconnects before the old answer arrives.
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    assert!(m.contacts.opening().is_none());
    m.open_contact(FAR);
    assert!(m.commands.is_empty(), "nothing is asked without a session");
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    page(&mut m, false, &[1], true);
    m.commands.clear();
    find(&mut m, request, row(FAR.0));
    refuse(&mut m, request, Failure::Offline);
    assert_eq!(m.contacts.take_ready(), None);
    assert_eq!(m.contacts.refused(), None);
    assert_eq!(listed(&m), [1]);
    m.open_contact(FAR);
    let next = lookup(&mut m, FAR);
    assert!(next > request);
    find(&mut m, request, row(FAR.0));
    assert_eq!(m.contacts.opening(), Some(FAR));

    // Rows opened on the old connection leave no trace in the new list.
    find(&mut m, next, row(FAR.0));
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    assert_eq!(m.contacts.take_ready(), None);
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    page(&mut m, false, &[1, FAR.0, 2], true);
    // An ordinary row by now, which later pages do not move.
    page(&mut m, false, &[3], true);
    assert_eq!(listed(&m), [1, FAR.0, 2, 3]);

    // Neither does an old refusal.
    m.commands.clear();
    m.open_contact(EMPTY);
    let request = lookup(&mut m, EMPTY);
    refuse(&mut m, request, Failure::Denied);
    assert!(m.contacts.refused().is_some());
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    assert_eq!(m.contacts.refused(), None);
}
