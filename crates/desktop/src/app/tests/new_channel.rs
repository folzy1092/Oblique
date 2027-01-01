//! The real form on the offline stand, without a worker or a network.
use super::new_group::{button, click, focused, key, press, shows, stand, tab_to, texts, wait};
use super::*;
use crate::model::new_channel::{CREATED, Step, Trouble, UNCERTAIN, WAIT, explain};
use egui::Key;
use tg::{ChannelCreation, ChannelRefusal, Event as Telegram, Failure};

const TITLE: &str = "Канал о прогулках";
const ABOUT: &str = "Маршруты";
const OPEN: &str = "Новый канал";
const NAME: &str = "Название канала";
const DESCRIPTION: &str = "Описание (необязательно)";

/// The form with both texts typed.
fn written(lab: &mut Lab) {
    click(lab, OPEN);
    lab.draw(vec![Event::Text(TITLE.into())]);
    press(lab, Key::Enter);
    lab.draw(vec![Event::Text(ABOUT.into())]);
}

/// Take the request before the stand answers it.
fn held(lab: &mut Lab) -> u64 {
    lab.app.model.create_channel();
    let Some(Command::CreateChannel { request, .. }) = lab.app.model.commands.pop() else {
        panic!("no request")
    };
    lab.draw(vec![]);
    request
}

fn answer(lab: &mut Lab, request: u64, outcome: ChannelCreation) {
    arrives(lab, request, outcome);
    lab.draw(vec![]);
    lab.draw(vec![]);
}

fn arrives(lab: &mut Lab, request: u64, outcome: ChannelCreation) {
    let scope = lab.app.model.scope;
    let event = Telegram::ChannelCreation { request, outcome };
    lab.app.model.ingest(scope, event);
}

fn channels(lab: &Lab) -> usize {
    let dialogs = lab.app.model.dialogs.iter();
    dialogs.filter(|dialog| dialog.title == TITLE).count()
}

fn draft(lab: &Lab) -> (&str, &str) {
    let channel = &lab.app.model.new_channel;
    (&channel.title, &channel.about)
}

fn notice(lab: &Lab) -> &str {
    lab.app.model.notice.as_deref().unwrap_or_default()
}

#[test]
fn a_channel_is_created_opened_and_said_to_be_private() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(1340., 950.));
    click(&mut lab, OPEN);
    for text in [
        "частным",
        "Ссылку-приглашение Oblique не создаёт",
        "людей в канал не добавляет",
    ] {
        assert!(shows(&mut lab, text), "{text}");
    }
    lab.draw(vec![Event::Text(TITLE.into())]);
    click(&mut lab, "Создать");
    lab.draw(vec![]);
    assert!(lab.app.page == Page::Chats && channels(&lab) == 1);
    let m = &lab.app.model;
    let channel = m.primary.unwrap();
    assert_eq!(m.dialog(channel).unwrap().title, TITLE);
    assert!(m.timelines[&channel].rows.is_empty());
    assert!(shows(&mut lab, CREATED));
}

#[test]
fn the_keyboard_alone_is_enough_and_enter_in_the_fields_sends_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(900., 700.));
    lab.ctx.enable_accesskit();
    tab_to(&mut lab, OPEN);
    press(&mut lab, Key::Enter);
    assert_eq!(focused(&mut lab).as_deref(), Some(NAME));
    lab.draw(vec![Event::Text(TITLE.into())]);
    press(&mut lab, Key::Enter);
    assert_eq!(focused(&mut lab).as_deref(), Some(DESCRIPTION));
    lab.draw(vec![Event::Text(ABOUT.into())]);
    press(&mut lab, Key::Enter);
    lab.draw(vec![Event::Text("Встречи".into())]);
    assert_eq!(draft(&lab), (TITLE, "Маршруты\nВстречи"));
    assert_eq!(channels(&lab), 0);
    tab_to(&mut lab, "Создать");
    press(&mut lab, Key::Enter);
    lab.draw(vec![]);
    assert!(lab.app.page == Page::Chats && channels(&lab) == 1);
}

#[test]
fn a_channel_needs_no_contacts_but_a_name_within_the_limits() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(900., 700.));
    lab.ctx.enable_accesskit();
    let m = &mut lab.app.model;
    m.request_contacts();
    let Some(Command::Contacts { request }) = m.commands.pop() else {
        panic!("no request")
    };
    let error = Failure::Timeout;
    m.ingest(m.scope, Telegram::ContactsFailed { request, error });
    click(&mut lab, "Новая группа");
    assert!(shows(&mut lab, "Контакты"));
    click(&mut lab, OPEN);
    click(&mut lab, "Создать");
    assert!(shows(&mut lab, "Введите название канала."));
    assert_eq!(focused(&mut lab).as_deref(), Some(NAME));
    lab.draw(vec![Event::Text("я".repeat(300))]);
    press(&mut lab, Key::Enter);
    lab.draw(vec![Event::Text("ы".repeat(300))]);
    let (title, about) = draft(&lab);
    assert_eq!(title.chars().count(), tg::MAX_GROUP_TITLE);
    assert_eq!(about.chars().count(), tg::MAX_CHANNEL_ABOUT);
    click(&mut lab, "Создать");
    lab.draw(vec![]);
    assert!(lab.app.page == Page::Chats);
}

#[test]
fn escape_keeps_the_draft_and_cancel_starts_over() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(900., 700.));
    lab.ctx.enable_accesskit();
    written(&mut lab);
    press(&mut lab, Key::Escape);
    assert!(lab.app.page == Page::Contacts);
    assert_eq!(lab.app.model.new_channel.step(), Step::Closed);
    assert_eq!(focused(&mut lab).as_deref(), Some(OPEN));
    press(&mut lab, Key::Enter);
    assert_eq!(draft(&lab), (TITLE, ABOUT));
    click(&mut lab, "Отмена");
    assert!(lab.app.page == Page::Contacts && draft(&lab) == ("", ""));
    // Undo in the next form does not bring the dropped texts back either.
    press(&mut lab, Key::Enter);
    for field in [NAME, DESCRIPTION] {
        assert_eq!(focused(&mut lab).as_deref(), Some(field));
        for pressed in [true, false] {
            lab.draw(vec![Event::Key {
                key: Key::Z,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }]);
        }
        assert_eq!(draft(&lab), ("", ""), "{field}");
        press(&mut lab, Key::Tab);
    }
    press(&mut lab, Key::Escape);
    press(&mut lab, Key::Escape);
    assert!(lab.app.page == Page::Chats);
}

#[test]
fn a_running_request_cannot_be_pressed_again() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(900., 700.));
    written(&mut lab);
    let request = held(&mut lab);
    assert!(!shows(&mut lab, "Отмена") && !shows(&mut lab, "Создать"));
    click(&mut lab, "Создаём канал…");
    click(&mut lab, "Создаём канал…");
    // What has been sent cannot be edited either.
    for text in [TITLE, ABOUT] {
        click(&mut lab, text);
        lab.draw(vec![Event::Text("!".into())]);
    }
    assert!(lab.app.model.new_channel.busy() && channels(&lab) == 0);
    assert_eq!(draft(&lab), (TITLE, ABOUT));
    // Escape leaves the page, but does not pretend to cancel the request.
    press(&mut lab, Key::Escape);
    assert!(lab.app.page == Page::Chats && lab.app.model.new_channel.busy());
    let primary = lab.app.model.primary;
    let outcome = crate::model::fixture::channel(request, TITLE);
    answer(&mut lab, request, outcome);
    assert_eq!(lab.app.model.primary, primary);
    assert!(channels(&lab) == 1 && shows(&mut lab, CREATED));
}

#[test]
fn a_refusal_returns_to_the_button_and_a_held_key_does_not_repeat_it() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(900., 700.));
    lab.ctx.enable_accesskit();
    written(&mut lab);
    // The key which has made the request is still down.
    tab_to(&mut lab, "Создать");
    wait(&mut lab, 0.6);
    lab.draw(vec![key(Key::Enter)[0].clone()]);
    // The stand has answered at once. Take the page back for a refusal.
    assert_eq!(channels(&lab), 1);
    lab.app.go(Page::Contacts);
    lab.app.model.new_channel();
    lab.app.model.new_channel.title.push_str("Второй");
    let request = held(&mut lab);
    let refusal = ChannelCreation::Declined(ChannelRefusal::TooMany);
    answer(&mut lab, request, refusal);
    assert!(shows(&mut lab, "Достигнут предел числа групп и каналов."));
    assert_eq!(focused(&mut lab).as_deref(), Some("Создать"));
    // Far beyond the time in which the button ignores a press.
    let events = key(Key::Enter);
    let trouble = Some(Trouble::Declined(ChannelRefusal::TooMany));
    for _ in 0..3 {
        lab.draw(vec![events[0].clone()]);
        wait(&mut lab, 0.6);
        assert_eq!(lab.app.model.new_channel.trouble(), trouble);
    }
    lab.draw(vec![events[1].clone()]);
    assert!(lab.app.page == Page::Contacts && !lab.app.model.new_channel.busy());
    // Neither does a press right after a refusal that nobody has read.
    let request = held(&mut lab);
    wait(&mut lab, 0.6);
    answer(&mut lab, request, ChannelCreation::Refused(Failure::Denied));
    lab.draw(key(Key::Enter));
    lab.draw(vec![]);
    assert!(lab.app.page == Page::Contacts);
    press(&mut lab, Key::Enter);
    lab.draw(vec![]);
    assert!(lab.app.page == Page::Chats);
}

#[test]
fn an_unknown_result_leads_to_the_chat_list() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(900., 700.));
    lab.ctx.enable_accesskit();
    written(&mut lab);
    let request = held(&mut lab);
    answer(&mut lab, request, ChannelCreation::Unknown);
    assert!(shows(&mut lab, "Канал мог быть создан."));
    for button in ["Создать", "Назад", "Повторить"] {
        assert!(!texts(&mut lab).iter().any(|(text, _)| text == button));
    }
    assert_eq!(focused(&mut lab).as_deref(), Some("К списку чатов"));
    press(&mut lab, Key::Enter);
    // It has been read on the page. The notice does not repeat it.
    assert!(lab.app.page == Page::Chats && notice(&lab).is_empty());
    lab.app.go(Page::Contacts);
    click(&mut lab, OPEN);
    assert!(shows(&mut lab, UNCERTAIN) && draft(&lab) == (TITLE, ABOUT));
}

#[test]
fn a_double_click_creates_one_channel_at_most() {
    for size in [vec2(1340., 950.), vec2(420., 480.)] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = stand(&temp, size);
        let place = |lab: &mut Lab, label: &str| {
            let texts = texts(lab);
            let found = texts.iter().find(|(text, _)| text == label);
            found.unwrap_or_else(|| panic!("{label} at {size:?}")).1
        };
        let twice = |lab: &mut Lab, pos: Pos2| {
            lab.draw(vec![Event::PointerMoved(pos)]);
            for pressed in [true, false, true, false] {
                lab.draw(vec![button(pos, pressed)]);
            }
            lab.draw(vec![]);
        };
        // The second click stays without effect in the form which has opened.
        wait(&mut lab, 0.6);
        let pos = place(&mut lab, OPEN).center();
        twice(&mut lab, pos);
        assert_eq!(lab.app.model.new_channel.step(), Step::Form);
        lab.app.model.new_channel.title.push_str(TITLE);
        // Nor does one meant for whatever was in the place of the button.
        lab.app.model.channel_back();
        lab.app.model.new_channel();
        lab.draw(vec![]);
        let pos = place(&mut lab, "Создать").center();
        twice(&mut lab, pos);
        assert_eq!(channels(&lab), 0, "{size:?}");
        wait(&mut lab, 0.6);
        twice(&mut lab, pos);
        assert_eq!(channels(&lab), 1, "{size:?}");
    }
}

#[test]
fn the_form_fits_small_windows_and_large_scales() {
    let temp = tempfile::tempdir().unwrap();
    // The smallest window, the same window at 125 %, and larger ones.
    for size in [
        vec2(420., 480.),
        vec2(336., 384.),
        vec2(900., 700.),
        vec2(2560., 1440.),
    ] {
        let mut lab = stand(&temp, size);
        let check = |lab: &mut Lab, labels: &[&str]| {
            // The page scrolls to a button smoothly.
            (0..8).for_each(|_| wait(lab, 0.1));
            let texts = texts(lab);
            for label in labels {
                let place = texts.iter().find(|(text, _)| text == label);
                let (_, place) = place.unwrap_or_else(|| panic!("{label} at {size:?}"));
                let inside = place.left() >= 0. && place.right() <= size.x;
                assert!(inside, "{label} at {size:?}: {place:?}");
            }
        };
        check(&mut lab, &["Новая группа", OPEN]);
        let both = texts(&mut lab);
        let line = |label: &str| both.iter().find(|(text, _)| text == label).unwrap().1;
        let (group, channel) = (line("Новая группа"), line(OPEN));
        assert!(
            (group.center().y - channel.center().y).abs() < 1. && group.right() < channel.left()
        );
        written(&mut lab);
        check(
            &mut lab,
            &[NAME, TITLE, DESCRIPTION, ABOUT, "Создать", "Отмена"],
        );
        let request = held(&mut lab);
        check(&mut lab, &["Создаём канал…", "К списку чатов"]);
        // The longest reason together with the warning about the last attempt.
        answer(&mut lab, request, ChannelCreation::Unknown);
        lab.app.model.leave_channel();
        lab.app.model.new_channel();
        let request = held(&mut lab);
        let refusal = ChannelRefusal::TooMany;
        answer(&mut lab, request, ChannelCreation::Declined(refusal));
        let reason = explain(Trouble::Declined(refusal));
        check(&mut lab, &["Создать", &reason]);
    }
}

#[test]
fn streamer_mode_hides_the_title_of_the_new_channel() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp, vec2(1340., 950.));
    written(&mut lab);
    // "Hide everything": the usual choices leave the names of channels visible.
    lab.app.settings.theme.streamer = 0b11.into();
    lab.ctx.enable_accesskit();
    click(&mut lab, "Создать");
    lab.draw(vec![]);
    assert!(lab.app.page == Page::Chats && channels(&lab) == 1);
    assert!(shows(&mut lab, CREATED) && shows(&mut lab, "•••"));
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
    let named: Vec<_> = all.iter().filter(|text| text.contains(TITLE)).collect();
    assert!(named.is_empty(), "{named:?}");
}

/// A real profile with several places and a running request.
fn profile(temp: &tempfile::TempDir) -> (Lab, u64, std::sync::Weak<()>) {
    let root = crate::lab_dir(temp).unwrap().join("channel");
    let mut lab = slot_lab(&root, true);
    let store = &lab.app.local.as_ref().unwrap().store;
    let owner = oblique_store::Record::Owner(1);
    store.write(owner, &1i64.to_le_bytes()).unwrap();
    let m = &mut lab.app.model;
    crate::model::fixture::load(m, 3, 4);
    m.new_channel();
    m.new_channel.title.push_str(TITLE);
    m.new_channel.about.push_str(ABOUT);
    m.create_channel();
    let Some(Command::CreateChannel {
        request,
        ref ticket,
        ..
    }) = m.commands.pop()
    else {
        panic!("no request")
    };
    let ticket = ticket.clone();
    assert_eq!(ticket.strong_count(), 1);
    (lab, request, ticket)
}

#[test]
fn another_account_waits_for_the_answer_and_stops_what_has_not_left() {
    for action in [AfterSave::Switch(7), AfterSave::Add(8)] {
        let temp = tempfile::tempdir().unwrap();
        let (mut lab, request, ticket) = profile(&temp);
        lab.app.defer(action);
        assert_eq!(ticket.strong_count(), 0);
        assert!(lab.app.pending.is_none() && lab.app.job.is_none());
        assert_eq!((lab.app.settings.active, notice(&lab)), (1, WAIT));
        // The answer is unknown. Now the account may change.
        arrives(&mut lab, request, ChannelCreation::Unknown);
        assert_eq!(notice(&lab), "");
        lab.app.defer(action);
        wait_for_slot(&mut lab);
        assert_ne!(lab.app.settings.active, 1);
        // The question belongs to the first account and waits there.
        assert_eq!((notice(&lab), draft(&lab)), ("", ("", "")));
        assert!(!lab.app.model.new_channel.unsure());
        lab.app.switch(&lab.ctx.clone(), 1);
        wait_for_slot(&mut lab);
        assert_eq!((lab.app.settings.active, notice(&lab)), (1, UNCERTAIN));
        assert!(lab.app.model.error);
        lab.app.local.take().unwrap().finish();
    }
}

#[test]
fn a_lock_hands_the_result_over_to_the_unlocked_profile() {
    let pass = "synthetic-local-pass";
    for (answered, told) in [(false, UNCERTAIN), (true, CREATED)] {
        let temp = tempfile::tempdir().unwrap();
        let (mut lab, request, ticket) = profile(&temp);
        lab.app.lock(&lab.ctx.clone());
        assert_eq!(ticket.strong_count(), 0);
        if answered {
            // It had left before the lock, and the answer is still read.
            let outcome = crate::model::fixture::channel(request, TITLE);
            arrives(&mut lab, request, outcome);
        }
        wait_for_slot(&mut lab);
        assert!(lab.app.page == Page::Unlock && lab.app.local.is_none());
        // A locked profile tells nothing and keeps nothing.
        assert_eq!((notice(&lab), draft(&lab)), ("", ("", "")));
        let root = lab.app.startup.root.clone();
        let settings = lab.app.settings.clone();
        let wake = lab.ctx.clone();
        let (local, settings) =
            Local::unlock(&root, Zeroizing::new(pass.into()), false, settings, wake).unwrap();
        lab.app.local = Some(local);
        lab.app.settings = settings;
        lab.app.activate(lab.app.settings.active);
        wait_for_slot(&mut lab);
        assert_eq!(notice(&lab), told);
        // A channel which exists is no reason to worry.
        assert_eq!(lab.app.model.error, !answered);
        lab.app.local.take().unwrap().finish();
    }
}

#[test]
fn signing_out_revokes_the_permission_and_says_what_is_unknown() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, _, ticket) = profile(&temp);
    // The worker is idle and never told to connect.
    network::attach_idle_worker(&mut lab);
    lab.app.go(Page::SignOut);
    lab.draw(vec![]);
    click(&mut lab, "Завершить этот сеанс");
    assert_eq!((ticket.strong_count(), draft(&lab)), (0, ("", "")));
    assert!(notice(&lab).contains(UNCERTAIN));
    lab.app.client.take().unwrap().shutdown().unwrap();
    lab.app.local.take().unwrap().finish();
}
