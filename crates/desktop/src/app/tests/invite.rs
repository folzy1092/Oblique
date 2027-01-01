//! The real steps on the offline stand, without a worker or a network.
use super::*;
use crate::model::invite::{Step, UNCERTAIN};
use egui::Key;
use tg::{Event as Update, Failure, GroupInvitation, InviteRefusal, Invited, PeerId};

const GROUP: PeerId = PeerId(-3);
const TITLE: &str = "Поход выходного дня";
const FAR: &str = "Анна Синтетическая";
const NAMELESS: &str = "Контакт без имени";
const OPEN: &str = "Добавить участников";
const REPORT: &str = "Добавлены не все";
const SIZES: [Vec2; 4] = [
    vec2(1340., 950.),
    vec2(900., 700.),
    vec2(420., 480.),
    vec2(336., 384.),
];

fn rights(role: Option<tg::GroupRole>) -> tg::GroupInfo {
    tg::GroupInfo::Active(tg::GroupDetails {
        kind: tg::GroupKind::Group,
        members: Some(12),
        role,
        protected: false,
        admin: Box::new([]),
        personal: None,
        defaults: None,
        community: false,
    })
}

fn set_rights(lab: &mut Lab, info: tg::GroupInfo) {
    let scope = lab.app.model.scope;
    let groups = vec![(GROUP, info.into())];
    lab.app.model.ingest(scope, Update::Groups(groups));
}

/// The chat of a group in which this account may add people.
fn stand(temp: &tempfile::TempDir) -> Lab {
    let mut lab = Lab::new(crate::lab_dir(temp).unwrap().join("invite"), true);
    lab.ctx.enable_accesskit();
    set_rights(&mut lab, rights(Some(tg::GroupRole::Member)));
    lab.app.model.open(GROUP);
    lab.app.go(Page::Chats);
    lab.app.settings.profile = true;
    lab.app.model.notice = None;
    lab.draw(vec![]);
    lab.draw(vec![]);
    lab
}

/// Everything up to the last step, by pointer.
fn confirmed(temp: &tempfile::TempDir, people: &[&str]) -> Lab {
    let mut lab = stand(temp);
    click(&mut lab, OPEN);
    for person in people {
        click(&mut lab, person);
    }
    click(&mut lab, "Далее");
    assert_eq!(lab.app.model.invite.step(), Step::Confirm);
    lab
}

fn wait(lab: &mut Lab, seconds: f64) {
    let time = lab.ctx.input(|i| i.time) + seconds;
    lab.draw_input(RawInput {
        time: Some(time),
        ..Default::default()
    });
    lab.draw(vec![]);
}

/// A deliberate click, some time after its button has appeared.
fn click(lab: &mut Lab, label: &str) {
    lab.draw(vec![]);
    wait(lab, 0.6);
    lab.click(label);
}

fn answer(lab: &mut Lab, outcome: GroupInvitation) {
    let Some(Command::InviteToGroup { request, .. }) = lab.app.model.commands.pop() else {
        panic!("no request")
    };
    let scope = lab.app.model.scope;
    let event = Update::GroupInvitation { request, outcome };
    lab.app.model.ingest(scope, event);
}

/// Confirm, but keep the request from the stand, which would answer it.
fn held(lab: &mut Lab) -> std::sync::Weak<()> {
    lab.app.model.send_invites();
    let commands = &lab.app.model.commands;
    let Some(Command::InviteToGroup { ticket, .. }) = commands.last() else {
        panic!("no request")
    };
    ticket.clone()
}

/// Draw with the queued request put aside.
fn aside(lab: &mut Lab, act: impl FnOnce(&mut Lab)) {
    let commands = std::mem::take(&mut lab.app.model.commands);
    act(lab);
    lab.app.model.commands = commands;
}

fn key(key: Key, pressed: bool) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Default::default(),
    }
}

/// A deliberate press, some time after its control has appeared.
fn press(lab: &mut Lab, pressed: Key) {
    wait(lab, 0.6);
    hit(lab, pressed);
}

fn hit(lab: &mut Lab, pressed: Key) {
    lab.draw(vec![key(pressed, true)]);
    lab.draw(vec![key(pressed, false)]);
    lab.draw(vec![]);
}

/// The held request has reached the worker, and nobody answers it.
fn leaves(lab: &mut Lab) {
    lab.app.model.commands.clear();
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Default::default(),
    }
}

fn click_at(lab: &mut Lab, pos: Pos2) {
    lab.draw(vec![Event::PointerMoved(pos), button(pos, true)]);
    lab.draw(vec![button(pos, false)]);
}

/// Texts with their places which are really on the screen.
fn texts(lab: &mut Lab) -> Vec<(String, Rect)> {
    lab.draw(vec![]);
    let screen = Rect::from_min_size(Pos2::ZERO, lab.viewport);
    let out = lab.draw(vec![]);
    out.shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Text(t) => {
                let bounds = crate::text_layout_bounds(t);
                let clip = s.clip_rect.intersect(screen);
                (clip.top() <= bounds.top() && bounds.bottom() <= clip.bottom())
                    .then(|| (t.galley.text().to_owned(), bounds))
            }
            _ => None,
        })
        .collect()
}

fn shows(lab: &mut Lab, text: &str) -> bool {
    texts(lab).iter().any(|(found, _)| found.contains(text))
}

/// People marked as possible members.
fn marks(lab: &mut Lab) -> usize {
    texts(lab).iter().filter(|(text, _)| text == "?").count()
}

fn place(lab: &mut Lab, label: &str) -> Pos2 {
    let size = lab.viewport;
    let texts = texts(lab);
    let found = texts.iter().find(|(text, _)| text == label);
    let (_, place) = found.unwrap_or_else(|| panic!("{label} at {size:?}"));
    assert!(place.left() >= 0. && place.right() <= size.x, "{label}");
    place.center()
}

/// The name of the control with the keyboard focus, as a screen reader gets it.
fn focused(lab: &mut Lab) -> Option<String> {
    let update = lab.draw(vec![]).platform_output.accesskit_update.unwrap();
    let (_, node) = update.nodes.iter().find(|(id, _)| *id == update.focus)?;
    node.label().or(node.value()).map(str::to_owned)
}

fn tab_to(lab: &mut Lab, label: &str) {
    for _ in 0..60 {
        if focused(lab).as_deref() == Some(label) {
            return;
        }
        press(lab, Key::Tab);
    }
    let (size, texts) = (lab.viewport, texts(lab));
    panic!("Tab does not reach {label} at {size:?}: {texts:?}");
}

fn step(lab: &Lab) -> Step {
    lab.app.model.invite.step()
}

fn idle(lab: &Lab) -> bool {
    let invite = &lab.app.model.invite;
    invite.running().is_none() && invite.report().is_none()
}

#[test]
fn people_are_added_after_the_confirmation_and_the_missing_are_named() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = confirmed(&temp, &[FAR, NAMELESS, "Елена"]);
    for text in [TITLE, FAR, NAMELESS, "Елена", "Выбранные люди: 3"] {
        assert!(shows(&mut lab, text), "{text}");
    }
    assert!(shows(&mut lab, "Показать им последние сообщения (до 100)"));
    click(&mut lab, "Добавить");
    // The stand answers one request in a frame.
    for _ in 0..3 {
        lab.draw(vec![]);
    }
    assert!(lab.app.page == Page::Chats);
    assert_eq!(lab.app.model.primary, Some(GROUP));
    for text in [
        REPORT,
        "Добавлено: 2 из 3.",
        "Настройки приватности",
        "Приглашения и ссылки никому не отправлены.",
    ] {
        assert!(shows(&mut lab, text), "{text}");
    }
    // Neither an early key nor a click beside the window closes it.
    hit(&mut lab, Key::Enter);
    hit(&mut lab, Key::Escape);
    assert!(shows(&mut lab, REPORT));
    wait(&mut lab, 0.6);
    click_at(&mut lab, Pos2::new(3., 940.));
    assert!(shows(&mut lab, REPORT));
    assert_eq!(focused(&mut lab).as_deref(), Some("Понятно"));
    press(&mut lab, Key::Enter);
    assert!(!shows(&mut lab, REPORT) && idle(&lab));
    let composer = crate::chat_keys::composer_id(lab.app.model.scope, GROUP);
    assert!(lab.ctx.memory(|memory| memory.has_focus(composer)));
    // Everyone has been asked for, so the next choice starts empty.
    click(&mut lab, OPEN);
    assert!(lab.app.model.invite.pick.chosen().is_empty());
}

#[test]
fn a_second_click_at_the_same_place_confirms_nothing() {
    for size in SIZES {
        // Within the system's double click, after it, and much later.
        for (pause, counts) in [(0., false), (0.2, false), (0.4, false), (0.7, true)] {
            let temp = tempfile::tempdir().unwrap();
            let mut lab = stand(&temp);
            click(&mut lab, OPEN);
            click(&mut lab, FAR);
            lab.viewport = size;
            let next = place(&mut lab, "Далее");
            // Where the button will be, whatever the window looks like.
            lab.app.model.invite.ask_confirm();
            let add = place(&mut lab, "Добавить");
            assert!(lab.app.model.invite_back());
            lab.draw(vec![]);
            wait(&mut lab, 1.);
            click_at(&mut lab, next);
            assert_eq!(step(&lab), Step::Confirm);
            lab.draw(vec![]);
            wait(&mut lab, pause);
            click_at(&mut lab, next);
            assert!(idle(&lab) && lab.app.model.notice.is_none(), "{size:?}");
            if step(&lab) == Step::People {
                // It fell on «Назад», which it may only do on purpose.
                assert!(counts);
                continue;
            }
            // The worst case: exactly on the button which adds people.
            let temp = tempfile::tempdir().unwrap();
            let mut lab = confirmed(&temp, &[FAR]);
            lab.viewport = size;
            lab.app.model.invite_back();
            lab.draw(vec![]);
            lab.app.model.invite.ask_confirm();
            lab.draw(vec![]);
            wait(&mut lab, pause);
            click_at(&mut lab, add);
            lab.draw(vec![]);
            assert_eq!(lab.app.model.notice.is_some(), counts, "{size:?} {pause}");
        }
    }
}

#[test]
fn the_pair_of_clicks_does_not_stop_what_it_has_started() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = confirmed(&temp, &[FAR]);
    wait(&mut lab, 0.6);
    held(&mut lab);
    aside(&mut lab, |lab| {
        let stop = place(lab, "Остановить");
        click_at(lab, stop);
        assert!(lab.app.model.invite.running().unwrap().stop.is_none());
        wait(lab, 0.6);
        click_at(lab, stop);
        assert!(lab.app.model.invite.running().unwrap().stop.is_some());
    });
}

/// Where the system gives more time for the second click, it stays a part of
/// the pair even after the pause of the new step.
#[test]
fn a_very_slow_double_click_is_refused_too() {
    let temp = tempfile::tempdir().unwrap();
    for (delay, counts) in [(1.5, false), (0.3, true)] {
        let mut lab = confirmed(&temp, &[FAR]);
        let options = |o: &mut egui::Options| o.input_options.max_double_click_delay = delay;
        lab.ctx.options_mut(options);
        let add = place(&mut lab, "Добавить");
        for _ in 0..2 {
            wait(&mut lab, 0.4);
            click_at(&mut lab, add);
        }
        lab.draw(vec![]);
        assert_eq!(lab.app.model.notice.is_some(), counts, "{delay}");
    }
}

#[test]
fn the_keyboard_alone_is_enough_and_a_held_key_confirms_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp);
    tab_to(&mut lab, OPEN);
    // Held from here on: neither a person nor a step is chosen with it.
    for _ in 0..5 {
        lab.draw(vec![key(Key::Enter, true)]);
    }
    lab.draw(vec![key(Key::Enter, false)]);
    assert_eq!(step(&lab), Step::People);
    assert!(lab.app.model.invite.pick.chosen().is_empty());
    assert_eq!(focused(&mut lab).as_deref(), Some("Поиск по имени"));
    for part in ["анна", "еле"] {
        lab.draw(vec![Event::Text(part.into())]);
        press(&mut lab, Key::Enter);
    }
    tab_to(&mut lab, "Далее");
    lab.draw(vec![key(Key::Enter, true)]);
    for _ in 0..3 {
        wait(&mut lab, 0.6);
        lab.draw(vec![key(Key::Enter, true)]);
    }
    lab.draw(vec![key(Key::Enter, false)]);
    // The keyboard waits on the harmless button, and the held key is ignored.
    assert_eq!(step(&lab), Step::Confirm);
    assert_eq!(focused(&mut lab).as_deref(), Some("Назад"));
    tab_to(&mut lab, "Добавить");
    // The same key, held since another control had the keyboard.
    lab.ctx.input_mut(|i| i.keys_down.insert(Key::Enter));
    lab.draw(vec![key(Key::Enter, true)]);
    lab.draw(vec![key(Key::Enter, false)]);
    assert!(step(&lab) == Step::Confirm && idle(&lab));
    press(&mut lab, Key::Enter);
    lab.draw(vec![]);
    assert!(lab.app.page == Page::Chats);
    assert!(shows(&mut lab, "Все выбранные люди добавлены в группу."));
}

#[test]
fn escape_goes_one_step_back_and_cancel_forgets_the_choice() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = confirmed(&temp, &[FAR]);
    press(&mut lab, Key::Escape);
    assert!(step(&lab) == Step::People && lab.app.page == Page::Contacts);
    press(&mut lab, Key::Escape);
    assert!(lab.app.page == Page::Chats && step(&lab) == Step::Closed);
    click(&mut lab, OPEN);
    assert_eq!(lab.app.model.invite.pick.chosen().len(), 1);
    click(&mut lab, "Далее");
    click(&mut lab, "Отмена");
    lab.draw(vec![]);
    assert!(lab.app.page == Page::Chats && idle(&lab));
    click(&mut lab, OPEN);
    assert!(lab.app.model.invite.pick.chosen().is_empty());
    // The contact page itself is not affected.
    press(&mut lab, Key::Escape);
    lab.app.go(Page::Contacts);
    lab.draw(vec![]);
    assert!(shows(&mut lab, "Новая группа"));
}

#[test]
fn escape_leaves_a_running_series_and_the_details_lead_back_to_it() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = confirmed(&temp, &[FAR, NAMELESS]);
    let ticket = held(&mut lab);
    aside(&mut lab, |lab| {
        assert!(shows(lab, "Обработано: 0 из 2"));
        assert_eq!(focused(lab).as_deref(), Some("Остановить"));
        press(lab, Key::Escape);
        assert!(lab.app.page == Page::Chats && ticket.strong_count() == 1);
        click(lab, "Добавление людей…");
        click(lab, "Остановить");
        assert_eq!(ticket.strong_count(), 0);
        assert!(shows(lab, "Ждём ответ на последний."));
        click(lab, "К чатам");
        assert!(lab.app.page == Page::Chats);
    });
    let told = vec![(PeerId(900_001), Invited::Added)];
    answer(&mut lab, GroupInvitation::Answered(told));
    assert!(lab.app.model.commands.is_empty());
    for text in [
        REPORT,
        "Вы остановили добавление.",
        "Запрос не отправлялся.",
    ] {
        assert!(shows(&mut lab, text), "{text}");
    }
}

#[test]
fn the_button_and_the_last_step_need_known_rights() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp);
    set_rights(&mut lab, rights(None));
    assert!(!shows(&mut lab, OPEN) && shows(&mut lab, "Группа · 12 участников"));
    set_rights(&mut lab, rights(Some(tg::GroupRole::Owner)));
    assert!(shows(&mut lab, OPEN));

    let mut lab = confirmed(&temp, &[FAR]);
    wait(&mut lab, 0.6);
    let add = place(&mut lab, "Добавить");
    set_rights(&mut lab, tg::GroupInfo::Left);
    click_at(&mut lab, add);
    assert!(idle(&lab));
    assert!(!texts(&mut lab).iter().any(|(text, _)| text == "Добавить"));
    assert!(shows(
        &mut lab,
        "В эту группу сейчас нельзя добавлять людей."
    ));
    click(&mut lab, "К чатам");
    assert!(lab.app.page == Page::Chats);
}

#[test]
fn a_name_changed_under_the_pointer_must_be_seen_first() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = confirmed(&temp, &[FAR]);
    wait(&mut lab, 0.6);
    let add = place(&mut lab, "Добавить");
    lab.draw(vec![Event::PointerMoved(add), button(add, true)]);
    let dialogs = lab.app.model.dialogs.iter_mut();
    let group = dialogs.into_iter().find(|d| d.peer == GROUP).unwrap();
    group.title = "Другая группа".into();
    lab.draw(vec![button(add, false)]);
    lab.draw(vec![]);
    assert!(step(&lab) == Step::Confirm && idle(&lab));
    assert!(shows(&mut lab, "Другая группа"));
    wait(&mut lab, 0.6);
    click_at(&mut lab, add);
    assert_ne!(step(&lab), Step::Confirm);
}

/// The place of the button does not change with the group or the people, so
/// only time tells that a press is meant for them.
#[test]
fn another_group_name_or_choice_starts_the_pause_again() {
    fn title(lab: &mut Lab) {
        let dialogs = lab.app.model.dialogs.iter_mut();
        let group = dialogs.into_iter().find(|d| d.peer == GROUP).unwrap();
        group.title = "Другая группа".into();
    }
    fn people(lab: &mut Lab) {
        let m = &mut lab.app.model;
        let mut contacts = crate::model::fixture::contacts(m);
        contacts.retain(|contact| contact.name != FAR);
        m.contacts.leave();
        m.request_contacts();
        let Some(Command::Contacts { request }) = m.commands.pop() else {
            panic!("no contact request")
        };
        m.ingest(m.scope, Update::Contacts { request, contacts });
        assert_eq!(m.invite.pick.gone(), 1);
    }
    let changes = [
        (title as fn(&mut Lab), "Другая группа"),
        (people, "Больше нет в контактах"),
    ];
    for (change, seen) in changes {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = confirmed(&temp, &[FAR, "Елена"]);
        wait(&mut lab, 0.6);
        change(&mut lab);
        assert!(shows(&mut lab, seen));
        let add = place(&mut lab, "Добавить");
        click_at(&mut lab, add);
        lab.draw(vec![]);
        assert!(step(&lab) == Step::Confirm && idle(&lab), "{seen}");
        wait(&mut lab, 0.6);
        click_at(&mut lab, add);
        assert_ne!(step(&lab), Step::Confirm, "{seen}");
    }
}

#[test]
fn a_lost_connection_keeps_the_advice_on_the_screen() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = confirmed(&temp, &[FAR]);
    let ticket = held(&mut lab);
    leaves(&mut lab);
    lab.app.worker_lost(&lab.ctx.clone(), Failure::Stopped);
    assert!(lab.app.page == Page::Login && ticket.strong_count() == 0);
    assert!(shows(&mut lab, UNCERTAIN) && !shows(&mut lab, FAR));
}

/// A chosen series in a real profile, with its request on the way.
fn profile(root: &std::path::Path) -> (Lab, std::sync::Weak<()>) {
    let mut lab = slot_lab(root, true);
    // Without its owner the slot could be left, but not opened again.
    let store = &lab.app.local.as_ref().unwrap().store;
    let owner = oblique_store::Record::Owner(1);
    store.write(owner, &1i64.to_le_bytes()).unwrap();
    let m = &mut lab.app.model;
    crate::model::fixture::load(m, 3, 4);
    // The first chat plays the group. Nothing here reaches a worker.
    let first = m.dialogs.iter_mut().find(|d| d.peer.0 == 1).unwrap();
    first.group = Some(rights(Some(tg::GroupRole::Owner)).into());
    m.invite_to(PeerId(1));
    m.invite.pick.toggle(PeerId(900_001), FAR);
    m.invite.ask_confirm();
    m.invite_target();
    m.invite.pick.seen();
    let ticket = held(&mut lab);
    (lab, ticket)
}

#[test]
fn switching_the_account_revokes_at_once_and_loses_no_result() {
    let dir = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&dir).unwrap().join("switch");
    let (mut lab, ticket) = profile(&root);
    let ctx = lab.ctx.clone();
    let active = lab.app.settings.active;
    lab.app.switch(&ctx, 7);
    assert!(ticket.strong_count() == 0 && lab.app.pending.is_none());
    let notice = |lab: &Lab| lab.app.model.notice.clone().unwrap_or_default();
    assert!(notice(&lab).contains("дождитесь ответа Telegram"));
    let reason = Invited::Missed(InviteRefusal::Privacy);
    let told = vec![(PeerId(900_001), reason)];
    answer(&mut lab, GroupInvitation::Answered(told));
    // Known now, but nobody has read it yet.
    lab.app.switch(&ctx, 7);
    assert!(lab.app.pending.is_none() && notice(&lab).contains("кого Telegram не добавил"));
    assert_eq!(lab.app.settings.active, active);
    lab.app.model.close_invite_report();
    lab.app.model.notice = None;
    lab.app.switch(&ctx, 7);
    wait_for_slot(&mut lab);
    assert_eq!(lab.app.settings.active, 7);
    assert!(lab.app.model.notice.is_none());
    lab.app.local.take().unwrap().finish();

    // Without a connection there is no answer to wait for. The advice waits
    // where it belongs.
    let root = crate::lab_dir(&dir).unwrap().join("offline");
    let (mut lab, _) = profile(&root);
    leaves(&mut lab);
    let scope = lab.app.model.scope;
    lab.app.model.ingest(scope, Update::Auth(Auth::Offline));
    lab.app.switch(&lab.ctx.clone(), 7);
    wait_for_slot(&mut lab);
    assert_eq!((lab.app.settings.active, notice(&lab)), (7, String::new()));
    lab.app.switch(&lab.ctx.clone(), 1);
    wait_for_slot(&mut lab);
    assert_eq!((lab.app.settings.active, &*notice(&lab)), (1, UNCERTAIN));
    assert!(lab.app.model.error && lab.app.model.invite.report().is_none());
    lab.app.local.take().unwrap().finish();
}

#[test]
fn locking_revokes_at_once_and_leaves_the_advice_without_names() {
    let dir = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&dir).unwrap().join("lock");
    let (mut lab, ticket) = profile(&root);
    leaves(&mut lab);
    lab.app
        .request_protection_with(&lab.ctx.clone(), AfterSave::Lock, |_, _, _| Ok(()));
    assert_eq!(ticket.strong_count(), 0);
    let invite = &lab.app.model.invite;
    assert!(invite.pick.chosen().is_empty() && invite.report().is_none());
    wait_for_slot(&mut lab);
    // A locked profile tells nothing. The unlocked one will.
    assert!(lab.app.page == Page::Unlock && lab.app.model.notice.is_none());
    assert_eq!(lab.app.advice[&1], UNCERTAIN);
}

#[test]
fn signing_out_revokes_the_permission_before_the_session_ends() {
    let dir = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&dir).unwrap().join("sign-out");
    let (mut lab, ticket) = profile(&root);
    leaves(&mut lab);
    // The worker is idle, and the stand keeps every command from it.
    lab.app.startup.lab = true;
    super::network::attach_idle_worker(&mut lab);
    lab.app.go(Page::SignOut);
    lab.draw(vec![]);
    assert_eq!(ticket.strong_count(), 1);
    click(&mut lab, "Завершить этот сеанс");
    assert_eq!(ticket.strong_count(), 0);
    let notice = lab.app.model.notice.clone().unwrap();
    assert!(notice.contains(UNCERTAIN) && !notice.contains(FAR));
    lab.app.client.take().unwrap().shutdown().unwrap();
    lab.app.local.take().unwrap().finish();
}

#[test]
fn every_step_fits_small_windows_and_large_scales() {
    for size in SIZES.into_iter().chain([vec2(2560., 1440.)]) {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = stand(&temp);
        lab.viewport = size;
        lab.app.settings.profile = false;
        lab.app.model.details = Some((GROUP, egui::Id::unique("opener")));
        click(&mut lab, OPEN);
        assert!(lab.app.model.details.is_none());
        for person in [FAR, NAMELESS] {
            tab_to(&mut lab, person);
            press(&mut lab, Key::Space);
        }
        for label in ["Далее", "Назад", "Отмена", TITLE] {
            place(&mut lab, label);
        }
        click(&mut lab, "Далее");
        for label in ["Добавить", "Назад", "Отмена", TITLE] {
            place(&mut lab, label);
        }
        // The people may need scrolling to in the smallest window.
        for _ in 0..8 {
            if !shows(&mut lab, FAR) {
                press(&mut lab, Key::Tab);
            }
        }
        place(&mut lab, FAR);
        held(&mut lab);
        aside(&mut lab, |lab| {
            for label in ["Остановить", "К чатам", "Обработано: 0 из 2", TITLE]
            {
                place(lab, label);
            }
        });
        let limited = InviteRefusal::Limited;
        answer(&mut lab, GroupInvitation::Declined(limited));
        lab.draw(vec![]);
        lab.draw(vec![]);
        for label in ["Никто не добавлен", FAR, "Понятно"] {
            place(&mut lab, label);
        }
        assert!(shows(&mut lab, "Telegram временно не даёт"), "{size:?}");
    }
}

#[test]
fn the_longest_report_keeps_its_button_in_sight() {
    for size in SIZES {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = stand(&temp);
        let dialogs = lab.app.model.dialogs.iter_mut();
        let group = dialogs.into_iter().find(|d| d.peer == GROUP).unwrap();
        group.title = "Длинное название ".repeat(8).trim().into();
        click(&mut lab, OPEN);
        for person in [FAR, NAMELESS, "Елена"] {
            click(&mut lab, person);
        }
        click(&mut lab, "Далее");
        lab.viewport = size;
        held(&mut lab);
        answer(&mut lab, GroupInvitation::Unknown);
        for _ in 0..3 {
            lab.draw(vec![]);
        }
        for label in ["Добавление не подтверждено", FAR] {
            place(&mut lab, label);
        }
        click(&mut lab, "Понятно");
        assert!(idle(&lab), "{size:?}");
        lab.viewport = SIZES[0];
        click(&mut lab, OPEN);
        let doubt = "Прошлое добавление в эту группу не подтверждено. Люди со знаком «?»";
        assert!(shows(&mut lab, doubt));
        assert_eq!(marks(&mut lab), 1);
        // The unanswered person is not ticked again by itself, and the others
        // have nothing to do with the doubt.
        assert_eq!(lab.app.model.invite.pick.chosen().len(), 2);
        click(&mut lab, "Далее");
        assert!(!shows(&mut lab, doubt) && marks(&mut lab) == 0);
        click(&mut lab, "Назад");
        click(&mut lab, FAR);
        click(&mut lab, "Далее");
        assert!(shows(&mut lab, doubt));
        assert_eq!(marks(&mut lab), 1);
        let nodes = lab.draw(vec![]).platform_output.accesskit_update.unwrap();
        let spoken = format!("{FAR}. Возможно, уже в группе");
        let mut labels = nodes.nodes.iter().filter_map(|(_, node)| node.value());
        assert!(labels.any(|label| label == spoken));
        for size in SIZES {
            lab.viewport = size;
            for label in ["Добавить", "Назад"] {
                place(&mut lab, label);
            }
        }
    }
}

fn at(lab: &mut Lab, time: f64, events: Vec<Event>) {
    lab.draw_input(RawInput {
        time: Some(time),
        events,
        ..Default::default()
    });
}

/// The person writes in the group while the last answer comes.
#[test]
fn a_report_waits_for_the_end_of_a_word_and_survives_the_next_space() {
    for last in [Key::Space, Key::Enter] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = confirmed(&temp, &[FAR, NAMELESS]);
        held(&mut lab);
        let composer = crate::chat_keys::composer_id(lab.app.model.scope, GROUP);
        aside(&mut lab, |lab| {
            click(lab, "К чатам");
            lab.ctx.memory_mut(|m| m.request_focus(composer));
            lab.draw(vec![]);
            lab.draw(vec![Event::Text("Всем ".into())]);
        });
        let refused = GroupInvitation::Declined(InviteRefusal::Limited);
        answer(&mut lab, refused);
        let mut time = lab.ctx.input(|i| i.time);
        let mut write = |lab: &mut Lab, text: &str| {
            for letter in text.chars() {
                time += 0.1;
                at(lab, time, vec![Event::Text(letter.into())]);
            }
            time
        };
        let quiet = |lab: &Lab| lab.ctx.memory(|m| m.top_modal_layer().is_none());
        // Not one letter goes to the window instead of the message.
        let end = write(&mut lab, "привет");
        assert!(quiet(&lab));
        let draft = |lab: &Lab| lab.app.model.drafts[&GROUP.0].to_string();
        assert_eq!(draft(&lab), "Всем привет");
        at(&mut lab, end + 0.4, vec![]);
        assert!(quiet(&lab));
        at(&mut lab, end + 0.6, vec![]);
        lab.draw(vec![]);
        assert!(shows(&mut lab, "Никто не добавлен"));
        // After a pause the writing goes on. Its last key would press the
        // button, but nobody has read anything yet.
        time = end + 2.;
        let mut write = |lab: &mut Lab, text: &str| {
            for letter in text.chars() {
                time += 0.1;
                at(lab, time, vec![Event::Text(letter.into())]);
            }
            time
        };
        let end = write(&mut lab, "друзья");
        let text = (last == Key::Space).then(|| Event::Text(" ".into()));
        let events: Vec<_> = [key(last, true)].into_iter().chain(text).collect();
        at(&mut lab, end + 0.1, events.clone());
        at(&mut lab, end + 0.2, vec![key(last, false)]);
        assert!(lab.app.model.invite.report().is_some(), "{last:?}");
        // A quiet moment later the same key is meant for the window.
        at(&mut lab, end + 1., events);
        at(&mut lab, end + 1.1, vec![key(last, false)]);
        assert!(idle(&lab), "{last:?}");
        assert_eq!(draft(&lab), "Всем привет");
    }
}

/// The next report takes the place of the closed one, with the same button.
#[test]
fn every_report_has_its_own_pause() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp);
    let mut series = |outcome| {
        let m = &mut lab.app.model;
        m.invite_to(GROUP);
        m.invite.pick.toggle(PeerId(900_001), FAR);
        m.invite.ask_confirm();
        m.invite_target();
        m.invite.pick.seen();
        held(&mut lab);
        answer(&mut lab, outcome);
        lab.app.model.invite.leave();
    };
    let silent = vec![(PeerId(900_001), Invited::Unmentioned)];
    series(GroupInvitation::Answered(silent));
    series(GroupInvitation::Declined(InviteRefusal::Limited));
    lab.draw(vec![]);
    // Telegram has not refused anyone here.
    assert!(shows(&mut lab, "Добавление не подтверждено"));
    press(&mut lab, Key::Enter);
    hit(&mut lab, Key::Enter);
    assert!(shows(&mut lab, "Никто не добавлен"));
    press(&mut lab, Key::Enter);
    assert!(idle(&lab));
}

/// The window of the details closes under the pointer, and the contacts, which
/// are loaded already, appear there.
#[test]
fn a_double_click_on_the_button_in_the_details_ticks_nobody() {
    for size in SIZES
        .into_iter()
        .chain([vec2(600., 500.), vec2(500., 800.)])
    {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = stand(&temp);
        lab.app.go(Page::Contacts);
        lab.draw(vec![]);
        lab.draw(vec![]);
        lab.app.go(Page::Chats);
        lab.viewport = size;
        lab.app.settings.profile = false;
        lab.app.model.details = Some((GROUP, egui::Id::unique("opener")));
        let open = place(&mut lab, OPEN);
        click_at(&mut lab, open);
        lab.draw(vec![]);
        lab.draw(vec![]);
        wait(&mut lab, 0.35);
        click_at(&mut lab, open);
        lab.draw(vec![]);
        assert!(step(&lab) == Step::People, "{size:?}");
        assert!(lab.app.model.invite.pick.chosen().is_empty(), "{size:?}");
        // The row itself works a moment later.
        click(&mut lab, FAR);
        assert_eq!(lab.app.model.invite.pick.chosen().len(), 1);
    }
}

/// A minimised window is not drawn, but the confirmed people are added now and
/// not hours later.
#[test]
fn a_hidden_window_goes_on_with_the_series() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = confirmed(&temp, &[FAR, NAMELESS, "Елена"]);
    lab.app.model.send_invites();
    let mut time = lab.ctx.input(|i| i.time);
    let mut hidden = |lab: &mut Lab| {
        time += 1.;
        let raw = RawInput {
            time: Some(time),
            ..Default::default()
        };
        let (ctx, app) = (lab.ctx.clone(), &mut lab.app);
        let mut frame = eframe::Frame::_new_kittest();
        let _ = ctx.run_logic(&raw, |ctx| app.logic(ctx, &mut frame));
    };
    // Nothing leaves behind the cover of a lock which cannot save.
    lab.app.shield = Some(AfterSave::Close);
    hidden(&mut lab);
    assert_eq!(lab.app.model.commands.len(), 1);
    lab.app.shield = None;
    // The stand answers one request at a time.
    for done in 1..=2 {
        hidden(&mut lab);
        assert_eq!(lab.app.model.invite.running().unwrap().done(), done);
    }
    hidden(&mut lab);
    assert_eq!(lab.app.model.invite.report().unwrap().added(), 2);
    assert!(lab.app.model.commands.is_empty());
}

#[test]
fn a_long_report_can_be_read_by_keyboard() {
    for size in [SIZES[0], SIZES[3]] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = stand(&temp);
        lab.app.model.invite_to(GROUP);
        for n in 0..30 {
            let pick = &mut lab.app.model.invite.pick;
            pick.toggle(PeerId(910_000 + n), &format!("Человек {n:02}"));
        }
        lab.app.model.invite.ask_confirm();
        lab.app.model.invite_target();
        lab.app.model.invite.pick.seen();
        held(&mut lab);
        lab.viewport = size;
        answer(&mut lab, GroupInvitation::Declined(InviteRefusal::Limited));
        lab.draw(vec![]);
        lab.draw(vec![]);
        assert!(!shows(&mut lab, "Человек 29"), "{size:?}");
        assert_eq!(focused(&mut lab).as_deref(), Some("Понятно"));
        tab_to(&mut lab, "Человек 29. Запрос не отправлялся.");
        assert!(shows(&mut lab, "Человек 29"), "{size:?}");
        tab_to(&mut lab, "Понятно");
        press(&mut lab, Key::Enter);
        assert!(idle(&lab));
    }
}

/// Two people with long names which differ only at the end.
#[test]
fn long_names_are_told_apart_before_the_confirmation() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp);
    lab.app.go(Page::Contacts);
    lab.draw(vec![]);
    lab.app.model.invite_to(GROUP);
    let long = "Александр Константинопольский-Задунайский (работа, ";
    let endless = "Имя ".repeat(40);
    for (id, name) in [(910_001, "старый)"), (910_002, "новый)")] {
        let pick = &mut lab.app.model.invite.pick;
        pick.toggle(PeerId(id), &format!("{long}{name}"));
    }
    let pick = &mut lab.app.model.invite.pick;
    pick.toggle(PeerId(910_003), endless.trim());
    lab.app.model.invite.ask_confirm();
    let mut seen = 0;
    for size in SIZES {
        lab.viewport = size;
        lab.draw(vec![]);
        let out = lab.draw(vec![]);
        for s in &out.shapes {
            let Shape::Text(text) = &s.shape else {
                continue;
            };
            let name = text.galley.text();
            if !name.starts_with("Александр") && !name.starts_with("Имя ") {
                continue;
            }
            // Nothing is cut without a sign of it.
            let bounds = crate::text_layout_bounds(text);
            assert!(bounds.right() <= s.clip_rect.right() + 0.5, "{size:?}");
            let narrow = size.x < 500. || name.starts_with("Имя ");
            assert_eq!(text.galley.elided, narrow, "{size:?} {name}");
            seen += 1;
        }
    }
    assert!(seen >= SIZES.len());
    // The pointer shows the rest.
    lab.viewport = SIZES[0];
    let pos = place(&mut lab, endless.trim());
    lab.draw(vec![Event::PointerMoved(pos)]);
    for _ in 0..3 {
        wait(&mut lab, 1.);
    }
    let texts = texts(&mut lab);
    let shown = texts.iter().filter(|(text, _)| text == endless.trim());
    assert_eq!(shown.count(), 2);
}

#[test]
fn a_result_is_announced_once_on_another_page() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = confirmed(&temp, &[FAR, NAMELESS]);
    held(&mut lab);
    lab.app.go(Page::Settings);
    let line = "Результат ждёт на странице чатов.";
    aside(&mut lab, |lab| assert!(!shows(lab, line)));
    answer(&mut lab, GroupInvitation::Declined(InviteRefusal::Limited));
    assert!(shows(&mut lab, line) && !lab.app.model.error);
    // Closed on purpose, it does not come again.
    lab.app.model.notice = None;
    assert!(!shows(&mut lab, line));
    lab.app.go(Page::Chats);
    lab.draw(vec![]);
    assert!(shows(&mut lab, "Никто не добавлен"));
    click(&mut lab, "Понятно");
    assert!(idle(&lab));

    // Left on the screen, it goes together with the report.
    let mut lab = confirmed(&temp, &[FAR]);
    held(&mut lab);
    lab.app.go(Page::About);
    answer(&mut lab, GroupInvitation::Unknown);
    assert!(shows(&mut lab, line));
    lab.app.go(Page::Chats);
    lab.draw(vec![]);
    click(&mut lab, "Понятно");
    assert!(!shows(&mut lab, line) && lab.app.model.notice.is_none());
}

#[test]
fn streamer_mode_hides_the_people_and_the_group_in_every_step() {
    use crate::streamer::{EVERYWHERE, MODE};
    let temp = tempfile::tempdir().unwrap();
    let mut lab = confirmed(&temp, &[FAR, NAMELESS]);
    lab.app.settings.theme.streamer = Default::default();
    lab.app.settings.theme.streamer.set(MODE | EVERYWHERE, true);
    let hidden = |lab: &mut Lab| {
        lab.draw(vec![]);
        let out = lab.draw(vec![]);
        let update = out.platform_output.accesskit_update.unwrap();
        let spoken = update.nodes.iter().flat_map(|(_, node)| {
            let texts = [node.label(), node.value(), node.description()];
            texts.map(|text| text.unwrap_or_default().to_owned())
        });
        let drawn = out.shapes.iter().filter_map(|s| match &s.shape {
            Shape::Text(t) => Some(t.galley.text().to_owned()),
            _ => None,
        });
        let all: Vec<_> = spoken.chain(drawn).collect();
        assert!(all.iter().any(|text| text.contains("•••")));
        // The letter of a picture would be the whole text.
        let secret = |text: &String| {
            let secrets = ["Анна", NAMELESS, TITLE];
            text == "А" || secrets.iter().any(|secret| text.contains(secret))
        };
        !all.iter().any(secret)
    };
    assert!(hidden(&mut lab), "the last step");
    click(&mut lab, "Назад");
    assert!(hidden(&mut lab), "the choice");
    click(&mut lab, "Далее");
    held(&mut lab);
    aside(&mut lab, |lab| assert!(hidden(lab), "the progress"));
    answer(&mut lab, GroupInvitation::Declined(InviteRefusal::Limited));
    lab.draw(vec![]);
    lab.draw(vec![]);
    assert!(shows(&mut lab, "Никто не добавлен"));
    assert!(hidden(&mut lab), "the report");
}

/// The window was busy, and egui gives the click to the place where the pointer
/// has gone in the meantime.
#[test]
fn a_click_on_something_else_adds_nobody() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = confirmed(&temp, &[FAR]);
    for label in ["Отмена", "Назад", TITLE] {
        super::chat_removal::drift(&mut lab, label, "Добавить");
        assert_eq!(lab.app.model.invite.step(), Step::Confirm, "{label}");
    }
    click(&mut lab, "Добавить");
    assert_ne!(lab.app.model.invite.step(), Step::Confirm);
}
