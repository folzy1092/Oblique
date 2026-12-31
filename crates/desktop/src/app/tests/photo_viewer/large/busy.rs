// SPDX-License-Identifier: GPL-3.0-or-later
//! New messages and breaks of the connection while a photograph is open.
use super::*;

fn text(id: i32) -> Message {
    let mut row = photo(id, 1, (10, 10));
    row.extra = Default::default();
    row.text_kind = tg::TextKind::Plain;
    row.text = format!("Строка {id}");
    row
}

/// The first chat of the stand with these rows only, everything read.
fn chat(rows: Vec<Message>) -> (tempfile::TempDir, Lab) {
    let (dir, mut lab) = lab(vec![]);
    let mut dialog = lab.app.model.dialog(PEER).unwrap().clone();
    dialog.top_message = rows.last().unwrap().id;
    dialog.read_inbox_max_id = dialog.top_message;
    dialog.unread = 0;
    list(&mut lab, vec![dialog]);
    lab.app.model.timelines.remove(&PEER);
    lab.app.model.open(PEER);
    let (request, _) = asked(&mut lab).unwrap();
    page(&mut lab, request, None, rows);
    lab.app.model.commands.clear();
    lab.app.model.notice = None;
    (dir, lab)
}

fn list(lab: &mut Lab, dialogs: Vec<tg::Dialog>) {
    let event = WireEvent::Dialogs {
        archived: false,
        dialogs,
        more: false,
    };
    tell(lab, event);
}

/// The stand itself would answer with other rows.
fn asked(lab: &mut Lab) -> Option<(u64, Option<MessageId>)> {
    let mut commands = lab.app.model.commands.drain(..);
    commands.find_map(|command| match command {
        Command::History {
            peer: PEER,
            request,
            before,
        } => Some((request, before)),
        _ => None,
    })
}

fn page(lab: &mut Lab, request: u64, next: Option<i32>, messages: Vec<Message>) {
    let event = WireEvent::History {
        peer: PEER,
        request,
        head: None,
        next: next.map(MessageId),
        messages,
    };
    tell(lab, event);
}

fn back(lab: &mut Lab) {
    tell(lab, WireEvent::Auth(tg::Auth::Authorized));
    lab.app.model.commands.clear();
}

/// The connection is away for a moment.
fn interrupt(lab: &mut Lab) {
    tell(lab, WireEvent::Repairing);
    rest(lab);
    back(lab);
    let dialogs = lab.app.model.dialogs.clone();
    list(lab, dialogs);
}

/// As many pages of 50 rows as are asked for. The history goes from `first` to
/// `last`. Returns the numbers of the requests.
fn pages(lab: &mut Lab, (first, last): (i32, i32), row: impl Fn(i32) -> Message) -> Vec<u64> {
    let mut requests = vec![];
    while let Some((request, before)) = asked(lab) {
        let to = before.map_or(last, |id| id.0 - 1);
        let from = (to - 49).max(first);
        let next = (from > first).then_some(from);
        page(lab, request, next, (from..=to).map(&row).collect());
        requests.push(request);
    }
    requests
}

fn texts(lab: &mut Lab) -> Vec<String> {
    let out = lab.draw(vec![]);
    let screen = Rect::from_min_size(Pos2::ZERO, lab.viewport);
    let of = |s: &egui::epaint::ClippedShape| match &s.shape {
        Shape::Text(t) => {
            let seen = s.clip_rect.intersect(screen);
            let place = crate::text_layout_bounds(t);
            seen.contains(place.center())
                .then(|| (place.top(), t.galley.text().to_owned()))
        }
        _ => None,
    };
    let mut found: Vec<_> = out.shapes.iter().filter_map(of).collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found.into_iter().map(|(_, text)| text).collect()
}

/// The numbers of the messages on the screen.
fn seen(lab: &mut Lab) -> Vec<i32> {
    let number = |text: String| text.strip_prefix("Строка ")?.parse().ok();
    texts(lab).into_iter().filter_map(number).collect()
}

fn unread(lab: &Lab) -> u32 {
    lab.app.model.dialog(PEER).unwrap().unread
}

fn wheel(lab: &mut Lab, y: f32) {
    let middle = (lab.viewport / 2.).to_pos2() + vec2(150., 0.);
    lab.draw(vec![
        Event::PointerMoved(middle),
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0., y),
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
            source: egui::MouseWheelSource::Unknown,
        },
    ]);
}

/// The part of the only photograph which is on the screen.
fn place(lab: &mut Lab) -> Pos2 {
    let screen = Rect::from_min_size(Pos2::ZERO, lab.viewport);
    loaded(lab, 1)[0].intersect(screen).center()
}

#[test]
fn whoever_was_at_the_end_begins_with_the_new_messages() {
    for (new, broken) in [(60, false), (3, false), (60, true)] {
        let mut rows: Vec<_> = (150..200).map(text).collect();
        rows.push(photo(200, 9001, (640, 480)));
        let (_dir, mut lab) = chat(rows);
        let at = place(&mut lab);
        assert!(opens(&mut lab, at));
        let last = 200 + new;
        for id in 201..=last {
            if broken && id == 220 {
                interrupt(&mut lab);
                pages(&mut lab, (150, 219), |id| match id {
                    200 => photo(200, 9001, (640, 480)),
                    _ => text(id),
                });
            }
            tell(&mut lab, WireEvent::Message(text(id)));
            lab.draw(vec![]);
        }
        assert_eq!(unread(&lab), new as u32);
        escape(&mut lab);
        rest(&mut lab);
        let rows = seen(&mut lab);
        let fits = new == 3;
        // Nothing is read which has not been on the screen. The last row there
        // can be cut.
        let unseen = last - unread(&lab) as i32 - rows.last().unwrap();
        assert!((0..=1).contains(&unseen), "{new} {unseen}");
        assert_eq!(lab.app.model.timelines[&PEER].at_bottom, fits);
        if fits {
            assert_eq!(rows.last(), Some(&last));
        } else {
            assert_eq!(rows[0], 201, "{broken}");
            assert!(unread(&lab) > 20);
        }
    }
}

/// The first page after the break is still on its way when the view closes.
#[test]
fn missed_messages_are_not_read_when_the_view_closes_before_their_page() {
    let row = |id: i32| match id {
        200 => photo(200, 9001, (640, 480)),
        _ => text(id),
    };
    // Some come before the break, or the first one after it.
    for (before, after, first) in [(2, 0, 203), (0, 1, 201), (0, 0, 201)] {
        let (_dir, mut lab) = chat((150..=200).map(row).collect());
        let at = place(&mut lab);
        assert!(opens(&mut lab, at));
        for id in 201..201 + before {
            tell(&mut lab, WireEvent::Message(text(id)));
            rest(&mut lab);
        }
        tell(&mut lab, WireEvent::Repairing);
        rest(&mut lab);
        back(&mut lab);
        let last = 240 + before + after;
        let mut dialogs = lab.app.model.dialogs.clone();
        let dialog = dialogs.iter_mut().find(|d| d.peer == PEER).unwrap();
        dialog.top_message = MessageId(last - after);
        dialog.unread = (last - after - 200) as u32;
        list(&mut lab, dialogs);
        // The commands of a frame go to the stand.
        let commands = std::mem::take(&mut lab.app.model.commands);
        for id in last - after + 1..=last {
            tell(&mut lab, WireEvent::Message(text(id)));
        }
        rest(&mut lab);
        assert!(lab.app.photo_viewer.is_open());
        escape(&mut lab);
        rest(&mut lab);
        lab.app.model.commands = commands;
        assert!(!pages(&mut lab, (150, last), row).is_empty());
        rest(&mut lab);
        let rows = seen(&mut lab);
        assert_eq!(rows[0], first, "{before} {after}");
        assert!(!lab.app.model.timelines[&PEER].at_bottom);
        let unseen = last - unread(&lab) as i32 - rows.last().unwrap();
        assert!((-1..=1).contains(&unseen), "{before} {after} {unseen}");
    }
}

/// It is still being looked for, and the chat shows its end meanwhile.
#[test]
fn a_photograph_leaves_the_saved_place_of_the_other_pane() {
    const OTHER: PeerId = PeerId(2);
    let (_dir, mut lab) = chat(vec![photo(200, 9001, (640, 480))]);
    lab.viewport = vec2(1500., 820.);
    let m = &mut lab.app.model;
    m.timelines.remove(&OTHER);
    m.secondary = Some(OTHER);
    let place = (MessageId(420), 0.);
    let t = m.timelines.entry(OTHER).or_default();
    t.restore_anchor(Some(place));
    m.request_history(OTHER);
    let request = |lab: &mut Lab| {
        let mut commands = lab.app.model.commands.drain(..);
        commands.find_map(|command| match command {
            Command::History {
                peer: OTHER,
                request,
                before,
            } => Some((request, before)),
            _ => None,
        })
    };
    let answer = |lab: &mut Lab, request, to: i32| {
        let row = |id| Message {
            peer: OTHER,
            ..text(id)
        };
        let page = WireEvent::History {
            peer: OTHER,
            request,
            head: None,
            next: Some(MessageId(to - 49)),
            messages: (to - 49..=to).map(row).collect(),
        };
        tell(lab, page);
    };
    let (first, _) = request(&mut lab).unwrap();
    answer(&mut lab, first, 500);
    let mut next = request(&mut lab);
    let at = loaded(&mut lab, 1)[0].center();
    assert!(opens(&mut lab, at));
    tell(
        &mut lab,
        WireEvent::Message(Message {
            peer: OTHER,
            ..text(501)
        }),
    );
    rest(&mut lab);
    escape(&mut lab);
    rest(&mut lab);
    while let Some((request_id, before)) = next {
        answer(&mut lab, request_id, before.unwrap().0 - 1);
        next = request(&mut lab);
    }
    rest(&mut lab);
    let t = &lab.app.model.timelines[&OTHER];
    assert_eq!(t.anchor.map(|(id, _)| id), Some(place.0));
    assert!(!t.at_bottom);
}

#[test]
fn whoever_was_not_at_the_end_comes_back_to_the_same_place() {
    let mut rows: Vec<_> = (150..200).map(text).collect();
    rows.push(photo(200, 9001, (640, 480)));
    rows.extend((201..=212).map(text));
    let (_dir, mut lab) = chat(rows);
    loaded(&mut lab, 1);
    wheel(&mut lab, 200.);
    rest(&mut lab);
    let at = place(&mut lab);
    let before = seen(&mut lab);
    assert!(!lab.app.model.timelines[&PEER].at_bottom);
    assert!(opens(&mut lab, at));
    for id in 213..=260 {
        tell(&mut lab, WireEvent::Message(text(id)));
    }
    escape(&mut lab);
    rest(&mut lab);
    assert_eq!((seen(&mut lab), unread(&lab)), (before, 48));
}

#[test]
fn a_renewed_page_keeps_the_loaded_photographs() {
    let row = |id: i32| {
        let mut row = photo(id, 9000 + i64::from(id), (640, 480));
        if id == 2 {
            covered(&mut row);
        }
        row
    };
    let (_dir, mut lab) = chat(vec![row(2), row(3)]);
    let spoiler = label(&mut lab, "Спойлер");
    click(&mut lab, spoiler, PointerButton::Primary);
    let places = loaded(&mut lab, 2);
    assert!(opens(&mut lab, places[1].center()));
    interrupt(&mut lab);
    assert_eq!(pages(&mut lab, (2, 3), row).len(), 1);
    rest(&mut lab);
    assert!(lab.app.photo_viewer.is_open());
    escape(&mut lab);
    // At once, and its spoiler is still open.
    assert_eq!(shown(&mut lab).len(), 2);
}

#[test]
fn a_word_beside_the_percentage_says_what_the_photograph_waits_for() {
    let row = |_| photo(2, 9001, WHOLE);
    let (_dir, mut lab) = chat(vec![row(2)]);
    let at = place(&mut lab);
    tell(&mut lab, WireEvent::Repairing);
    assert!(opens(&mut lab, at));
    let word = |lab: &mut Lab| {
        lab.app.model.loads.ahead += Duration::from_secs(2);
        lab.draw(vec![]);
        let words = ["Нет соединения", "Не обновлено", "Загрузка…"];
        let texts = texts(lab);
        words
            .into_iter()
            .find(|word| texts.iter().any(|t| t == word))
    };
    assert_eq!(word(&mut lab), Some("Нет соединения"));
    back(&mut lab);
    assert_eq!(word(&mut lab), Some("Не обновлено"));
    let dialogs = lab.app.model.dialogs.clone();
    list(&mut lab, dialogs);
    pages(&mut lab, (2, 2), row);
    until(&mut lab, "it stays blurred", |lab| {
        (shown(lab)[0].1 >= 800).then_some(())
    });
    assert_eq!(word(&mut lab), None);
}

#[test]
fn a_click_on_an_old_photograph_renews_its_message() {
    let row = |id| match id {
        150 => photo(150, 9001, WHOLE),
        _ => text(id),
    };
    let (_dir, mut lab) = chat((100..=220).map(row).collect());
    until(&mut lab, "the photograph is not found", |lab| {
        wheel(lab, 120.);
        seen(lab).contains(&149).then_some(())
    });
    loaded(&mut lab, 1);
    interrupt(&mut lab);
    let history = (100, 720);
    // More is not asked for without the person.
    let requests = pages(&mut lab, history, row);
    assert_eq!(requests.len(), 8);
    rest(&mut lab);
    let old = MessageId(150);
    assert!(!lab.app.model.confirmed(PEER, old));
    let at = place(&mut lab);
    assert!(opens(&mut lab, at));
    // The next request has gone in the frame of the click, before this test
    // could see it.
    page(
        &mut lab,
        requests[7] + 1,
        Some(271),
        (271..=320).map(row).collect(),
    );
    assert_eq!(pages(&mut lab, history, row).len(), 3);
    assert!(lab.app.model.confirmed(PEER, old));
    until(&mut lab, "it stays blurred", |lab| {
        (shown(lab)[0].1 >= 800).then_some(())
    });
}

#[test]
fn another_break_in_a_busy_chat_leaves_the_photograph_open() {
    let row = |id| match id {
        200 => photo(200, 9001, (640, 480)),
        _ => text(id),
    };
    for missed in [[30, 10], [3, 40], [60, 45]] {
        let (_dir, mut lab) = chat((150..=212).map(row).collect());
        let at = place(&mut lab);
        assert!(opens(&mut lab, at));
        let mut last = 212;
        for missed in missed {
            interrupt(&mut lab);
            last += missed;
            pages(&mut lab, (150, last), row);
            lab.draw(vec![]);
            assert!(lab.app.photo_viewer.is_open(), "{missed}");
        }
        escape(&mut lab);
        rest(&mut lab);
        assert_eq!(seen(&mut lab)[0], 213);
    }
}

/// Copying in a group can have been forbidden during the break, and the message
/// can have gone. Until Telegram has told both, even a loaded file brings
/// nothing which has not been on the screen before.
#[test]
fn only_a_confirmed_photograph_of_a_group_shows_more_detail() {
    const GROUP: PeerId = PeerId(-7);
    let ask = |lab: &mut Lab| {
        let mut commands = lab.app.model.commands.drain(..);
        commands.find_map(|command| match command {
            Command::History { request, .. } => Some(request),
            _ => None,
        })
    };
    let page = |lab: &mut Lab, request, messages| {
        let peer = lab.app.model.primary.unwrap();
        let page = WireEvent::History {
            peer,
            request,
            head: None,
            next: None,
            messages,
        };
        tell(lab, page);
    };
    #[derive(Clone, Copy, PartialEq)]
    enum End {
        Allowed,
        Forbidden,
        Gone,
    }
    for (peer, end) in [
        (PEER, End::Allowed),
        (GROUP, End::Allowed),
        (GROUP, End::Forbidden),
        (GROUP, End::Gone),
    ] {
        let (_dir, mut lab) = lab(vec![]);
        lab.viewport = vec2(700., 600.);
        let mut dialog = lab.app.model.dialog(PEER).unwrap().clone();
        dialog.peer = peer;
        let mut group = |protected| {
            dialog.group = (peer == GROUP).then(|| {
                tg::GroupInfo::Active(tg::GroupDetails {
                    kind: tg::GroupKind::Supergroup,
                    members: None,
                    role: None,
                    protected,
                    admin: Box::new([]),
                    personal: None,
                    defaults: None,
                    community: false,
                })
                .into()
            });
            vec![dialog.clone()]
        };
        list(&mut lab, group(false));
        lab.app.model.timelines.clear();
        lab.app.model.open(peer);
        let mut row = photo(2, 9001, WHOLE);
        row.peer = peer;
        let request = ask(&mut lab).unwrap();
        page(&mut lab, request, vec![row.clone()]);
        lab.app.model.commands.clear();
        let at = loaded(&mut lab, 1)[0].center();
        assert!(opens(&mut lab, at));
        let needed = shown(&mut lab)[0].0.width() as usize;
        until(&mut lab, "the view stays blurred", |lab| {
            (shown(lab)[0].1 >= needed).then_some(())
        });
        let (files, before) = (lab.app.model.loads.answered(), shown(&mut lab)[0].1);

        // The loaded file is good enough for this, and a sharper picture is
        // being made of it when the connection breaks.
        let at = shown(&mut lab)[0].0.center();
        lab.draw(vec![Event::PointerMoved(at), Event::Zoom(1.3)]);
        assert_eq!(shown(&mut lab)[0].1, before);
        thread::sleep(Duration::from_millis(500));
        tell(&mut lab, WireEvent::Repairing);
        let sharper = |lab: &mut Lab| (shown(lab)[0].1 > before).then_some(());
        if peer == PEER {
            until(&mut lab, "the loaded file is not used", sharper);
            continue;
        }
        let same = |lab: &mut Lab| {
            for _ in 0..40 {
                assert_eq!(shown(lab)[0].1, before);
                thread::sleep(Duration::from_millis(5));
            }
            assert!(lab.app.photo_viewer.is_open());
        };
        same(&mut lab);
        back(&mut lab);
        same(&mut lab);
        list(&mut lab, group(end == End::Forbidden));
        let request = ask(&mut lab).unwrap();
        if end != End::Forbidden {
            same(&mut lab);
            let rows = if end == End::Gone {
                row.id = MessageId(1);
                row.extra.picture = None;
                vec![row]
            } else {
                vec![row]
            };
            page(&mut lab, request, rows);
        }
        // The stand would answer with other rows.
        lab.app.model.commands.clear();
        if end == End::Allowed {
            until(&mut lab, "the loaded file is not used", sharper);
            assert_eq!(lab.app.model.loads.answered(), files);
        } else {
            let left = shown(&mut lab);
            assert!(!lab.app.photo_viewer.is_open());
            assert!(left.iter().all(|(_, width)| *width <= before));
        }
    }
}

/// Their panel goes under the photograph and is asked for again behind it.
#[test]
fn the_panel_of_pinned_messages_comes_back_without_moving_the_chat() {
    let row = |id: i32| match id {
        170 => photo(170, 9001, (640, 480)),
        _ => text(id),
    };
    for at_end in [false, true] {
        let (_dir, mut lab) = chat((130..=200).map(row).collect());
        lab.app.model.pinned_bars = Default::default();
        rest(&mut lab);
        if !at_end {
            until(&mut lab, "the photograph is not found", |lab| {
                wheel(lab, 120.);
                seen(lab).contains(&169).then_some(())
            });
        } else {
            tell(&mut lab, WireEvent::Message(photo(201, 9002, (640, 480))));
        }
        let at = place(&mut lab);
        rest(&mut lab);
        let pinned = |lab: &mut Lab| texts(lab).iter().any(|text| text == "Закреплённые");
        assert!(pinned(&mut lab));
        let before = loaded(&mut lab, 1);
        assert!(opens(&mut lab, at));
        escape(&mut lab);
        rest(&mut lab);
        assert!(pinned(&mut lab));
        assert_eq!(loaded(&mut lab, 1), before, "{at_end}");
        assert_eq!(lab.app.model.timelines[&PEER].at_bottom, at_end);
    }
}
