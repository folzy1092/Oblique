// SPDX-License-Identifier: GPL-3.0-or-later
//! The list of chats of the offline stand, with photographs of my own.
use super::*;
use crate::{
    chats,
    profile::Settings,
    streamer::{EVERYWHERE, MODE},
};
use eframe::egui::{Context, RawInput, Rect, Shape, TextureId, pos2, vec2};
use oblique_telegram::{AccountId, Event, LoadedPicture, Scope, WantedPicture};
use std::time::Duration;

struct Stand {
    ctx: Context,
    m: Model,
    s: Settings,
    time: f64,
    /// The middle and the texture of each, from the top.
    faces: Vec<(Pos2, TextureId)>,
    wanted: Vec<WantedPicture>,
}

impl Stand {
    fn new() -> Self {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        crate::model::fixture::load(&mut m, 4, 0);
        Self {
            ctx: Context::default(),
            m,
            s: Settings {
                profile: false,
                ..Default::default()
            },
            time: 0.,
            faces: vec![],
            wanted: vec![],
        }
    }

    fn tell(&mut self, news: &[(i64, i64)]) {
        let face = |(peer, photo): &(i64, i64)| {
            let picture = (*photo != 0).then(|| Picture::lab_face(PeerId(*peer), *photo, &[]));
            (PeerId(*peer), picture)
        };
        let news = Event::Faces(news.iter().map(face).collect());
        self.m.ingest(self.m.scope, news);
    }

    fn draw(&mut self) {
        self.time += 0.1;
        let input = RawInput {
            focused: true,
            time: Some(self.time),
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
        self.faces.clear();
        for shape in &out.shapes {
            if let Shape::Mesh(mesh) = &shape.shape
                && mesh.texture_id != TextureId::default()
            {
                let middle = mesh.calc_bounds().center();
                self.faces.push((middle, mesh.texture_id));
            }
        }
        self.faces.sort_by(|a, b| a.0.y.total_cmp(&b.0.y));
    }

    /// Long enough for a picture which is looked at.
    fn look(&mut self) -> Vec<i64> {
        self.draw();
        self.m.loads.ahead += Duration::from_secs(1);
        self.draw();
        self.wanted.iter().map(|w| w.peer.0).collect()
    }

    /// Answers whatever is asked for until all of them can be seen.
    fn load(&mut self) {
        let image = image::RgbImage::from_pixel(160, 160, image::Rgb([90, 120, 60]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        let format = image::ImageFormat::Jpeg;
        image.write_to(&mut bytes, format).unwrap();
        self.look();
        for want in std::mem::take(&mut self.wanted) {
            let event = Event::Picture {
                photo: want.picture.id(),
                file: want.file,
                result: Ok(LoadedPicture::lab(bytes.get_ref().clone())),
            };
            self.m.ingest(self.m.scope, event);
        }
        for _ in 0..100 {
            self.draw();
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
fn a_photograph_takes_the_place_of_the_letter_and_gives_it_back() {
    let mut stand = Stand::new();
    // Letters, and nothing is asked for.
    assert_eq!((stand.look(), stand.faces.len()), (vec![], 0));
    stand.tell(&[(3, 30), (1, 10), (2, 20)]);
    // Those at the top come first, each for its own chat and for no message.
    assert_eq!(stand.look(), [1, 2, 3]);
    assert!(stand.wanted.iter().all(|w| w.message == MessageId(0)));
    stand.load();
    assert_eq!(stand.faces.len(), 3);
    assert!(stand.wanted.is_empty());
    // Another photograph is asked for at once, and the old one is gone.
    let old = stand.faces[1].1;
    stand.tell(&[(2, 21), (3, 0)]);
    assert_eq!(stand.look(), [2]);
    assert_eq!(stand.faces.len(), 1);
    stand.load();
    assert_eq!(stand.faces.len(), 2);
    assert!(stand.faces[1].1 != old);
}

#[test]
fn a_photograph_fills_the_circle_of_the_letter() {
    let mut stand = Stand::new();
    stand.tell(&[(1, 10)]);
    stand.load();
    let (middle, _) = stand.faces[0];
    let p = stand.s.theme.palette(false);
    let mut out = stand.ctx.run_ui(RawInput::default(), |ui| {
        let mut album = Album::of(&mut stand.m, p);
        let hide = Hide::default();
        album.avatar(ui, (middle, 20.), (PeerId(1), "Анна"), hide);
    });
    out.textures_delta.clear();
    let mesh = out.shapes.iter().find_map(|shape| match &shape.shape {
        Shape::Mesh(mesh) => Some(mesh),
        _ => None,
    });
    let bounds = mesh.unwrap().calc_bounds();
    // With the soft edge of one point.
    assert!((bounds.width() - 41.).abs() < 0.2 && (bounds.height() - 41.).abs() < 0.2);
    for vertex in &mesh.unwrap().vertices {
        let expected = pos2(0.5, 0.5) + (vertex.pos - middle) / 40.;
        assert!((vertex.uv - expected).length() < 1e-4);
    }
}

#[test]
fn photographs_of_people_come_without_a_click() {
    let mut stand = Stand::new();
    stand.s.photos_by_hand = true;
    stand.tell(&[(1, 10)]);
    assert_eq!(stand.look(), [1]);
}

#[test]
fn a_hidden_one_is_neither_drawn_nor_kept_nor_asked_for() {
    let mut stand = Stand::new();
    stand.tell(&[(1, 10), (2, 20)]);
    stand.load();
    assert_eq!(stand.faces.len(), 2);
    let mode = &mut stand.s.theme.streamer;
    mode.set(MODE | EVERYWHERE, true);
    mode.set(crate::streamer::AVATARS, true);
    stand.tell(&[(3, 30)]);
    assert_eq!((stand.look(), stand.faces.len()), (vec![], 0));
    assert_eq!(stand.m.loads.drawn(), 0);
    stand.s.theme.streamer = Default::default();
    assert_eq!(stand.look(), [1, 2, 3]);
}

#[test]
fn the_same_photograph_in_a_message_is_another_file() {
    let mut stand = Stand::new();
    stand.tell(&[(1, 10)]);
    stand.load();
    let file = oblique_telegram::PictureFile::lab(b'x', 800, 600, 1000);
    let shown = Picture::lab_with_files(10, (800, 600), &[], false, &[file]);
    let row = (PeerId(2), MessageId(5));
    let ctx = stand.ctx.clone();
    let area = vec2(400., 300.);
    stand.m.loads.begin(&ctx);
    assert!(stand.m.loads.draw(&ctx, row, &shown, area).0.is_none());
    stand.m.loads.ahead += Duration::from_secs(1);
    stand.m.loads.begin(&ctx);
    stand.m.loads.draw(&ctx, row, &shown, area);
    let wanted = stand.m.loads.wanted(&ctx);
    assert!(wanted.len() == 1 && wanted[0].message == row.1);
    stand.draw();
    assert_eq!(stand.faces.len(), 1);
}

#[test]
fn another_account_has_none_of_them() {
    let mut stand = Stand::new();
    stand.tell(&[(1, 10)]);
    // They outlive a connection, but not the account.
    stand
        .m
        .ingest(stand.m.scope, Event::Auth(oblique_telegram::Auth::Offline));
    assert_eq!(stand.m.faces.0.len(), 1);
    stand
        .m
        .ingest(stand.m.scope, Event::Auth(oblique_telegram::Auth::Login));
    assert!(stand.m.faces.0.is_empty());
}

#[test]
fn a_poor_connection_does_not_end_the_attempts() {
    let mut stand = Stand::new();
    stand.tell(&[(1, 10)]);
    // Nobody can click on such a small photograph to try it again.
    for (tries, pause) in [5, 30, 120, 900, 900, 900].into_iter().enumerate() {
        assert_eq!(stand.look(), [1], "{tries}");
        let want = stand.wanted.remove(0);
        let event = Event::Picture {
            photo: want.picture.id(),
            file: want.file,
            result: Err(oblique_telegram::PictureFailure::Later),
        };
        stand.m.ingest(stand.m.scope, event);
        stand.m.loads.ahead += Duration::from_secs(pause - 3);
        assert!(stand.look().is_empty(), "{tries}");
        stand.m.loads.ahead += Duration::from_secs(3);
    }
    stand.load();
    assert_eq!(stand.faces.len(), 1);
}

#[test]
fn a_picture_which_is_named_again_is_not_loaded_again() {
    let mut stand = Stand::new();
    stand.tell(&[(1, 10)]);
    stand.load();
    let texture = stand.faces[0].1;
    // Other pages of the program are on the screen for a while.
    let elsewhere = |stand: &mut Stand| {
        for _ in 0..3 {
            let mut out = stand.ctx.run_ui(RawInput::default(), |ui| {
                stand.m.loads.begin(ui.ctx());
                assert!(stand.m.loads.wanted(ui.ctx()).is_empty());
            });
            out.textures_delta.clear();
        }
    };
    elsewhere(&mut stand);
    stand.tell(&[(1, 10)]);
    elsewhere(&mut stand);
    assert_eq!(stand.look(), Vec::<i64>::new());
    assert_eq!(stand.faces[0].1, texture);
}

#[test]
fn a_picture_which_telegram_has_refused_is_tried_again_when_it_is_named_again() {
    let mut stand = Stand::new();
    stand.tell(&[(1, 10)]);
    assert_eq!(stand.look(), [1]);
    let event = Event::Picture {
        photo: stand.wanted[0].picture.id(),
        file: stand.wanted[0].file,
        result: Err(oblique_telegram::PictureFailure::Gone),
    };
    stand.wanted.clear();
    stand.m.ingest(stand.m.scope, event);
    assert_eq!(stand.look(), Vec::<i64>::new());
    stand.tell(&[(1, 10)]);
    assert_eq!(stand.look(), [1]);
}
