// SPDX-License-Identifier: GPL-3.0-or-later
//! An open chat during a break and after it, drawn as the person sees it.
use super::*;
use crate::model::fixture;
use crate::{chats, profile::Settings};
use eframe::egui::{self, Event, Pos2, Rect, Shape, pos2, vec2};
use oblique_telegram::{AccountId, Auth, Event as Reply, Failure, Scope, TextKind};
use std::collections::BTreeMap;

mod any_order;
mod correction;
mod found;
mod holes;
mod refused;

const PEER: PeerId = PeerId(2);
const OTHER: PeerId = PeerId(3);
const PAGE: usize = 50;
/// Inside the history, away from its rows and its scroll bar.
const HAND: Pos2 = pos2(700., 330.);
const LOADING: &str = "Загружаем пропущенные сообщения…";
const MISSING: &str = "Пропущенные сообщения не загружены";
const RENEW: &str = "Обновить сообщения";

fn message(id: i32) -> Message {
    let more = "слово ".repeat((id * 7 % 40) as usize);
    Message {
        byline: Default::default(),
        extra: Default::default(),
        peer: PEER,
        id: MessageId(id),
        outgoing: id % 5 == 0,
        edited: false,
        date: 1_700_000_000 + id,
        text: format!("text {id} {more}"),
        document: None,
        text_kind: TextKind::Plain,
    }
}

struct Stand {
    ctx: egui::Context,
    m: Model,
    /// What Telegram has.
    server: BTreeMap<i32, Message>,
    time: f64,
    size: egui::Vec2,
    shapes: Vec<egui::epaint::ClippedShape>,
    headings: Vec<String>,
    /// How long the window waits for the next frame if nothing happens.
    sleep: Duration,
}

/// The newest page of a chat, whose rows are numbered up to `newest`.
fn stand(newest: i32) -> Stand {
    let scope = Scope {
        account: AccountId(1),
        generation: 1,
    };
    let mut m = Model::new(scope);
    fixture::load(&mut m, 3, 5);
    m.offline_fixture = false;
    m.dialogs[1].top_message = MessageId(newest);
    (m.dialogs[1].read_inbox_max_id, m.dialogs[1].unread) = (MessageId(newest), 0);
    m.timelines.clear();
    m.open(PEER);
    let mut stand = Stand {
        ctx: Default::default(),
        m,
        server: (1..=newest).map(|id| (id, message(id))).collect(),
        time: 0.,
        size: vec2(1000., 700.),
        shapes: vec![],
        headings: vec![],
        sleep: Duration::ZERO,
    };
    assert_eq!(stand.serve(), 1);
    stand.rest();
    stand
}

impl Stand {
    fn frame(&mut self, events: Vec<Event>) {
        self.time += 1. / 60.;
        let input = egui::RawInput {
            focused: true,
            time: Some(self.time),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            events,
            ..Default::default()
        };
        let mut settings = Settings {
            profile: false,
            ..Default::default()
        };
        let m = &mut self.m;
        let mut out = self.ctx.run_ui(input, |ui| {
            let palette = settings.theme.palette(false);
            chats::render(ui, m, &mut settings, palette, &mut Default::default());
            chats::links::show(ui.ctx(), m, palette);
        });
        out.textures_delta.clear();
        self.sleep = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        self.shapes = std::mem::take(&mut out.shapes);
        let holes = self.shapes.iter().filter_map(|s| match &s.shape {
            Shape::Text(t) => Some(t.galley.text().to_owned()),
            _ => None,
        });
        let holes = holes.filter(|text| text.contains(LOADING) || text.contains(MISSING));
        self.headings.extend(holes);
    }

    /// Long enough for every remainder of a movement to fade away.
    fn rest(&mut self) {
        for _ in 0..90 {
            self.frame(vec![]);
        }
    }

    fn wheel(&mut self, y: f32) {
        self.frame(vec![
            Event::PointerMoved(HAND),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0., y),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: Default::default(),
            },
        ]);
    }

    fn click(&mut self, label: &str) {
        self.press(self.find(label).expect(label));
    }

    fn press(&mut self, pos: Pos2) {
        for pressed in [true, false] {
            self.frame(vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: egui::PointerButton::Primary,
                    modifiers: Default::default(),
                },
            ]);
        }
    }

    fn find(&self, label: &str) -> Option<Pos2> {
        self.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text().contains(label) => {
                let bounds = crate::text_layout_bounds(t);
                s.clip_rect.intersects(bounds).then(|| bounds.center())
            }
            _ => None,
        })
    }

    /// The first row which is whole on the screen, and its place.
    fn top(&self) -> (i32, f32) {
        let rows = self.shapes.iter().filter_map(|s| match &s.shape {
            Shape::Text(t) => {
                let id = t.galley.text().strip_prefix("text ")?;
                let id = id.split(' ').next()?.parse().ok()?;
                let bounds = crate::text_layout_bounds(t);
                (s.clip_rect.is_positive() && s.clip_rect.contains_rect(bounds))
                    .then_some((id, bounds.min.y))
            }
            _ => None,
        });
        rows.min_by(|a, b| a.1.total_cmp(&b.1)).unwrap()
    }

    fn t(&mut self) -> &mut Timeline {
        self.m.timelines.get_mut(&PEER).unwrap()
    }

    fn ids(&mut self) -> Vec<i32> {
        self.t().rows.iter().map(|row| row.id.0).collect()
    }

    fn requests(&mut self) -> Vec<(u64, Option<MessageId>)> {
        let mut asked = Vec::new();
        self.m.commands.retain(|command| match command {
            Command::History {
                peer,
                request,
                before,
            } if *peer == PEER => {
                asked.push((*request, *before));
                false
            }
            _ => true,
        });
        asked
    }

    fn receipts(&self) -> usize {
        let read = |c: &&Command| matches!(c, Command::Read { .. });
        self.m.commands.iter().filter(read).count()
    }

    fn page(&self, request: u64, before: Option<MessageId>) -> Reply {
        let above = before.map_or(i32::MAX, |id| id.0);
        let mut rows: Vec<_> = self.server.range(..above).rev().take(PAGE).collect();
        rows.reverse();
        let first = rows.first().map(|(id, _)| **id);
        let next = first.filter(|id| self.server.range(..id).next().is_some());
        Reply::History {
            peer: PEER,
            request,
            head: None,
            next: next.map(MessageId),
            messages: rows.into_iter().map(|(_, row)| row.clone()).collect(),
        }
    }

    /// Answers the requests which are out now. Returns how many there were.
    fn serve(&mut self) -> usize {
        let asked = self.requests();
        for &(request, before) in &asked {
            let page = self.page(request, before);
            self.m.ingest(self.m.scope, page);
        }
        asked.len()
    }

    /// Answers until nothing more is asked.
    fn serve_all(&mut self) -> usize {
        let mut pages = 0;
        loop {
            self.frame(vec![]);
            match self.serve() {
                0 => break,
                n => pages += n,
            }
        }
        self.rest();
        pages
    }

    fn cut(&mut self) {
        self.m.hold();
        self.frame(vec![]);
    }

    /// The connection is back and describes the chat, with new messages.
    fn back(&mut self, missed: i32) {
        self.m.ingest(self.m.scope, Reply::Auth(Auth::Authorized));
        self.frame(vec![]);
        assert_eq!(self.requests(), [], "the chat was not described yet");
        self.described(missed);
    }

    fn described(&mut self, missed: i32) {
        let last = *self.server.last_key_value().unwrap().0;
        self.server
            .extend((last + 1..=last + missed).map(|id| (id, message(id))));
        let mut row = self.m.dialog(PEER).unwrap().clone();
        row.top_message = MessageId(last + missed);
        row.unread = missed as u32;
        let page = Reply::Dialogs {
            archived: false,
            dialogs: vec![row],
            more: true,
        };
        self.m.ingest(self.m.scope, page);
    }

    /// Scrolls up to a place in the middle of the loaded rows.
    fn climb(&mut self, turns: usize) {
        for _ in 0..turns {
            self.wheel(120.);
        }
        self.rest();
        assert!(!self.t().at_bottom);
    }
}

#[test]
fn the_first_visible_row_keeps_its_place_through_the_break_and_the_return() {
    // Once with the row on the first page of the renewal, once above it.
    for (missed, pages) in [(5, 1), (49, 2)] {
        let mut s = stand(300);
        s.climb(15);
        let place = s.top();
        s.cut();
        s.rest();
        assert_eq!(s.top(), place);
        // One of the rows above has gone, another one has grown.
        let above = place.0 - 5;
        s.server.remove(&above);
        s.server.get_mut(&(above - 1)).unwrap().text = "text длинно ".repeat(40);
        s.back(missed);
        s.rest();
        assert_eq!(s.top(), place);
        assert_eq!(s.serve_all(), pages, "{missed}");
        let top = s.top();
        assert!(
            top.0 == place.0 && (top.1 - place.1).abs() < 1.,
            "{top:?} {place:?}"
        );
        assert!(s.t().renewal.is_none() && !s.ids().contains(&above));
        let (before, first) = (s.t().before, s.ids()[0]);
        assert_eq!(before, Some(MessageId(first)));
    }
}

#[test]
fn a_short_break_shows_no_hole() {
    for missed in [0, 3] {
        let mut s = stand(300);
        let place = s.top();
        s.cut();
        s.back(missed);
        s.serve_all();
        assert_eq!(s.headings, [""; 0]);
        assert!(s.t().renewal.is_none() && s.t().at_bottom);
        if missed == 0 {
            assert_eq!(s.top(), place);
        }
        assert_eq!(s.ids().last(), Some(&(300 + missed)));
    }
}

#[test]
fn more_missed_messages_than_a_page_leave_a_visible_hole_until_it_is_filled() {
    let mut s = stand(300);
    s.cut();
    s.back(120);
    s.rest();
    assert_eq!(s.serve(), 1);
    // The view stays where it was, and the hole can be seen below it.
    s.rest();
    assert!(s.top().0 <= 300);
    s.wheel(-60.);
    s.rest();
    assert!(s.find(LOADING).is_some());
    s.wheel(60.);
    s.rest();
    assert_eq!(s.serve_all(), 2);
    assert!(s.find(LOADING).is_none() && s.t().renewal.is_none());
    let ids = s.ids();
    assert!(ids.windows(2).all(|pair| pair[0] + 1 == pair[1]));
}

#[test]
fn whoever_was_at_the_end_begins_with_the_first_missed_message() {
    let mut s = stand(300);
    s.cut();
    s.back(120);
    assert_eq!(s.serve_all(), 3);
    assert_eq!(s.top().0, 301);
    assert!(!s.t().at_bottom);
}

#[test]
fn no_receipt_leaves_a_pane_before_its_rows_are_confirmed() {
    let mut s = stand(300);
    s.t().passive = false;
    s.cut();
    s.back(120);
    s.rest();
    // The hole is below the view, and later the view goes over it.
    for _ in 0..2 {
        assert_eq!(s.serve(), 1);
        for _ in 0..5 {
            s.wheel(-100.);
        }
        s.wheel(500.);
        s.rest();
        s.m.request_read(PEER, MessageId(420), true);
        s.m.read_missing(PEER, true);
        assert_eq!(s.receipts(), 0);
    }
    s.serve_all();
    assert!(s.t().renewal.is_none());
    assert_eq!(s.receipts(), 1, "it goes on by itself");
}

#[test]
fn a_deletion_an_edit_and_a_timer_between_two_pages_of_the_renewal() {
    let mut s = stand(300);
    s.climb(20);
    let seen = s.top().0;
    let (edited, deleted, timed) = (seen + 1, seen + 2, seen + 3);
    s.cut();
    s.back(60);
    assert_eq!(s.serve(), 1);
    assert!(!s.m.confirmed(PEER, MessageId(edited)));
    let mut row = message(edited);
    (row.text, row.edited) = ("Живая правка".into(), true);
    s.m.ingest(s.m.scope, Reply::Message(row.clone()));
    let gone = vec![MessageId(deleted)];
    let peer = None;
    s.m.ingest(s.m.scope, Reply::Deleted { peer, ids: gone });
    // Whoever reads a message starts its timer, which the page may not know.
    let i = s.ids().iter().position(|&id| id == timed).unwrap();
    s.t().rows[i].extra.expires = Some(1_900_000_000);
    s.server.insert(edited, row);
    s.server.remove(&deleted);
    s.serve_all();
    let t = s.t();
    let row = |id: i32| t.rows.iter().find(|row| row.id.0 == id);
    assert_eq!(row(edited).unwrap().text, "Живая правка");
    assert!(row(deleted).is_none());
    assert_eq!(row(timed).unwrap().extra.expires, Some(1_900_000_000));
    assert!(t.next_expiry.is_some() && t.renewal.is_none());
}

#[test]
fn what_was_changed_during_the_break_replaces_an_older_edit() {
    let mut s = stand(300);
    let mut row = message(290);
    (row.text, row.edited) = ("Давняя правка".into(), true);
    s.m.ingest(s.m.scope, Reply::Message(row.clone()));
    s.cut();
    row.text = "Новая правка".into();
    s.server.insert(290, row);
    s.back(0);
    s.serve_all();
    let t = s.t();
    let row = t.rows.iter().find(|row| row.id.0 == 290);
    assert_eq!(row.unwrap().text, "Новая правка");
}

#[test]
fn reactions_removed_during_the_break_go() {
    let mut s = stand(300);
    let id = MessageId(295);
    let counts = || Reply::ReactionCounts {
        peer: PEER,
        id,
        counts: vec![("👍", 2)],
    };
    s.m.ingest(s.m.scope, counts());
    assert!(!s.t().reaction_counts(id).is_empty());
    s.cut();
    assert!(!s.t().reaction_counts(id).is_empty());
    s.back(0);
    s.serve_all();
    assert!(s.t().reaction_counts(id).is_empty());
}

#[test]
fn an_equal_row_takes_the_new_access_of_its_photograph() {
    let picture = || {
        let file = oblique_telegram::PictureFile::lab(b'x', 800, 600, 10_000);
        oblique_telegram::Picture::lab_with_files(5, (800, 600), &[], false, &[file])
    };
    let mut s = stand(300);
    let id = 298;
    let mut row = message(id);
    row.extra.kind = oblique_telegram::Kind::Photo;
    row.extra.picture = Some(picture());
    s.t().upsert(row.clone());
    let new = picture();
    row.extra.picture = Some(new.clone());
    s.server.insert(id, row);
    s.cut();
    s.back(0);
    s.serve_all();
    let i = s.ids().iter().position(|&row| row == id).unwrap();
    let now = s.t().rows[i].extra.picture.clone().unwrap();
    assert!(now == new && std::sync::Arc::ptr_eq(&now, &new));
}

#[test]
fn a_reply_waits_until_its_message_is_confirmed_by_the_new_connection() {
    let id = MessageId(295);
    for before in [true, false] {
        let mut s = stand(300);
        s.m.update_composer(&Default::default(), PEER, "Ответ".into());
        if before {
            s.m.replies.insert(PEER, id);
        }
        s.cut();
        if !before {
            s.m.replies.insert(PEER, id);
        }
        s.back(1);
        assert!(!s.m.check_restored_send(PEER), "chosen before: {before}");
        assert_eq!(s.m.replies.get(&PEER), Some(&id));
        s.serve_all();
        assert!(s.m.check_restored_send(PEER));
        // Another reply is to a message which has gone.
        let mut s = stand(300);
        s.m.update_composer(&Default::default(), PEER, "Ответ".into());
        s.m.replies.insert(PEER, id);
        s.cut();
        s.server.remove(&id.0);
        s.back(1);
        s.serve_all();
        assert!(!s.m.check_restored_send(PEER));
    }
}

#[test]
fn an_old_row_offers_no_action_until_the_page_has_confirmed_it() {
    let mut s = stand(300);
    s.climb(15);
    // Every fifth one is the person's own.
    let id = MessageId(s.top().0 / 5 * 5 + 5);
    s.cut();
    s.back(60);
    s.serve();
    let act = |s: &mut Stand| {
        chats::forward::begin(&mut s.m, PEER, id);
        let forward = s.m.forward.take().is_some();
        chats::message_link::begin(&s.ctx, &mut s.m, PEER, id);
        let link = s.m.message_link.take().is_some();
        chats::shot::begin(&mut s.m, PEER, id);
        let shot = s.m.shot.take().is_some();
        chats::deletion::ask(&mut s.m, PEER, id);
        let deletion = s.m.deletion.take().is_some();
        [forward, link, shot, deletion]
    };
    assert_eq!(act(&mut s), [false; 4]);
    s.serve_all();
    assert_eq!(act(&mut s), [true; 4]);
}

#[test]
fn an_album_at_a_hole_goes_only_as_far_as_it_is_known() {
    let mut s = stand(300);
    s.climb(15);
    s.cut();
    s.back(60);
    for (_, row) in s.server.range_mut(309..=312) {
        row.extra.album = Some(7);
    }
    s.serve();
    // The hole goes on above the page, and so may the album. The last row before
    // the break can also have a part behind it.
    let gap = |s: &mut Stand, ids: std::ops::RangeInclusive<i32>| {
        let rows = s.t().rows.iter().filter(|row| ids.contains(&row.id.0));
        let rows: Vec<_> = rows.cloned().collect();
        assert!(!rows.is_empty());
        s.t().gap_beside(&rows)
    };
    assert!(gap(&mut s, 309..=312) && !gap(&mut s, 312..=313));
    assert!(gap(&mut s, 299..=300) && !gap(&mut s, 298..=299));
    chats::forward::begin(&mut s.m, PEER, MessageId(312));
    assert!(s.m.forward.take().is_some());
    s.serve_all();
    assert!(!gap(&mut s, 309..=312) && !gap(&mut s, 299..=300));

    // The other half is an old copy, and the person reads that.
    let mut s = stand(900);
    for _ in 0..4 {
        s.climb(60);
        s.serve();
    }
    s.cut();
    s.back(2);
    s.serve();
    let ids = s.ids();
    let new = |id: &&i32| s.m.confirmed(PEER, MessageId(**id));
    let from = *ids.iter().find(new).unwrap();
    assert!(ids[0] < from - 2 && from < 900, "{} {from}", ids[0]);
    for row in &mut s.t().rows {
        let half = (from - 2..from + 2).contains(&row.id.0);
        row.extra.album = half.then_some(7);
    }
    s.m.notice = None;
    chats::forward::begin(&mut s.m, PEER, MessageId(from));
    assert!(s.m.forward.is_none());
    let told = s.m.notice.as_deref();
    assert_eq!(
        told,
        Some("Сообщение ещё не обновлено. Повторите чуть позже.")
    );
}

#[test]
fn a_failed_renewal_keeps_the_old_rows_without_actions() {
    let mut s = stand(300);
    let place = s.top();
    s.cut();
    s.back(3);
    let (request, _) = s.requests()[0];
    let failed = Reply::HistoryFailed {
        peer: PEER,
        request,
        error: Failure::Timeout,
    };
    s.m.ingest(s.m.scope, failed);
    s.rest();
    assert_eq!(s.top().0, place.0);
    assert!(s.requests().is_empty(), "only the button asks again");
    assert!(!s.m.confirmed(PEER, MessageId(300)));
    s.click(RENEW);
    assert_eq!(s.serve_all(), 1);
    assert!(s.m.confirmed(PEER, MessageId(300)) && s.find(RENEW).is_none());
}

#[test]
fn whoever_reads_far_up_sees_no_hole_which_is_not_there() {
    let mut s = stand(900);
    for _ in 0..12 {
        for _ in 0..60 {
            s.wheel(300.);
        }
        s.serve();
    }
    s.rest();
    s.serve();
    let place = s.top();
    assert!(place.0 < 500);
    s.cut();
    s.back(2);
    assert_eq!(s.serve_all(), usize::from(PAGES));
    // So many pages do not reach the view, but nothing is missing below it.
    assert_eq!(s.top(), place);
    assert_eq!(s.headings, [""; 0]);
    assert!(s.t().halted() && !s.m.confirmed(PEER, MessageId(place.0)));
    s.click(RENEW);
    s.serve_all();
    assert!(s.t().renewal.is_none() && s.m.confirmed(PEER, MessageId(place.0)));
}

#[test]
fn a_second_break_during_the_renewal_keeps_old_rows_unconfirmed() {
    // Without a page, and with a hole which is still open.
    for pages in [0, 1] {
        let mut s = stand(300);
        s.cut();
        s.back(200);
        let late = s.requests();
        if pages == 1 {
            let page = s.page(late[0].0, late[0].1);
            s.m.ingest(s.m.scope, page);
        }
        s.rest();
        let place = s.top();
        s.cut();
        s.rest();
        assert_eq!(s.top(), place);
        let last = if pages == 1 { 500 } else { 300 };
        assert_eq!(s.ids().last(), Some(&last), "nothing which was read goes");
        s.back(0);
        assert!(!s.m.confirmed(PEER, MessageId(300)));
        // The answer to the last connection comes too late.
        let page = s.page(late[0].0, None);
        s.m.ingest(s.m.scope, page);
        assert_eq!(s.ids().last(), Some(&last));
        assert_eq!(s.serve_all(), 5);
        let ids = s.ids();
        assert!(ids.windows(2).all(|pair| pair[0] + 1 == pair[1]));
        assert_eq!((s.top().0, ids.last()), (301, Some(&500)));
    }
}

#[test]
fn an_empty_chat_is_read_again_after_the_return() {
    let mut s = stand(60);
    let ids = s.t().rows.iter().map(|row| row.id).collect();
    let peer = Some(PEER);
    s.m.ingest(s.m.scope, Reply::Deleted { peer, ids });
    s.server.clear();
    s.t().end = true;
    s.cut();
    s.server.insert(60, message(60));
    s.back(1);
    assert_eq!(s.serve_all(), 1);
    assert_eq!(s.ids(), [60, 61]);
}

#[test]
fn a_chat_whose_messages_all_expire_during_the_break_shows_the_missed_ones() {
    let mut s = stand(300);
    s.m.clock.set(1_900_000_000, Instant::now());
    let ids = s.ids();
    for id in &ids {
        let mut row = message(*id);
        row.edited = true;
        row.extra.expires = Some(1_900_000_600);
        s.m.ingest(s.m.scope, Reply::Message(row));
    }
    s.cut();
    s.m.clock.sleep(3600);
    s.m.expire();
    assert!(s.ids().is_empty() && s.t().before.is_some());
    s.back(5);
    s.server.retain(|id, _| !ids.contains(id));
    s.serve_all();
    assert_eq!(s.ids(), Vec::from_iter((206..=250).chain(301..=305)));
}

#[test]
fn a_break_while_a_gap_is_read_anew_keeps_no_deleted_message() {
    let mut s = stand(60);
    s.m.ingest(s.m.scope, Reply::HistoryReset { peer: None });
    assert_eq!(s.requests().len(), 1);
    // It comes before the page, and is deleted during the break.
    s.m.ingest(s.m.scope, Reply::Message(message(61)));
    s.cut();
    s.back(0);
    assert!(!s.m.confirmed(PEER, MessageId(61)));
    s.serve_all();
    assert_eq!(s.ids(), Vec::from_iter(11..=60));
}

#[test]
fn a_poll_which_the_break_closes_says_so() {
    let mut s = stand(60);
    s.m.ingest(s.m.scope, Reply::Owner(PeerId(5)));
    let row = s.t().rows.back_mut().unwrap();
    row.text_kind = TextKind::Poll;
    let id = row.id;
    chats::poll::begin(&mut s.m, PEER, id);
    let command = s.m.commands.pop().expect("a request for the poll");
    s.cut();
    let failed = command.failure_scope().failed(Failure::Offline);
    s.m.ingest(s.m.scope, failed);
    assert!(s.m.poll.is_none());
    assert!(s.m.notice.as_deref().unwrap().contains("Опрос закрыт"));
}

#[test]
fn only_open_panes_keep_old_rows_after_the_return() {
    let mut s = stand(300);
    s.m.open(OTHER);
    fixture::populate(&mut s.m, OTHER, 20);
    s.m.open(PEER);
    s.cut();
    // Without a connection the other one can still be read.
    assert!(!s.m.timelines[&OTHER].rows.is_empty());
    s.back(0);
    assert!(!s.m.timelines.contains_key(&OTHER));
    assert!(!s.t().rows.is_empty());
    s.serve_all();
    assert!(s.m.confirmed(PEER, MessageId(300)) && !s.m.confirmed(OTHER, MessageId(3)));
}

#[test]
fn a_loaded_photograph_is_neither_asked_again_nor_blurred_after_the_return() {
    let picture = || {
        let file = oblique_telegram::PictureFile::lab(b'x', 800, 600, 10_000);
        oblique_telegram::Picture::lab_with_files(5, (800, 600), &[], false, &[file])
    };
    let mut s = stand(300);
    let mut row = message(300);
    row.text.clear();
    row.extra.kind = oblique_telegram::Kind::Photo;
    row.extra.picture = Some(picture());
    s.t().upsert(row.clone());
    let wanted = |s: &mut Stand| {
        for _ in 0..30 {
            s.frame(vec![]);
            std::thread::sleep(Duration::from_millis(10));
        }
        s.m.loads.wanted(&s.ctx)
    };
    let list = wanted(&mut s);
    assert_eq!(list.len(), 1);
    s.m.stand_loads(&list);
    assert_eq!(wanted(&mut s).len(), 0);
    s.cut();
    assert_eq!(wanted(&mut s).len(), 0);
    row.extra.picture = Some(picture());
    s.server.insert(300, row);
    s.back(0);
    s.serve_all();
    assert_eq!(wanted(&mut s).len(), 0, "it is still sharp");
}
