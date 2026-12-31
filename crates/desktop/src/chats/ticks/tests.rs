// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::{
    chat_keys, chats,
    model::fixture,
    profile::Settings,
    streamer::{MODE, TEXTS},
};
use eframe::egui::{Context, RawInput, Rect, Shape};
use oblique_telegram::{AccountId, Auth, Event, Extra, GroupDetails, Head, Kind, Scope, TextKind};

const PEER: PeerId = PeerId(2);

struct Stand {
    ctx: Context,
    m: Model,
    s: Settings,
    /// Where the ticks stand, from the left to the right.
    ticks: Vec<Rect>,
    /// All words, with the place in which they are seen.
    texts: Vec<(String, Rect, Rect)>,
}

fn row(id: i32, outgoing: bool) -> Message {
    Message {
        byline: Default::default(),
        extra: Default::default(),
        peer: PEER,
        id: MessageId(id),
        outgoing,
        edited: false,
        date: 1_700_000_000 + 3600 * id,
        text: format!("row {id}"),
        document: None,
        text_kind: TextKind::Plain,
    }
}

impl Stand {
    fn new(rows: Vec<Message>) -> Self {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 4, 5);
        for d in &mut m.dialogs {
            (d.unread, d.pinned) = (0, false);
        }
        m.open(PEER);
        let t = m.timelines.get_mut(&PEER).unwrap();
        *t = Default::default();
        t.page(PEER, rows);
        t.end = true;
        let mut stand = Self {
            ctx: Default::default(),
            m,
            s: Settings {
                profile: false,
                ..Default::default()
            },
            ticks: vec![],
            texts: vec![],
        };
        stand.rest();
        stand
    }

    fn tell(&mut self, through: i32) {
        let news = Event::Seen(vec![(PEER, MessageId(through))]);
        self.m.ingest(self.m.scope, news);
        self.rest();
    }

    fn dialog(&mut self) -> &mut Dialog {
        self.m.dialogs.iter_mut().find(|d| d.peer == PEER).unwrap()
    }

    fn rest(&mut self) {
        for _ in 0..4 {
            self.draw();
        }
    }

    fn draw(&mut self) {
        let input = RawInput {
            focused: true,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000., 700.))),
            ..Default::default()
        };
        let p = self.s.theme.palette(false);
        let mut out = self.ctx.run_ui(input, |ui| {
            p.apply(ui);
            self.m.loads.begin(ui.ctx());
            self.m.previews.begin();
            chats::render(ui, &mut self.m, &mut self.s, p, &mut Default::default());
        });
        out.textures_delta.clear();
        (self.ticks, self.texts) = Default::default();
        for s in &out.shapes {
            match &s.shape {
                Shape::Path(path) if !path.closed && path.points.len() == 3 => {
                    let place = Rect::from_points(&path.points);
                    if (place.height() - 7.).abs() < 0.01 {
                        assert!(s.clip_rect.contains_rect(place));
                        self.ticks.push(place);
                    }
                }
                Shape::Text(t) => {
                    let place = Rect::from_min_size(t.pos, t.galley.size());
                    let text = t.galley.text().to_owned();
                    self.texts.push((text, place, s.clip_rect));
                }
                _ => (),
            }
        }
        self.ticks.sort_by(|a, b| a.left().total_cmp(&b.left()));
    }

    fn text(&self, text: &str) -> Rect {
        let mut found = self.texts.iter().filter(|(line, ..)| line == text);
        // The list stands before the chat.
        found.next_back().unwrap_or_else(|| panic!("no {text}")).1
    }

    /// How many stand in the line of this message.
    fn beside(&self, id: i32) -> usize {
        let line = self.text(&format!("row {id}"));
        let near = |tick: &&Rect| {
            tick.left() > line.right() && (tick.center().y - line.center().y).abs() < 12.
        };
        self.ticks.iter().filter(near).count()
    }

    /// The row of the chat in the list.
    fn place(&self) -> Rect {
        let row = chat_keys::row_id(self.m.scope, PEER);
        self.ctx.read_response(row).unwrap().rect
    }

    fn list(&self) -> Vec<Rect> {
        let row = self.place();
        let ticks = self.ticks.iter().copied();
        ticks.filter(|tick| row.contains_rect(*tick)).collect()
    }
}

#[test]
fn a_message_has_a_second_tick_when_somebody_has_read_it() {
    let service = Message {
        extra: Extra {
            kind: Kind::Service("Вы закрепили сообщение".into()),
            ..Default::default()
        },
        text: String::new(),
        ..row(5, true)
    };
    let rows = vec![
        row(1, true),
        row(2, false),
        row(3, true),
        row(4, true),
        service,
    ];
    let mut stand = Stand::new(rows);
    let beside = |stand: &Stand| [1, 2, 3, 4].map(|id| stand.beside(id));
    // Nobody has said how far others have read.
    assert_eq!(beside(&stand), [1, 0, 1, 1]);
    let places = [1, 2, 3, 4].map(|id| stand.text(&format!("row {id}")));
    stand.tell(3);
    assert_eq!(beside(&stand), [2, 0, 2, 1]);
    // Nothing moves, and an older answer takes nothing back.
    assert_eq!(
        places,
        [1, 2, 3, 4].map(|id| stand.text(&format!("row {id}")))
    );
    stand.tell(1);
    assert_eq!(beside(&stand), [2, 0, 2, 1]);
    stand.tell(i32::MAX);
    assert_eq!(beside(&stand), [2, 0, 2, 2]);
    // The service line has none, also with a chat in the list.
    assert_eq!(stand.ticks.len() - stand.list().len(), 6);
    let time = stand.texts.iter().filter(|(text, place, _)| {
        text.contains(':') && place.left() > 330. && place.top() < stand.ticks[0].bottom()
    });
    assert!(time.count() > 0);
}

#[test]
fn a_channel_reads_everything_and_its_posts_have_none() {
    let mut stand = Stand::new(vec![row(1, true)]);
    stand.tell(1);
    assert_eq!(stand.beside(1), 2);
    let head = Head {
        id: Some(MessageId(7)),
        outgoing: true,
        ..Default::default()
    };
    stand.dialog().head = head;
    let mut details = |kind| {
        let group = GroupInfo::Active(GroupDetails {
            kind,
            members: None,
            role: None,
            protected: false,
            admin: [].into(),
            personal: None,
            defaults: None,
            community: false,
        });
        stand.dialog().group = Some(std::sync::Arc::new(group));
        stand.rest();
        (stand.beside(1), stand.list().len())
    };
    // The worker says which rows are posts, and here is an ordinary one.
    assert_eq!(details(GroupKind::Broadcast), (2, 2));
    assert_eq!(details(GroupKind::Supergroup), (2, 1));
    stand.m.timelines.get_mut(&PEER).unwrap().rows[0].byline.own = Some(false);
    stand.rest();
    assert_eq!(stand.beside(1), 0);
    stand.m.timelines.get_mut(&PEER).unwrap().rows[0].byline.own = None;
    // This group goes on as another one.
    stand.dialog().group = Some(std::sync::Arc::new(GroupInfo::Migrated));
    stand.m.reached.clear();
    stand.rest();
    assert_eq!((stand.beside(1), stand.list().len()), (2, 2));
}

#[test]
fn the_list_shows_them_before_the_time() {
    let mut stand = Stand::new(vec![row(1, false)]);
    let head = Head {
        id: Some(MessageId(7)),
        date: 1_599_994_800,
        outgoing: true,
        ..Default::default()
    };
    let d = stand.dialog();
    (d.title, d.preview) = ("Очень длинное название ".repeat(3), "Кто идёт?".into());
    d.head = head.clone();
    stand.rest();
    assert_eq!(stand.list().len(), 1);
    let time = stand.text("13.09.2020");
    assert!(stand.list()[0].right() < time.left());
    let title = |(text, place, _): &&(String, Rect, Rect)| {
        text.starts_with("Очень длинное") && stand.place().contains(place.left_center())
    };
    // The place in which it is seen ends before the ticks.
    let end = stand.texts.iter().find(title).unwrap().2.right();
    assert!(end < stand.list()[0].left());
    stand.tell(6);
    assert_eq!(stand.list().len(), 1);
    stand.tell(7);
    assert_eq!(stand.list().len(), 2);
    assert!(end < stand.list()[0].left());

    // Neither the message of somebody else nor an unknown one has any.
    stand.dialog().head.outgoing = false;
    stand.rest();
    assert_eq!(stand.list().len(), 0);
    stand.dialog().head = Head { id: None, ..head };
    stand.rest();
    assert_eq!(stand.list().len(), 0);
}

#[test]
fn the_mode_for_streamers_leaves_the_places() {
    let mut stand = Stand::new(vec![row(1, true)]);
    stand.s.theme.streamer.set(MODE | TEXTS, true);
    stand.rest();
    // They say nothing about the words.
    assert_eq!(stand.ticks.len() - stand.list().len(), 1);
}

#[test]
fn another_account_begins_without_them() {
    let mut stand = Stand::new(vec![row(1, true)]);
    stand.tell(1);
    let scope = stand.m.scope;
    stand.m.ingest(scope, Event::Auth(Auth::Offline));
    assert_eq!(stand.m.reached.len(), 1);
    stand.m.ingest(scope, Event::Auth(Auth::Login));
    assert!(stand.m.reached.is_empty());
}

impl Stand {
    /// Sends the row which `row` would make, as far as the answer without it.
    fn send(&mut self, id: i32) {
        let staged = Event::Pending {
            options: Default::default(),
            request: None,
            peer: PEER,
            random_id: 77,
            text: format!("row {id}"),
            reply_to: None,
        };
        let sent = Event::Sent {
            peer: PEER,
            random_id: 77,
            id: MessageId(id),
        };
        for event in [staged, sent] {
            self.m.ingest(self.m.scope, event);
        }
        self.rest();
    }
}

/// Telegram does not call an own note in Saved Messages outgoing.
#[test]
fn a_note_keeps_its_side_and_its_ticks() {
    let note = |id| {
        let mut note = row(id, false);
        note.byline.own = Some(true);
        note
    };
    let mut stand = Stand::new(vec![note(1)]);
    stand.tell(i32::MAX);
    stand.dialog().top_message = MessageId(1);
    stand.send(3);
    let state = |stand: &Stand| (stand.beside(3), stand.list().len());
    assert_eq!(state(&stand), (2, 2));
    let right = stand.text("row 3").left();
    stand.m.ingest(stand.m.scope, Event::Message(note(3)));
    stand.rest();
    assert_eq!(state(&stand), (2, 2));
    assert!((stand.text("row 3").left() - right).abs() < 100.);
    assert_eq!(stand.beside(1), 2);
}

#[test]
fn a_post_which_has_just_been_sent_has_none() {
    let mut post = row(1, true);
    post.byline.own = Some(false);
    let mut stand = Stand::new(vec![post]);
    let group = GroupInfo::Active(GroupDetails {
        kind: GroupKind::Broadcast,
        members: None,
        role: None,
        protected: false,
        admin: [].into(),
        personal: None,
        defaults: None,
        community: false,
    });
    stand.dialog().group = Some(std::sync::Arc::new(group));
    stand.dialog().top_message = MessageId(1);
    stand.send(3);
    assert_eq!((stand.beside(1), stand.beside(3)), (0, 0));
    assert_eq!(stand.text("row 1").left(), stand.text("row 3").left());
}
