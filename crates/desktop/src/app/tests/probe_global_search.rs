// Review probes for PR 91. Synthetic data only. Not for merging.
#![cfg(feature = "lab")]

use super::*;
use egui::{Key, Modifiers};
use oblique_telegram::{
    Event as WireEvent, Failure, GlobalSearchStatus as Status, GroupInfo, MessageId, PeerId,
};

pub(super) fn fixture(dialogs: usize, messages: usize) -> (tempfile::TempDir, Lab) {
    let dir = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&dir).unwrap().join("global-search"), false);
    crate::model::fixture::load(&mut lab.app.model, dialogs, messages);
    // The stand answers from the loaded rows. Here the answers of the worker
    // are given by hand.
    lab.app.model.offline_fixture = false;
    lab.app.go(Page::Chats);
    lab.app.model.notice = None;
    lab.app.model.commands.clear();
    lab.draw(vec![]);
    (dir, lab)
}

pub(super) fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

pub(super) fn labels(lab: &mut Lab) -> Vec<String> {
    lab.draw(vec![]);
    let out = lab.draw(vec![]);
    out.shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Text(t) => Some((t.pos, t.galley.text().to_owned())),
            _ => None,
        })
        .filter(|(_, text)| !text.is_empty())
        .map(|(_, text)| text)
        .collect()
}

/// From the panel only.
pub(super) fn panel(lab: &mut Lab) -> Vec<String> {
    let all = labels(lab);
    let Some(from) = all.iter().position(|l| l == "Поиск сообщений") else {
        return vec!["<the panel is closed>".into()];
    };
    all[from..].iter().take(24).cloned().collect()
}

/// The way of a person: a click on the button, the words, Enter.
pub(super) fn ask(lab: &mut Lab, query: &str) {
    lab.click("Поиск по сообщениям");
    lab.draw(vec![]);
    // See D0. The field has no focus yet, so click it as a person has to.
    lab.click("Фраза или слово");
    lab.draw(vec![Event::Text(query.into())]);
    lab.draw(vec![key(Key::Enter, Modifiers::NONE)]);
    lab.draw(vec![]);
}

/// D0. A click on the button, then the words and Enter. Where do they go?
#[test]
fn d0_the_words_after_the_click_on_the_button() {
    for clicked_chat in [false, true] {
        let (_dir, mut lab) = fixture(3, 10);
        if clicked_chat {
            // The chat has been opened with the mouse, so its field has the
            // cursor, as README says.
            lab.click("Елена");
            crate::model::fixture::populate(&mut lab.app.model, PeerId(2), 10);
            lab.draw(vec![]);
        }
        let peer = lab.app.model.primary.unwrap();
        let has = |lab: &Lab| {
            let id = crate::chat_keys::composer_id(lab.app.model.scope, peer);
            (lab.ctx.memory(|m| m.focused()).is_some(), lab.ctx.memory(|m| m.has_focus(id)))
        };
        println!("D0 chat clicked {clicked_chat}: before the click any focus, composer: {:?}", has(&lab));
        lab.click("Поиск по сообщениям");
        println!("D0 after the click any focus, composer: {:?}", has(&lab));
        lab.draw(vec![Event::Text("тайное слово".into())]);
        println!("D0 the search field {:?}, the draft {:?}", lab.app.model.global_search.query(), lab.app.model.composer(peer));
        lab.draw(vec![key(Key::Enter, Modifiers::NONE)]);
        lab.draw(vec![]);
        println!("D0 after Enter: a search {}, the draft {:?}, sends {}", lab.app.model.global_search.bound_key().is_some(), lab.app.model.composer(peer), lab.app.model.send_requested.contains_key(&peer));
    }
    let (_dir, mut lab) = fixture(3, 10);
    lab.click("Поиск по сообщениям");
    lab.draw(vec![Event::Text("чай".into())]);
    assert_eq!(lab.app.model.global_search.query(), "чай", "D0 the field has no cursor");
}

pub(super) fn answer(lab: &mut Lab, request: u64, status: Status, hits: &[(i64, i32)]) {
    let key = lab.app.model.global_search.bound_key().expect("a search");
    let scope = lab.app.model.scope;
    let hits = hits.iter().map(|&(p, m)| (PeerId(p), MessageId(m))).collect();
    lab.app.model.ingest(
        scope,
        WireEvent::GlobalSearch {
            scope,
            search: key.lifetime,
            request,
            status,
            hits,
        },
    );
}

/// D1. The worker gives all ten addresses (more than it ever would). Chat 1 is
/// open, the others are in the list with the found words as their last line.
#[test]
fn d1_ten_chats_one_open() {
    let (_dir, mut lab) = fixture(10, 10);
    ask(&mut lab, "чай");
    let hits: Vec<_> = (1..=10).map(|peer| (peer, 10)).collect();
    answer(&mut lab, 1, Status::Complete, &hits);
    println!("D1 rows {} of 10; the panel: {:?}", lab.app.model.global_search.rows().len(), panel(&mut lab));
    assert_eq!(lab.app.model.global_search.rows().len(), 10);
}

/// D2. The found message of the open chat is older than its loaded page.
#[test]
fn d2_an_older_message_of_the_open_chat() {
    let (_dir, mut lab) = fixture(3, 10);
    let t = lab.app.model.timelines.get_mut(&PeerId(1)).unwrap();
    for _ in 0..5 {
        t.rows.pop_front();
    }
    ask(&mut lab, "чай");
    answer(&mut lab, 1, Status::Complete, &[(1, 3)]);
    println!("D2 {:?}", panel(&mut lab));
    assert_eq!(lab.app.model.global_search.rows().len(), 1);
}

/// D3. The person goes to another window for a moment.
#[test]
fn d3_another_window_for_a_moment() {
    let (_dir, mut lab) = fixture(3, 10);
    ask(&mut lab, "чай");
    answer(&mut lab, 1, Status::Complete, &[(1, 3), (1, 7)]);
    println!("D3 before: {:?}", panel(&mut lab));
    lab.draw_input(RawInput {
        focused: false,
        ..Default::default()
    });
    lab.draw(vec![]);
    let search = &lab.app.model.global_search;
    println!("D3 after: open {}, query {:?}, rows {}", search.is_open(), search.query(), search.rows().len());
    assert!(lab.app.model.global_search.is_open(), "D3 the search is gone");
}

/// D4. The first result is chosen, in a chat with five unread messages which
/// is loaded but not open. The second result is wanted next.
#[test]
fn d4_the_second_result() {
    let (_dir, mut lab) = fixture(3, 40);
    let two = PeerId(2);
    lab.app.model.open(two);
    crate::model::fixture::populate(&mut lab.app.model, two, 40);
    lab.app.model.open(PeerId(1));
    lab.app.model.commands.clear();
    let index = lab.app.model.dialogs.iter().position(|d| d.peer == two).unwrap();
    lab.app.model.dialogs[index].unread = 5;
    ask(&mut lab, "чай");
    answer(&mut lab, 1, Status::Complete, &[(2, 3), (2, 7)]);
    lab.click("Перейти");
    for _ in 0..5 {
        lab.draw(vec![]);
    }
    let m = &lab.app.model;
    let t = &m.timelines[&two];
    println!(
        "D4 open {:?}, context {:?}, passive {}, unread {}, search open {}, query {:?}",
        m.primary, t.search.context, t.passive, m.dialogs[index].unread,
        m.global_search.is_open(), m.global_search.query()
    );
    assert_eq!((m.primary, t.search.context), (Some(two), Some(MessageId(3))), "the found message is shown");
    assert!(t.passive && m.dialogs[index].unread == 5, "nothing is read");
    assert!(lab.app.model.global_search.is_open(), "D4 the results are gone");
}

/// The words inside of the widget with the focus.
fn focused(lab: &mut Lab) -> String {
    let Some(id) = lab.ctx.memory(|m| m.focused()) else {
        return "-".into();
    };
    let out = lab.draw(vec![]);
    let Some(rect) = lab.ctx.read_response(id).map(|r| r.rect.expand(3.)) else {
        return "?".into();
    };
    out.shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if rect.contains(crate::text_layout_bounds(t).center()) => {
                Some(t.galley.text().to_owned())
            }
            _ => None,
        })
        .unwrap_or_else(|| format!("{rect:?}"))
}

/// D5. The keyboard: arrows as in the list of chats, then Tab.
#[test]
fn d5_the_keyboard() {
    for step in [Key::ArrowDown, Key::Tab] {
        let (_dir, mut lab) = fixture(3, 40);
        ask(&mut lab, "чай");
        answer(&mut lab, 1, Status::Complete, &[(1, 3), (1, 7)]);
        lab.draw(vec![]);
        let mut way = vec![focused(&mut lab)];
        for _ in 0..80 {
            lab.draw(vec![key(step, Modifiers::NONE)]);
            lab.draw(vec![]);
            let at = focused(&mut lab);
            way.push(at.clone());
            if at == "Перейти" {
                break;
            }
        }
        lab.draw(vec![key(Key::Enter, Modifiers::NONE)]);
        lab.draw(vec![]);
        lab.draw(vec![]);
        let steps = way.len() - 1;
        way.truncate(4);
        println!("D5 {step:?}: {way:?}, {steps} steps in all, then Enter opens {:?}", lab.app.model.timelines[&PeerId(1)].search.context);
    }
    // Is there a key which opens the search?
    let all = [Key::F, Key::K, Key::S, Key::G, Key::E];
    let found: Vec<_> = all.iter().filter(|&&k| {
        [Modifiers::COMMAND, Modifiers::COMMAND | Modifiers::SHIFT].iter().any(|&mods| {
            let (_dir, mut lab) = fixture(3, 10);
            lab.draw(vec![key(k, mods)]);
            lab.draw(vec![]);
            lab.app.model.global_search.is_open()
        })
    }).collect();
    println!("D5 keys which open the search: {found:?}");
}

/// D6. The key for the search in the open chat, with the panel closed and open.
#[test]
fn d6_keys_of_the_chat_while_the_panel_is_open() {
    for open in [false, true] {
        let (_dir, mut lab) = fixture(3, 40);
        if open {
            lab.click("Поиск по сообщениям");
            // Into the history, away from the field.
            let pos = egui::pos2(900., 400.);
            let button = |pressed| Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Primary,
                modifiers: Default::default(),
            };
            lab.draw(vec![Event::PointerMoved(pos), button(true)]);
            lab.draw(vec![button(false)]);
        }
        lab.draw(vec![]);
        lab.draw(vec![key(Key::F, Modifiers::COMMAND)]);
        lab.draw(vec![]);
        let found = crate::chat_keys::search_open(&lab.ctx, lab.app.model.scope, PeerId(1));
        println!("D6 panel open {open}: Ctrl+F opens the search in the chat: {found}");
        assert!(found, "D6 Ctrl+F is dead (panel open {open})");
    }
}

/// D7. What the window says after the events of W6, W9 and W3.
#[test]
fn d7_words() {
    let failed = |lab: &mut Lab, request, error| {
        let key = lab.app.model.global_search.bound_key();
        let scope = lab.app.model.scope;
        let search = key.map_or(1, |k| k.lifetime);
        lab.app.model.ingest(scope, WireEvent::GlobalSearchFailed {
            scope, search, request, error, retryable: false,
        });
    };
    // W6: a packet has come during the second page.
    let (_dir, mut lab) = fixture(3, 10);
    ask(&mut lab, "чай");
    answer(&mut lab, 1, Status::More, &[(1, 3), (1, 7)]);
    println!("D7 first page: {:?}", panel(&mut lab));
    lab.click("Следующая страница");
    answer(&mut lab, 2, Status::Cancelled, &[]);
    failed(&mut lab, 2, Failure::Stale);
    println!("D7 W6: {:?}", panel(&mut lab));
    // W9: a channel waits.
    let (_dir, mut lab) = fixture(3, 10);
    ask(&mut lab, "чай");
    failed(&mut lab, 1, Failure::Busy);
    println!("D7 W9: {:?}", panel(&mut lab));
    // W3: the next page takes the account offline.
    let (_dir, mut lab) = fixture(3, 10);
    ask(&mut lab, "чай");
    answer(&mut lab, 1, Status::More, &[(1, 3)]);
    lab.click("Следующая страница");
    let scope = lab.app.model.scope;
    lab.app.model.ingest(scope, WireEvent::Auth(Auth::Offline));
    failed(&mut lab, 2, Failure::Protocol);
    let m = &lab.app.model;
    println!("D7 W3: open chat {:?}, loaded chats {}, the panel {:?}, notice {:?}", m.primary, m.timelines.len(), m.global_search.is_open(), m.notice);
    assert_eq!(m.timelines.len(), 1);
}

/// D8. What must not stay on the screen.
#[test]
fn d8_privacy() {
    let results = || {
        let (dir, mut lab) = fixture(3, 10);
        ask(&mut lab, "чай");
        answer(&mut lab, 1, Status::Complete, &[(1, 3), (1, 7)]);
        assert_eq!(lab.app.model.global_search.rows().len(), 2);
        lab.draw(vec![]);
        (dir, lab)
    };
    let gone = |lab: &Lab| {
        let s = &lab.app.model.global_search;
        !s.is_open() && s.query().is_empty() && s.rows().is_empty()
    };
    let (_dir, mut lab) = results();
    lab.app.settings.theme.streamer.set(crate::streamer::MODE, true);
    let before = lab.draw(vec![]);
    let leaked = before.shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == "Перейти"));
    println!("D8 streamer: gone {}, a result in the first frame {leaked}", gone(&lab));
    assert!(gone(&lab) && !leaked);
    let (_dir, mut lab) = results();
    let ctx = lab.ctx.clone();
    lab.app.lock(&ctx);
    println!("D8 lock: gone {}", gone(&lab));
    assert!(gone(&lab));
    let (_dir, mut lab) = results();
    let mut input = RawInput { focused: true, ..Default::default() };
    input.viewports.get_mut(&input.viewport_id).unwrap().minimized = Some(true);
    lab.draw_input(input);
    println!("D8 minimised: gone {}", gone(&lab));
    assert!(gone(&lab));
    // A group which the person leaves on another device.
    let (_dir, mut lab) = fixture(3, 10);
    crate::model::fixture::demo(&mut lab.app.model, 10, 10);
    lab.app.model.offline_fixture = false;
    let group = PeerId(-3);
    lab.app.model.open(group);
    crate::model::fixture::populate(&mut lab.app.model, group, 10);
    lab.app.model.commands.clear();
    lab.draw(vec![]);
    ask(&mut lab, "чай");
    answer(&mut lab, 1, Status::Complete, &[(-3, 3), (-3, 7)]);
    let before = lab.app.model.global_search.rows().len();
    let scope = lab.app.model.scope;
    lab.app.model.ingest(scope, WireEvent::Groups(vec![(group, GroupInfo::Left.into())]));
    println!("D8 left: rows {before}, then {}", lab.app.model.global_search.rows().len());
    assert!(before == 2 && lab.app.model.global_search.rows().is_empty());
    let (_dir, mut lab) = results();
    lab.app.model.ingest(scope, WireEvent::Sharing(vec![(PeerId(1), true)]));
    println!("D8 closed for copying: rows {}", lab.app.model.global_search.rows().len());
    assert!(lab.app.model.global_search.rows().is_empty());
    let (_dir, mut lab) = results();
    lab.app.model.ingest(scope, WireEvent::Deleted { peer: None, ids: vec![MessageId(3)] });
    println!("D8 deleted: rows {}", lab.app.model.global_search.rows().len());
    assert_eq!(lab.app.model.global_search.rows().len(), 1);
}

/// D9. The time of a frame with a thousand results, unoptimized.
#[test]
fn d9_time_of_a_frame() {
    let (_dir, mut lab) = fixture(3, 1000);
    for row in &mut lab.app.model.timelines.get_mut(&PeerId(1)).unwrap().rows {
        row.text = "слово за слово ".repeat(40);
    }
    let time = |lab: &mut Lab| {
        let start = Instant::now();
        for _ in 0..10 {
            lab.draw(vec![]);
        }
        start.elapsed() / 10
    };
    let closed = time(&mut lab);
    ask(&mut lab, "слово");
    let hits: Vec<_> = (1..=1000).map(|id| (1, id)).collect();
    answer(&mut lab, 1, Status::Complete, &hits);
    assert_eq!(lab.app.model.global_search.rows().len(), 1000);
    println!("D9 a frame: {closed:?} without, {:?} with 1000 results", time(&mut lab));
}

/// D0b. Why the field has no cursor: opened by Space, and by the mouse with the
/// press, the release and three empty frames apart.
#[test]
fn d0b_opened_by_the_keyboard_and_by_the_mouse() {
    let (_dir, mut lab) = fixture(3, 10);
    let mut tabs = 0;
    while focused(&mut lab) != "Поиск по сообщениям" && tabs < 80 {
        tabs += 1;
        lab.draw(vec![key(Key::Tab, Modifiers::NONE)]);
        lab.draw(vec![]);
    }
    lab.draw(vec![key(Key::Space, Modifiers::NONE)]);
    lab.draw(vec![]);
    lab.draw(vec![Event::Text("чай".into())]);
    println!("D0b keyboard, {tabs} Tabs: open {}, query {:?}", lab.app.model.global_search.is_open(), lab.app.model.global_search.query());
    let (_dir, mut lab) = fixture(3, 10);
    let out = lab.draw(vec![]);
    let pos = out.shapes.iter().find_map(|s| match &s.shape {
        Shape::Text(t) if t.galley.text() == "Поиск по сообщениям" => Some(crate::text_layout_bounds(t).center()),
        _ => None,
    }).unwrap();
    let button = |pressed| Event::PointerButton { pos, pressed, button: PointerButton::Primary, modifiers: Default::default() };
    lab.draw(vec![Event::PointerMoved(pos)]);
    lab.draw(vec![button(true)]);
    lab.draw(vec![button(false)]);
    println!("D0b mouse: open {}, focus in the frame of the release: {}", lab.app.model.global_search.is_open(), lab.ctx.memory(|m| m.focused()).is_some());
    for _ in 0..3 {
        lab.draw(vec![]);
    }
    lab.draw(vec![Event::Text("чай".into())]);
    println!("D0b mouse: query {:?}", lab.app.model.global_search.query());
}
