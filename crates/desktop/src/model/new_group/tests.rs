use super::*;
use crate::model::fixture;
use oblique_telegram::{
    AccountId, Contact, Event, GroupInfo, GroupKind, GroupRole, MessageId, Scope,
};

const SCOPE: Scope = Scope {
    account: AccountId(2),
    generation: 3,
};
const ANNA: PeerId = PeerId(900_001);
const NAMELESS: PeerId = PeerId(900_002);
const TITLE: &str = "Синтетический поход";

fn list(m: &mut Model, contacts: Vec<Contact>) {
    m.request_contacts();
    let Some(Command::Contacts { request }) = m.commands.pop() else {
        panic!("no contact request")
    };
    m.ingest(SCOPE, Event::Contacts { request, contacts });
}

/// The people are chosen and the name is typed, but nothing is pressed.
fn prepared() -> Model {
    let mut m = Model::new(SCOPE);
    fixture::load(&mut m, 20, 3);
    let contacts = fixture::contacts(&m);
    list(&mut m, contacts);
    m.new_group();
    m.new_group.toggle(NAMELESS, "");
    m.new_group.toggle(ANNA, "Анна Синтетическая");
    m.new_group.ask_name();
    m.new_group.title.push_str("  Синтетический поход \n");
    assert_eq!(m.new_group.step(), Step::Name);
    assert!(m.commands.is_empty());
    m
}

/// The one queued request and the worker's side of its permission.
fn pressed(m: &mut Model) -> (u64, std::sync::Weak<()>) {
    m.create_group();
    let commands = std::mem::take(&mut m.commands);
    let [
        Command::CreateGroup {
            request,
            ref ticket,
            ..
        },
    ] = commands[..]
    else {
        panic!("expected one request");
    };
    assert!(m.new_group.busy() && ticket.strong_count() == 1);
    (request, ticket.clone())
}

fn settle(m: &mut Model, request: u64, outcome: GroupCreation) {
    m.ingest(SCOPE, Event::GroupCreation { request, outcome });
}

fn created(request: u64) -> (PeerId, GroupCreation) {
    let outcome = fixture::group(request, TITLE, &[NAMELESS, ANNA]);
    let GroupCreation::Created(group) = &outcome else {
        unreachable!()
    };
    (group.dialog.peer, outcome)
}

/// The connection goes and comes back, and the contact list with it.
fn reconnect(m: &mut Model) {
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    let contacts = fixture::contacts(m);
    m.commands.clear();
    list(m, contacts);
}

fn chosen(m: &Model) -> Vec<PeerId> {
    m.new_group.chosen().iter().map(|p| p.peer).collect()
}

fn told(m: &Model, text: &str) -> bool {
    m.notice.as_deref().is_some_and(|n| n.contains(text))
}

#[test]
fn one_press_sends_exactly_the_shown_choice_once() {
    let mut m = prepared();
    m.create_group();
    m.create_group();
    m.create_group();
    assert_eq!(m.commands.len(), 1);
    let Some(Command::CreateGroup {
        request,
        scope,
        ref people,
        ref title,
        ref ticket,
    }) = m.commands.pop()
    else {
        panic!()
    };
    assert_eq!((scope, title.as_str()), (SCOPE, TITLE));
    assert_eq!(*people, [NAMELESS, ANNA]);
    assert_eq!(ticket.strong_count(), 1);
    // A running request keeps its people.
    m.new_group.toggle(PeerId(2), "Елена");
    m.new_group.toggle(ANNA, "");
    assert_eq!(chosen(&m), [NAMELESS, ANNA]);
    assert!(!m.group_back());
    m.cancel_group();
    assert!(m.new_group.busy());
    // Only its own answer settles it.
    settle(&mut m, request + 1, GroupCreation::Refused(Failure::Denied));
    settle(&mut m, request + 1, created(request + 1).1);
    assert!(m.new_group.busy() && ticket.strong_count() == 1);
    settle(&mut m, request, GroupCreation::Refused(Failure::Denied));
    assert!(!m.new_group.busy() && m.commands.is_empty());
}

#[test]
fn nothing_is_sent_without_people_or_a_name_or_before_the_button() {
    let mut m = prepared();
    m.group_back();
    m.create_group();
    m.new_group.toggle(NAMELESS, "");
    m.new_group.toggle(ANNA, "");
    m.new_group.ask_name();
    assert_eq!(m.new_group.step(), Step::People);
    m.create_group();
    assert!(m.commands.is_empty());

    for title in ["", " \t ", "\u{200b}"] {
        let mut m = prepared();
        *m.new_group.title = title.into();
        m.create_group();
        assert!(m.commands.is_empty() && !m.new_group.busy());
        assert_eq!(m.new_group.trouble(), Some(Trouble::NoName));
        assert!(m.new_group.take_focus(Focus::Title));
    }

    let mut m = prepared();
    m.auth = Auth::Offline;
    m.create_group();
    assert!(m.commands.is_empty());
}

#[test]
fn the_limit_is_explained_and_not_exceeded() {
    let mut m = prepared();
    for id in 0..MAX_GROUP_PEOPLE as i64 {
        m.new_group.toggle(PeerId(1_000 + id), "Имя");
    }
    assert_eq!(m.new_group.chosen().len(), MAX_GROUP_PEOPLE);
    assert_eq!(m.new_group.trouble(), Some(Trouble::Full));
    assert!(explain(Trouble::Full).contains("199"));
    // Someone has to leave first.
    m.new_group.toggle(ANNA, "");
    assert_eq!(m.new_group.trouble(), None);
    m.new_group.toggle(PeerId(5_000), "Имя");
    assert_eq!(m.new_group.trouble(), None);
    assert!(m.new_group.is_chosen(PeerId(5_000)));
}

#[test]
fn a_created_group_goes_below_the_pins_and_opens_once() {
    let mut m = prepared();
    m.dialogs[3].pinned = true;
    m.reorder();
    let pins: Vec<_> = m.dialogs.iter().take_while(|d| d.pinned).collect();
    let pins: Vec<_> = pins.iter().map(|d| d.peer).collect();
    assert!(!pins.is_empty());
    let (request, ticket) = pressed(&mut m);
    let (peer, outcome) = created(request);
    settle(&mut m, request, outcome);
    assert_eq!(ticket.strong_count(), 0);
    let top: Vec<_> = m.dialogs.iter().take(pins.len()).map(|d| d.peer).collect();
    assert_eq!((top, m.dialogs[pins.len()].peer), (pins.clone(), peer));
    for (index, dialog) in m.dialogs.iter().enumerate() {
        assert_eq!(m.indices[&dialog.peer], index);
    }
    assert_eq!(m.dialogs[m.filtered[pins.len()]].peer, peer);
    let row = m.dialog(peer).unwrap();
    assert!(matches!(row.group.as_deref(), Some(GroupInfo::Active(d))
            if d.kind == GroupKind::Group && d.role == Some(GroupRole::Owner)));
    // The draft is over, and the page opens the chat a single time.
    assert!(chosen(&m).is_empty() && m.new_group.title.is_empty());
    assert_eq!(m.new_group.step(), Step::Closed);
    assert_eq!(m.new_group.take_ready(), Some(peer));
    assert_eq!(m.new_group.take_ready(), None);
    assert!(m.open_contact(peer));
    assert_eq!(m.primary, Some(peer));
    // The same answer again, or one for another request, changes nothing.
    for id in [request, request + 1] {
        settle(&mut m, id, created(id).1);
    }
    assert_eq!(m.dialogs.len(), 21);
    assert!(m.new_group.take_ready().is_none() && !m.new_group.busy());
}

#[test]
fn a_row_that_is_already_listed_is_not_shown_twice() {
    let mut m = prepared();
    let (request, _) = pressed(&mut m);
    let (peer, outcome) = created(request);
    let GroupCreation::Created(group) = created(request).1 else {
        unreachable!()
    };
    let mut listed = group.dialog;
    listed.top_message = MessageId(99);
    m.insert_group(listed);
    settle(&mut m, request, outcome);
    assert_eq!(m.dialogs.iter().filter(|d| d.peer == peer).count(), 1);
    // The row that has already received live updates wins.
    assert_eq!(m.dialog(peer).unwrap().top_message, MessageId(99));
    assert_eq!(m.new_group.take_ready(), Some(peer));
}

#[test]
fn a_timer_of_the_new_row_is_watched() {
    let mut m = prepared();
    m.clock.set(1_900_000_000, std::time::Instant::now());
    let (request, _) = pressed(&mut m);
    let GroupCreation::Created(group) = created(request).1 else {
        unreachable!()
    };
    let mut row = group.dialog;
    row.head.expires = Some(1_900_000_060);
    assert_eq!(m.expire(), None);
    m.insert_group(row);
    assert!(m.expire().is_some());
}

#[test]
fn a_full_list_does_not_deny_that_the_group_exists() {
    let mut m = prepared();
    let (request, _) = pressed(&mut m);
    let spare = m.dialogs[0].clone();
    m.dialogs.resize(MAX_DIALOGS, spare);
    let (peer, outcome) = created(request);
    settle(&mut m, request, outcome);
    assert!(m.dialog(peer).is_none() && m.new_group.take_ready().is_none());
    assert!(told(&m, "Группа создана") && !m.error);
}

#[test]
fn people_who_were_not_added_are_reported_by_name_until_closed() {
    let mut m = prepared();
    let (request, _) = pressed(&mut m);
    let (peer, mut outcome) = created(request);
    let GroupCreation::Created(group) = &mut outcome else {
        unreachable!()
    };
    group.missing.push(NotAdded {
        peer: ANNA,
        premium: true,
    });
    settle(&mut m, request, outcome);
    let report = m.new_group.report().unwrap();
    assert_eq!(report.group, peer);
    let people: Vec<_> = report
        .people
        .iter()
        .map(|(name, person)| (name.as_str(), person.premium))
        .collect();
    assert_eq!(people, [("", false), ("Анна Синтетическая", true)]);
    // Nobody is invited in any other way.
    assert!(m.commands.is_empty());
    m.new_group.leave();
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    assert!(m.new_group.report().is_some());
    m.new_group.close_report();
    assert!(m.new_group.report().is_none());
}

#[test]
fn a_refusal_keeps_the_choice_for_another_explicit_press() {
    for error in [Failure::Denied, Failure::FloodWait(30), Failure::Busy] {
        let mut m = prepared();
        let (request, ticket) = pressed(&mut m);
        settle(&mut m, request, GroupCreation::Refused(error));
        assert_eq!(ticket.strong_count(), 0);
        assert_eq!(m.new_group.step(), Step::Name);
        assert_eq!(m.new_group.trouble(), Some(Trouble::Refused(error)));
        assert!(m.new_group.take_focus(Focus::Create));
        assert_eq!(chosen(&m), [NAMELESS, ANNA]);
        assert!(m.new_group.title.contains(TITLE));
        assert!(m.commands.is_empty() && !m.new_group.unsure());
        let (again, _) = pressed(&mut m);
        assert_ne!(again, request);
    }
}

#[test]
fn people_who_cannot_be_addressed_are_marked() {
    let mut m = prepared();
    let (request, _) = pressed(&mut m);
    settle(&mut m, request, GroupCreation::Unreachable(vec![ANNA]));
    assert_eq!(m.new_group.trouble(), Some(Trouble::Unreachable));
    let marked = |m: &Model| -> Vec<_> {
        let people = m.new_group.chosen().iter();
        people.map(|p| p.unreachable).collect()
    };
    assert_eq!(marked(&m), [false, true]);
    // The next press starts with a clean slate.
    pressed(&mut m);
    assert_eq!(marked(&m), [false, false]);
}

#[test]
fn an_unknown_result_offers_the_chat_list_and_no_repeat() {
    let mut m = prepared();
    let (request, _) = pressed(&mut m);
    settle(&mut m, request, GroupCreation::Unknown);
    assert_eq!(m.new_group.step(), Step::Unknown);
    m.create_group();
    assert!(m.commands.is_empty());
    // Back leads out of the page, not to the button.
    assert!(!m.group_back());
    m.new_group.leave();
    m.new_group();
    assert_eq!(m.new_group.step(), Step::People);
    assert!(m.new_group.unsure());
    assert_eq!(chosen(&m), [NAMELESS, ANNA]);
    // A later group settles the question for this draft.
    m.new_group.ask_name();
    let (request, _) = pressed(&mut m);
    settle(&mut m, request, created(request).1);
    assert!(!m.new_group.unsure());
}

#[test]
fn a_lost_connection_is_unknown_and_revokes_the_permission() {
    let mut m = prepared();
    let (request, ticket) = pressed(&mut m);
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    assert_eq!(ticket.strong_count(), 0);
    assert!(told(&m, UNCERTAIN) && m.error && m.new_group.unsure());
    // The same loss brings more messages. None of them hides the advice.
    settle(&mut m, request, GroupCreation::Unknown);
    m.ingest(SCOPE, Event::Failed(Failure::Offline));
    assert!(told(&m, UNCERTAIN));
    let archived = false;
    let error = Failure::Offline;
    m.ingest(SCOPE, Event::DialogsFailed { archived, error });
    assert!(told(&m, UNCERTAIN));
    m.fail("Соединение закрыто.");
    assert!(told(&m, UNCERTAIN) && told(&m, "Соединение закрыто."));
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    assert!(!m.new_group.busy());
    let sent = |c: &Command| matches!(c, Command::CreateGroup { .. });
    assert!(!m.commands.iter().any(sent));
    // The draft waits for the same account behind a warning.
    let contacts = fixture::contacts(&m);
    m.commands.clear();
    list(&mut m, contacts);
    m.new_group();
    assert!(m.new_group.unsure() && m.new_group.is_chosen(ANNA));
}

#[test]
fn a_request_that_never_left_is_not_called_unknown() {
    for error in [Failure::Offline, Failure::Stale] {
        let mut m = prepared();
        let (request, _) = pressed(&mut m);
        m.ingest(SCOPE, Event::Auth(Auth::Offline));
        settle(&mut m, request + 1, GroupCreation::Refused(error));
        assert!(m.new_group.unsure());
        settle(&mut m, request, GroupCreation::Refused(error));
        assert!(!m.new_group.unsure());
        assert!(told(&m, "Группа не создана") && !told(&m, UNCERTAIN));
    }
}

#[test]
fn a_later_attempt_does_not_settle_an_earlier_unknown_one() {
    // The first attempt is unknown on its own page or by a lost connection.
    for lost_first in [false, true] {
        let mut m = prepared();
        let (first, _) = pressed(&mut m);
        if lost_first {
            reconnect(&mut m);
        } else {
            settle(&mut m, first, GroupCreation::Unknown);
            m.new_group.seen();
            m.leave_group();
            assert_eq!(m.notice, None);
        }
        m.new_group();
        m.new_group.ask_name();
        let (second, _) = pressed(&mut m);
        m.ingest(SCOPE, Event::Auth(Auth::Offline));
        settle(&mut m, second, GroupCreation::Refused(Failure::Offline));
        assert!(m.new_group.unsure());
        assert!(told(&m, NOT_CREATED) && told(&m, UNCERTAIN), "{lost_first}");
    }
    // A plain refusal by Telegram, after the page has been left.
    let mut m = prepared();
    pressed(&mut m);
    reconnect(&mut m);
    m.new_group();
    m.new_group.ask_name();
    let (second, _) = pressed(&mut m);
    m.leave_group();
    settle(&mut m, second, GroupCreation::Refused(Failure::Denied));
    assert!(m.new_group.unsure());
    assert!(told(&m, "Telegram отклонил запрос") && told(&m, UNCERTAIN));
}

#[test]
fn a_confirmed_group_takes_the_old_warnings_back() {
    let forward = crate::chats::forward::UNCERTAIN;
    for other in ["", forward] {
        let mut m = prepared();
        m.notice = (!other.is_empty()).then(|| other.into());
        pressed(&mut m);
        reconnect(&mut m);
        assert!(told(&m, UNCERTAIN) && m.error);
        m.new_group();
        m.new_group.ask_name();
        let (request, _) = pressed(&mut m);
        // Pressing the button alone settles nothing.
        assert!(told(&m, UNCERTAIN));
        settle(&mut m, request, created(request).1);
        assert_eq!(m.notice.as_deref().unwrap_or_default(), other);
        assert_eq!(m.error, !other.is_empty());
    }
    // An old refusal goes with its whole explanation at the next press.
    let mut m = prepared();
    let (request, _) = pressed(&mut m);
    m.leave_group();
    settle(&mut m, request, GroupCreation::Refused(Failure::Denied));
    assert!(told(&m, "временно ограничен"));
    m.new_group();
    m.new_group.ask_name();
    pressed(&mut m);
    assert_eq!((m.notice.as_deref(), m.error), (None, false));
    // Somebody else's message only loses the outdated sentence.
    m.notice = Some(format!("Сбой. {CREATED} {forward}"));
    m.end_news(&NEWS[1..]);
    assert_eq!(m.notice, Some(format!("Сбой. {forward}")));
}

#[test]
fn news_about_a_group_and_a_forward_keep_each_other() {
    let forward = crate::chats::forward::UNCERTAIN;
    let mut m = prepared();
    pressed(&mut m);
    m.notice = Some(forward.into());
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    m.ingest(SCOPE, Event::Failed(Failure::Offline));
    assert!(told(&m, forward) && told(&m, UNCERTAIN) && m.error);
    m.ingest(SCOPE, Event::HistoryReset { peer: None });
    assert!(told(&m, forward) && told(&m, UNCERTAIN));

    for (outcome, text) in [
        (created(1).1, CREATED),
        (GroupCreation::Unknown, UNCERTAIN),
        (GroupCreation::Refused(Failure::Denied), NOT_CREATED),
    ] {
        let mut m = prepared();
        let (request, _) = pressed(&mut m);
        m.leave_group();
        m.warn(forward);
        settle(&mut m, request, outcome);
        assert!(told(&m, forward) && told(&m, text), "{text}");
        // The advice about the forward is still a warning.
        assert!(m.error);
    }
}

#[test]
fn an_answer_that_nobody_has_seen_survives_the_loss_of_the_connection() {
    let outcomes = |request| {
        [
            (created(request).1, CREATED),
            (GroupCreation::Unknown, UNCERTAIN),
            (GroupCreation::Refused(Failure::Denied), NOT_CREATED),
        ]
    };
    for case in 0..3 {
        let mut m = prepared();
        let (request, _) = pressed(&mut m);
        let (outcome, text) = outcomes(request).into_iter().nth(case).unwrap();
        settle(&mut m, request, outcome);
        assert!(!told(&m, text));
        m.ingest(SCOPE, Event::Auth(Auth::Offline));
        m.ingest(SCOPE, Event::Failed(Failure::Offline));
        assert!(told(&m, text), "{text}");
        // Another page can open in the same frame as well.
        let mut m = prepared();
        let (request, _) = pressed(&mut m);
        let (outcome, text) = outcomes(request).into_iter().nth(case).unwrap();
        settle(&mut m, request, outcome);
        m.leave_group();
        assert!(told(&m, text), "{text}");
        // Once is enough.
        m.notice = None;
        m.leave_group();
        assert_eq!(m.notice, None);
    }
}

#[test]
fn a_revoked_permission_leaves_the_answer_in_its_place() {
    for created_anyway in [false, true] {
        let mut m = prepared();
        let (request, ticket) = pressed(&mut m);
        m.revoke_group();
        assert_eq!(ticket.strong_count(), 0);
        assert!(m.new_group.busy() && m.notice.is_none());
        m.fail(WAIT);
        if created_anyway {
            // It had left before.
            settle(&mut m, request, created(request).1);
            assert!(m.new_group.take_ready().is_some());
        } else {
            settle(&mut m, request, GroupCreation::Refused(Failure::Stale));
            let trouble = m.new_group.trouble().unwrap();
            assert!(explain(trouble).contains("отменён до отправки"));
            assert_eq!(chosen(&m), [NAMELESS, ANNA]);
        }
        // Nothing has to be waited for any more.
        assert_eq!(m.notice, None);
    }
}

#[test]
fn a_replaced_model_hands_over_every_result_without_a_name() {
    let advice = |prepare: &dyn Fn(&mut Model)| {
        let mut m = prepared();
        prepare(&mut m);
        let advice = m.last_advice();
        assert!(chosen(&m).is_empty() && m.new_group.title.is_empty());
        assert!(m.new_group.report().is_none() && !m.new_group.busy());
        if let Some(advice) = &advice {
            assert!(!advice.contains("Анна") && !advice.contains(TITLE));
        }
        advice
    };
    let answered = |outcome: fn(u64) -> GroupCreation| {
        move |m: &mut Model| {
            let (request, _) = pressed(m);
            settle(m, request, outcome(request));
        }
    };
    let whole = |request| {
        let GroupCreation::Created(mut group) = created(request).1 else {
            unreachable!()
        };
        group.missing.clear();
        GroupCreation::Created(group)
    };
    assert_eq!(advice(&|_| ()), None);
    let running = advice(&|m| drop(pressed(m)));
    assert_eq!(running.as_deref(), Some(UNCERTAIN));
    assert_eq!(advice(&answered(whole)).as_deref(), Some(CREATED));
    let unknown = advice(&answered(|_| GroupCreation::Unknown));
    assert_eq!(unknown.as_deref(), Some(UNCERTAIN));
    let refused = advice(&answered(|_| GroupCreation::Refused(Failure::Denied)));
    assert_eq!(refused.as_deref(), Some(NOT_CREATED));
    let partly = advice(&|m| {
        answered(|request| created(request).1)(m);
        m.new_group.take_ready();
    });
    assert_eq!(partly.as_deref(), Some(PARTLY));
    // The explanation has been read and the notice closed, but the question
    // is still open.
    let read = advice(&|m| {
        answered(|_| GroupCreation::Unknown)(m);
        m.new_group.seen();
        m.leave_group();
        m.notice = None;
    });
    assert_eq!(read.as_deref(), Some(UNCERTAIN));
    // The answer comes while the profile is still being saved.
    let late = advice(&|m| {
        let (request, _) = pressed(m);
        m.drop_group();
        settle(m, request, whole(request));
    });
    assert_eq!(late.as_deref(), Some(CREATED));
    // Shown again, only the good news is not a warning.
    for (advice, error) in [(CREATED, false), (UNCERTAIN, true), (PARTLY, false)] {
        let mut m = Model::new(SCOPE);
        m.recall_advice(advice.into());
        assert_eq!((m.notice.as_deref(), m.error), (Some(advice), error));
    }
}

#[test]
fn a_second_group_keeps_the_unread_list_of_the_first() {
    let mut m = prepared();
    let (first, _) = pressed(&mut m);
    m.leave_group();
    settle(&mut m, first, created(first).1);
    let mut groups = vec![created(first).0];
    m.new_group();
    m.new_group.toggle(NAMELESS, "");
    m.new_group.toggle(ANNA, "Анна Синтетическая");
    m.new_group.ask_name();
    m.new_group.title.push_str("Второй");
    let (second, _) = pressed(&mut m);
    settle(&mut m, second, created(second).1);
    groups.push(created(second).0);
    for group in groups {
        assert_eq!(m.new_group.report().unwrap().group, group);
        m.new_group.close_report();
    }
    assert!(m.new_group.report().is_none());
}

#[test]
fn lock_sign_out_and_another_session_leave_nothing() {
    for case in 0..5 {
        let mut m = prepared();
        let (request, ticket) = pressed(&mut m);
        match case {
            0 => m.drop_group(),
            1 => m.ingest(SCOPE, Event::Auth(Auth::RestoreRejected)),
            2 => m.ingest(SCOPE, Event::Auth(Auth::Login)),
            3 => {
                m.ingest(SCOPE, Event::Auth(Auth::Offline));
                m.ingest(SCOPE, Event::Auth(Auth::Login));
            }
            _ => {
                m = Model::new(Scope {
                    generation: 4,
                    ..SCOPE
                });
            }
        }
        assert_eq!(ticket.strong_count(), 0, "{case}");
        assert!(chosen(&m).is_empty() && m.new_group.title.is_empty());
        assert!(!m.new_group.busy() && m.new_group.report().is_none());
        // Its answer comes too late to open anything.
        let before = m.primary;
        settle(&mut m, request, created(request).1);
        assert!(m.new_group.take_ready().is_none(), "{case}");
        assert!(m.new_group.report().is_none() && m.primary == before);
    }
}

#[test]
fn a_group_created_after_leaving_the_page_does_not_open_itself() {
    let mut m = prepared();
    let (request, ticket) = pressed(&mut m);
    m.new_group.leave();
    // Leaving is not a cancellation: the request may have been sent.
    assert_eq!(ticket.strong_count(), 1);
    let (peer, outcome) = created(request);
    settle(&mut m, request, outcome);
    assert!(m.new_group.take_ready().is_none() && m.dialog(peer).is_some());
    assert!(told(&m, "Группа создана") && !m.error);
    assert!(m.new_group.report().is_some());

    for (outcome, text) in [
        (GroupCreation::Unknown, UNCERTAIN),
        (GroupCreation::Refused(Failure::Denied), "Группа не создана"),
    ] {
        let mut m = prepared();
        let (request, _) = pressed(&mut m);
        m.new_group.leave();
        settle(&mut m, request, outcome);
        assert!(told(&m, text) && m.error);
        assert_eq!(m.new_group.step(), Step::Closed);
    }
    // Whoever comes back sees the running request and gets the group opened.
    let mut m = prepared();
    let (request, _) = pressed(&mut m);
    m.new_group.leave();
    m.new_group();
    assert_eq!(m.new_group.step(), Step::Name);
    settle(&mut m, request, created(request).1);
    assert!(m.new_group.take_ready().is_some());
}

#[test]
fn a_refreshed_list_takes_people_away_visibly() {
    let mut m = prepared();
    let person = |peer, name: &str| Contact {
        peer,
        name: name.into(),
    };
    list(&mut m, vec![person(ANNA, "Анна Новая")]);
    assert_eq!(chosen(&m), [ANNA]);
    assert_eq!(*m.new_group.chosen()[0].name, "Анна Новая");
    assert_eq!(m.new_group.gone(), 1);
    // This press was aimed at the choice from before the refresh.
    m.create_group();
    assert!(m.commands.is_empty() && !m.new_group.busy());
    m.new_group.seen();
    let (request, _) = pressed(&mut m);
    // The people of a running request stay, and are compared after a refusal.
    list(&mut m, vec![person(PeerId(2), "Елена")]);
    assert_eq!(chosen(&m), [ANNA]);
    settle(&mut m, request, GroupCreation::Refused(Failure::Denied));
    assert!(chosen(&m).is_empty() && m.new_group.gone() == 1);
    m.new_group.seen();
    m.create_group();
    assert!(m.commands.is_empty());
}

#[test]
fn back_keeps_the_draft_and_cancel_drops_it() {
    let mut m = prepared();
    assert!(m.group_back());
    assert_eq!(m.new_group.step(), Step::People);
    assert!(m.group_back());
    assert_eq!(m.new_group.step(), Step::Closed);
    assert!(!m.group_back());
    m.new_group();
    assert_eq!(chosen(&m), [NAMELESS, ANNA]);
    m.new_group.ask_name();
    assert!(m.new_group.title.contains(TITLE));
    m.cancel_group();
    assert_eq!(m.new_group.step(), Step::Closed);
    assert!(chosen(&m).is_empty() && m.new_group.title.is_empty());
    assert!(m.new_group.take_focus(Focus::Open));
}

#[test]
fn debug_output_names_nobody() {
    let mut m = prepared();
    pressed(&mut m);
    let shown = format!("{:?}", m.new_group);
    assert_eq!(
        shown,
        "NewGroup { step: Name, chosen: 2, sending: true, trouble: None, .. }"
    );
}
