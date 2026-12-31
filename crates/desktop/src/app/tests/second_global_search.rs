// Probes of the second reader for PR 91. Synthetic data only. Not for merging.
// Needs probes.patch of the first reader (its fixtures are used).
#![cfg(feature = "lab")]

use super::probe_global_search::*;
use super::*;
use egui::{Key, Modifiers};
use oblique_telegram::{
    Command, Event as WireEvent, GlobalSearchStatus as Status, Kind, MessageId, Once, PeerId,
    Scope,
};

fn gone(lab: &Lab) -> bool {
    let s = &lab.app.model.global_search;
    !s.is_open() && s.query().is_empty() && s.rows().is_empty()
}

fn count(lab: &Lab) -> usize {
    lab.app.model.global_search.rows().len()
}

fn found() -> (tempfile::TempDir, Lab) {
    let (dir, mut lab) = fixture(3, 10);
    ask(&mut lab, "чай");
    answer(&mut lab, 1, Status::Complete, &[(1, 3), (1, 7)]);
    assert_eq!(count(&lab), 2);
    lab.draw(vec![]);
    (dir, lab)
}

/// `ask` only presses Enter. Without this egui takes the next one for a repeat.
fn release(lab: &mut Lab) {
    lab.draw(vec![Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers: Modifiers::NONE,
    }]);
}

/// Y1. Answers which come late: of the search before, of another connection
/// and with a number which nobody waits for.
#[test]
fn y1_late_answers() {
    let (_dir, mut lab) = fixture(3, 10);
    ask(&mut lab, "чай");
    release(&mut lab);
    let old = lab.app.model.global_search.bound_key().unwrap().lifetime;
    lab.click("Очистить");
    lab.draw(vec![]);
    let see = |lab: &Lab, at: &str| {
        let s = &lab.app.model.global_search;
        println!("Y1 {at}: query {:?}, focus {}, search {}", s.query(), lab.ctx.memory(|m| m.focused()).is_some(), s.bound_key().is_some());
    };
    see(&lab, "cleared");
    lab.click("Фраза или слово");
    see(&lab, "clicked");
    lab.draw(vec![Event::Text("кофе".into())]);
    see(&lab, "typed");
    lab.draw(vec![key(Key::Enter, Modifiers::NONE)]);
    lab.draw(vec![]);
    see(&lab, "entered");
    if lab.app.model.global_search.bound_key().is_none() {
        lab.click("Найти");
        see(&lab, "with the button");
    }
    let new = lab.app.model.global_search.bound_key().unwrap().lifetime;
    assert_ne!(old, new);
    let scope = lab.app.model.scope;
    let other = Scope { generation: scope.generation + 1, ..scope };
    let hits = || vec![(PeerId(1), MessageId(3))];
    for (name, outer, scope, search, request) in [
        ("old search", scope, scope, old, 1),
        ("other connection", other, other, new, 1),
        ("other scope inside", scope, other, new, 1),
        ("wrong number", scope, scope, new, 2),
    ] {
        lab.app.model.ingest(outer, WireEvent::GlobalSearch {
            scope, search, request, status: Status::Complete, hits: hits(),
        });
        println!("Y1 {name}: rows {}", count(&lab));
        assert_eq!(count(&lab), 0);
    }
    answer(&mut lab, 1, Status::Complete, &[(1, 3)]);
    println!("Y1 the right one: rows {}", count(&lab));
    assert_eq!(count(&lab), 1);
}

/// Y2. Another account, the tray, the lock screen of the system.
#[test]
fn y2_account_tray_and_system_lock() {
    let (_dir, mut lab) = found();
    let slots = lab.app.settings.slots.clone();
    println!("Y2 slots {slots:?}");
    lab.app.settings.slots = vec![1, 2];
    let to = 2;
    let ctx = lab.ctx.clone();
    lab.app.switch(&ctx, to);
    println!("Y2 account {to}: gone {}, scope {}", gone(&lab), lab.app.model.scope.account.0);
    assert!(gone(&lab));
    let (_dir, mut lab) = found();
    lab.app.desk.hidden = true;
    lab.draw(vec![]);
    println!("Y2 tray: gone {}", gone(&lab));
    assert!(gone(&lab));
    let (_dir, mut lab) = found();
    lab.app.desk.screen_locked = true;
    lab.draw(vec![]);
    println!("Y2 system lock: gone {}", gone(&lab));
    assert!(gone(&lab));
}

/// Y3. Rows of the open chat which must not appear among the results.
#[test]
fn y3_protected_and_expiring() {
    let (_dir, mut lab) = fixture(3, 10);
    {
        let t = lab.app.model.timelines.get_mut(&PeerId(1)).unwrap();
        t.rows[0].extra.protected = true;
        t.rows[1].extra.expires = Some(i32::MAX);
        t.rows[2].extra.kind = Kind::Once { of: Once::Photo, gone: false };
        t.rows[3].extra.scheduled = true;
    }
    ask(&mut lab, "чай");
    answer(&mut lab, 1, Status::Complete, &[(1, 1), (1, 2), (1, 3), (1, 4), (1, 5)]);
    let ids: Vec<_> = lab.app.model.global_search.rows().iter().map(|r| r.message.0).collect();
    println!("Y3 shown {ids:?}");
    assert_eq!(ids, [5]);
    // The row is protected after it has been shown.
    let t = lab.app.model.timelines.get_mut(&PeerId(1)).unwrap();
    t.rows[4].extra.protected = true;
    let out = lab.draw(vec![]);
    let seen = out.shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == "Перейти"));
    println!("Y3 protected later: rows {}, painted {seen}", count(&lab));
    assert!(count(&lab) == 0 && !seen);
}

/// Y4. Somebody corrects a letter in a found message.
#[test]
fn y4_an_edited_result() {
    let (_dir, mut lab) = found();
    let scope = lab.app.model.scope;
    let mut m = lab.app.model.timelines[&PeerId(1)].rows[2].clone();
    assert_eq!(m.id, MessageId(3));
    m.text.push('.');
    m.edited = true;
    lab.app.model.ingest(scope, WireEvent::Message(m));
    println!("Y4 {:?}", panel(&mut lab));
    assert_eq!(count(&lab), 2, "Y4 the edited message has left the results");
}

/// Y5. The way of the repair: a chat of the list whose history is not loaded.
/// Does the present code ask for the page around a message there?
#[test]
fn y5_a_result_in_a_chat_which_is_not_loaded() {
    let (_dir, mut lab) = fixture(3, 10);
    let m = &mut lab.app.model;
    assert!(!m.timelines.contains_key(&PeerId(2)));
    crate::chat_keys::open_passive(m, PeerId(2));
    m.find(PeerId(2), crate::model::Find::Answered(MessageId(500)));
    let asks = m.commands.iter().any(|c| matches!(c, Command::SearchContext { peer: PeerId(2), around: MessageId(500), .. }));
    println!("Y5 the page around the message is asked for: {asks}");
    assert!(asks);
}

/// Y6. A receipt leaves its mark in the model. A control first: a chat which
/// is opened as usual and drawn makes one. The way of the search makes none.
#[test]
fn y6_no_receipt_on_the_way() {
    for control in [true, false] {
        let (_dir, mut lab) = fixture(3, 40);
        let two = PeerId(2);
        lab.app.model.open(two);
        crate::model::fixture::populate(&mut lab.app.model, two, 40);
        lab.app.model.open(PeerId(1));
        for d in &mut lab.app.model.dialogs {
            d.unread = 5;
        }
        for t in lab.app.model.timelines.values_mut() {
            t.passive = true;
        }
        lab.app.model.commands.clear();
        if control {
            lab.app.model.open(two);
            lab.app.model.timelines.get_mut(&two).unwrap().passive = false;
        } else {
            ask(&mut lab, "чай");
            answer(&mut lab, 1, Status::Complete, &[(2, 39), (2, 7)]);
            lab.draw(vec![]);
            lab.click("Перейти");
        }
        for _ in 0..10 {
            lab.draw(vec![]);
        }
        let m = &lab.app.model;
        let unread = m.dialog(two).unwrap().unread;
        // Without a worker a receipt fails, which the model remembers.
        let read = m.read_failed(two) || unread != 5;
        println!("Y6 control {control}: a receipt {read}, unread {unread}, open {:?}", m.primary);
        assert_eq!((m.primary, read), (Some(two), control));
    }
}

/// Y7. A narrow window, one column: the list, then the chat, then back.
#[test]
fn y7_a_narrow_window() {
    let (_dir, mut lab) = fixture(3, 10);
    lab.viewport = vec2(600., 800.);
    lab.app.model.primary = None;
    lab.draw(vec![]);
    ask(&mut lab, "чай");
    println!("Y7 open {}, query {:?}", lab.app.model.global_search.is_open(), lab.app.model.global_search.query());
    answer(&mut lab, 1, Status::Complete, &[(1, 3), (1, 7)]);
    println!("Y7 rows {}", count(&lab));
    lab.click("Перейти");
    lab.draw(vec![]);
    lab.app.model.primary = None;
    lab.draw(vec![]);
    println!("Y7 back in the list: open {}, rows {}", lab.app.model.global_search.is_open(), count(&lab));
    assert_eq!(count(&lab), 2, "Y7 the results are gone");
}

/// Y8. What the panel says about a long query and about where the words go.
#[test]
fn y8_a_long_query_and_the_words() {
    let (_dir, mut lab) = fixture(3, 10);
    ask(&mut lab, &"ж".repeat(300));
    let s = &lab.app.model.global_search;
    println!("Y8 300 letters: in the field {}, a search {}", s.query().chars().count(), s.bound_key().is_some());
    let words = panel(&mut lab);
    println!("Y8 {:?}", words.iter().filter(|w| !w.starts_with('ж')).collect::<Vec<_>>());
    assert!(lab.app.model.global_search.bound_key().is_some(), "Y8 nothing happens and nothing is said");
}

/// Y9. The second word: with «Очистить», without it, with and without a click
/// into the field. Does Enter start the search?
#[test]
fn y9_the_second_word() {
    let mut dead = vec![];
    for (clear, click, pause) in [
        (false, true, 0), (false, true, 3), (true, false, 0), (true, false, 3),
        (true, true, 0), (true, true, 3),
    ] {
        let (_dir, mut lab) = fixture(3, 10);
        ask(&mut lab, "чай");
        release(&mut lab);
        answer(&mut lab, 1, Status::Complete, &[(1, 3)]);
        lab.draw(vec![]);
        let old = lab.app.model.global_search.bound_key().unwrap().lifetime;
        if clear {
            lab.click("Очистить");
        }
        if click {
            lab.click(if clear { "Фраза или слово" } else { "чай" });
        }
        for _ in 0..pause {
            lab.draw(vec![]);
        }
        lab.draw(vec![Event::Text("кофе".into())]);
        for _ in 0..pause {
            lab.draw(vec![]);
        }
        let see = |lab: &Lab| {
            let s = &lab.app.model.global_search;
            let new = s.bound_key().map(|k| k.lifetime);
            (s.query().to_owned(), lab.ctx.memory(|m| m.focused()).is_some(), new.is_some_and(|n| n != old))
        };
        let typed = see(&lab);
        lab.draw(vec![key(Key::Enter, Modifiers::NONE)]);
        let entered = see(&lab);
        for _ in 0..3 {
            lab.draw(vec![]);
        }
        let after = see(&lab);
        println!("Y9 clear {clear}, click {click}, pause {pause}: typed {typed:?}, Enter {entered:?}, later {after:?}");
        if !after.2 {
            dead.push((clear, click, pause));
        }
    }
    assert!(dead.is_empty(), "Y9 Enter starts nothing: {dead:?}");
}

/// Y10. After a result is chosen: do the keys of the opened chat work, and is
/// the second result still there?
#[test]
fn y10_reading_the_chosen_chat() {
    let (_dir, mut lab) = found();
    lab.click("Перейти");
    lab.draw(vec![]);
    let rows = count(&lab);
    lab.draw(vec![key(Key::F, Modifiers::COMMAND)]);
    lab.draw(vec![]);
    let keys = crate::chat_keys::search_open(&lab.ctx, lab.app.model.scope, PeerId(1));
    println!("Y10 rows {rows}, Ctrl+F opens the search in the chat: {keys}");
    assert_eq!((rows, keys), (2, true));
}
