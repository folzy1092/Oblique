// Review probes for PR 92. Synthetic data only. Not for merging.
#![cfg(feature = "lab")]

mod second;
use super::*;
use crate::chats::pinned_bar::{self, Pane};
use egui::{Modifiers, MouseWheelUnit, PointerButton};
use oblique_telegram::{Command, Event as WireEvent, Failure, MessageId, PeerId};

const CHAT: PeerId = PeerId(1);

/// Three chats. The open one has the rows `ids`, and older ones exist.
fn fixture(ids: std::ops::RangeInclusive<i32>) -> (tempfile::TempDir, Lab) {
    let dir = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&dir).unwrap().join("pinned-probe"), false);
    let m = &mut lab.app.model;
    crate::model::fixture::load(m, 3, 3);
    // The stand answers from the loaded rows. Here the answers of the worker
    // are given by hand.
    m.offline_fixture = false;
    let rows = rows(m, ids);
    let first = rows[0].id;
    let t = m.timelines.get_mut(&CHAT).unwrap();
    t.rows.clear();
    t.end = false;
    crate::model::fixture::history(m, CHAT, Some(first), rows);
    lab.app.go(Page::Chats);
    lab.app.model.notice = None;
    lab.app.model.commands.clear();
    for _ in 0..4 {
        lab.draw(vec![]);
    }
    (dir, lab)
}

fn rows(m: &Model, ids: std::ops::RangeInclusive<i32>) -> Vec<oblique_telegram::Message> {
    let like = m.timelines[&CHAT].rows.front().unwrap().clone();
    ids.map(|id| {
        let mut row = like.clone();
        row.id = MessageId(id);
        row.text = format!("строка {id}");
        row.date = 1_800_000_000 + id * 45;
        row
    })
    .collect()
}

fn texts(lab: &mut Lab) -> Vec<(String, Pos2)> {
    lab.draw(vec![]);
    let out = lab.draw(vec![]);
    out.shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Text(t) if !t.galley.text().is_empty() => {
                let at = crate::text_layout_bounds(t).center();
                s.clip_rect
                    .contains(at)
                    .then(|| (t.galley.text().to_owned(), at))
            }
            _ => None,
        })
        .collect()
}

fn at(lab: &mut Lab, label: &str) -> Option<Pos2> {
    texts(lab).into_iter().find(|(l, _)| l == label).map(|x| x.1)
}

/// The card of the person has a button «Обновить» of its own.
fn in_bar(lab: &mut Lab, label: &str) -> Option<Pos2> {
    let mut all = texts(lab).into_iter().skip_while(|(l, _)| l != "Закреплённые");
    all.find(|(l, _)| l == label).map(|x| x.1)
}

/// Everything which the bar says.
fn bar(lab: &mut Lab) -> Vec<String> {
    let all = texts(lab);
    let Some(from) = all.iter().position(|(l, _)| l == "Закреплённые") else {
        return vec!["<no bar>".into()];
    };
    let to = all[from..]
        .iter()
        .position(|(l, _)| l == "Обновить" || l.starts_with("Загрузка"))
        .map_or(all.len(), |n| from + n + 1);
    all[from..to].iter().map(|(l, _)| l.clone()).collect()
}

/// Press and release.
fn press(lab: &mut Lab, pos: Pos2) {
    let event = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    PROBE_PINS.set(None);
    lab.draw(vec![Event::PointerMoved(pos), event(true)]);
    lab.draw(vec![event(false)]);
}

/// The last request which has gone to the worker since the last press.
fn asked(_: &Lab) -> Option<u64> {
    PROBE_PINS.get()
}

fn icon(lab: &mut Lab) -> Option<Pos2> {
    lab.draw(vec![]);
    lab.ctx
        .data_mut(|d| d.get_temp(pinned_bar::toolbar_test_id(Pane::Primary)))
}

/// The press on the pin in the heading. Returns the number of the request.
fn open(lab: &mut Lab) -> u64 {
    let pos = icon(lab).expect("no pin in the heading");
    press(lab, pos);
    asked(lab).expect("no request")
}

fn hear(lab: &mut Lab, request: u64, ids: Option<&[i32]>, complete: bool, needs_refresh: bool) {
    let scope = lab.app.model.scope;
    lab.app.model.ingest(
        scope,
        WireEvent::Pins {
            scope,
            pane: 0,
            request,
            peer: CHAT,
            ids: ids.map(|ids| ids.iter().copied().map(MessageId).collect()),
            complete,
            needs_refresh,
        },
    );
}

fn fail(lab: &mut Lab, request: u64, error: Failure) {
    let scope = lab.app.model.scope;
    lab.app.model.ingest(
        scope,
        WireEvent::PinsFailed {
            scope,
            pane: 0,
            request,
            peer: CHAT,
            error,
        },
    );
}

/// M1. The main path. The page 101-140 is loaded, message 5 is pinned.
#[test]
fn m1_a_pinned_message_older_than_the_page() {
    let (_dir, mut lab) = fixture(101..=140);
    let mut requests = 0;
    for _ in 0..30 {
        lab.draw(vec![]);
        requests += usize::from(asked(&lab).is_some());
    }
    println!("M1 without a press: requests {requests}, {:?}", bar(&mut lab));
    let request = open(&mut lab);
    println!("M1 after the press on the pin: {:?}", bar(&mut lab));
    hear(&mut lab, request, Some(&[5]), true, false);
    let shown = bar(&mut lab);
    println!("M1 after the answer: {shown:?}");
    let refresh = in_bar(&mut lab, "Обновить").unwrap();
    press(&mut lab, refresh);
    let request = asked(&lab).expect("a second request");
    hear(&mut lab, request, Some(&[5]), true, false);
    println!("M1 after the press on «Обновить»: {:?}", bar(&mut lab));
    assert!(shown.iter().any(|l| l == "Перейти"), "M1 there is no way to the message");
}

/// M2. The same with a loaded message, and three pins of which one is loaded.
#[test]
fn m2_loaded_and_several() {
    let (_dir, mut lab) = fixture(101..=140);
    let request = open(&mut lab);
    hear(&mut lab, request, Some(&[105, 50, 5]), true, false);
    println!("M2 first {:?}", bar(&mut lab));
    let read = lab.app.model.dialog(CHAT).unwrap().read_inbox_max_id;
    let go = at(&mut lab, "Перейти").unwrap();
    press(&mut lab, go);
    let row = at(&mut lab, "строка 105");
    println!(
        "M2 after «Перейти»: row 105 at {row:?}, passive {}, read mark kept {}",
        lab.app.model.timelines[&CHAT].passive,
        lab.app.model.dialog(CHAT).unwrap().read_inbox_max_id == read
    );
    assert!(row.is_some());
    for _ in 0..2 {
        let next = at(&mut lab, "Далее").unwrap();
        press(&mut lab, next);
        println!("M2 «Далее» {:?}", bar(&mut lab));
    }
}

fn wheel_up(lab: &mut Lab, over: &str) {
    let pos = at(lab, over).unwrap();
    for _ in 0..12 {
        lab.draw(vec![
            Event::PointerMoved(pos),
            Event::MouseWheel {
                unit: MouseWheelUnit::Point,
                delta: vec2(0., 150.),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: Modifiers::NONE,
            },
        ]);
    }
    for _ in 0..60 {
        lab.draw(vec![]);
    }
}

/// M4. Five messages wait below while the person looks at older ones. Does the
/// bar, or the jump, mark anything as read? With a control which does.
#[test]
fn m4_nothing_is_read() {
    for control in [true, false] {
        let (_dir, mut lab) = fixture(1..=140);
        if !control {
            wheel_up(&mut lab, "строка 135");
        }
        let index = lab.app.model.dialogs.iter().position(|d| d.peer == CHAT).unwrap();
        let m = &mut lab.app.model;
        m.dialogs[index].unread = 5;
        m.dialogs[index].read_inbox_max_id = MessageId(135);
        PROBE_READS.set(0);
        if control {
            for _ in 0..5 {
                lab.draw(vec![]);
            }
        } else {
            let request = open(&mut lab);
            hear(&mut lab, request, Some(&[60, 30]), true, false);
            let go = at(&mut lab, "Перейти").unwrap();
            press(&mut lab, go);
            assert!(at(&mut lab, "строка 60").is_some());
            for _ in 0..30 {
                lab.draw(vec![]);
            }
        }
        let d = &lab.app.model.dialogs[index];
        println!(
            "M4 control {control}: read requests {}, unread {}, read through {}",
            PROBE_READS.get(),
            d.unread,
            d.read_inbox_max_id.0
        );
        assert_eq!(control, PROBE_READS.get() > 0 || d.unread == 0);
    }
}

/// M3. What brings a person to a message which is not loaded exists already.
#[test]
fn m3_the_way_which_the_bar_does_not_use() {
    let (_dir, mut lab) = fixture(101..=140);
    let m = &mut lab.app.model;
    m.commands.clear();
    m.find(CHAT, crate::model::Find::Answered(MessageId(5)));
    let request = m
        .commands
        .iter()
        .find_map(|c| match c {
            Command::SearchContext { request, .. } => Some(*request),
            _ => None,
        })
        .expect("a request for the neighbours");
    let near = rows(m, 1..=15);
    let scope = m.scope;
    m.ingest(
        scope,
        WireEvent::Search {
            peer: CHAT,
            request,
            next: None,
            messages: near,
        },
    );
    let row = at(&mut lab, "строка 5");
    println!("M3 with Find::Answered the row 5 is at {row:?}");
    assert!(row.is_some());
}

/// N1. The words after each thing which happens while the bar is open.
#[test]
fn n1_words() {
    let start = || {
        let (dir, mut lab) = fixture(101..=140);
        let request = open(&mut lab);
        hear(&mut lab, request, Some(&[120]), true, false);
        assert!(bar(&mut lab).iter().any(|l| l == "Перейти"));
        (dir, lab, request)
    };
    let mut lost = vec![];
    // As B2 and B3 of the worker: a deletion in another chat, a service line.
    let (_dir, mut lab, request) = start();
    hear(&mut lab, request, Some(&[120]), false, true);
    let said = bar(&mut lab);
    println!("N1 a message in ANOTHER chat is deleted: {said:?}");
    lost.push(said);
    // The pinned message is edited.
    let (_dir, mut lab, _) = start();
    let mut row = rows(&lab.app.model, 120..=120).remove(0);
    row.text = "строка 120, исправлено".into();
    row.edited = true;
    let scope = lab.app.model.scope;
    lab.app.model.ingest(scope, WireEvent::Message(row));
    let said = bar(&mut lab);
    println!("N1 the pinned message is edited: {said:?}");
    lost.push(said);
    // The refresh meets a timeout. The worker keeps the known list for that.
    let (_dir, mut lab, _) = start();
    let refresh = in_bar(&mut lab, "Обновить").unwrap();
    press(&mut lab, refresh);
    let request = asked(&lab).unwrap();
    hear(&mut lab, request, Some(&[120]), false, true);
    fail(&mut lab, request, Failure::Timeout);
    let said = bar(&mut lab);
    println!("N1 a refresh meets a timeout: {said:?}");
    lost.push(said);
    // As B1 of the worker: a stranger has come online.
    let (_dir, mut lab) = fixture(101..=140);
    let request = open(&mut lab);
    hear(&mut lab, request, None, false, true);
    fail(&mut lab, request, Failure::Stale);
    println!("N1 a stranger comes online during the request: {:?}", bar(&mut lab));
    // As C1 and C2 of the worker: a chat with a timer, the own chat, a bot.
    let (_dir, mut lab) = fixture(101..=140);
    let request = open(&mut lab);
    hear(&mut lab, request, None, false, true);
    fail(&mut lab, request, Failure::Denied);
    println!("N1 a chat with an auto-delete timer: {:?}", bar(&mut lab));
    assert!(
        lost.iter().all(|said| said.iter().any(|l| l.starts_with("строка 120"))),
        "N1 the bar has forgotten a message which is still pinned"
    );
}

/// N2. What closes the bar.
#[test]
fn n2_what_closes_the_bar() {
    let mut closed = vec![];
    for cause in ["another window for a moment", "a reconnect", "another chat and back"] {
        let (_dir, mut lab) = fixture(101..=140);
        let request = open(&mut lab);
        hear(&mut lab, request, Some(&[120]), true, false);
        assert!(bar(&mut lab).iter().any(|l| l == "Перейти"));
        PROBE_PINS.set(None);
        let scope = lab.app.model.scope;
        match cause {
            "a reconnect" => {
                lab.app.model.ingest(scope, WireEvent::Auth(Auth::Offline));
                lab.draw(vec![]);
                lab.app.model.ingest(scope, WireEvent::Auth(Auth::Authorized));
            }
            "another chat and back" => {
                lab.app.model.open(PeerId(2));
                lab.draw(vec![]);
                lab.app.model.open(CHAT);
            }
            _ => {
                lab.draw_input(egui::RawInput {
                    focused: false,
                    ..Default::default()
                });
            }
        }
        for _ in 0..5 {
            lab.draw(vec![]);
        }
        let said = bar(&mut lab);
        println!("N2 {cause}: {said:?}, a new request by itself {:?}", asked(&lab));
        if said == ["<no bar>"] {
            closed.push(cause);
        }
    }
    assert!(closed.is_empty(), "N2 the bar was closed by {closed:?}");
}

/// L1. The place of the rows under the eyes of the reader.
#[test]
fn l1_the_rows_move() {
    let mut moved = vec![];
    for up in [false, true] {
        let (_dir, mut lab) = fixture(1..=140);
        lab.app.model.timelines.get_mut(&CHAT).unwrap().end = true;
        if up {
            wheel_up(&mut lab, "строка 135");
        }
        let rows: Vec<_> = texts(&mut lab)
            .into_iter()
            .filter(|(l, _)| l.starts_with("строка"))
            .collect();
        let (name, before) = rows[rows.len() / 2].clone();
        let y = |lab: &mut Lab| at(lab, &name).map(|p| p.y - before.y);
        let request = open(&mut lab);
        let loading = y(&mut lab);
        hear(&mut lab, request, Some(&[120, 110]), true, false);
        let ready = y(&mut lab);
        let close = at(&mut lab, "Закрыть").unwrap();
        press(&mut lab, close);
        let after = y(&mut lab);
        println!("L1 scrolled up {up}: {name} moves by {loading:?} while loading, {ready:?} with the list, {after:?} after closing");
        if ready.is_none_or(|d| d.abs() > 1.) {
            moved.push(up);
        }
    }
    assert!(moved.is_empty(), "L1 the bar has moved the rows, scrolled up: {moved:?}");
}

/// P1. Privacy, as far as the window decides it.
#[test]
fn p1_privacy() {
    let start = || {
        let (dir, mut lab) = fixture(101..=140);
        let request = open(&mut lab);
        hear(&mut lab, request, Some(&[120]), true, false);
        assert!(bar(&mut lab).iter().any(|l| l.contains("строка 120")));
        (dir, lab, request)
    };
    let (_dir, mut lab, _) = start();
    lab.app.settings.theme.streamer.set(crate::streamer::MODE, true);
    println!("P1 streamer mode: {:?}, pin in the heading {}", bar(&mut lab), icon(&mut lab).is_some());
    assert_eq!(bar(&mut lab), ["<no bar>"]);

    let (_dir, mut lab, request) = start();
    let ctx = lab.ctx.clone();
    lab.app.lock_saved(&ctx);
    assert!(!lab.app.model.pinned_bars.is_open(Pane::Primary));
    hear(&mut lab, request, Some(&[120]), true, false);
    assert!(!lab.app.model.pinned_bars.is_open(Pane::Primary), "a late answer after the lock");

    type Change = fn(&mut oblique_telegram::Message);
    let changes: [(&str, Change); 4] = [
        ("protected", |r| r.extra.protected = true),
        ("expiring", |r| r.extra.expires = Some(1_900_000_000)),
        ("scheduled", |r| r.extra.scheduled = true),
        ("one time", |r| r.extra.kind = oblique_telegram::Kind::Once { of: oblique_telegram::Once::Photo, gone: false }),
    ];
    for (name, change) in changes {
        let (_dir, mut lab, _) = start();
        let t = lab.app.model.timelines.get_mut(&CHAT).unwrap();
        let row = t.rows.iter_mut().find(|r| r.id.0 == 120).unwrap();
        change(row);
        let said = bar(&mut lab);
        println!("P1 {name}: {said:?}");
        assert!(!said.iter().any(|l| l.contains("строка 120") || l == "Перейти"));
    }
    // The person leaves the group, or it closes itself for copying.
    use oblique_telegram::{GroupDetails, GroupInfo, GroupKind, GroupRole};
    let group = |protected| GroupDetails {
        kind: GroupKind::Group,
        members: Some(3),
        role: Some(GroupRole::Member),
        protected,
        admin: Box::new([]),
        personal: None,
        defaults: None,
        community: false,
    };
    for (name, after) in [
        ("the person has left the group", GroupInfo::Left),
        ("the group is closed for copying", GroupInfo::Active(group(true))),
    ] {
        let (_dir, mut lab) = fixture(101..=140);
        let index = lab.app.model.dialogs.iter().position(|d| d.peer == CHAT).unwrap();
        lab.app.model.dialogs[index].group =
            Some(std::sync::Arc::new(GroupInfo::Active(group(false))));
        let request = open(&mut lab);
        hear(&mut lab, request, Some(&[120]), true, false);
        assert!(bar(&mut lab).iter().any(|l| l.contains("строка 120")));
        let scope = lab.app.model.scope;
        lab.app.model.ingest(
            scope,
            WireEvent::Groups(vec![(CHAT, std::sync::Arc::new(after))]),
        );
        let said = bar(&mut lab);
        println!("P1 {name}: {said:?}, pin in the heading {}", icon(&mut lab).is_some());
        assert_eq!(said, ["<no bar>"]);
    }
    // An answer for another account.
    let (_dir, mut lab, request) = start();
    let refresh = in_bar(&mut lab, "Обновить").unwrap();
    press(&mut lab, refresh);
    let mut other = lab.app.model.scope;
    other.generation += 1;
    let next = asked(&lab).unwrap();
    assert_ne!(next, request);
    lab.app.model.ingest(
        other,
        WireEvent::Pins {
            scope: other,
            pane: 0,
            request: next,
            peer: CHAT,
            ids: Some(vec![MessageId(121)]),
            complete: true,
            needs_refresh: false,
        },
    );
    assert!(!bar(&mut lab).iter().any(|l| l.contains("строка 121")));
    // A late answer of an old request.
    let (_dir, mut lab, request) = start();
    let refresh = in_bar(&mut lab, "Обновить").unwrap();
    press(&mut lab, refresh);
    hear(&mut lab, request, Some(&[121]), true, false);
    println!("P1 a late answer of the first request: {:?}", bar(&mut lab));
    assert!(!bar(&mut lab).iter().any(|l| l.contains("строка 121")));
}

/// T1. Only for the trial repairs: the press on «Перейти» for a message which
/// is not loaded asks for its neighbours, and the answer shows it.
#[test]
fn t1_the_press_leads_to_an_older_message() {
    let (_dir, mut lab) = fixture(101..=140);
    let request = open(&mut lab);
    hear(&mut lab, request, Some(&[5]), true, false);
    let Some(go) = in_bar(&mut lab, "Перейти") else {
        println!("T1 no way");
        return;
    };
    PROBE_READS.set(0);
    PROBE_CONTEXT.set(Some(0));
    press(&mut lab, go);
    let request = PROBE_CONTEXT.take().unwrap();
    assert_ne!(request, 0, "a request for the neighbours");
    let near = rows(&lab.app.model, 1..=15);
    let scope = lab.app.model.scope;
    lab.app.model.ingest(
        scope,
        WireEvent::Search {
            peer: CHAT,
            request,
            next: None,
            messages: near,
        },
    );
    let row = at(&mut lab, "строка 5");
    println!("T1 row 5 at {row:?}, read requests {}, {:?}", PROBE_READS.get(), bar(&mut lab));
    assert!(row.is_some() && PROBE_READS.get() == 0);
}
