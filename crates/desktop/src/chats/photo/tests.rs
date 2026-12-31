// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::{
    chats,
    model::{Model, fixture},
    profile::Settings,
    streamer::{EVERYWHERE, MODE, Streamer, TEXTS},
};
use eframe::egui::{Event, Pos2, RawInput, Shape, TextureId};
use oblique_telegram::{
    AccountId, Author, Byline, Extra, Kind, MessageId, PeerId, Scope, TextKind,
};

const PEER: PeerId = PeerId(1);
/// 40x30, the left half red and the right half blue.
const STRIPPED: [u8; 58] = [
    0x01, 0x1e, 0x28, 0x8e, 0x8a, 0x28, 0xac, 0x0f, 0x40, 0x6b, 0x76, 0xa6, 0xd3, 0x9b, 0xb5, 0x36,
    0xbb, 0xe8, 0xfc, 0x08, 0xf3, 0xab, 0xff, 0x00, 0x11, 0x85, 0x14, 0x51, 0x5b, 0x18, 0x92, 0x51,
    0x45, 0x15, 0xe5, 0x1e, 0xb8, 0xd6, 0xed, 0x4d, 0xa7, 0x37, 0x6a, 0x6d, 0x77, 0xd1, 0xf8, 0x11,
    0xe7, 0x57, 0xfe, 0x23, 0x0a, 0x28, 0xa2, 0xb6, 0x31, 0x3f,
];

fn photo(id: i32, text: &str) -> Message {
    Message {
        peer: PEER,
        id: MessageId(id),
        text: text.into(),
        text_kind: TextKind::Other,
        outgoing: false,
        edited: false,
        date: 1_800_000_000 + id * 7_000,
        document: None,
        byline: Default::default(),
        extra: Extra {
            kind: Kind::Photo,
            picture: Some(Picture::lab(800, 600, &STRIPPED, false)),
            ..Default::default()
        },
    }
}

struct Stand {
    ctx: Context,
    m: Model,
    s: Settings,
    time: f64,
    texts: Vec<(String, Rect)>,
    /// Painted with a texture.
    pictures: Vec<Rect>,
    names: Vec<(String, Rect)>,
    wanted: Vec<oblique_telegram::WantedPicture>,
    /// Lines in the main colour, around a row which has been found.
    frames: Vec<Rect>,
}

impl Stand {
    fn new(rows: Vec<Message>) -> Self {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 3, 0);
        fixture::history(&mut m, PEER, None, rows);
        let t = m.timelines.get_mut(&PEER).unwrap();
        (t.end, t.passive) = (true, true);
        let mut stand = Self {
            ctx: Context::default(),
            m,
            s: Settings {
                profile: false,
                ..Default::default()
            },
            time: 0.,
            texts: vec![],
            pictures: vec![],
            names: vec![],
            wanted: vec![],
            frames: vec![],
        };
        stand.rest();
        stand
    }

    fn draw(&mut self, events: Vec<Event>) {
        self.ctx.enable_accesskit();
        self.time += 0.1;
        let input = RawInput {
            focused: true,
            time: Some(self.time),
            events,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1100., 760.))),
            ..Default::default()
        };
        let p = self.s.theme.palette(false);
        let mut out = self.ctx.run_ui(input, |ui| {
            p.apply(ui);
            self.m.loads.begin(ui.ctx());
            self.m.previews.begin();
            chats::render(ui, &mut self.m, &mut self.s, p, &mut Default::default());
            self.wanted = self.m.loads.wanted(ui.ctx());
        });
        out.textures_delta.clear();
        (self.texts, self.pictures) = (vec![], vec![]);
        self.frames.clear();
        for shape in &out.shapes {
            match &shape.shape {
                Shape::Text(t) => self
                    .texts
                    .push((t.galley.text().to_owned(), crate::text_layout_bounds(t))),
                Shape::Rect(r) if r.fill_texture_id() != TextureId::default() => {
                    self.pictures.push(r.rect);
                }
                Shape::Rect(r) if r.stroke.color == p.primary && r.stroke.width == 2. => {
                    self.frames.push(r.rect);
                }
                _ => (),
            }
        }
        self.names.clear();
        for (_, node) in out.platform_output.accesskit_update.unwrap().nodes {
            if let (Some(name), Some(b)) = (node.label().or(node.value()), node.bounds()) {
                let min = pos2(b.x0 as f32, b.y0 as f32);
                let max = pos2(b.x1 as f32, b.y1 as f32);
                self.names
                    .push((name.to_owned(), Rect::from_min_max(min, max)));
            }
        }
    }

    fn rest(&mut self) {
        for _ in 0..4 {
            self.draw(vec![]);
        }
    }

    /// In the history, not in the list of chats.
    fn text(&self, text: &str) -> Option<Rect> {
        let mut found = self.texts.iter();
        found
            .find(|(t, rect)| t == text && rect.left() > 330.)
            .map(|(_, rect)| *rect)
    }

    /// The name goes on with why there is only a preview.
    fn named(&self, name: &str) -> Option<Rect> {
        let of = |n: &str| {
            n.strip_prefix(name)
                .is_some_and(|n| n.starts_with(". Виден"))
        };
        let mut names = self.names.iter();
        names.find(|(n, _)| of(n)).map(|(_, r)| *r)
    }

    fn heights(&self) -> Vec<f32> {
        let t = &self.m.timelines[&PEER];
        (0..t.rows.len())
            .map(|i| t.heights.top(i + 1) - t.heights.top(i))
            .collect()
    }
}

fn clock(row: &Message) -> String {
    super::super::message_clock(row.date, false, false, &jiff::tz::TimeZone::UTC)
}

#[test]
fn a_picture_fits_its_room_and_is_never_enlarged() {
    let bare = |w, h, room| area((w, h), room, 40., None);
    assert_eq!(bare(800, 600, 430.), vec2(430., 323.));
    assert_eq!(bare(600, 1200, 430.), vec2(215., 430.));
    assert_eq!(bare(800, 600, 150.), vec2(150., 113.));
    // Not higher than the room is wide, not even in a narrow window.
    assert_eq!(bare(600, 1200, 200.), vec2(100., 200.));
    assert_eq!(bare(300, 200, 430.), vec2(300., 200.));
    for (w, h, size) in [
        (1, 1, vec2(100., 100.)),
        (50, 5000, vec2(100., 430.)),
        (5000, 50, vec2(430., 100.)),
        (u16::MAX, 1, vec2(430., 100.)),
        (1, u16::MAX, vec2(100., 430.)),
    ] {
        assert_eq!(bare(w, h, 430.), size);
    }
    // The time has to fit over it, and nothing can be wider than the room.
    assert_eq!(area((10, 10), 430., 110., None), vec2(134., 100.));
    assert_eq!(area((10, 10), 90., 110., None), vec2(90., 100.));
}

#[test]
fn a_bubble_gives_a_wide_picture_more_height_instead_of_cutting_it() {
    let inside = |w, h, need| area((w, h), 430., 40., Some(need));
    assert_eq!(inside(800, 600, 90.), vec2(430., 323.));
    assert_eq!(inside(100, 100, 90.), vec2(200., 100.));
    assert_eq!(inside(100, 100, 120.), vec2(200., 100.));
    // A photograph with 3:4 just loses less than a quarter.
    assert_eq!(inside(900, 1200, 430.), vec2(430., 573.));
    assert_eq!(inside(900, 1200, 340.), vec2(340., 453.));
    assert_eq!(inside(600, 1200, 430.), vec2(430., 430.));
    assert_eq!(inside(1200, 300, 430.), vec2(430., 108.));
    assert_eq!(inside(3, 4, 430.), vec2(430., 100.));
    assert_eq!(inside(900, 1200, 2000.).x, 430.);
}

#[test]
fn a_texture_is_cut_evenly_and_keeps_its_proportions() {
    let whole = Rect::from_min_max(pos2(0., 0.), pos2(1., 1.));
    assert_eq!(cover(vec2(400., 300.), vec2(40., 30.)), whole);
    let wide = cover(vec2(400., 100.), vec2(40., 40.));
    assert_eq!(wide, Rect::from_min_max(pos2(0., 0.375), pos2(1., 0.625)));
    let high = cover(vec2(100., 400.), vec2(40., 40.));
    assert_eq!(high, Rect::from_min_max(pos2(0.375, 0.), pos2(0.625, 1.)));
}

#[test]
fn a_preview_is_decoded_the_right_way_round() {
    let image = decode(&Picture::lab(800, 600, &STRIPPED, false)).unwrap();
    assert_eq!(image.resolution(), [40, 30]);
    let (left, right) = (image.pixels()[15 * 40 + 3], image.pixels()[15 * 40 + 36]);
    assert!(left.r() > 200 && left.b() < 90, "{left:?}");
    assert!(right.b() > 190 && right.r() < 90, "{right:?}");
}

#[test]
fn a_broken_preview_leaves_the_word_and_the_same_room() {
    let mut rows = vec![];
    let mut wrong = STRIPPED;
    wrong[1..].fill(0xff);
    for preview in [&STRIPPED[..], &[], &[1, 30, 40, 9], &[1, 0, 0, 9], &wrong] {
        let mut row = photo(rows.len() as i32 + 1, "");
        // Small, so that all of them stand on the screen.
        row.extra.picture = Some(Picture::lab(100, 100, preview, false));
        rows.push(row);
    }
    let stand = Stand::new(rows);
    let heights = stand.heights();
    // The date stands above the first one.
    assert!(heights[1..].iter().all(|h| *h == heights[1]), "{heights:?}");
    let words = stand.texts.iter().filter(|(t, _)| t == "Фотография");
    assert_eq!(words.count(), 5 - stand.pictures.len());
    assert!(decode(&Picture::lab(1, 1, &[], false)).is_none());
    assert!(decode(&Picture::lab(1, 1, &[1, 0, 0, 9], false)).is_none());
}

#[test]
fn a_bare_picture_has_no_bubble_and_shows_the_time_under_the_pointer() {
    let row = photo(1, "");
    let time = clock(&row);
    let mut stand = Stand::new(vec![row]);
    assert_eq!(stand.pictures.len(), 1);
    let rect = stand.pictures[0];
    assert_eq!(rect.size(), vec2(430., 323.));
    assert_eq!(stand.named("Фотография"), Some(rect));
    assert_eq!(stand.text("Фотография"), None);
    assert_eq!(stand.text(&time), None);
    stand.draw(vec![Event::PointerMoved(rect.center())]);
    stand.draw(vec![]);
    let shown = stand.text(&time).unwrap();
    assert!(rect.shrink(EDGE).contains_rect(shown), "{shown:?}");
    stand.draw(vec![Event::PointerGone]);
    stand.draw(vec![]);
    assert_eq!(stand.text(&time), None);
}

#[test]
fn the_last_own_picture_always_shows_its_time() {
    let mut rows = vec![photo(1, ""), photo(2, "")];
    for row in &mut rows {
        row.outgoing = true;
        row.extra.picture = Some(Picture::lab(300, 200, &STRIPPED, false));
    }
    let times = [clock(&rows[0]), clock(&rows[1])];
    let stand = Stand::new(rows);
    assert_eq!(stand.pictures.len(), 2);
    assert_eq!(stand.text(&times[0]), None);
    assert!(stand.pictures[1].contains_rect(stand.text(&times[1]).unwrap()));
}

#[test]
fn a_name_and_a_caption_stand_around_the_picture() {
    let mut row = photo(1, "Закат");
    row.byline = Byline {
        author: Some(Author {
            name: "Анна".into(),
            color: 0,
        }),
        group: 7,
        ..Default::default()
    };
    let time = clock(&row);
    let mut stand = Stand::new(vec![row.clone()]);
    let parts = |stand: &Stand| {
        let bubble = stand.named("Анна: Фотография\nЗакат").unwrap();
        let place = |text: &str| stand.text(text).unwrap();
        (bubble, stand.pictures[0], place("Анна"), place("Закат"))
    };
    let (bubble, picture, name, caption) = parts(&stand);
    assert_eq!(picture.x_range(), bubble.x_range());
    assert!(bubble.top() < name.top() && name.bottom() < picture.top());
    assert!(picture.bottom() < caption.top() && caption.bottom() < bubble.bottom());
    let shown = stand.text(&time).unwrap();
    assert!(bubble.contains_rect(shown) && shown.top() > picture.bottom());

    // The author can put the picture below the caption.
    row.byline.end = RowEnd::Media;
    stand = Stand::new(vec![row]);
    let (bubble, picture, name, caption) = parts(&stand);
    assert!(name.bottom() <= caption.top() && caption.bottom() < picture.top());
    assert_eq!(picture.bottom(), bubble.bottom());
    assert_eq!(stand.text(&time), None);
}

#[test]
fn a_spoiler_says_so() {
    let mut row = photo(1, "");
    row.extra.picture = Some(Picture::lab(800, 600, &STRIPPED, true));
    let stand = Stand::new(vec![row]);
    assert!(stand.pictures[0].contains_rect(stand.text("Спойлер").unwrap()));
    // A screen reader hears the same.
    let says = |name: &str| name.contains("Спойлер. Нажмите, чтобы показать.");
    assert!(stand.names.iter().any(|(name, _)| says(name)));
}

#[test]
fn the_mode_for_streamers_does_not_even_decode_a_picture() {
    let mut stand = Stand::new(vec![photo(1, ""), photo(2, "Закат")]);
    let before = stand.heights();
    assert_eq!(stand.m.previews.0.len(), 2);
    stand.s.theme.streamer = Streamer::from(MODE | EVERYWHERE | TEXTS);
    stand.rest();
    assert!(stand.pictures.is_empty() && stand.m.previews.0.is_empty());
    assert_eq!(stand.heights(), before);
    for word in ["Фотография", "Закат"] {
        assert_eq!(stand.text(word), None);
        assert!(!stand.names.iter().any(|(name, _)| name.contains(word)));
    }
}

#[test]
fn a_preview_goes_with_its_message_and_with_the_screen() {
    let rows = (1..=60).map(|id| photo(id, "")).collect();
    let mut stand = Stand::new(rows);
    stand.rest();
    let shown = stand.pictures.len();
    assert!((1..=4).contains(&shown), "{shown}");
    let kept = |stand: &Stand| stand.m.previews.0.len();
    assert_eq!(kept(&stand), shown);
    let hand = pos2(700., 400.);
    for _ in 0..40 {
        stand.draw(vec![
            Event::PointerMoved(hand),
            Event::MouseWheel {
                unit: eframe::egui::MouseWheelUnit::Point,
                delta: vec2(0., 300.),
                phase: eframe::egui::TouchPhase::Move,
                source: eframe::egui::MouseWheelSource::Unknown,
                modifiers: Default::default(),
            },
        ]);
        // Those of this frame and of the one before.
        assert!(kept(&stand) <= 6, "{}", kept(&stand));
    }
    let ids = (1..=60).map(MessageId).collect();
    let deleted = oblique_telegram::Event::Deleted {
        peer: Some(PEER),
        ids,
    };
    stand.m.ingest(stand.m.scope, deleted);
    stand.rest();
    assert_eq!(kept(&stand), 0);
}

#[test]
fn a_long_name_is_cut_and_not_the_picture() {
    let mut row = photo(1, "");
    row.extra.picture = Some(Picture::lab(600, 1200, &STRIPPED, false));
    let bare = Stand::new(vec![row.clone()]).pictures[0].size();
    for name in ["Анна", "Константин Константинопольский | Дизайн и печать"]
    {
        row.byline.author = Some(Author {
            name: name.into(),
            color: 0,
        });
        let stand = Stand::new(vec![row.clone()]);
        assert_eq!(stand.pictures[0].size(), bare, "{name}");
        let shown = stand.text(name).unwrap();
        assert!(shown.right() <= stand.pictures[0].right() - 12., "{name}");
    }
    // Every long caption takes the same whole room.
    let words = [
        "Длинная подпись к снимку ".repeat(9),
        "Другая подпись ".repeat(17),
    ];
    let widths = words.map(|text| {
        row.text = text;
        Stand::new(vec![row.clone()]).pictures[0].width()
    });
    assert_eq!(widths, [430.; 2]);
}

#[test]
fn a_preview_does_not_wait_for_the_next_look_at_the_chats() {
    let mut stand = Stand::new(vec![photo(1, ""), photo(2, "")]);
    let bytes = |stand: &Stand, id: usize| {
        let row = &stand.m.timelines[&PEER].rows[id];
        Arc::downgrade(row.extra.picture.as_ref().unwrap())
    };
    let (first, second) = (bytes(&stand, 0), bytes(&stand, 1));
    let deleted = oblique_telegram::Event::Deleted {
        peer: Some(PEER),
        ids: vec![MessageId(1)],
    };
    stand.m.ingest(stand.m.scope, deleted);
    assert_eq!((first.strong_count(), second.strong_count()), (0, 1));
    stand.m.previews.tidy();
    assert_eq!(stand.m.previews.0.len(), 1);
    let offline = oblique_telegram::Event::Auth(oblique_telegram::Auth::Offline);
    stand.m.ingest(stand.m.scope, offline);
    stand.m.previews.tidy();
    assert!(second.strong_count() == 0 && stand.m.previews.0.is_empty());
}

#[test]
fn a_photograph_at_the_end_is_read_like_a_text() {
    for caption in ["", "Закат"] {
        let mut stand = Stand::new((1..=9).map(|id| photo(id, caption)).collect());
        let i = stand.m.indices[&PEER];
        stand.m.dialogs[i].unread = 3;
        stand.m.dialogs[i].read_inbox_max_id = MessageId(6);
        stand.m.timelines.get_mut(&PEER).unwrap().passive = false;
        stand.m.commands.clear();
        stand.rest();
        let read = stand.m.commands.iter().filter_map(|c| match c {
            oblique_telegram::Command::Read { through, .. } => Some(through.0),
            _ => None,
        });
        assert_eq!(read.collect::<Vec<_>>(), [9]);
    }
}

#[test]
fn a_found_photograph_gets_the_same_frame_as_a_text() {
    let mut stand = Stand::new(vec![photo(1, ""), photo(2, "Закат")]);
    let id = eframe::egui::Id::unique(("found-row", stand.m.scope, PEER));
    for target in [1, 2] {
        let end = stand.time + 100.;
        stand.ctx.data_mut(|d| d.insert_temp(id, (target, end)));
        stand.draw(vec![]);
        let label = ["Фотография", "Фотография\nЗакат"][target as usize - 1];
        let bubble = stand.named(label).unwrap();
        assert!(stand.frames.contains(&bubble), "{target}");
    }
}

fn loadable(id: i32, text: &str, spoiler: bool) -> Message {
    let mut row = photo(id, text);
    let file = oblique_telegram::PictureFile::lab(b'x', 800, 600, 1000);
    let picture = Picture::lab_with_files(id.into(), (800, 600), &STRIPPED, spoiler, &[file]);
    row.extra.picture = Some(picture);
    row
}

impl Stand {
    /// Answers whatever is asked for until the pictures are sharp.
    fn load(&mut self) {
        let image = image::RgbImage::from_pixel(800, 600, image::Rgb([90, 120, 60]));
        let mut bytes = Cursor::new(Vec::new());
        image
            .write_to(&mut bytes, image::ImageFormat::Jpeg)
            .unwrap();
        self.m.loads.ahead += std::time::Duration::from_secs(1);
        self.draw(vec![]);
        for want in std::mem::take(&mut self.wanted) {
            let loaded = oblique_telegram::LoadedPicture::lab(bytes.get_ref().clone());
            let event = oblique_telegram::Event::Picture {
                photo: want.picture.id(),
                file: want.file,
                result: Ok(loaded),
            };
            self.m.ingest(self.m.scope, event);
        }
        for _ in 0..200 {
            self.draw(vec![]);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn click(&mut self, at: Pos2) {
        self.draw(vec![Event::PointerMoved(at)]);
        for pressed in [true, false] {
            self.draw(vec![Event::PointerButton {
                pos: at,
                button: eframe::egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            }]);
        }
    }

    fn sharp(&self) -> usize {
        // The previews are dropped while the pictures themselves are shown.
        self.pictures.len() - self.m.previews.0.len()
    }
}

#[test]
fn a_loaded_picture_takes_the_place_of_its_preview() {
    let mut stand = Stand::new(vec![loadable(1, "", false), loadable(2, "Закат", false)]);
    let (places, heights) = (stand.pictures.clone(), stand.heights());
    assert_eq!((places.len(), stand.sharp()), (2, 0));
    stand.load();
    assert_eq!((stand.sharp(), stand.m.previews.0.len()), (2, 0));
    assert!(stand.pictures == places && stand.heights() == heights);
    assert!(stand.wanted.is_empty());
}

#[test]
fn a_caption_alone_on_the_screen_loads_no_picture() {
    for spoiler in [false, true] {
        let caption = "Строка подписи\n".repeat(120);
        let mut stand = Stand::new(vec![loadable(1, caption.trim_end(), spoiler)]);
        let look = |stand: &mut Stand| {
            for _ in 0..3 {
                stand.m.loads.ahead += std::time::Duration::from_secs(1);
                stand.draw(vec![]);
            }
            stand.wanted.len()
        };
        assert_eq!(look(&mut stand), 0);
        // Nor does a click on the words open what nobody sees.
        let middle = pos2(500., 400.);
        stand.click(middle);
        assert_eq!(look(&mut stand), 0);
        for _ in 0..10 {
            stand.draw(vec![
                Event::PointerMoved(middle),
                Event::MouseWheel {
                    unit: eframe::egui::MouseWheelUnit::Point,
                    delta: vec2(0., 1000.),
                    phase: eframe::egui::TouchPhase::Move,
                    modifiers: Default::default(),
                    source: eframe::egui::MouseWheelSource::Unknown,
                },
            ]);
        }
        stand.rest();
        assert!(stand.text("Спойлер").is_some() == spoiler);
        assert_eq!(look(&mut stand), usize::from(!spoiler));
    }
}

#[test]
fn a_click_opens_a_spoiler_and_nothing_else() {
    let mut stand = Stand::new(vec![loadable(1, "Закат", true)]);
    stand.load();
    assert_eq!(stand.sharp(), 0);
    let caption = stand.text("Закат").unwrap().center();
    stand.click(caption);
    assert!(stand.text("Спойлер").is_some());
    stand.click(stand.pictures[0].center());
    stand.rest();
    assert!(stand.text("Спойлер").is_none());
    stand.load();
    assert_eq!(stand.sharp(), 1);
    assert!(stand.m.replies.is_empty() && stand.m.change.is_none());
}

#[test]
fn a_click_which_only_closes_the_menu_opens_no_spoiler() {
    let mut stand = Stand::new(vec![loadable(1, "", true)]);
    let rect = stand.pictures[0];
    let at = rect.left_top() + vec2(30., 30.);
    stand.draw(vec![Event::PointerMoved(at)]);
    for pressed in [true, false] {
        stand.draw(vec![Event::PointerButton {
            pos: at,
            button: eframe::egui::PointerButton::Secondary,
            pressed,
            modifiers: Default::default(),
        }]);
    }
    stand.rest();
    let menu = stand.text("Ответить").unwrap();
    let away = rect.right_bottom() - vec2(20., 20.);
    assert!(!menu.expand(80.).contains(away));
    stand.click(away);
    stand.rest();
    assert!(stand.text("Ответить").is_none());
    assert!(stand.text("Спойлер").is_some());
    stand.click(away);
    stand.rest();
    assert!(stand.text("Спойлер").is_none());
}

#[test]
fn without_automatic_loading_a_click_loads_one_picture() {
    let mut stand = Stand::new(vec![loadable(1, "", false), loadable(2, "", false)]);
    stand.s.photos_by_hand = true;
    stand.load();
    assert_eq!(stand.sharp(), 0);
    let first = stand.pictures[0];
    assert!(first.contains_rect(stand.text("Загрузить").unwrap()));
    stand.click(first.center());
    stand.load();
    assert_eq!(stand.sharp(), 1);
}

#[test]
fn the_mode_for_streamers_asks_for_no_picture_and_drops_the_loaded_ones() {
    let mut stand = Stand::new(vec![loadable(1, "", false), loadable(2, "", false)]);
    stand.load();
    assert_eq!(stand.sharp(), 2);
    stand.s.theme.streamer = Streamer::from(MODE | EVERYWHERE | TEXTS);
    stand.rest();
    assert!(stand.pictures.is_empty());
    stand.load();
    assert!(stand.pictures.is_empty() && stand.wanted.is_empty());
    // Nothing was kept behind the cover.
    stand.s.theme.streamer = Streamer::default();
    stand.rest();
    assert_eq!((stand.pictures.len(), stand.sharp()), (2, 0));
}

#[test]
fn the_time_fits_over_a_narrow_picture() {
    let mut row = photo(1, "");
    (row.outgoing, row.edited) = (true, true);
    row.extra.picture = Some(Picture::lab(300, 2000, &STRIPPED, false));
    let mut stand = Stand::new(vec![row]);
    // The longest text which can stand there.
    (stand.s.theme.edited_icon, stand.s.theme.seconds) = (false, true);
    stand.rest();
    let time = stand.texts.iter().find(|(text, _)| text.contains("изм."));
    let (time, picture) = (time.unwrap().1, stand.pictures[0]);
    assert!(
        picture.expand(0.5).contains_rect(time),
        "{picture:?} {time:?}"
    );
}

#[test]
fn a_caption_alone_decides_the_width_of_a_small_picture() {
    let caption = "Подпись под маленькой фотографией";
    let mut row = photo(1, caption);
    row.extra.picture = Some(Picture::lab(120, 90, &STRIPPED, false));
    let mut text = row.clone();
    text.id = MessageId(2);
    (text.extra, text.text_kind) = (Default::default(), TextKind::Plain);
    let stand = Stand::new(vec![row, text]);
    let words = stand.names.iter().find(|(name, _)| name == caption);
    assert_eq!(stand.pictures[0].width(), words.unwrap().1.width().round());
}
