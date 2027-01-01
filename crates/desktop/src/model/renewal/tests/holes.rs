// SPDX-License-Identifier: GPL-3.0-or-later
//! Messages which are missing between the old rows and the new ones.
use super::*;

const BACK: &str = "К пропущенным сообщениям";
/// The pages which come without the person.
const FIRST: i32 = PAGE as i32 * PAGES as i32;

/// So many messages have been missed by somebody who had read to the end.
fn missed(count: i32) -> Stand {
    let mut s = stand(300);
    s.t().passive = false;
    s.cut();
    s.back(count);
    assert_eq!(s.serve_all(), usize::from(PAGES));
    let new = 300 + count - FIRST + 1;
    assert!(s.ids().contains(&300) && s.ids().contains(&new) && !s.ids().contains(&(new - 1)));
    s
}

fn down(s: &mut Stand, turns: usize) {
    for _ in 0..turns {
        s.wheel(-300.);
    }
    s.rest();
}

fn corner(s: &mut Stand) {
    let round = s.shapes.iter().find_map(|c| match &c.shape {
        Shape::Circle(circle) if (circle.radius - 21.).abs() < 0.1 => Some(circle.center),
        _ => None,
    });
    s.press(round.expect("the round button"));
    s.rest();
}

fn live(s: &mut Stand, id: i32) {
    s.server.insert(id, message(id));
    s.m.ingest(s.m.scope, Reply::Message(message(id)));
}

fn whole(s: &mut Stand) -> bool {
    s.ids().windows(2).all(|pair| pair[0] + 1 == pair[1])
}

/// The person goes on until nothing is missing.
fn fill(s: &mut Stand) {
    for _ in 0..10 {
        if s.t().renewal.is_none() {
            break;
        }
        if s.find(RENEW).is_some() {
            s.click(RENEW);
        }
        s.serve_all();
    }
    assert!(s.t().renewal.is_none() && s.t().holes.after.is_empty() && whole(s));
}

#[test]
fn one_missed_message_leaves_the_end_on_the_screen() {
    for count in [1, 2] {
        let mut s = stand(300);
        s.cut();
        s.rest();
        s.back(count);
        s.rest();
        s.serve();
        // The first picture has to be right, because nothing asks for another.
        s.frame(vec![]);
        for id in 298..=300 + count {
            assert!(s.find(&format!("text {id}")).is_some(), "{id} of {count}");
        }
        assert!(s.t().at_bottom);
    }
}

#[test]
fn the_heading_stays_until_the_hole_is_filled_and_a_button_leads_back_to_it() {
    let mut s = missed(1_000);
    assert!(s.find(RENEW).is_some());
    // Nothing more is asked until the person moves.
    s.rest();
    assert_eq!(s.requests(), []);
    down(&mut s, 60);
    // What was asked for on the way does not fill it.
    s.serve_all();
    assert!(s.top().0 > 900 && s.ids().contains(&300) && s.t().renewal.is_some());
    assert!(s.find(LOADING).is_none() && s.find(MISSING).is_none());
    s.click(BACK);
    s.rest();
    assert!(s.find(BACK).is_none() && s.find(LOADING).is_some());
    fill(&mut s);
    // What has come begins right there.
    assert_eq!(s.top().0, 301);
    assert!(s.find(LOADING).is_none() && s.find(MISSING).is_none());
}

#[test]
fn reading_on_towards_a_hole_loads_what_is_missing() {
    let mut s = missed(1_200);
    let mut pages = 0;
    for _ in 0..60 {
        s.wheel(-30.);
        s.rest();
        let words = s.find(MISSING).or(s.find(LOADING)).is_some();
        let old = s.top().0 <= 300;
        assert!(old || words || whole(&mut s), "{}", s.top().0);
        pages += s.serve_all();
    }
    // The first of them have come already.
    assert_eq!(pages, 24 - usize::from(PAGES) + 1);
    assert!(s.t().renewal.is_none() && whole(&mut s));
}

#[test]
fn the_round_button_leads_to_the_hole_first_and_then_to_the_end() {
    let mut s = missed(600);
    s.climb(3);
    corner(&mut s);
    // What fills the hole comes below its heading.
    fill(&mut s);
    assert_eq!(s.top().0, 301);

    let mut s = missed(600);
    s.climb(3);
    corner(&mut s);
    assert!(s.find(LOADING).is_some() && s.top().0 > 900 - FIRST);
    assert_eq!(s.receipts(), 0, "nobody has seen what is missing");
    corner(&mut s);
    assert!(s.t().at_bottom && s.find("text 900").is_some());
    // Whoever goes past it reads the rest, but it is not forgotten.
    assert_eq!(s.receipts(), 1);
    assert!(s.find(BACK).is_some() && s.ids().contains(&300));
    s.click(BACK);
    s.rest();
    fill(&mut s);
    assert_eq!(s.top().0, 301);
}

#[test]
fn scrolling_down_past_a_hole_reads_nothing_of_it() {
    let mut s = missed(1_000);
    down(&mut s, 120);
    s.serve_all();
    assert!(s.t().at_bottom && s.t().renewal.is_some());
    assert_eq!(s.receipts(), 0);
}

#[test]
fn another_break_keeps_both_sides_of_a_hole() {
    let mut s = missed(1_000);
    down(&mut s, 60);
    s.climb(5);
    let place = s.top();
    let ids = s.ids();
    assert!(place.0 > 900);
    s.cut();
    s.rest();
    assert!(s.top() == place && s.ids() == ids);
    // The next one is right behind it.
    s.back(600);
    s.serve_all();
    assert_eq!(s.top(), place);
    assert_eq!(s.t().holes.after, [MessageId(300), MessageId(1_300)]);
    s.click(BACK);
    s.rest();
    assert!(s.find(LOADING).is_some());
    fill(&mut s);
    assert!(s.top().0 == 301 && s.ids().last() == Some(&1_900));
}

#[test]
fn whoever_goes_to_the_end_while_pages_come_stays_there() {
    for first_page in [true, false] {
        let mut s = stand(300);
        s.t().passive = false;
        s.climb(3);
        s.cut();
        s.back(120);
        s.frame(vec![]);
        if first_page {
            s.serve();
        }
        s.rest();
        down(&mut s, 40);
        assert!(s.t().at_bottom && s.t().renewal.is_some());
        for id in 421..=426 {
            live(&mut s, id);
            s.rest();
            assert!(s.t().at_bottom && s.find(&format!("text {id}")).is_some());
        }
        s.serve_all();
        assert!(s.t().at_bottom && s.t().renewal.is_none());
    }
}

/// The live message fits below the end, and so it looks like the end itself.
#[test]
fn a_second_break_begins_with_what_the_first_one_has_hidden() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Photo {
        None,
        ClosedBetweenTheBreaks,
        ClosedBeforeThePages,
    }
    use Photo::*;
    for photo in [None, ClosedBetweenTheBreaks, ClosedBeforeThePages] {
        let mut s = stand(300);
        s.t().passive = false;
        if photo != None {
            s.t().cover(Option::None);
        }
        let frame = |s: &mut Stand, covered: bool| match covered {
            true => (),
            false => s.rest(),
        };
        s.m.hold();
        frame(&mut s, photo != None);
        s.m.ingest(s.m.scope, Reply::Auth(Auth::Authorized));
        s.described(40);
        live(&mut s, 341);
        frame(&mut s, photo != None);
        if photo == ClosedBetweenTheBreaks {
            s.t().uncover();
            s.rest();
        }
        s.requests();
        s.m.hold();
        frame(&mut s, photo == ClosedBeforeThePages);
        s.m.ingest(s.m.scope, Reply::Auth(Auth::Authorized));
        s.described(40);
        if photo == ClosedBeforeThePages {
            s.t().uncover();
        }
        s.rest();
        assert_eq!(s.receipts(), 0, "{photo:?}");
        s.serve_all();
        assert_eq!(s.top().0, 301, "{photo:?}");
        assert!(!s.t().at_bottom && whole(&mut s));
    }
}

#[test]
fn a_break_leaves_the_saved_place_which_is_still_looked_for() {
    for count in [0, 3] {
        let mut s = stand(300);
        let place = MessageId(120);
        s.t().restore_anchor(Some((place, 0.)));
        s.rest();
        s.cut();
        s.back(count);
        s.serve_all();
        assert_eq!(s.t().anchor.map(|(id, _)| id), Some(place), "{count}");
    }
}

#[test]
fn moving_far_up_goes_on_with_the_renewal_and_an_idle_window_sleeps() {
    let mut s = stand(1_500);
    for _ in 0..20 {
        for _ in 0..60 {
            s.wheel(300.);
        }
        s.serve();
    }
    s.rest();
    s.serve();
    s.cut();
    s.back(2);
    s.serve_all();
    assert!(s.t().renewal.is_some());
    s.m.pages = [crate::model::DialogPage::End; 2];
    s.m.notice = None;
    s.rest();
    assert!(s.sleep > SOON, "{:?}", s.sleep);
    assert_eq!(s.requests(), []);
    s.wheel(300.);
    s.rest();
    assert_eq!(s.serve_all(), usize::from(PAGES));
}

#[test]
fn the_row_above_the_history_moves_no_text_when_it_comes() {
    // The whole chat is loaded, so nothing older can be asked for.
    for turns in [8, 20] {
        let mut s = stand(50);
        s.climb(turns);
        // The new row covers the first one.
        let row = format!("text {} ", s.top().0 + 1);
        let place = s.find(&row).unwrap();
        assert!(s.t().end && s.find("Предыдущие").is_none());
        s.cut();
        s.back(3);
        s.serve_all();
        assert!(s.find("Предыдущие").is_some());
        let now = s.find(&row).unwrap();
        assert!((place - now).length() < 1., "{place} {now}");
    }
}

#[test]
fn a_missed_message_closes_no_menu_of_a_message_on_the_screen() {
    for count in [1, 3] {
        let mut s = stand(300);
        let pos = s.find("text 300 ").unwrap();
        for pressed in [true, false] {
            let button = Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Secondary,
                modifiers: Default::default(),
            };
            s.frame(vec![Event::PointerMoved(pos), button]);
        }
        s.cut();
        s.back(count);
        s.rest();
        s.serve();
        for _ in 0..5 {
            s.frame(vec![]);
            assert!(egui::Popup::is_any_open(&s.ctx), "{count}");
        }
    }
}

/// A smaller window does the same as a text of several lines or the strip above
/// the editor, which comes when somebody sends at once.
#[test]
fn the_end_stays_when_the_view_gets_another_size_during_the_renewal() {
    for size in [vec2(1000., 560.), vec2(1000., 820.), vec2(760., 700.)] {
        for count in [0, 60] {
            let mut s = stand(300);
            s.cut();
            s.back(count);
            s.rest();
            s.size = size;
            s.rest();
            assert!(s.t().at_bottom && s.find("text 300 ").is_some(), "{size}");
            assert_eq!(s.serve_all(), usize::from(count > 0) + 1);
            if count == 0 {
                assert!(s.t().at_bottom, "{size}");
            } else {
                assert_eq!(s.top().0, 301, "{size}");
            }
        }
    }
}

#[test]
fn the_text_below_a_heading_stays_when_the_heading_goes() {
    let mut s = stand(300);
    s.cut();
    s.back(120);
    s.frame(vec![]);
    s.serve();
    s.rest();
    let first = 420 - PAGE as i32 + 1;
    for _ in 0..80 {
        if s.t().anchor.is_some_and(|(id, _)| id.0 == first) {
            break;
        }
        s.wheel(-12.);
        s.rest();
    }
    let row = format!("text {first} ");
    let place = s.find(&row).unwrap();
    assert!(s.find(LOADING).is_some());
    s.serve_all();
    let now = s.find(&row).unwrap();
    assert!((place - now).length() < 1., "{place} {now}");
}

fn gone(s: &mut Stand, id: i32) {
    s.server.remove(&id);
    let ids = vec![MessageId(id)];
    s.m.ingest(s.m.scope, Reply::Deleted { peer: None, ids });
}

fn return_with(s: &mut Stand, missed: i32) {
    s.m.ingest(s.m.scope, Reply::Auth(Auth::Authorized));
    s.described(missed);
}

/// The view slides up to stay at the end. Nobody has moved it.
#[test]
fn rows_which_get_lower_before_the_first_page_hide_nothing_that_was_missed() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Case {
        Deleted(i32),
        FirstVisible,
        BeforeTheFrame,
        AfterAFailure,
        Shorter,
        TallerWindow,
    }
    use Case::*;
    for case in [
        Deleted(299),
        Deleted(300),
        FirstVisible,
        BeforeTheFrame,
        AfterAFailure,
        Shorter,
        TallerWindow,
    ] {
        let mut s = stand(300);
        s.t().passive = false;
        s.cut();
        s.back(120);
        if case != BeforeTheFrame {
            s.frame(vec![]);
        }
        match case {
            Deleted(id) => gone(&mut s, id),
            FirstVisible => {
                let first = s.t().anchor.unwrap().0.0;
                gone(&mut s, first);
            }
            BeforeTheFrame => gone(&mut s, 299),
            AfterAFailure => {
                let (request, _) = s.requests()[0];
                let error = Failure::Timeout;
                let failed = Reply::HistoryFailed {
                    peer: PEER,
                    request,
                    error,
                };
                s.m.ingest(s.m.scope, failed);
                s.rest();
                gone(&mut s, 299);
                s.rest();
                s.click(RENEW);
            }
            Shorter => {
                let mut row = message(297);
                (row.text, row.edited) = ("text 297 x".into(), true);
                s.server.insert(297, row.clone());
                s.m.ingest(s.m.scope, Reply::Message(row));
            }
            TallerWindow => {
                // It lies below the fold, and then there is room for it.
                live(&mut s, 421);
                s.rest();
                s.size.y += 260.;
            }
        }
        s.rest();
        assert_eq!(s.receipts(), 0, "{case:?}");
        s.serve_all();
        assert_eq!(s.top().0, 301, "{case:?}");
        assert!(!s.t().at_bottom, "{case:?}");
    }
}

/// A photograph makes no difference to where the person goes on.
#[test]
fn a_photograph_over_the_newest_message_hides_no_older_hole() {
    for photo in [false, true] {
        let mut s = stand(300);
        s.t().passive = false;
        s.cut();
        s.back(40);
        live(&mut s, 341);
        s.rest();
        down(&mut s, 3);
        assert!(s.t().at_bottom && s.find("text 341").is_some());
        s.requests();
        s.m.hold();
        s.rest();
        if photo {
            s.t().cover(None);
        }
        return_with(&mut s, 40);
        if photo {
            while s.serve() > 0 {}
            s.t().uncover();
        }
        s.rest();
        s.serve_all();
        assert_eq!(s.top().0, 301, "{photo}");
    }
    // Two of them, one after the other, before the first page.
    let mut s = stand(300);
    s.t().passive = false;
    s.t().cover(None);
    s.m.hold();
    return_with(&mut s, 40);
    live(&mut s, 341);
    s.t().uncover();
    s.rest();
    s.t().cover(None);
    live(&mut s, 342);
    while s.serve() > 0 {}
    s.t().uncover();
    s.rest();
    s.serve_all();
    assert_eq!(s.top().0, 301);
}

#[test]
fn a_photograph_leaves_the_view_where_it_was_if_nothing_has_come() {
    let mut s = stand(300);
    s.t().passive = false;
    s.cut();
    s.back(40);
    live(&mut s, 341);
    s.rest();
    down(&mut s, 3);
    let place = s.t().anchor;
    s.t().cover(None);
    s.t().uncover();
    s.rest();
    assert!(s.t().at_bottom && s.t().anchor == place);
}

/// More can be missing at the same place after another break.
#[test]
fn the_button_passes_only_what_was_missing_then() {
    let mut s = stand(300);
    s.t().passive = false;
    s.climb(12);
    s.cut();
    s.back(40);
    s.rest();
    corner(&mut s);
    s.requests();
    s.cut();
    s.back(1_000);
    s.rest();
    assert_eq!(s.serve(), 1);
    s.rest();
    down(&mut s, 8);
    assert!(s.top().0 > 1_200, "{:?}", s.top());
    assert_eq!(s.receipts(), 0);
}

/// Four messages in a row are from one person. In a group the first of them
/// has a name.
fn by_people(s: &mut Stand, names: bool) {
    let by = |row: &mut Message| {
        let person = row.id.0 as u64 / 4 % 3 + 1;
        let name = format!("Имя {person}").into();
        row.outgoing = false;
        row.byline.group = person;
        row.byline.author = names.then_some(oblique_telegram::Author { name, color: 1 });
    };
    s.server.values_mut().for_each(by);
    let t = s.t();
    t.rows.iter_mut().for_each(by);
    (t.heights, t.restore) = (Default::default(), true);
}

/// The first visible row gets the name, or a gap, when those before it go.
#[test]
fn a_row_which_becomes_the_first_of_its_person_leaves_the_old_end() {
    for (names, heights) in [(true, [480., 526., 871.]), (false, [480., 526., 848.])] {
        for height in heights {
            let mut s = stand(300);
            s.t().passive = false;
            by_people(&mut s, names);
            s.size.y = height;
            s.rest();
            s.cut();
            s.back(120);
            s.frame(vec![]);
            let (id, from) = s.t().anchor.unwrap();
            assert!(id.0 % 4 != 0, "{names} {height}: {id:?} is the first one");
            for id in id.0 / 4 * 4..id.0 {
                gone(&mut s, id);
            }
            s.frame(vec![]);
            let gap = s.t().anchor.unwrap().1 - from;
            assert!(if names { gap > 20. } else { gap == 6. }, "{gap}");
            s.serve_all();
            assert_eq!(s.top().0, 301, "{names} {height}");
            assert!(!s.t().at_bottom);
        }
    }
}

/// The hole is on the screen, and so is the live message below it.
#[test]
fn a_photograph_which_closes_over_an_open_hole_begins_with_it() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Came {
        LiveMessages,
        FirstPage,
        FirstPageOfTheNextBreak,
    }
    use Came::*;
    for came in [LiveMessages, FirstPage, FirstPageOfTheNextBreak] {
        let mut s = stand(300);
        s.t().passive = false;
        s.cut();
        s.back(120);
        live(&mut s, 421);
        s.rest();
        down(&mut s, 3);
        assert!(s.t().at_bottom && s.t().anchor.unwrap().0.0 <= 300);
        if came == FirstPageOfTheNextBreak {
            s.requests();
            s.cut();
        }
        s.t().cover(None);
        match came {
            LiveMessages => (422..=445).for_each(|id| live(&mut s, id)),
            FirstPage => assert_eq!(s.serve(), 1),
            FirstPageOfTheNextBreak => {
                return_with(&mut s, 120);
                assert_eq!(s.serve(), 1);
            }
        }
        s.t().uncover();
        s.rest();
        assert_eq!(s.t().anchor.unwrap().0.0, 300, "{came:?}");
        assert_eq!(s.receipts(), 0);
        s.serve_all();
        assert_eq!(s.top().0, 301, "{came:?}");
        assert!(!s.t().at_bottom && whole(&mut s));
    }
}

/// The chat shows its end meanwhile, and the person stays there.
#[test]
fn a_click_which_gives_up_the_saved_place_hides_nothing_that_was_missed() {
    let mut s = stand(300);
    s.t().restore_anchor(Some((MessageId(120), 0.)));
    s.rest();
    s.cut();
    s.back(120);
    s.rest();
    assert!(s.t().restoring_saved && s.find("text 300 ").is_some());
    s.press(HAND);
    s.rest();
    assert!(!s.t().restoring_saved && s.t().at_bottom);
    s.serve_all();
    assert_eq!(s.top().0, 301);
    assert!(!s.t().at_bottom);
}
