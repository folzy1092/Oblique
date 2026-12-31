use super::*;
use crate::model::{MAX_DIALOGS, fixture, new_group};
use oblique_telegram::{
    AccountId, Dialog, Event, GroupInfo, GroupKind, GroupRole, MAX_CHANNEL_ABOUT, MessageId, Scope,
};

const SCOPE: Scope = Scope {
    account: AccountId(2),
    generation: 3,
};
const TITLE: &str = "Синтетический канал";
const ABOUT: &str = "Первая строка\nи вторая";

/// The texts are typed, but nothing is pressed. No contact list is needed.
fn prepared() -> Model {
    let mut m = Model::new(SCOPE);
    fixture::load(&mut m, 20, 3);
    m.new_channel();
    m.new_channel.title.push_str("  Синтетический канал \n");
    m.new_channel.about.push_str(" Первая строка\r\nи вторая\n");
    assert_eq!(m.new_channel.step(), Step::Form);
    m.commands.clear();
    m
}

/// The one queued request and the worker's side of its permission.
fn pressed(m: &mut Model) -> (u64, std::sync::Weak<()>) {
    m.create_channel();
    let commands = std::mem::take(&mut m.commands);
    let [
        Command::CreateChannel {
            request,
            ref ticket,
            ..
        },
    ] = commands[..]
    else {
        panic!("expected one request");
    };
    assert!(m.new_channel.busy() && ticket.strong_count() == 1);
    (request, ticket.clone())
}

fn settle(m: &mut Model, request: u64, outcome: ChannelCreation) {
    m.ingest(SCOPE, Event::ChannelCreation { request, outcome });
}

fn row(request: u64) -> Dialog {
    let ChannelCreation::Created(dialog) = fixture::channel(request, TITLE) else {
        unreachable!()
    };
    *dialog
}

fn created(request: u64) -> (PeerId, ChannelCreation) {
    (row(request).peer, fixture::channel(request, TITLE))
}

fn reconnect(m: &mut Model) {
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    m.commands.clear();
}

fn empty(m: &Model) -> bool {
    m.new_channel.title.is_empty() && m.new_channel.about.is_empty()
}

fn told(m: &Model, text: &str) -> bool {
    m.notice.as_deref().is_some_and(|n| n.contains(text))
}

#[test]
fn one_press_sends_the_cleaned_texts_once() {
    let mut m = prepared();
    m.create_channel();
    m.create_channel();
    m.create_channel();
    assert_eq!(m.commands.len(), 1);
    let Some(Command::CreateChannel {
        request,
        scope,
        ref title,
        ref about,
        ref ticket,
    }) = m.commands.pop()
    else {
        panic!()
    };
    assert_eq!((scope, title.as_str()), (SCOPE, TITLE));
    assert_eq!(about, ABOUT);
    assert_eq!(ticket.strong_count(), 1);
    // A running request can be neither left behind nor cancelled in its form.
    assert!(!m.channel_back());
    m.cancel_channel();
    assert!(m.new_channel.busy() && !empty(&m));
    // Only its own answer settles it.
    let denied = || ChannelCreation::Refused(Failure::Denied);
    settle(&mut m, request + 1, denied());
    settle(&mut m, request + 1, created(request + 1).1);
    assert!(m.new_channel.busy() && ticket.strong_count() == 1);
    settle(&mut m, request, denied());
    assert!(!m.new_channel.busy() && m.commands.is_empty());
}

#[test]
fn nothing_is_sent_without_a_name_the_form_or_a_connection() {
    for title in ["", " \t ", "\u{200b}"] {
        let mut m = prepared();
        *m.new_channel.title = title.into();
        m.create_channel();
        assert!(m.commands.is_empty() && !m.new_channel.busy());
        assert_eq!(m.new_channel.trouble(), Some(Trouble::NoName));
        assert!(m.new_channel.take_focus(Focus::Title));
    }
    let mut m = prepared();
    assert!(m.channel_back());
    m.create_channel();
    assert!(m.commands.is_empty());
    let mut m = prepared();
    m.auth = Auth::Offline;
    m.create_channel();
    assert!(m.commands.is_empty());
    m.leave_channel();
    m.new_channel();
    assert_eq!(m.new_channel.step(), Step::Closed);
    // The description alone may be missing.
    let mut m = prepared();
    m.new_channel.about = Zeroizing::new(" \n".into());
    m.create_channel();
    assert!(matches!(&m.commands[..], [Command::CreateChannel { about, .. }] if about.is_empty()));
}

#[test]
fn a_created_channel_goes_below_the_pins_and_opens_once() {
    let mut m = prepared();
    m.dialogs[3].pinned = true;
    m.reorder();
    let pins = m.dialogs.iter().take_while(|d| d.pinned).count();
    assert!(pins > 0);
    let (request, ticket) = pressed(&mut m);
    let (peer, outcome) = created(request);
    settle(&mut m, request, outcome);
    assert_eq!(ticket.strong_count(), 0);
    assert!(m.dialogs[..pins].iter().all(|d| d.pinned));
    assert_eq!(m.dialogs[pins].peer, peer);
    assert_eq!(m.dialogs[m.filtered[pins]].peer, peer);
    let row = m.dialog(peer).unwrap();
    assert!(matches!(row.group.as_deref(), Some(GroupInfo::Active(d))
            if d.kind == GroupKind::Broadcast && d.role == Some(GroupRole::Owner)));
    // The draft is over, and what is special about the channel is said.
    assert!(empty(&m) && m.new_channel.step() == Step::Closed);
    assert_eq!((m.notice.as_deref(), m.error), (Some(CREATED), false));
    for text in [
        "частный",
        "Ссылку-приглашение Oblique не создаёт",
        "людей в канал не добавляет",
    ] {
        assert!(CREATED.contains(text));
    }
    assert_eq!(m.new_channel.take_ready(), Some(peer));
    assert_eq!(m.new_channel.take_ready(), None);
    // The same answer again, or one for another request, changes nothing.
    for id in [request, request + 1] {
        settle(&mut m, id, created(id).1);
    }
    assert_eq!(m.dialogs.len(), 21);
    assert!(m.new_channel.take_ready().is_none() && !m.new_channel.busy());
}

#[test]
fn a_row_that_is_already_listed_is_not_shown_twice() {
    let mut m = prepared();
    let (request, _) = pressed(&mut m);
    let (peer, outcome) = created(request);
    let mut listed = row(request);
    listed.top_message = MessageId(99);
    m.insert_group(listed);
    settle(&mut m, request, outcome);
    assert_eq!(m.dialogs.iter().filter(|d| d.peer == peer).count(), 1);
    // The row that has already received live updates wins.
    assert_eq!(m.dialog(peer).unwrap().top_message, MessageId(99));
    assert_eq!(m.new_channel.take_ready(), Some(peer));
}

#[test]
fn a_full_list_does_not_deny_that_the_channel_exists() {
    let mut m = prepared();
    let (request, _) = pressed(&mut m);
    let spare = m.dialogs[0].clone();
    m.dialogs.resize(MAX_DIALOGS, spare);
    let (peer, outcome) = created(request);
    settle(&mut m, request, outcome);
    assert!(m.dialog(peer).is_none() && m.new_channel.take_ready().is_none());
    assert_eq!((m.notice.as_deref(), m.error), (Some(NO_ROOM), false));
}

#[test]
fn a_refusal_keeps_the_draft_for_another_explicit_press() {
    let refused = ChannelCreation::Refused;
    let declined = ChannelCreation::Declined;
    for (outcome, focus, reason) in [
        (refused(Failure::Denied), Focus::Create, "отклонил запрос"),
        (
            refused(Failure::FloodWait(30)),
            Focus::Create,
            "подождать 30 с",
        ),
        (
            refused(Failure::Stale),
            Focus::Create,
            "отменён до отправки",
        ),
        (
            declined(ChannelRefusal::TooMany),
            Focus::Create,
            "предел числа",
        ),
        (
            declined(ChannelRefusal::Restricted),
            Focus::Create,
            "ограничил ваш аккаунт",
        ),
        (
            declined(ChannelRefusal::Title),
            Focus::Title,
            "не принял название",
        ),
    ] {
        let mut m = prepared();
        let (request, ticket) = pressed(&mut m);
        settle(&mut m, request, outcome);
        assert_eq!(ticket.strong_count(), 0);
        assert_eq!(m.new_channel.step(), Step::Form);
        let told = explain(m.new_channel.trouble().unwrap());
        assert!(
            told.starts_with(NOT_CREATED) && told.contains(reason),
            "{told}"
        );
        assert!(m.new_channel.take_focus(focus), "{reason}");
        assert!(m.new_channel.title.contains(TITLE));
        assert!(m.new_channel.about.contains("вторая"));
        assert!(m.commands.is_empty() && !m.new_channel.unsure());
        let (again, _) = pressed(&mut m);
        assert_ne!(again, request);
    }
}

#[test]
fn an_unknown_result_offers_the_chat_list_and_no_repeat() {
    let mut m = prepared();
    let (request, _) = pressed(&mut m);
    settle(&mut m, request, ChannelCreation::Unknown);
    assert_eq!(m.new_channel.step(), Step::Unknown);
    m.create_channel();
    assert!(m.commands.is_empty());
    // Back leads out of the page, not to the button.
    assert!(!m.channel_back());
    m.new_channel.seen();
    m.leave_channel();
    m.new_channel();
    assert!(m.new_channel.step() == Step::Form && m.new_channel.unsure());
    assert!(m.new_channel.title.contains(TITLE));
    // A later channel settles the question for this draft.
    let (request, _) = pressed(&mut m);
    settle(&mut m, request, created(request).1);
    assert!(!m.new_channel.unsure());
}

#[test]
fn a_lost_connection_is_unknown_and_revokes_the_permission() {
    let mut m = prepared();
    let (request, ticket) = pressed(&mut m);
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    assert_eq!(ticket.strong_count(), 0);
    assert!(told(&m, UNCERTAIN) && m.error && m.new_channel.unsure());
    // The same loss brings more messages. None of them hides the advice.
    settle(&mut m, request, ChannelCreation::Unknown);
    m.ingest(SCOPE, Event::Failed(Failure::Offline));
    m.fail("Соединение закрыто.");
    assert!(told(&m, UNCERTAIN) && told(&m, "Соединение закрыто."));
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    let sent = |c: &Command| matches!(c, Command::CreateChannel { .. });
    assert!(!m.new_channel.busy() && !m.commands.iter().any(sent));
    // The draft waits for the same account behind a warning.
    m.new_channel();
    assert!(m.new_channel.unsure() && m.new_channel.title.contains(TITLE));
}

#[test]
fn a_late_receipt_settles_the_question_and_shows_one_row() {
    // It reaches the model before or after the new connection.
    for reconnected in [false, true] {
        let mut m = prepared();
        let (request, _) = pressed(&mut m);
        m.ingest(SCOPE, Event::Auth(Auth::Offline));
        if reconnected {
            m.ingest(SCOPE, Event::Auth(Auth::Authorized));
        }
        let (peer, outcome) = created(request);
        settle(&mut m, request, outcome);
        assert!(told(&m, CREATED) && !told(&m, UNCERTAIN) && !m.error);
        assert!(m.new_channel.take_ready().is_none() && !m.new_channel.unsure());
        if !reconnected {
            // Without a list there is nowhere to put the row yet.
            assert!(m.dialogs.is_empty());
            m.ingest(SCOPE, Event::Auth(Auth::Authorized));
        }
        // The page of the new connection brings the channel as well.
        let page = Event::Dialogs {
            archived: false,
            dialogs: vec![row(request)],
            more: false,
        };
        m.ingest(SCOPE, page);
        settle(&mut m, request, created(request).1);
        assert_eq!(m.dialogs.iter().filter(|d| d.peer == peer).count(), 1);
    }
    // One which never left is not called unknown.
    let mut m = prepared();
    let (request, _) = pressed(&mut m);
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    let offline = || ChannelCreation::Refused(Failure::Offline);
    settle(&mut m, request + 1, offline());
    assert!(m.new_channel.unsure());
    settle(&mut m, request, offline());
    assert!(!m.new_channel.unsure());
    assert!(told(&m, NOT_CREATED) && !told(&m, UNCERTAIN));
}

#[test]
fn a_later_attempt_does_not_settle_an_earlier_unknown_one() {
    let mut m = prepared();
    pressed(&mut m);
    reconnect(&mut m);
    m.new_channel();
    let (second, _) = pressed(&mut m);
    // Pressing the button alone settles nothing.
    assert!(told(&m, UNCERTAIN));
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    settle(&mut m, second, ChannelCreation::Refused(Failure::Offline));
    assert!(m.new_channel.unsure());
    assert!(told(&m, NOT_CREATED) && told(&m, UNCERTAIN));
    // A confirmed channel takes both sentences back, but not somebody else's.
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    m.commands.clear();
    m.warn(new_group::UNCERTAIN);
    m.new_channel();
    let (third, _) = pressed(&mut m);
    settle(&mut m, third, created(third).1);
    assert!(!told(&m, UNCERTAIN) && !told(&m, NOT_CREATED));
    assert!(told(&m, CREATED) && told(&m, new_group::UNCERTAIN) && m.error);
}

#[test]
fn an_answer_after_leaving_the_page_opens_nothing_and_is_told() {
    let mut m = prepared();
    let (request, ticket) = pressed(&mut m);
    m.leave_channel();
    // Leaving is not a cancellation: the request may have been sent.
    assert_eq!(ticket.strong_count(), 1);
    let (peer, outcome) = created(request);
    settle(&mut m, request, outcome);
    assert!(m.new_channel.take_ready().is_none() && m.dialog(peer).is_some());
    assert!(told(&m, CREATED) && !m.error);
    let denied = || ChannelCreation::Refused(Failure::Denied);
    for (outcome, text) in [
        (ChannelCreation::Unknown, UNCERTAIN),
        (denied(), NOT_CREATED),
    ] {
        let mut m = prepared();
        let (request, _) = pressed(&mut m);
        m.leave_channel();
        settle(&mut m, request, outcome);
        assert!(told(&m, text) && m.error);
        assert_eq!(m.new_channel.step(), Step::Closed);
    }
    // The answer is there, but the page closes before it is drawn.
    for (outcome, text) in [
        (ChannelCreation::Unknown, UNCERTAIN),
        (denied(), NOT_CREATED),
    ] {
        let mut m = prepared();
        let (request, _) = pressed(&mut m);
        settle(&mut m, request, outcome);
        assert!(!told(&m, text));
        m.leave_channel();
        assert!(told(&m, text));
    }
    // Nor does a channel open that was confirmed right before the page closed.
    let mut m = prepared();
    let (request, _) = pressed(&mut m);
    settle(&mut m, request, created(request).1);
    m.leave_channel();
    assert!(m.new_channel.take_ready().is_none() && told(&m, CREATED));
    // Whoever comes back sees the running request and gets the channel opened.
    let mut m = prepared();
    let (request, _) = pressed(&mut m);
    m.leave_channel();
    m.new_channel();
    assert!(m.new_channel.busy() && m.new_channel.step() == Step::Form);
    settle(&mut m, request, created(request).1);
    assert!(m.new_channel.take_ready().is_some());
}

#[test]
fn a_revoked_permission_leaves_the_answer_in_its_place() {
    let mut m = prepared();
    let (request, ticket) = pressed(&mut m);
    m.revoke_channel();
    assert_eq!(ticket.strong_count(), 0);
    assert!(m.new_channel.busy() && m.notice.is_none());
    m.fail(WAIT);
    settle(&mut m, request, ChannelCreation::Refused(Failure::Stale));
    let stale = Trouble::Refused(Failure::Stale);
    assert_eq!(m.new_channel.trouble(), Some(stale));
    // Nothing has to be waited for any more, and the draft is still there.
    assert!(m.notice.is_none() && !empty(&m));
}

#[test]
fn lock_sign_out_and_another_session_leave_nothing() {
    for case in 0..5 {
        let mut m = prepared();
        let (request, ticket) = pressed(&mut m);
        match case {
            0 => m.drop_channel(),
            1 => m.ingest(SCOPE, Event::Auth(Auth::RestoreRejected)),
            2 => m.ingest(SCOPE, Event::Auth(Auth::Login)),
            3 => {
                m.ingest(SCOPE, Event::Auth(Auth::Offline));
                m.ingest(SCOPE, Event::Auth(Auth::Login));
            }
            _ => {
                let advice = m.last_advice();
                assert_eq!(advice.as_deref(), Some(UNCERTAIN));
            }
        }
        assert_eq!(ticket.strong_count(), 0, "{case}");
        assert!(empty(&m) && !m.new_channel.busy(), "{case}");
        assert!(told(&m, UNCERTAIN), "{case}");
        // Its answer comes too late to open anything.
        let before = m.primary;
        settle(&mut m, request, created(request).1);
        assert!(m.new_channel.take_ready().is_none() && m.primary == before);
    }
}

#[test]
fn the_advice_goes_over_to_the_next_model_without_a_name() {
    let advice = |outcome: Option<fn(u64) -> ChannelCreation>| {
        let mut m = prepared();
        let (request, _) = pressed(&mut m);
        if let Some(outcome) = outcome {
            settle(&mut m, request, outcome(request));
        }
        // Read and closed, but the question is still open.
        m.new_channel.seen();
        m.notice = None;
        m.last_advice()
    };
    assert_eq!(advice(None).as_deref(), Some(UNCERTAIN));
    let unknown = advice(Some(|_| ChannelCreation::Unknown));
    assert_eq!(unknown.as_deref(), Some(UNCERTAIN));
    // Everything has been read, and nothing is in doubt.
    assert_eq!(advice(Some(|request| created(request).1)), None);
    assert_eq!(prepared().last_advice(), None);
    for (advice, error) in [
        (CREATED, false),
        (NO_ROOM, false),
        (UNCERTAIN, true),
        (NOT_CREATED, true),
    ] {
        assert!(!advice.contains(TITLE));
        let mut m = Model::new(SCOPE);
        m.recall_advice(advice.into());
        assert_eq!((m.notice.as_deref(), m.error), (Some(advice), error));
        // It survives another message as well.
        m.say("Готово.");
        assert!(told(&m, advice) && m.error == error);
    }
}

#[test]
fn back_keeps_the_draft_and_cancel_drops_it() {
    let mut m = prepared();
    assert!(m.channel_back());
    assert!(m.new_channel.step() == Step::Closed && !m.channel_back());
    assert!(m.new_channel.take_focus(Focus::Open));
    m.new_channel();
    assert!(m.new_channel.title.contains(TITLE) && !m.new_channel.about.is_empty());
    m.cancel_channel();
    assert!(empty(&m) && m.new_channel.step() == Step::Closed);
    assert!(m.new_channel.take_focus(Focus::Open));
}

#[test]
fn a_group_and_a_channel_wait_for_their_own_answers() {
    let mut m = prepared();
    let (channel, _) = pressed(&mut m);
    m.leave_channel();
    let request = channel;
    let outcome = fixture::group(request, "Поход", &[]);
    m.ingest(SCOPE, Event::GroupCreation { request, outcome });
    assert!(m.new_channel.busy() && m.dialogs.len() == 20);
    settle(&mut m, channel, created(channel).1);
    assert!(!m.new_channel.busy() && m.dialogs.len() == 21);
}

#[test]
fn the_longest_texts_fit_one_request() {
    let mut m = prepared();
    m.new_channel.about = Zeroizing::new("я".repeat(MAX_CHANNEL_ABOUT));
    m.create_channel();
    assert!(
        matches!(&m.commands[..], [Command::CreateChannel { about, .. }]
            if about.chars().count() == MAX_CHANNEL_ABOUT)
    );
}

#[test]
fn debug_output_names_nothing() {
    let mut m = prepared();
    pressed(&mut m);
    assert_eq!(
        format!("{:?}", m.new_channel),
        "NewChannel { step: Form, sending: true, trouble: None, .. }"
    );
}
