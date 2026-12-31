// SPDX-License-Identifier: GPL-3.0-or-later
//! Nothing is left or deleted without a deliberate answer to a question about
//! exactly this chat.
use super::*;

const LATER: &str = "Дождитесь ответа о чате, прежде чем писать в него.";

#[test]
fn the_question_names_the_chat_and_only_the_answer_sends_one_request() {
    for (peer, item, confirm, title, removal) in [
        (PERSON, DELETE, ERASE, "Елена", ChatRemoval::Delete),
        (GROUP, LEAVE, EXIT, "Поход", ChatRemoval::Leave),
        (SUPERGROUP, LEAVE, EXIT, "Фотоклуб", ChatRemoval::Leave),
        (CHANNEL, LEAVE_CHANNEL, EXIT, "Новости", ChatRemoval::Leave),
    ] {
        for size in [vec2(1000., 700.), vec2(420., 480.)] {
            let mut x = Screen::new();
            x.size = size;
            if size.x < 790. {
                x.m.primary = None;
            }
            x.settle();
            x.ask(peer, item);
            assert!(
                x.text.contains(&format!("Аккаунт №1 · {title}")),
                "{}",
                x.text
            );
            assert!(!x.text.contains("таким названием"));
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            assert!(screen.contains_rect(x.area(CANCEL)));
            assert!(screen.contains_rect(x.area(confirm)));
            x.choose(confirm);
            let sent = x.sent();
            assert!(sent.peer == peer && sent.removal == removal);
            assert_eq!(sent.ticket.strong_count(), 1);
            // Nothing is shown as done before the answer.
            assert!(x.m.dialog(peer).is_some() && x.m.notice.is_none());
            assert!(!x.asking() && x.text.contains("Ждём ответа Telegram."));
        }
    }
}

#[test]
fn a_double_click_on_the_item_never_reaches_the_answer() {
    // Learn where the dangerous button is going to appear.
    let mut x = Screen::new();
    x.ask(PERSON, DELETE);
    let danger = x.area(ERASE).center();

    let mut x = Screen::new();
    x.open(PERSON);
    x.choose(DELETE);
    assert_eq!(x.enabled(ERASE), Some(false));
    let start = x.time;
    for _ in 0..4 {
        x.click(danger, PointerButton::Primary);
    }
    // A press which began too early does not count when it ends later.
    x.button(danger, PointerButton::Primary, true);
    assert!(x.time < start + 0.36);
    x.at(start + 0.8, vec![]);
    x.button(danger, PointerButton::Primary, false);
    x.settle();
    assert!(x.asking() && x.m.commands.is_empty());

    // The menu item can also be outside of the question.
    let mut x = Screen::new();
    x.open(PERSON);
    x.choose(DELETE);
    let outside = Pos2::new(5., 690.);
    x.click(outside, PointerButton::Primary);
    x.settle();
    assert!(x.asking());
    x.wait();
    x.click(outside, PointerButton::Primary);
    x.settle();
    assert!(!x.asking() && x.m.commands.is_empty());

    // Neither does the second or third click when only the first was too early.
    for early in [1, 2] {
        let mut x = Screen::new();
        x.open(PERSON);
        x.choose(DELETE);
        let start = x.time;
        x.at(start + 0.28, vec![]);
        for _ in 0..early {
            x.click(danger, PointerButton::Primary);
        }
        assert_eq!(x.enabled(ERASE), Some(false));
        x.at(start + 0.46, vec![]);
        x.draw(vec![]);
        assert_eq!(x.enabled(ERASE), Some(true));
        x.click(danger, PointerButton::Primary);
        x.settle();
        assert!(x.asking() && x.m.commands.is_empty(), "{early}");
        // A click of its own does.
        x.wait();
        x.choose(ERASE);
        assert_eq!(x.sent().peer, PERSON);
    }
}

#[test]
fn a_double_click_on_the_answer_sends_one_request() {
    let mut x = Screen::new();
    x.ask(PERSON, DELETE);
    let danger = x.area(ERASE).center();
    for _ in 0..3 {
        x.click(danger, PointerButton::Primary);
    }
    x.settle();
    x.sent();
}

#[test]
fn enter_answers_no_until_the_focus_was_moved_on_purpose() {
    let mut x = Screen::new();
    x.ask(PERSON, DELETE);
    x.tap(Key::Enter);
    assert!(!x.asking() && x.m.removal.is_none() && x.m.commands.is_empty());

    for key in [Key::Enter, Key::Space] {
        let mut x = Screen::new();
        x.ask(PERSON, DELETE);
        assert_eq!(x.focus(), Some(x.area(CANCEL)));
        x.tap(Key::Tab);
        assert_eq!(x.focus(), Some(x.area(ERASE)));
        x.tap(key);
        assert_eq!(x.sent().peer, PERSON);
    }
}

/// The menu itself can be used with Enter, and the key may still be down.
#[test]
fn a_held_key_answers_nothing() {
    let mut x = Screen::new();
    x.open(PERSON);
    let mut steps = 0;
    while x.focus() != Some(x.area(DELETE)) {
        x.tap(Key::Tab);
        steps += 1;
        assert!(steps < 60, "never reached");
    }
    x.key(Key::Enter, true, false);
    x.settle();
    assert!(x.asking());
    for _ in 0..60 {
        x.key(Key::Enter, true, true);
    }
    assert!(x.asking() && x.m.commands.is_empty());
    // Still down on the other button, long after the question appeared.
    x.key(Key::Tab, true, false);
    for _ in 0..60 {
        x.key(Key::Enter, true, true);
    }
    assert!(x.asking() && x.m.commands.is_empty());
    assert_eq!(x.enabled(ERASE), Some(false));
    x.key(Key::Enter, false, false);
    x.settle();
    x.tap(Key::Tab);
    x.tap(Key::Tab);
    assert!(x.asking() && x.m.commands.is_empty());
}

type Act = fn(&mut Screen);

#[test]
fn everything_else_withdraws_the_question() {
    let withdraw: [(&str, Act); 11] = [
        ("button", |x| x.choose(CANCEL)),
        ("escape", |x| x.tap(Key::Escape)),
        ("outside", |x| {
            x.click(Pos2::new(5., 690.), PointerButton::Primary)
        }),
        ("window", |x| x.focused = false),
        ("title", |x| x.row(SUPERGROUP).title = "Чужая группа".into()),
        ("owner", |x| {
            x.row(SUPERGROUP).group =
                Some(active(GroupKind::Supergroup, Some(GroupRole::Owner)).into())
        }),
        ("kind", |x| {
            x.row(SUPERGROUP).group = Some(member(GroupKind::Broadcast).into())
        }),
        ("left", |x| {
            x.row(SUPERGROUP).group = Some(GroupInfo::Left.into())
        }),
        ("connection", |x| x.tell(Event::Auth(Auth::Offline))),
        ("lock", |x| removal::withdraw(&mut x.m)),
        ("page", |x| removal::close(&mut x.m)),
    ];
    for (name, act) in withdraw {
        let mut x = Screen::new();
        x.ask(SUPERGROUP, LEAVE);
        act(&mut x);
        x.settle();
        assert!(x.m.removal.is_none(), "{name}");
        assert!(!x.asking() && x.m.commands.is_empty(), "{name}");
        // It does not come back with the window either.
        x.focused = true;
        x.wait();
        assert!(!x.asking() && x.m.notice.is_none(), "{name}");
    }
}

/// The click and the change reach the window in the same frame.
#[test]
fn a_change_right_before_the_click_wins() {
    let mut x = Screen::new();
    x.ask(SUPERGROUP, LEAVE);
    let danger = x.area(EXIT).center();
    x.button(danger, PointerButton::Primary, true);
    x.row(SUPERGROUP).group = Some(active(GroupKind::Supergroup, Some(GroupRole::Owner)).into());
    x.button(danger, PointerButton::Primary, false);
    x.settle();
    assert!(x.m.commands.is_empty() && x.m.removal.is_none());
}

#[test]
fn the_list_may_move_while_the_question_stays_with_its_chat() {
    let mut x = Screen::new();
    x.open(SUPERGROUP);
    x.tell(Event::DialogPinned {
        peer: CHANNEL,
        pinned: true,
    });
    x.choose(LEAVE);
    x.tell(Event::DialogPinned {
        peer: GROUP,
        pinned: true,
    });
    x.wait();
    assert!(x.text.contains("Аккаунт №1 · Фотоклуб"));
    x.choose(EXIT);
    assert_eq!(x.sent().peer, SUPERGROUP);
}

#[test]
fn chats_with_the_same_name_are_told_apart() {
    let mut x = Screen::new();
    x.row(GROUP).title = "Фотоклуб".into();
    x.ask(SUPERGROUP, LEAVE);
    let id = format!("ID этого: {}", SUPERGROUP.0);
    assert!(x.text.contains(&id), "{}", x.text);
}

#[test]
fn a_deleted_chat_takes_its_draft_and_panes_with_it_and_the_question_says_so() {
    const DRAFT: &str = "Черновик этого чата тоже удалится.";
    let mut x = Screen::new();
    x.ask(PERSON, DELETE);
    assert!(!x.text.contains(DRAFT));
    x.choose(CANCEL);

    x.m.open(PERSON);
    x.m.drafts.insert(PERSON.0, "Не отправлено".into());
    x.m.commands.clear();
    x.settle();
    x.m.commands.clear();
    x.ask(PERSON, DELETE);
    assert!(x.text.contains(DRAFT));
    x.choose(ERASE);
    let sent = x.sent();
    assert!(x.m.drafts.contains_key(&PERSON.0));
    x.answer(&sent, Ok(true));
    assert!(x.m.dialog(PERSON).is_none() && x.m.primary.is_none());
    assert!(!x.m.drafts.contains_key(&PERSON.0) && x.m.draft_changed);
    assert_eq!(x.notice(), "Чат удалён у вас.");
    assert!(!x.m.error && x.m.removal.is_none() && x.m.commands.is_empty());
}

/// Telegram keeps an ordinary group in the list, so nothing local goes either.
#[test]
fn an_ordinary_group_stays_in_the_list_after_leaving() {
    let mut x = Screen::new();
    x.m.drafts.insert(GROUP.0, "Не отправлено".into());
    x.ask(GROUP, LEAVE);
    assert!(x.text.contains("Прежняя переписка останется"));
    assert!(!x.text.contains("Черновик"));
    x.choose(EXIT);
    let sent = x.sent();
    x.tell(Event::Groups(vec![(GROUP, GroupInfo::Left.into())]));
    x.answer(&sent, Ok(false));
    assert!(x.m.dialog(GROUP).is_some() && x.m.drafts.contains_key(&GROUP.0));
    assert!(!x.m.error && x.notice().starts_with("Вы вышли из группы."));
    x.open(GROUP);
    assert!(x.spot(LEAVE).is_none());
}

#[test]
fn an_unsent_message_keeps_its_chat() {
    let pending = || Event::Pending {
        request: None,
        peer: PERSON,
        random_id: 4,
        text: "Не отправлено".into(),
        options: Default::default(),
    };
    let refused = |x: &Screen| {
        assert!(!x.asking() && x.m.commands.is_empty() && x.m.removal.is_none());
        assert!(x.m.error && x.notice().contains("неотправленные"));
    };
    let mut x = Screen::new();
    x.tell(pending());
    x.open(PERSON);
    x.choose(DELETE);
    refused(&x);
    // It may also appear while the question is already open.
    let mut x = Screen::new();
    x.ask(PERSON, DELETE);
    x.tell(pending());
    x.choose(ERASE);
    refused(&x);
}

#[test]
fn one_request_at_a_time_and_no_new_message_meanwhile() {
    let mut x = Screen::new();
    x.m.open(PERSON);
    x.m.commands.clear();
    x.ask(PERSON, DELETE);
    x.choose(ERASE);
    let sent = x.sent();
    // Closing the window neither stops the request nor hides the result.
    x.choose("Закрыть");
    assert!(sent.ticket.strong_count() == 1 && x.m.commands.is_empty());
    x.open(PERSON);
    assert_eq!(x.enabled("Удаляем чат…"), Some(false));
    x.tap(Key::Escape);
    x.open(GROUP);
    assert_eq!(x.enabled(LEAVE), Some(false));
    x.tap(Key::Escape);

    x.m.drafts.insert(PERSON.0, "Ещё слово".into());
    x.m.request_send(PERSON);
    assert!(x.m.commands.is_empty() && x.m.send_requested.is_empty());
    assert_eq!(x.notice(), LATER);
    x.m.notice = None;

    // Neither another request nor an answer of an earlier connection ends it.
    let other = Sent {
        request: sent.request - 1,
        ..sent.clone()
    };
    x.answer(&other, Ok(true));
    x.answer(&other, Err(Failure::Denied));
    assert!(x.m.dialog(PERSON).is_some() && x.m.notice.is_none());
    assert!(x.m.removal.is_some());
    x.answer(&sent, Ok(true));
    assert!(x.m.dialog(PERSON).is_none());
    x.open(GROUP);
    assert_eq!(x.enabled(LEAVE), Some(true));
}

/// Only a refusal that comes before the request, or instead of it, is told as
/// a failure. The row stays, and nothing is sent again.
#[test]
fn an_uncertain_result_is_never_told_as_success_or_failure() {
    use Failure::*;
    let certain = [
        Stale,
        Busy,
        Stopped,
        State,
        Input,
        Denied,
        FloodWait(30),
        Changed,
        Pending,
        Unsupported,
        UnknownPeer,
        Server,
    ];
    let uncertain = [Unconfirmed, Timeout, Offline, Proxy, Protocol, Identity];
    for (peer, item, confirm, unknown) in [
        (PERSON, DELETE, ERASE, "Неизвестно, удалился ли чат."),
        (CHANNEL, LEAVE_CHANNEL, EXIT, "Неизвестно, вышли ли вы"),
    ] {
        let known = certain.iter().map(|error| (*error, false));
        for (error, doubt) in known.chain(uncertain.iter().map(|error| (*error, true))) {
            let mut x = Screen::new();
            x.ask(peer, item);
            x.choose(confirm);
            let sent = x.sent();
            x.answer(&sent, Err(error));
            assert!(x.m.error && x.m.removal.is_none(), "{error:?}");
            assert_eq!(
                x.notice().contains(unknown),
                doubt,
                "{error:?}: {}",
                x.notice()
            );
            assert!(!x.notice().is_empty() && x.m.dialog(peer).is_some());
            x.wait();
            assert!(x.m.commands.is_empty());
        }
    }
}

#[test]
fn a_lost_connection_leaves_a_lasting_doubt() {
    let mut x = Screen::new();
    x.ask(PERSON, DELETE);
    x.choose(ERASE);
    let sent = x.sent();
    x.tell(Event::Auth(Auth::Offline));
    assert_eq!(sent.ticket.strong_count(), 0);
    let doubt = "прежде чем повторять.";
    assert!(x.m.error && x.notice().ends_with(doubt));
    // What the worker reports next must not hide it.
    x.answer(&sent, Err(Failure::Timeout));
    assert!(x.notice().ends_with(doubt) && !x.notice().starts_with("Неизвестно"));
    x.tell(Event::Failed(Failure::Offline));
    x.tell(Event::Auth(Auth::Authorized));
    assert!(x.notice().ends_with(doubt));

    // A request which never left this window needs no doubt.
    let mut x = Screen::new();
    x.ask(PERSON, DELETE);
    x.choose(ERASE);
    assert_eq!(x.m.commands.len(), 1);
    x.tell(Event::Auth(Auth::Offline));
    assert!(x.m.notice.is_none() && x.m.removal.is_none());
    assert!(x.m.commands.is_empty());
}

/// The next confirmed attempt gets an answer of its own.
#[test]
fn an_old_doubt_does_not_stay_beside_a_new_result() {
    let mut x = Screen::new();
    for result in [Err(Failure::Unconfirmed), Ok(true)] {
        x.ask(CHANNEL, LEAVE_CHANNEL);
        x.choose(EXIT);
        let sent = x.sent();
        x.answer(&sent, result);
    }
    assert_eq!(x.notice(), "Вы вышли из канала.");
}

/// The worker looks at the ticket right before it sends the request.
#[test]
fn locking_the_screen_takes_the_ticket_back_but_not_the_answer() {
    let mut x = Screen::new();
    x.ask(CHANNEL, LEAVE_CHANNEL);
    x.choose(EXIT);
    let sent = x.sent();
    removal::withdraw(&mut x.m);
    assert_eq!(sent.ticket.strong_count(), 0);
    x.settle();
    assert!(!x.text.contains("Ждём ответа"));
    x.answer(&sent, Ok(true));
    assert!(x.m.dialog(CHANNEL).is_none());
    assert_eq!(x.notice(), "Вы вышли из канала.");
}
