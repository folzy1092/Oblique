// Second reader's probes for PR 92. Synthetic data only. Not for merging.
use super::*;
use oblique_telegram::{Mark, Marks, Style};

/// V1. The pinned message IS loaded, but a word of it is under a spoiler. The
/// worker admits such a message (B3), and the history shows it.
#[test]
fn v1_a_loaded_message_with_a_spoiler() {
    let (_dir, mut lab) = fixture(101..=140);
    let t = lab.app.model.timelines.get_mut(&CHAT).unwrap();
    let row = t.rows.iter_mut().find(|r| r.id.0 == 138).unwrap();
    row.text = "видно тайна".into();
    let from = row.text.find("тайна").unwrap();
    let end = row.text.len();
    row.extra.marks = Marks::lab(vec![Mark::lab(from..end, Style::Spoiler)]);
    let request = open(&mut lab);
    hear(&mut lab, request, Some(&[138]), true, false);
    let said = bar(&mut lab);
    println!("V1 {said:?}");
    assert!(!said.iter().any(|l| l.contains("тайна")), "V1 the spoiler leaks");
    assert!(said.iter().any(|l| l == "Перейти"), "V1 no way to a loaded message");
}

/// V2. What else closes the bar: a look at the card of the person.
#[test]
fn v2_the_card_of_the_person() {
    let (_dir, mut lab) = fixture(101..=140);
    let request = open(&mut lab);
    hear(&mut lab, request, Some(&[120]), true, false);
    lab.app.model.details = Some((CHAT, egui::Id::unique("opener")));
    for _ in 0..3 {
        lab.draw(vec![]);
    }
    lab.app.model.details = None;
    for _ in 0..3 {
        lab.draw(vec![]);
    }
    let said = bar(&mut lab);
    println!("V2 after the card of the person: {said:?}");
    assert_ne!(said, ["<no bar>"], "V2 the bar was closed");
}

/// V3. The pin button in the own chat, where the press always fails (C2), and
/// without the focus of the window.
#[test]
fn v3_the_button() {
    let (_dir, mut lab) = fixture(101..=140);
    let scope = lab.app.model.scope;
    lab.app.model.ingest(scope, WireEvent::Owner(CHAT));
    println!("V3 the own chat has the button: {}", icon(&mut lab).is_some());
    lab.draw_input(egui::RawInput {
        focused: false,
        ..Default::default()
    });
    let id = pinned_bar::toolbar_test_id(Pane::Primary);
    let there = lab.ctx.data_mut(|d| d.get_temp::<Pos2>(id)).is_some();
    println!("V3 without the focus the button is drawn: {there}");
}

/// V4. Three pins, one of them is unpinned. The worker keeps the other two and
/// asks for a refresh (G7). What does the person keep?
#[test]
fn v4_one_of_three_is_unpinned() {
    let (_dir, mut lab) = fixture(101..=140);
    let request = open(&mut lab);
    hear(&mut lab, request, Some(&[120, 110, 105]), true, false);
    println!("V4 before {:?}", bar(&mut lab));
    hear(&mut lab, request, Some(&[110, 105]), false, true);
    let said = bar(&mut lab);
    println!("V4 after {said:?}");
    assert!(said.iter().any(|l| l == "строка 110"), "V4 the other two are gone");
}

/// V5. A pinned photograph without a caption, as the row of the history has it.
#[test]
fn v5_a_photograph_without_words() {
    let (_dir, mut lab) = fixture(101..=140);
    let t = lab.app.model.timelines.get_mut(&CHAT).unwrap();
    let row = t.rows.iter_mut().find(|r| r.id.0 == 120).unwrap();
    row.text = String::new();
    row.extra.kind = oblique_telegram::Kind::Photo;
    let request = open(&mut lab);
    hear(&mut lab, request, Some(&[120]), true, false);
    println!("V5 {:?}", bar(&mut lab));
}

/// V6. The time of a frame, the bar closed and open, with many rows.
#[test]
fn v6_the_time_of_a_frame() {
    let (_dir, mut lab) = fixture(1..=4000);
    let time = |lab: &mut Lab| {
        let began = std::time::Instant::now();
        for _ in 0..200 {
            lab.draw(vec![]);
        }
        began.elapsed() / 200
    };
    time(&mut lab);
    let closed = time(&mut lab);
    let request = open(&mut lab);
    let ids: Vec<i32> = (3000..3128).rev().collect();
    hear(&mut lab, request, Some(&ids), true, false);
    let opened = time(&mut lab);
    println!("V6 a frame with 4000 rows: closed {closed:?}, open {opened:?}");
}

/// L2. For comparison: what the line of the search in this chat does, which is
/// in the repository already and stands in the same heading.
#[test]
fn l2_the_line_of_the_search() {
    let (_dir, mut lab) = fixture(1..=140);
    lab.app.model.timelines.get_mut(&CHAT).unwrap().end = true;
    wheel_up(&mut lab, "строка 135");
    let rows: Vec<_> = texts(&mut lab)
        .into_iter()
        .filter(|(l, _)| l.starts_with("строка"))
        .collect();
    let (name, before) = rows[rows.len() / 2].clone();
    let scope = lab.app.model.scope;
    crate::chat_keys::show_search(&lab.ctx, scope, CHAT, true);
    lab.draw(vec![]);
    let after = at(&mut lab, &name).map(|p| p.y - before.y);
    println!("L2 the line of the search: {name} moves by {after:?}");
}

/// V9. A message of ANOTHER private chat is deleted while the pins are on
/// their way. The worker is not asked; this is the window alone. And the words
/// for the press right after the connection (G3).
#[test]
fn v9_a_deletion_elsewhere_while_loading() {
    let (_dir, mut lab) = fixture(101..=140);
    let request = open(&mut lab);
    fail(&mut lab, request, Failure::Busy);
    println!("V9 right after the connection: {:?}", bar(&mut lab));
    let (_dir, mut lab) = fixture(101..=140);
    let request = open(&mut lab);
    let scope = lab.app.model.scope;
    lab.app.model.ingest(
        scope,
        WireEvent::Deleted {
            peer: None,
            ids: vec![MessageId(1000)],
        },
    );
    println!("V9 after the deletion: {:?}", bar(&mut lab));
    hear(&mut lab, request, Some(&[120]), true, false);
    let said = bar(&mut lab);
    println!("V9 after the answer: {said:?}");
    assert!(said.iter().any(|l| l == "строка 120"), "V9 the answer was thrown away");
}
