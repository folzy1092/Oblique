use super::*;
use crate::model::fixture;
use oblique_telegram::{
    AccountId, Contact, Event, GroupAction, GroupCreation, GroupDetails, GroupInfo, GroupKind,
    GroupRole, Limits, Scope,
};
use std::sync::Weak;

const SCOPE: Scope = Scope {
    account: AccountId(2),
    generation: 3,
};
const ANNA: PeerId = PeerId(900_001);
const NAMELESS: PeerId = PeerId(900_002);
const ELENA: PeerId = PeerId(2);
const ORDINARY: PeerId = PeerId(-34);
const SUPER: PeerId = PeerId(-1_000_000_000_071);
const MISSED: Invited = Invited::Missed(InviteRefusal::Privacy);
const FORWARD: &str = crate::chats::forward::UNCERTAIN;

fn details(kind: GroupKind) -> GroupDetails {
    GroupDetails {
        kind,
        members: Some(12),
        role: Some(GroupRole::Member),
        protected: false,
        admin: Box::new([]),
        personal: None,
        defaults: None,
        community: false,
    }
}

fn set_group(m: &mut Model, group: PeerId, info: GroupInfo) {
    m.ingest(SCOPE, Event::Groups(vec![(group, info.into())]));
}

fn list(m: &mut Model, contacts: Vec<Contact>) {
    m.request_contacts();
    let Some(Command::Contacts { request }) = m.commands.pop() else {
        panic!("no contact request")
    };
    m.ingest(SCOPE, Event::Contacts { request, contacts });
}

/// A model with two groups and the contacts, nothing chosen.
fn ready() -> Model {
    let mut m = Model::new(SCOPE);
    fixture::load(&mut m, 20, 3);
    for (index, group, title, kind) in [
        (0, ORDINARY, "Поход", GroupKind::Group),
        (1, SUPER, "Клуб", GroupKind::Supergroup),
    ] {
        let mut dialog = fixture::contact_dialog(NAMELESS);
        dialog.peer = group;
        dialog.title = title.into();
        dialog.group = Some(GroupInfo::Active(details(kind)).into());
        m.dialogs.insert(index, dialog);
    }
    m.reorder();
    let contacts = fixture::contacts(&m);
    list(&mut m, contacts);
    m.notice = None;
    m.error = false;
    m
}

/// Three people are chosen and drawn on the last step. Nothing is pressed.
fn prepared(group: PeerId) -> Model {
    let mut m = ready();
    prepare(&mut m, group);
    m
}

fn prepare(m: &mut Model, group: PeerId) {
    m.invite_to(group);
    assert_eq!(m.invite.step(), Step::People);
    for (peer, name) in [(NAMELESS, ""), (ANNA, "Анна"), (ELENA, "Елена")] {
        if !m.invite.pick.is_chosen(peer) {
            m.invite.pick.toggle(peer, name);
        }
    }
    m.invite.ask_confirm();
    drawn(m);
    assert!(m.commands.is_empty());
}

fn drawn(m: &mut Model) {
    m.invite_target();
    m.invite.pick.seen();
}

struct Sent {
    request: u64,
    people: Vec<PeerId>,
    history: bool,
    ticket: Weak<()>,
}

/// The only command in the queue.
fn sent(m: &mut Model) -> Sent {
    let commands = std::mem::take(&mut m.commands);
    let [
        Command::InviteToGroup {
            request,
            scope: SCOPE,
            ref people,
            history,
            ref ticket,
            ..
        },
    ] = commands[..]
    else {
        panic!("expected one request");
    };
    let (people, ticket) = (people.clone(), ticket.clone());
    Sent {
        request,
        people,
        history,
        ticket,
    }
}

fn press(m: &mut Model) -> Sent {
    m.send_invites();
    sent(m)
}

fn answer(m: &mut Model, request: u64, outcome: GroupInvitation) {
    m.ingest(SCOPE, Event::GroupInvitation { request, outcome });
}

fn told(m: &mut Model, sent: &Sent, state: Invited) {
    let people = sent.people.iter().map(|&peer| (peer, state)).collect();
    answer(m, sent.request, GroupInvitation::Answered(people));
}

fn fates(m: &Model) -> Vec<Fate> {
    let report = m.invite.report().expect("no report");
    report.rows.iter().map(|row| row.fate).collect()
}

fn ticked(m: &Model) -> Vec<PeerId> {
    m.invite.pick.chosen().iter().map(|p| p.peer).collect()
}

fn shown(m: &Model, text: &str) -> bool {
    m.notice
        .as_deref()
        .is_some_and(|notice| notice.contains(text))
}

#[test]
fn an_ordinary_group_takes_one_person_after_another() {
    let mut m = prepared(ORDINARY);
    m.send_invites();
    m.send_invites();
    let first = sent(&mut m);
    assert_eq!((&first.people[..], first.history), (&[NAMELESS][..], true));
    assert_eq!(first.ticket.strong_count(), 1);
    // Another request's answer changes nothing.
    answer(&mut m, first.request + 1, GroupInvitation::Unknown);
    assert!(m.commands.is_empty());
    told(&mut m, &first, MISSED);
    let second = sent(&mut m);
    assert_eq!(second.people, [ANNA]);
    assert!(second.request > first.request);
    // One permission covers the series, and a repeated answer adds nothing.
    assert!(second.ticket.ptr_eq(&first.ticket));
    told(&mut m, &first, Invited::Added);
    assert!(m.commands.is_empty());
    told(&mut m, &second, Invited::Added);
    let third = sent(&mut m);
    assert_eq!(third.people, [ELENA]);
    assert!(m.invite.report().is_none());
    told(&mut m, &third, Invited::Unmentioned);
    assert!(m.commands.is_empty() && m.invite.running().is_none());
    assert_eq!(third.ticket.strong_count(), 0);
    let told = Fate::Told;
    let expected = [
        told(MISSED),
        told(Invited::Added),
        told(Invited::Unmentioned),
    ];
    assert_eq!(fates(&m), expected);
    assert_eq!(m.invite.report().unwrap().stop, None);
    // Everyone has been asked for, so nobody stays ticked.
    assert!(ticked(&m).is_empty() && m.invite.step() == Step::Done);
}

#[test]
fn a_supergroup_takes_portions_and_has_no_choice_about_history() {
    let mut m = prepared(SUPER);
    let all = press(&mut m);
    assert_eq!(all.people, [NAMELESS, ANNA, ELENA]);
    assert!(!all.history);
    told(&mut m, &all, Invited::Added);
    // Full success is one line, without a window and without names.
    assert!(m.invite.report().is_none() && !m.error);
    assert_eq!(m.notice.as_deref(), Some(ADDED));

    let mut m = ready();
    let people = 1000..1150;
    let contacts = people.clone().map(|id| Contact {
        peer: PeerId(id),
        name: format!("Имя {id}"),
    });
    list(&mut m, contacts.collect());
    m.invite_to(SUPER);
    for id in people {
        m.invite.pick.toggle(PeerId(id), "");
    }
    m.invite.ask_confirm();
    drawn(&mut m);
    let first = press(&mut m);
    assert_eq!(first.people.len(), 100);
    told(&mut m, &first, Invited::Added);
    let second = sent(&mut m);
    assert_eq!(second.people.len(), 50);
    assert!(second.people.iter().all(|p| !first.people.contains(p)));
}

#[test]
fn the_hidden_history_is_respected() {
    let mut m = prepared(ORDINARY);
    m.invite.hidden = true;
    let first = press(&mut m);
    assert!(!first.history);
    told(&mut m, &first, Invited::Added);
    assert!(!sent(&mut m).history);
}

#[test]
fn nothing_leaves_before_the_last_step_or_without_a_drawn_choice() {
    let mut m = ready();
    m.send_invites();
    m.invite_to(ORDINARY);
    m.invite.ask_confirm();
    assert_eq!(m.invite.step(), Step::People);
    m.invite.pick.toggle(ANNA, "Анна");
    drawn(&mut m);
    m.send_invites();
    m.invite.ask_confirm();
    assert!(m.invite_back());
    drawn(&mut m);
    m.send_invites();
    assert!(!m.invite_back() && m.commands.is_empty());

    // The title or the people have changed since the last drawn frame.
    let mut m = prepared(ORDINARY);
    let index = m.indices[&ORDINARY];
    m.dialogs[index].title = "Другая группа".into();
    m.send_invites();
    assert!(m.commands.is_empty());
    drawn(&mut m);
    assert_eq!(m.invite.title.as_str(), "Другая группа");
    let contacts = fixture::contacts(&m);
    let rest = contacts.into_iter().filter(|c| c.peer != ANNA).collect();
    list(&mut m, rest);
    assert_eq!(
        (m.invite.pick.gone(), ticked(&m)),
        (1, vec![NAMELESS, ELENA])
    );
    m.send_invites();
    assert!(m.commands.is_empty());
    drawn(&mut m);
    assert_eq!(press(&mut m).people, [NAMELESS]);

    for auth in [Auth::Offline, Auth::Password] {
        let mut m = prepared(ORDINARY);
        m.auth = auth;
        m.send_invites();
        assert!(m.commands.is_empty());
        assert_eq!(m.invite_label(ORDINARY), None);
    }
}

#[test]
fn the_button_and_the_steps_follow_the_known_rights() {
    let closed = Some(Limits {
        actions: Box::new([GroupAction::InviteUsers]),
        until_date: 0,
    });
    let mut forbidden = details(GroupKind::Group);
    forbidden.defaults = closed;
    let mut unknown = details(GroupKind::Group);
    unknown.role = None;
    for info in [
        GroupInfo::Active(forbidden),
        GroupInfo::Active(unknown),
        GroupInfo::Active(details(GroupKind::Broadcast)),
        GroupInfo::Left,
        GroupInfo::Migrated,
        GroupInfo::Partial,
        GroupInfo::Unavailable,
    ] {
        let mut m = prepared(ORDINARY);
        assert!(m.invite_label(ORDINARY).is_some());
        set_group(&mut m, ORDINARY, info);
        assert_eq!(m.invite_label(ORDINARY), None);
        m.send_invites();
        assert!(m.commands.is_empty() && m.invite.running().is_none());
        m.invite.leave();
        m.invite_to(ORDINARY);
        assert_eq!(m.invite.step(), Step::Closed);
    }
    // A chat with one person has no such button at all.
    assert_eq!(ready().invite_label(ELENA), None);
}

#[test]
fn stopping_ends_the_permission_and_keeps_the_rest_for_another_try() {
    // Stopped while the first request waits for its answer.
    let mut m = prepared(ORDINARY);
    let first = press(&mut m);
    m.invite.stop();
    assert_eq!(first.ticket.strong_count(), 0);
    assert!(m.invite.running().is_some());
    told(&mut m, &first, Invited::Added);
    assert!(m.commands.is_empty());
    let waiting = Fate::Waiting;
    assert_eq!(fates(&m), [Fate::Told(Invited::Added), waiting, waiting]);
    assert_eq!(m.invite.report().unwrap().stop, Some(Stop::User));
    assert_eq!(ticked(&m), [ANNA, ELENA]);

    // Stopped before it has left: the worker finds the ticket revoked.
    let mut m = prepared(ORDINARY);
    let first = press(&mut m);
    m.invite.stop();
    answer(
        &mut m,
        first.request,
        GroupInvitation::Refused(Failure::Stale),
    );
    assert_eq!(fates(&m), [waiting; 3]);
    assert_eq!(m.invite.report().unwrap().stop, Some(Stop::User));
    assert_eq!(ticked(&m).len(), 3);
}

#[test]
fn a_refusal_in_the_middle_stops_the_series_without_a_repeat() {
    for (outcome, stop, middle) in [
        (
            GroupInvitation::Refused(Failure::FloodWait(40)),
            Stop::Failed(Failure::FloodWait(40)),
            Fate::Refused,
        ),
        (
            GroupInvitation::Refused(Failure::Busy),
            Stop::Failed(Failure::Busy),
            Fate::Refused,
        ),
        (
            GroupInvitation::Refused(Failure::Stale),
            Stop::Failed(Failure::Stale),
            Fate::Refused,
        ),
        (
            GroupInvitation::Declined(InviteRefusal::Limited),
            Stop::Declined(InviteRefusal::Limited),
            Fate::Refused,
        ),
        (GroupInvitation::Unknown, Stop::NoAnswer, Fate::Asked),
        // An answer without the person it was about.
        (GroupInvitation::Answered(vec![]), Stop::User, Fate::Asked),
    ] {
        let mut m = prepared(ORDINARY);
        let first = press(&mut m);
        told(&mut m, &first, Invited::Added);
        let second = sent(&mut m);
        if stop == Stop::User {
            m.invite.stop();
        }
        answer(&mut m, second.request, outcome);
        assert!(m.commands.is_empty(), "{stop:?}");
        assert_eq!(second.ticket.strong_count(), 0);
        let first = Fate::Told(Invited::Added);
        assert_eq!(fates(&m), [first, middle, Fate::Waiting], "{stop:?}");
        assert_eq!(m.invite.report().unwrap().stop, Some(stop));
        // Whoever may be in the group already is not offered again.
        let rest = if middle == Fate::Asked {
            vec![ELENA]
        } else {
            vec![ANNA, ELENA]
        };
        assert_eq!(ticked(&m), rest, "{stop:?}");
        assert_eq!(m.invite.unsure(), middle == Fate::Asked);
    }
}

#[test]
fn only_an_answer_about_the_same_people_ends_the_doubt() {
    let mut m = prepared(ORDINARY);
    let first = press(&mut m);
    answer(&mut m, first.request, GroupInvitation::Unknown);
    m.close_invite_report();
    m.invite.leave();
    assert!(m.invite.unsure());
    // Another group has nothing to do with it.
    m.invite_to(SUPER);
    assert!(!m.invite.unsure());
    m.cancel_invite();

    // A second attempt is refused, a third one is lost and never left.
    prepare(&mut m, ORDINARY);
    let second = press(&mut m);
    let limited = GroupInvitation::Declined(InviteRefusal::Limited);
    answer(&mut m, second.request, limited);
    m.close_invite_report();
    assert!(m.invite.unsure());
    prepare(&mut m, ORDINARY);
    let third = press(&mut m);
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    answer(
        &mut m,
        third.request,
        GroupInvitation::Refused(Failure::Offline),
    );
    assert!(m.invite.unsure() && shown(&m, UNCERTAIN));
}

#[test]
fn a_confirmed_result_takes_the_old_warning_away() {
    let mut m = prepared(SUPER);
    let first = press(&mut m);
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    assert!(shown(&m, UNCERTAIN) && m.error);
    answer(&mut m, first.request, GroupInvitation::Unknown);
    m.close_invite_report();
    assert!(m.invite.unsure() && shown(&m, UNCERTAIN));

    let saved = m.notice.clone();
    let mut m = prepared(SUPER);
    m.notice = saved;
    m.error = true;
    m.invite.unsure = first.people.iter().map(|&peer| (SUPER, peer)).collect();
    let second = press(&mut m);
    told(&mut m, &second, Invited::Added);
    assert!(!m.invite.unsure() && !m.error);
    assert_eq!(m.notice.as_deref(), Some(ADDED));
}

#[test]
fn a_loss_revokes_the_permission_and_a_late_receipt_settles_the_result() {
    let ready = || {
        let mut m = prepared(SUPER);
        let sent = press(&mut m);
        m.ingest(SCOPE, Event::Auth(Auth::Offline));
        assert_eq!(sent.ticket.strong_count(), 0);
        assert!(m.invite.running().is_none() && shown(&m, UNCERTAIN));
        assert_eq!(fates(&m), [Fate::Asked; 3]);
        assert!(ticked(&m).is_empty());
        // The advice outlives the errors of the same loss.
        m.network_error(Failure::Offline);
        m.fail("Сбой.");
        assert!(shown(&m, UNCERTAIN));
        (m, sent)
    };
    let (mut m, sent) = ready();
    told(&mut m, &sent, Invited::Added);
    assert!(m.invite.report().is_none() && !shown(&m, UNCERTAIN));
    assert!(shown(&m, ADDED) && m.commands.is_empty());

    let (mut m, sent) = ready();
    told(&mut m, &sent, MISSED);
    assert_eq!(fates(&m), [Fate::Told(MISSED); 3]);
    assert!(!shown(&m, UNCERTAIN) && shown(&m, PARTIAL));

    let (mut m, sent) = ready();
    answer(
        &mut m,
        sent.request,
        GroupInvitation::Refused(Failure::Stale),
    );
    assert_eq!(fates(&m), [Fate::Refused; 3]);
    assert!(!shown(&m, UNCERTAIN) && !m.invite.unsure());

    let (mut m, sent) = ready();
    answer(
        &mut m,
        sent.request + 1,
        GroupInvitation::Refused(Failure::Stale),
    );
    answer(&mut m, sent.request, GroupInvitation::Unknown);
    assert_eq!(fates(&m), [Fate::Asked; 3]);
    assert!(shown(&m, UNCERTAIN));
    // The same account sees the names again after it reconnects.
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    assert!(
        m.invite.report().is_some()
            && m.commands
                .iter()
                .all(|c| { !matches!(c, Command::InviteToGroup { .. }) })
    );
}

#[test]
fn the_end_of_a_session_leaves_one_line_without_names() {
    for end in [Auth::Login, Auth::RestoreRejected] {
        let mut m = prepared(SUPER);
        let sent = press(&mut m);
        m.ingest(SCOPE, Event::Auth(end));
        assert_eq!(sent.ticket.strong_count(), 0);
        assert!(m.invite.report().is_none() && ticked(&m).is_empty());
        assert!(shown(&m, UNCERTAIN));
    }
    let mut m = prepared(SUPER);
    let first = press(&mut m);
    m.drop_invite();
    assert_eq!(first.ticket.strong_count(), 0);
    assert!(m.invite.report().is_none() && ticked(&m).is_empty());
    assert_eq!(m.notice.as_deref(), Some(UNCERTAIN));
    // Its receipt finds nobody any more, and invents nothing.
    told(&mut m, &first, Invited::Added);
    assert!(shown(&m, UNCERTAIN) && m.commands.is_empty());

    // A known, but unread result.
    let mut m = prepared(SUPER);
    let sent = press(&mut m);
    told(&mut m, &sent, MISSED);
    assert_eq!(m.last_advice().as_deref(), Some(PARTIAL));
    assert!(ready().last_advice().is_none());
    let mut draft = prepared(SUPER);
    draft.notice = Some("Сбой.".into());
    assert!(draft.last_advice().is_none() && ticked(&draft).is_empty());
}

#[test]
fn an_unread_report_waits_for_its_turn() {
    let mut m = prepared(SUPER);
    let first = press(&mut m);
    told(&mut m, &first, MISSED);
    prepare(&mut m, ORDINARY);
    let second = press(&mut m);
    answer(
        &mut m,
        second.request,
        GroupInvitation::Refused(Failure::Denied),
    );
    assert_eq!(fates(&m), [Fate::Told(MISSED); 3]);
    m.close_invite_report();
    let waiting = Fate::Waiting;
    assert_eq!(fates(&m), [Fate::Refused, waiting, waiting]);
    assert_eq!(m.new_group.take_returning(), Some(SUPER));
    m.close_invite_report();
    m.close_invite_report();
    assert!(m.invite.report().is_none());
}

#[test]
fn an_unread_error_about_another_action_stays() {
    let error = |m: &mut Model| {
        m.error = true;
        m.notice = Some(FORWARD.into());
    };
    let mut m = prepared(SUPER);
    let first = press(&mut m);
    error(&mut m);
    told(&mut m, &first, Invited::Added);
    assert!(shown(&m, FORWARD) && shown(&m, ADDED) && m.error);

    let mut m = prepared(SUPER);
    press(&mut m);
    error(&mut m);
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    m.fail("Сбой.");
    m.network_error(Failure::Offline);
    assert!(shown(&m, UNCERTAIN));

    let mut m = prepared(SUPER);
    let first = press(&mut m);
    error(&mut m);
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    assert!(shown(&m, FORWARD));
    m.fail("Сбой.");
    assert!(shown(&m, FORWARD) && shown(&m, UNCERTAIN));
    told(&mut m, &first, Invited::Added);
    assert!(shown(&m, FORWARD) && !shown(&m, UNCERTAIN) && m.error);
}

#[test]
fn the_choice_belongs_to_one_group() {
    let mut m = prepared(ORDINARY);
    m.invite.hidden = true;
    m.invite.leave();
    m.invite_to(ORDINARY);
    assert_eq!((ticked(&m).len(), m.invite.hidden), (3, true));
    m.invite.leave();
    m.invite_to(SUPER);
    assert!(ticked(&m).is_empty() && !m.invite.hidden);
}

#[test]
fn leaving_the_page_keeps_the_series_going_and_returns_to_it() {
    let mut m = prepared(ORDINARY);
    let first = press(&mut m);
    m.invite.leave();
    assert_eq!(m.invite_label(ORDINARY), Some("Добавление людей…"));
    told(&mut m, &first, Invited::Added);
    let second = sent(&mut m);
    // The button of any group leads to what is running.
    m.invite_to(SUPER);
    assert_eq!(m.invite.step(), Step::Running);
    m.cancel_invite();
    assert!(m.invite.running().is_some());
    m.invite.leave();
    m.invite.stop();
    told(&mut m, &second, Invited::Added);
    assert_eq!(m.invite.step(), Step::Closed);
}

/// The answer and the loss come together. The next request has not left the
/// queue of the interface, so nobody was asked for with it.
#[test]
fn a_request_which_has_never_left_leaves_no_doubt() {
    let mut m = prepared(ORDINARY);
    let first = press(&mut m);
    told(&mut m, &first, Invited::Added);
    assert_eq!(m.commands.len(), 1);
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    let waiting = Fate::Waiting;
    assert_eq!(fates(&m), [Fate::Told(Invited::Added), waiting, waiting]);
    let stop = m.invite.report().unwrap().stop;
    assert_eq!(stop, Some(Stop::Failed(Failure::Offline)));
    assert_eq!(ticked(&m), [ANNA, ELENA]);
    assert!(!m.invite.unsure() && !shown(&m, UNCERTAIN));

    // The same for a lock. Nothing is left to be sent after it.
    let mut m = prepared(ORDINARY);
    m.send_invites();
    m.invite.stop();
    assert_eq!(m.last_advice().as_deref(), Some(PARTIAL));
    assert!(m.commands.is_empty());
}

#[test]
fn silence_about_a_person_is_not_called_a_refusal() {
    let mut m = prepared(SUPER);
    let sent = press(&mut m);
    told(&mut m, &sent, Invited::Unmentioned);
    let report = m.invite.report().unwrap();
    assert!(report.added() == 0 && !report.confirmed());
    assert_eq!(m.last_advice().as_deref(), Some(UNCERTAIN));

    // Also after a loss, when the advice is on the screen already.
    let mut m = prepared(SUPER);
    let sent = press(&mut m);
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    told(&mut m, &sent, Invited::Unmentioned);
    assert!(shown(&m, UNCERTAIN) && !shown(&m, PARTIAL));
    m.close_invite_report();
    assert!(m.notice.is_none());
}

#[test]
fn another_message_does_not_take_the_advice_away() {
    let lost = || {
        let mut m = prepared(SUPER);
        press(&mut m);
        m.drop_invite();
        assert_eq!(m.notice.as_deref(), Some(UNCERTAIN));
        m
    };
    // Another group is created meanwhile and refused.
    let mut m = lost();
    m.new_group();
    m.new_group.toggle(ANNA, "Анна");
    m.new_group.ask_name();
    m.new_group.title = Zeroizing::new("Новая".into());
    m.new_group.seen();
    m.create_group();
    let Some(Command::CreateGroup { request, .. }) = m.commands.pop() else {
        panic!("no request")
    };
    m.leave_group();
    let outcome = GroupCreation::Refused(Failure::Denied);
    m.ingest(SCOPE, Event::GroupCreation { request, outcome });
    assert!(shown(&m, crate::model::new_group::NOT_CREATED));
    assert!(shown(&m, UNCERTAIN) && m.error);

    let mut m = lost();
    m.ingest(SCOPE, Event::HistoryReset { peer: None });
    assert!(shown(&m, "Часть обновлений пропущена") && shown(&m, UNCERTAIN));

    // A result which is known now replaces the line about an earlier one.
    for (earlier, state, now) in [
        (ADDED, MISSED, None),
        (PARTIAL, Invited::Added, Some(ADDED)),
    ] {
        let mut m = prepared(SUPER);
        m.say(earlier);
        let sent = press(&mut m);
        told(&mut m, &sent, state);
        assert_eq!(m.notice.as_deref(), now);
    }
}

/// The advice of an earlier session names neither the group nor the people, so
/// a success with others does not settle it.
#[test]
fn a_recalled_advice_is_ended_only_by_the_user() {
    let mut m = prepared(ORDINARY);
    let first = press(&mut m);
    answer(&mut m, first.request, GroupInvitation::Unknown);
    m.close_invite_report();
    // Read, but still in doubt.
    let advice = m.last_advice().unwrap();
    assert_eq!(advice, UNCERTAIN);
    let mut m = prepared(SUPER);
    m.recall_advice(advice);
    let second = press(&mut m);
    told(&mut m, &second, Invited::Added);
    assert!(shown(&m, UNCERTAIN) && shown(&m, ADDED) && m.error);
}

#[test]
fn an_unreachable_person_may_still_have_been_added_before() {
    let unreachable = Invited::Missed(InviteRefusal::Unreachable);
    for (state, doubt) in [(unreachable, true), (MISSED, false)] {
        let mut m = prepared(SUPER);
        let first = press(&mut m);
        answer(&mut m, first.request, GroupInvitation::Unknown);
        m.close_invite_report();
        prepare(&mut m, SUPER);
        let second = press(&mut m);
        told(&mut m, &second, state);
        m.close_invite_report();
        assert_eq!(m.invite.unsure(), doubt, "{state:?}");
    }
}

#[test]
fn people_in_doubt_are_marked_in_their_group_only() {
    let mut m = prepared(ORDINARY);
    let first = press(&mut m);
    told(&mut m, &first, Invited::Added);
    let second = sent(&mut m);
    answer(&mut m, second.request, GroupInvitation::Unknown);
    let marked = |m: &mut Model, group| {
        m.invite_to(group);
        m.invite_target();
        let pick = &m.invite.pick;
        [NAMELESS, ANNA, ELENA].map(|person| pick.in_doubt(person))
    };
    assert_eq!(marked(&mut m, ORDINARY), [false, true, false]);
    m.close_invite_report();
    assert_eq!(marked(&mut m, ORDINARY), [false, true, false]);
    assert_eq!(marked(&mut m, SUPER), [false; 3]);
}

#[test]
fn another_name_of_a_chosen_person_must_be_seen_first() {
    let mut m = prepared(ORDINARY);
    let turn = m.invite.turn();
    let mut contacts = fixture::contacts(&m);
    let person = contacts.iter_mut().find(|c| c.peer == NAMELESS).unwrap();
    person.name = "Пётр".into();
    list(&mut m, contacts);
    assert_eq!(ticked(&m).len(), 3);
    m.send_invites();
    assert!(m.commands.is_empty() && m.invite.turn() > turn);
    drawn(&mut m);
    let turn = m.invite.turn();
    // The same list again changes nothing.
    let mut contacts = fixture::contacts(&m);
    let person = contacts.iter_mut().find(|c| c.peer == NAMELESS).unwrap();
    person.name = "Пётр".into();
    list(&mut m, contacts);
    assert_eq!(m.invite.turn(), turn);
    assert_eq!(press(&mut m).people, [NAMELESS]);
}

#[test]
fn a_reason_to_wait_goes_together_with_the_reason() {
    let mut m = prepared(ORDINARY);
    let first = press(&mut m);
    m.invite.stop();
    m.fail(m.invite_unsettled().unwrap());
    told(&mut m, &first, MISSED);
    assert!(m.notice.is_none());
    m.fail(m.invite_unsettled().unwrap());
    m.close_invite_report();
    assert!(m.notice.is_none() && m.invite_unsettled().is_none());
}

#[test]
fn a_report_waits_for_its_reader_during_a_break_too() {
    let mut m = prepared(ORDINARY);
    press(&mut m);
    m.ingest(m.scope, Event::Repairing);
    assert!(m.invite.running.is_none() && m.invite.report().is_some());
    assert_eq!(m.invite_unsettled(), Some(READ));
    // The chats are gone, and nobody can read it any more.
    m.ingest(m.scope, Event::Auth(Auth::Offline));
    assert_eq!(m.invite_unsettled(), None);
}

#[test]
fn a_reason_to_wait_fits_the_way_to_the_import_too() {
    use crate::{
        chats::{deletion, removal},
        model,
    };
    let others = [
        removal::WAIT,
        deletion::WAIT,
        model::new_group::WAIT,
        model::new_channel::WAIT,
    ];
    for reason in others.into_iter().chain([WAIT, READ]) {
        assert!(!reason.contains("аккаунт"), "{reason}");
    }
}

#[test]
fn debug_output_names_nobody() {
    let mut m = prepared(ORDINARY);
    m.send_invites();
    let shown = format!("{:?}", m.invite);
    assert!(shown.contains("chosen: 3") && shown.contains("running: true"));
    for secret in ["Анна", "Поход", "900", "34"] {
        assert!(!shown.contains(secret), "{shown}");
    }
}
