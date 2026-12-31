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
            assert!(x.text.contains(&format!("ID {}", peer.0)));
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

/// While the window is busy, several inputs pile up for one frame, and egui
/// gives all of them to one button.
#[test]
fn an_answer_which_was_meant_for_another_button_counts_for_none() {
    let part = |pos, pressed| Input::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let key = |key, pressed| Input::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let asked = || {
        let mut x = Screen::new();
        x.ask(PERSON, DELETE);
        x
    };
    let x = asked();
    let (cancel, danger) = (x.area(CANCEL).center(), x.area(ERASE).center());
    let outside = Pos2::new(5., 690.);
    let click = |pos| [Input::PointerMoved(pos), part(pos, true), part(pos, false)];
    let keys = [Key::Enter, Key::Tab].map(|k| [key(k, true), key(k, false)]);
    // A screen reader moves the focus without a key.
    let goes = |target: Id| {
        Input::AccessKitActionRequest(accesskit::ActionRequest {
            action: accesskit::Action::Focus,
            target_tree: accesskit::TreeId::ROOT,
            target_node: target.accesskit_id(),
            data: None,
        })
    };
    let mut x = asked();
    x.tap(Key::Tab);
    assert_eq!(x.focus(), Some(x.area(ERASE)));
    let erase = x.ctx.memory(|m| m.focused()).unwrap();
    for events in [
        [&click(outside)[..], &[Input::PointerMoved(danger)]].concat(),
        [&click(danger)[..], &[Input::PointerMoved(cancel)]].concat(),
        keys.concat(),
        [&keys[0][..], &[goes(erase)]].concat(),
    ] {
        let mut x = asked();
        x.draw(events);
        x.draw(vec![]);
        assert_eq!(x.enabled(ERASE), Some(false));
        // Nor does the next click, which comes before anybody could look.
        x.click(danger, PointerButton::Primary);
        x.settle();
        assert!(x.asking() && x.m.commands.is_empty());
        x.wait();
        x.choose(ERASE);
        assert_eq!(x.sent().peer, PERSON);
    }
    // Whoever wants out gets out.
    for events in [
        [&click(cancel)[..], &[Input::PointerMoved(danger)]].concat(),
        [click(cancel), click(danger)].concat(),
    ] {
        let mut x = asked();
        x.draw(events);
        x.settle();
        assert!(!x.asking() && x.m.removal.is_none() && x.m.commands.is_empty());
    }
}

type Act = fn(&mut Screen);

#[test]
fn everything_else_withdraws_the_question() {
    let withdraw: [(&str, Act); 12] = [
        ("button", |x| x.choose(CANCEL)),
        ("escape", |x| x.tap(Key::Escape)),
        ("outside", |x| {
            x.click(Pos2::new(5., 690.), PointerButton::Primary)
        }),
        ("window", |x| x.focused = false),
        ("window comes back", |x| {
            x.draw([false, true].map(Input::WindowFocused).to_vec())
        }),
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
fn chats_which_look_the_same_are_told_apart() {
    let same = "О".repeat(60);
    for (title, other) in [
        ("Фотоклуб".into(), "Фотоклуб".into()),
        (format!("{same} первый"), format!("{same} второй")),
        ("Фото  клуб".into(), "Фото клуб".into()),
        ("Фотоклуб\u{200b}".into(), "Фотоклуб".to_owned()),
    ] {
        let mut x = Screen::new();
        x.row(SUPERGROUP).title = title;
        x.row(CHANNEL).title = other;
        x.ask(SUPERGROUP, LEAVE);
        let id = format!("ID {}", SUPERGROUP.0);
        assert!(x.text.lines().any(|line| line == id), "{}", x.text);
    }
}

/// A deleted account may have neither a name nor a public name.
#[test]
fn a_chat_without_a_visible_name_is_still_named() {
    for title in ["", "  ", "\u{200b}\u{3164}"] {
        let mut x = Screen::new();
        x.row(PERSON).title = title.into();
        x.ask(PERSON, DELETE);
        let named = |x: &Screen| {
            let line = |text: &str| x.text.lines().any(|line| line == text);
            line("Аккаунт №1 · Без имени") && line("ID 2")
        };
        assert!(named(&x), "{}", x.text);
        x.choose(ERASE);
        assert!(named(&x) && x.sent().peer == PERSON);
    }
}

/// Streamer mode hides the name. Then nobody can tell which chat it would be.
#[test]
fn a_hidden_name_is_neither_shown_nor_confirmed() {
    use crate::streamer::{EVERYWHERE, MODE};
    const WHY: &str = "Имя скрыто. Чтобы подтвердить, выключите режим стримера.";
    let hide = |x: &mut Screen, on| {
        for bit in [MODE, EVERYWHERE] {
            x.settings.theme.streamer.set(bit, on);
        }
        x.settle();
    };
    for (peer, item, confirm, title) in [
        (PERSON, DELETE, ERASE, "Елена"),
        (SUPERGROUP, LEAVE, EXIT, "Фотоклуб"),
    ] {
        let secret = |x: &Screen| x.text.contains(title) || x.text.contains("ID ");
        let mut x = Screen::new();
        hide(&mut x, true);
        x.ask(peer, item);
        assert!(!secret(&x) && x.text.contains("Аккаунт №1 · •••"));
        assert!(x.text.contains(WHY) && x.spot(confirm).is_none());
        // Neither does the keyboard find another button.
        x.tap(Key::Tab);
        x.tap(Key::Enter);
        assert!(x.m.commands.is_empty());

        // The same question can be answered once the name is shown.
        let mut x = Screen::new();
        hide(&mut x, true);
        x.ask(peer, item);
        hide(&mut x, false);
        assert!(secret(&x) && !x.text.contains(WHY));
        x.choose(confirm);
        assert_eq!(x.sent().peer, peer);
        // The mode may be switched on while the answer is on its way.
        hide(&mut x, true);
        assert!(!secret(&x) && x.text.contains("Ждём ответа Telegram."));
    }
    // Channels keep their names by default.
    let mut x = Screen::new();
    hide(&mut x, true);
    x.ask(CHANNEL, LEAVE_CHANNEL);
    x.choose(EXIT);
    assert_eq!(x.sent().peer, CHANNEL);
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
        reply_to: None,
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
    // Closing the message neither stops the request nor hides the result.
    assert!(
        x.text
            .contains("Закрытие этого сообщения не отменит запрос.")
    );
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

/// The forwarded message would open the chat again right after its deletion.
#[test]
fn nothing_is_forwarded_to_a_chat_which_is_being_deleted() {
    const SOURCE: PeerId = PeerId(1);
    let begin = |x: &mut Screen| {
        x.m.open(SOURCE);
        x.settle();
        x.m.commands.clear();
        crate::chats::forward::begin(&mut x.m, SOURCE, MessageId(3));
        x.settle();
        x.wait();
    };
    let name = format!("{} · Елена", PERSON.0);
    let mut x = Screen::new();
    begin(&mut x);
    assert!(x.spot(&name).is_some());
    x.choose(CANCEL);

    x.ask(PERSON, DELETE);
    x.choose(ERASE);
    let sent = x.sent();
    x.choose("Закрыть");
    begin(&mut x);
    assert!(x.m.forward.is_some() && x.spot(&name).is_none());

    // The same chat was picked before.
    let removal = x.m.removal.take();
    x.settle();
    x.choose(&name);
    x.wait();
    let forward = x.area("Переслать").center();
    x.button(forward, PointerButton::Primary, true);
    x.m.removal = removal;
    x.button(forward, PointerButton::Primary, false);
    x.settle();
    assert!(x.m.forward.is_none() && x.m.commands.is_empty());

    // A refused deletion makes it a chat like any other.
    x.answer(&sent, Err(Failure::Denied));
    begin(&mut x);
    assert!(x.spot(&name).is_some());
}

/// The worker first has the window load the chat again.
#[test]
fn a_partly_deleted_chat_is_loaded_again_and_says_what_is_left() {
    for (rest, text) in [
        (
            true,
            "Удалена только часть переписки, остальное осталось в чате.",
        ),
        (
            false,
            "Часть переписки удалена. Удалилось ли остальное, неизвестно.",
        ),
    ] {
        let mut x = Screen::new();
        x.m.open(PERSON);
        fixture::populate(&mut x.m, PERSON, 5);
        x.settle();
        x.m.commands.clear();
        x.ask(PERSON, DELETE);
        x.choose(ERASE);
        let sent = x.sent();
        x.tell(Event::HistoryReset { peer: Some(PERSON) });
        x.answer(&sent, Err(Failure::Partly(rest)));
        assert!(x.m.error && x.notice().starts_with(text), "{}", x.notice());
        assert!(!x.notice().contains("обновлений"));
        assert!(
            x.m.commands.iter().any(
                |c| matches!(c, Command::History { peer, before: None, .. } if *peer == PERSON)
            )
        );
        // It stays until the user has read it or tries again.
        x.tell(Event::Failed(Failure::Offline));
        assert!(x.notice().contains(text));
        x.m.commands.clear();
        x.ask(PERSON, DELETE);
        x.choose(ERASE);
        let sent = x.sent();
        x.answer(&sent, Ok(true));
        assert_eq!(x.notice(), "Чат удалён у вас.");
    }
}

#[test]
fn a_refusal_says_that_the_chat_is_still_there() {
    for (peer, item, confirm, text) in [
        (PERSON, DELETE, ERASE, "Удалить чат не удалось. "),
        (CHANNEL, LEAVE_CHANNEL, EXIT, "Выйти из чата не удалось. "),
    ] {
        let mut x = Screen::new();
        x.ask(peer, item);
        x.choose(confirm);
        let sent = x.sent();
        x.answer(&sent, Err(Failure::Stale));
        assert_eq!(x.notice(), format!("{text}Запрос отменён до отправки."));
        // The next attempt has a result of its own, and so has any other chat.
        x.ask(GROUP, LEAVE);
        x.choose(EXIT);
        let sent = x.sent();
        x.answer(&sent, Ok(false));
        assert!(x.notice().starts_with("Вы вышли") && !x.notice().contains(text.trim()));
    }
}

#[test]
fn an_older_doubt_and_a_new_one_stay_side_by_side() {
    let forward = crate::chats::forward::UNCERTAIN;
    let mut x = Screen::new();
    x.m.warn(forward);
    x.ask(PERSON, DELETE);
    x.choose(ERASE);
    let sent = x.sent();
    x.tell(Event::Auth(Auth::Offline));
    x.answer(&sent, Err(Failure::Timeout));
    x.tell(Event::Failed(Failure::Timeout));
    for doubt in [forward, removal::DELETE_UNKNOWN] {
        assert_eq!(x.notice().matches(doubt).count(), 1, "{}", x.notice());
    }
}

/// Only the chat which a doubt is about can settle it.
#[test]
fn a_doubt_about_one_chat_outlives_the_end_of_another() {
    let end = |x: &mut Screen, (peer, item, confirm): (PeerId, &str, &str), result| {
        x.ask(peer, item);
        x.choose(confirm);
        let sent = x.sent();
        x.answer(&sent, result);
    };
    let channel = (CHANNEL, LEAVE_CHANNEL, EXIT);
    let supergroup = (SUPERGROUP, LEAVE, EXIT);
    let person = (PERSON, DELETE, ERASE);
    let (left, deleted) = (removal::LEAVE_UNKNOWN, removal::DELETE_UNKNOWN);
    let other = "Остался вопрос по другому чату.";
    let lost = || Err(Failure::Unconfirmed);

    let mut x = Screen::new();
    end(&mut x, person, lost());
    end(&mut x, channel, Ok(true));
    assert_eq!(x.notice(), format!("Вы вышли из канала. {other} {deleted}"));
    assert!(x.m.error);
    end(&mut x, person, Ok(true));
    assert_eq!(x.notice(), "Чат удалён у вас.");

    // Two chats may be in doubt in the same words.
    let mut x = Screen::new();
    end(&mut x, channel, lost());
    end(&mut x, supergroup, lost());
    assert_eq!(x.notice(), left);
    end(&mut x, channel, Ok(true));
    assert!(x.notice().ends_with(left));
    end(&mut x, supergroup, Ok(true));
    assert_eq!(x.notice(), "Вы вышли из группы.");

    // The user has closed the first one.
    let mut x = Screen::new();
    end(&mut x, channel, lost());
    x.m.notice = None;
    end(&mut x, supergroup, lost());
    end(&mut x, supergroup, Ok(true));
    assert_eq!(x.notice(), "Вы вышли из группы.");

    // After a lock nobody knows which chat it was.
    let mut x = Screen::new();
    x.m.recall_advice(left.into());
    end(&mut x, channel, lost());
    end(&mut x, channel, Ok(true));
    assert!(x.notice().ends_with(left));
}

/// It would disappear together with the chat, or reach a chat which is gone.
#[test]
fn nothing_is_typed_into_a_chat_which_is_being_deleted() {
    const WAITING: &str = "Ждём ответа Telegram о чате…";
    let typed = |x: &mut Screen| {
        let id = chat_keys::composer_id(x.m.scope, PERSON);
        x.ctx.memory_mut(|memory| memory.request_focus(id));
        x.settle();
        x.draw(vec![Input::Text("слово".into())]);
        x.settle();
        x.m.drafts.get(&PERSON.0).cloned().unwrap_or_default()
    };
    let mut x = Screen::new();
    x.m.open(PERSON);
    x.settle();
    x.m.commands.clear();
    x.ask(PERSON, DELETE);
    x.choose(ERASE);
    let sent = x.sent();
    x.choose("Закрыть");
    assert_eq!(typed(&mut x), "");
    assert!(x.text.contains(WAITING) && x.enabled("Отправить") == Some(false));
    x.answer(&sent, Err(Failure::Denied));
    assert_eq!(typed(&mut x), "слово");
    assert!(!x.text.contains(WAITING));
}
