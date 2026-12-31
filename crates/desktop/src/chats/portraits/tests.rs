// SPDX-License-Identifier: GPL-3.0-or-later
//! A group of the offline stand with rows of my own.
use super::*;
use crate::{
    chats,
    model::{Model, fixture},
    profile::Settings,
    streamer::{AVATARS, EVERYWHERE, MODE, NAMES, TEXTS},
};
use eframe::egui::{Color32, Context, Event, Pos2, RawInput, Shape, TextureId, Vec2, vec2};
use oblique_telegram::{
    AccountId, Author, Byline, Event as News, Headers, LoadedPicture, MessageId, Picture, Scope,
    TextKind,
};
use std::{collections::BTreeMap, time::Duration};

/// Any chat will do. The rows themselves say that they need a photograph.
const GROUP: PeerId = PeerId(2);
/// The history begins right of the list.
const EDGE: f32 = 330.;
const ANNA: i64 = 501;
const BORIS: i64 = 502;

struct Stand {
    ctx: Context,
    m: Model,
    s: Settings,
    time: f64,
    size: Vec2,
    /// The bubbles by the number in their text.
    bubbles: BTreeMap<i32, Rect>,
    /// The circles beside them, with a texture for a photograph.
    faces: Vec<(Rect, Option<TextureId>)>,
    texts: Vec<(String, Rect)>,
    asked: Vec<i64>,
}

/// Rows are written as `(author, lines)`. The author 0 is the owner.
fn row(id: i32, (author, lines): (i64, usize)) -> Message {
    let named = (author != 0).then(|| Author {
        name: ["Анна", "Борис"][(author - ANNA) as usize].into(),
        color: 2,
    });
    Message {
        byline: Byline {
            group: 1 + author as u64,
            author: named.clone(),
            speaker: named,
            portrait: match author {
                0 => Portrait::None,
                author => Portrait::Of(PeerId(author)),
            },
            ..Default::default()
        },
        extra: Default::default(),
        peer: GROUP,
        id: MessageId(id),
        outgoing: author == 0,
        edited: false,
        date: 1_700_000_000 + id,
        text: format!("row {id}.{}", "\nnext".repeat(lines - 1)),
        document: None,
        text_kind: TextKind::Plain,
    }
}

impl Stand {
    fn new(rows: &[(i64, usize)]) -> Self {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 4, 5);
        m.open(GROUP);
        let t = m.timelines.get_mut(&GROUP).unwrap();
        *t = Default::default();
        let rows = (1..).zip(rows).map(|(id, of)| row(id, *of));
        t.page(GROUP, rows.collect());
        t.end = true;
        let mut stand = Self {
            ctx: Default::default(),
            m,
            s: Settings {
                profile: false,
                ..Default::default()
            },
            time: 0.,
            size: vec2(1000., 700.),
            bubbles: Default::default(),
            faces: vec![],
            texts: vec![],
            asked: vec![],
        };
        stand.rest();
        stand
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.time += 0.1;
        let input = RawInput {
            focused: true,
            time: Some(self.time),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            events,
            ..Default::default()
        };
        let p = self.s.theme.palette(false);
        let mut out = self.ctx.run_ui(input, |ui| {
            p.apply(ui);
            self.m.loads.begin(ui.ctx());
            chats::render(ui, &mut self.m, &mut self.s, p, &mut Default::default());
            let wanted = self.m.loads.wanted(ui.ctx());
            self.asked = wanted.iter().map(|w| w.peer.0).collect();
        });
        out.textures_delta.clear();
        let (mut boxes, mut circles, mut lines) = (vec![], vec![], vec![]);
        for shape in &out.shapes {
            match &shape.shape {
                Shape::Rect(r) => boxes.push(r.rect),
                Shape::Mesh(mesh) => {
                    let texture = mesh.texture_id;
                    let photograph = texture != TextureId::default();
                    circles.push((mesh.calc_bounds(), photograph.then_some(texture)));
                }
                Shape::Circle(c) if c.fill != Color32::TRANSPARENT => {
                    circles.push((c.visual_bounding_rect(), None));
                }
                Shape::Text(t) => {
                    lines.push((t.galley.text().to_owned(), t.visual_bounding_rect()));
                }
                _ => (),
            }
        }
        // An antialiased edge goes a little further.
        let beside = |r: &Rect| {
            r.left() > EDGE && (r.width() - SIZE).abs() < 2.5 && (r.height() - SIZE).abs() < 2.5
        };
        circles.retain(|(r, _)| beside(r));
        self.faces = circles;
        self.bubbles.clear();
        for (text, place) in &lines {
            if place.left() > EDGE
                && let Some((id, _)) = text.strip_prefix("row ").and_then(|t| t.split_once('.'))
            {
                let around = boxes.iter().filter(|b| b.contains_rect(*place));
                let bubble = around.min_by(|a, b| a.area().total_cmp(&b.area()));
                let bubble = bubble.unwrap_or_else(|| panic!("{text} {place} {boxes:?}"));
                self.bubbles.insert(id.parse().unwrap(), *bubble);
            }
        }
        self.texts = lines;
    }

    fn rest(&mut self) {
        for _ in 0..30 {
            self.frame(vec![]);
        }
    }

    fn turn(&mut self, y: f32) {
        self.frame(vec![
            Event::PointerMoved(pos2(700., 330.)),
            Event::MouseWheel {
                unit: eframe::egui::MouseWheelUnit::Point,
                delta: vec2(0., y),
                source: eframe::egui::MouseWheelSource::Unknown,
                phase: eframe::egui::TouchPhase::Move,
                modifiers: Default::default(),
            },
        ]);
        self.rest();
    }

    fn tell(&mut self, people: &[i64]) {
        let face = |id: &i64| {
            let picture = Picture::lab_face(PeerId(*id), id * 10, &[]);
            (PeerId(*id), Some(picture))
        };
        let news = News::Faces(people.iter().map(face).collect());
        self.m.ingest(self.m.scope, news);
    }

    fn look(&mut self) -> Vec<i64> {
        self.frame(vec![]);
        self.m.loads.ahead += Duration::from_secs(1);
        self.frame(vec![]);
        self.asked.clone()
    }

    #[track_caller]
    fn beside(&self, id: i32) {
        let bubble = self.bubbles[&id];
        let near = |r: &Rect| (r.bottom() - bubble.bottom()).abs() < 1.5;
        assert!(
            self.faces.iter().any(|(r, _)| near(r)),
            "{id}: {:?}",
            self.faces
        );
    }
}

#[test]
fn a_group_of_messages_has_one_beside_its_last_bubble() {
    let stand = Stand::new(&[(ANNA, 1), (ANNA, 2), (0, 1), (BORIS, 1), (ANNA, 1)]);
    assert_eq!(stand.faces.len(), 3);
    for id in [2, 4, 5] {
        stand.beside(id);
    }
    for (face, _) in &stand.faces {
        let left = stand.bubbles[&1].left();
        assert!((left - face.right() - (SKIP - SIZE)).abs() < 1.5);
    }
    // All of others' bubbles give way, and an own one stays at its edge.
    for id in [2, 4, 5] {
        assert_eq!(stand.bubbles[&id].left(), stand.bubbles[&1].left());
    }
    assert!((stand.size.x - stand.bubbles[&3].right()) < 40.);
}

#[test]
fn an_own_post_stands_among_the_others() {
    let mut stand = Stand::new(&[(ANNA, 1), (ANNA, 2), (0, 1), (ANNA, 1)]);
    let rows = &mut stand.m.timelines.get_mut(&GROUP).unwrap().rows;
    // The posts of a channel which shows the profiles, and an ordinary message.
    for row in rows.iter_mut().take(2) {
        row.outgoing = true;
        row.byline.own = Some(false);
    }
    stand.rest();
    stand.beside(2);
    for id in [1, 2] {
        assert_eq!(stand.bubbles[&id].left(), stand.bubbles[&4].left());
    }
    assert!(stand.bubbles[&3].left() > stand.bubbles[&1].left());
    // The two still belong together.
    let gap = |a: i32, b: i32| stand.bubbles[&b].top() - stand.bubbles[&a].bottom();
    assert!(gap(1, 2) < gap(2, 3), "{} {}", gap(1, 2), gap(2, 3));
}

#[test]
fn a_chat_with_one_person_has_none() {
    let mut stand = Stand::new(&[(ANNA, 1), (0, 1)]);
    let with = stand.bubbles[&1].left();
    let t = stand.m.timelines.get_mut(&GROUP).unwrap();
    t.rows[0].byline.portrait = Portrait::None;
    stand.rest();
    assert!(stand.faces.is_empty());
    assert_eq!(with - stand.bubbles[&1].left(), SKIP);
}

#[test]
fn it_stays_in_the_view_while_its_messages_do() {
    let mut rows = vec![(BORIS, 1); 3];
    rows.extend([(ANNA, 8); 12]);
    let mut stand = Stand::new(&rows);
    // At the end of the history it stands beside the last one.
    stand.beside(15);
    assert_eq!(stand.faces.len(), 1);
    let resting = stand.faces[0].0;
    stand.turn(300.);
    assert_eq!(stand.faces.len(), 1);
    let bottom = stand.bubbles.values().map(|b| b.bottom());
    // The last bubble has gone down, and the photograph has not followed it.
    assert!(bottom.fold(0., f32::max) > resting.bottom());
    assert!((stand.faces[0].0.bottom() - resting.bottom()).abs() < 1.5);
    // At the other end it does not go above the first bubble of the author.
    let mut last = f32::INFINITY;
    for _ in 0..60 {
        stand.turn(60.);
        let Some(first) = stand.bubbles.get(&4) else {
            continue;
        };
        let anna = stand
            .faces
            .iter()
            .map(|(r, _)| r.bottom())
            .fold(0., f32::max);
        assert!(anna >= first.top() + SIZE - 1.5, "{anna} {first:?}");
        last = last.min(anna - first.top());
    }
    assert!(last.is_finite());
    stand.turn(3000.);
    stand.beside(3);
}

#[test]
fn the_photograph_takes_the_place_of_the_letter() {
    let mut stand = Stand::new(&[(ANNA, 1), (BORIS, 1), (ANNA, 1)]);
    let letters = |stand: &Stand| {
        let face = |r: &Rect| stand.faces.iter().any(|(f, _)| f.contains(r.center()));
        let inside = stand.texts.iter().filter(|(_, r)| face(r));
        inside.map(|(text, _)| text.clone()).collect::<Vec<_>>()
    };
    assert_eq!(letters(&stand), ["А", "Б", "А"]);
    assert_eq!(stand.look(), Vec::<i64>::new());
    stand.tell(&[ANNA]);
    // Once, although it stands in two places.
    assert_eq!(stand.look(), [ANNA]);
    let image = image::RgbImage::from_pixel(160, 160, image::Rgb([90, 120, 60]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut bytes, image::ImageFormat::Jpeg)
        .unwrap();
    let picture = Picture::lab_face(PeerId(ANNA), ANNA * 10, &[]);
    let want = stand.m.loads.wanted(&stand.ctx).remove(0);
    assert!(want.picture.id() == picture.id());
    let event = News::Picture {
        photo: want.picture.id(),
        file: want.file,
        result: Ok(LoadedPicture::lab(bytes.into_inner())),
    };
    stand.m.ingest(stand.m.scope, event);
    for _ in 0..100 {
        stand.frame(vec![]);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(letters(&stand), ["Б"]);
    let shown = stand.faces.iter().filter_map(|(_, texture)| *texture);
    let shown: Vec<_> = shown.collect();
    assert!(shown.len() == 2 && shown[0] == shown[1]);
}

#[test]
fn a_hidden_author_is_neither_drawn_nor_asked_for() {
    let mut stand = Stand::new(&[(ANNA, 1), (BORIS, 1)]);
    let t = stand.m.timelines.get_mut(&GROUP).unwrap();
    t.rows[1].byline.portrait = Portrait::Hidden;
    stand.tell(&[ANNA]);
    let letter = |stand: &Stand, letter: &str| {
        let right = stand.texts.iter().filter(|(_, r)| r.left() > EDGE);
        right.filter(|(text, _)| text == letter).count()
    };
    assert_eq!(stand.look(), [ANNA]);
    // The one who hides the account has only a name.
    assert_eq!((letter(&stand, "А"), letter(&stand, "Б")), (1, 1));

    // Names and photographs are hidden apart from each other. Whatever is
    // hidden is no longer waited for.
    stand.tell(&[BORIS]);
    let t = stand.m.timelines.get_mut(&GROUP).unwrap();
    t.rows[1].byline.portrait = Portrait::Of(PeerId(BORIS));
    stand.s.theme.streamer = Default::default();
    stand
        .s
        .theme
        .streamer
        .set(MODE | EVERYWHERE | AVATARS, true);
    stand.s.theme.streamer.set(NAMES | TEXTS, false);
    assert_eq!(stand.look(), Vec::<i64>::new());
    assert_eq!((letter(&stand, "А"), letter(&stand, "Б")), (0, 0));
    // Something still stands there, so that the bubbles do not move.
    assert_eq!(stand.faces.len(), 2);
    assert_eq!(stand.bubbles[&1].left(), stand.bubbles[&2].left());

    stand.s.theme.streamer.set(AVATARS, false);
    stand.s.theme.streamer.set(NAMES, true);
    assert_eq!(stand.look(), [ANNA, BORIS]);
    assert_eq!((letter(&stand, "А"), letter(&stand, "Б")), (0, 0));
    // Something still stands there, so that the bubbles do not move.
    assert_eq!(stand.bubbles[&1].left(), stand.bubbles[&2].left());
}

#[test]
fn a_narrow_window_keeps_the_bubble_on_the_screen() {
    let mut stand = Stand::new(&[(ANNA, 1), (ANNA, 1)]);
    let t = stand.m.timelines.get_mut(&GROUP).unwrap();
    t.rows[1].text = format!("row 2.{}", " слово".repeat(80));
    t.restore = true;
    for width in [1000., 700., 640., 600., 560.] {
        stand.size.x = width;
        stand.rest();
        if let Some(bubble) = stand.bubbles.get(&2) {
            assert!(bubble.right() <= width, "{width}: {bubble:?}");
        }
    }
}

/// The channel has stopped showing who writes, while the posts are open.
#[test]
fn the_photograph_goes_when_the_channel_hides_the_author() {
    let mut stand = Stand::new(&[(ANNA, 1), (ANNA, 2)]);
    // Anna has forwarded the words of somebody else.
    let copy = &mut stand.m.timelines.get_mut(&GROUP).unwrap().rows[1];
    let above = Headers {
        forward: Some(Author {
            name: "Борис".into(),
            color: 3,
        }),
        ..Headers::default()
    };
    copy.extra.above = Some(above.into());
    stand.tell(&[ANNA]);
    assert_eq!(stand.look(), [ANNA]);
    assert!(stand.texts.iter().any(|(text, _)| text.contains("Анна")));
    stand.beside(2);
    let want = stand.m.loads.wanted(&stand.ctx).remove(0);
    let channel = Author {
        name: "Канал".into(),
        color: 4,
    };
    let hidden = News::Unsigned(vec![(GROUP, channel)]);
    stand.m.ingest(stand.m.scope, hidden);
    assert_eq!(stand.look(), Vec::<i64>::new());
    assert!(stand.faces.is_empty());
    assert!(!stand.texts.iter().any(|(text, _)| text.contains("Анна")));
    assert!(stand.texts.iter().any(|(text, _)| text.contains("Борис")));
    // The photograph was on its way.
    let late = News::Picture {
        photo: want.picture.id(),
        file: want.file,
        result: Ok(LoadedPicture::lab(vec![])),
    };
    stand.m.ingest(stand.m.scope, late);
    assert_eq!(stand.look(), Vec::<i64>::new());
    assert!(stand.faces.is_empty());
}
