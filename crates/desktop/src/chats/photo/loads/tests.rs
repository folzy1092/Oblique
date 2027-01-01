// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::model::{Model, fixture};
use eframe::egui::RawInput;
use image::{Rgb, RgbImage};
use oblique_telegram::{AccountId, Auth, Event, Scope};

const SMALL: (u16, u16) = (320, 240);
const LARGE: (u16, u16) = (800, 600);

fn file(letter: u8, (w, h): (u16, u16)) -> PictureFile {
    PictureFile::lab(letter, w, h, 1000)
}

fn picture(id: i64, spoiler: bool) -> Arc<Picture> {
    let files = [file(b'm', SMALL), file(b'x', LARGE)];
    Picture::lab_with_files(id, LARGE, &[], spoiler, &files)
}

fn jpeg((w, h): (u16, u16)) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    let image = RgbImage::from_fn(w.into(), h.into(), |x, _| Rgb([(x % 251) as u8, 90, 60]));
    image
        .write_to(&mut bytes, image::ImageFormat::Jpeg)
        .unwrap();
    bytes.into_inner()
}

struct Screen {
    ctx: Context,
    loads: Loads,
    states: Vec<State>,
    sizes: Vec<Option<[usize; 2]>>,
    /// Of the large view.
    word: Option<&'static str>,
}

impl Screen {
    fn new() -> Self {
        Self {
            ctx: Context::default(),
            loads: Loads {
                still: Some(Instant::now()),
                ..Default::default()
            },
            states: vec![],
            sizes: vec![],
            word: None,
        }
    }

    /// Draws the pictures from top to bottom at this width.
    fn draw(&mut self, pictures: &[&Arc<Picture>], width: f32) -> Vec<WantedPicture> {
        let (ctx, mut wanted) = (self.ctx.clone(), vec![]);
        (self.states, self.sizes) = (vec![], vec![]);
        let mut out = ctx.run_ui(RawInput::default(), |ui| {
            self.loads.begin(ui.ctx());
            for (id, picture) in (1..).zip(pictures) {
                let row = (PeerId(7), MessageId(id));
                let area = vec2(width, width * 0.75);
                let (texture, state) = self.loads.draw(ui.ctx(), row, picture, area);
                self.sizes.push(texture.map(|t| t.resolution()));
                self.states.push(state);
            }
            wanted = self.loads.wanted(ui.ctx());
        });
        out.textures_delta.clear();
        wanted
    }

    /// The large view of one row, and nothing else.
    fn enlarge(&mut self, id: i32, picture: &Arc<Picture>, width: f32) -> Vec<WantedPicture> {
        let (ctx, mut wanted) = (self.ctx.clone(), vec![]);
        let mut out = ctx.run_ui(RawInput::default(), |ui| {
            self.loads.begin(ui.ctx());
            let (row, area) = ((PeerId(7), MessageId(id)), vec2(width, width * 0.75));
            let texture = self.loads.enlarge(ui.ctx(), row, picture, area);
            self.sizes = vec![texture.map(|(t, _)| t.resolution())];
            self.word = texture.and_then(|(_, word)| word);
            wanted = self.loads.wanted(ui.ctx());
        });
        out.textures_delta.clear();
        wanted
    }

    fn click(&mut self, picture: &Arc<Picture>, id: i32, action: Action) {
        let row = (PeerId(7), MessageId(id));
        self.loads.click(picture.id(), row, action);
    }

    fn wait(&mut self, millis: u64) {
        self.loads.ahead += Duration::from_millis(millis);
    }

    /// Long enough on the screen to be asked for.
    fn look(&mut self, pictures: &[&Arc<Picture>], width: f32) -> Vec<WantedPicture> {
        self.draw(pictures, width);
        self.wait(200);
        self.draw(pictures, width)
    }

    fn answer(&mut self, wanted: &WantedPicture) {
        let bytes = jpeg((wanted.file.width, wanted.file.height));
        let loaded = Ok(LoadedPicture::lab(bytes));
        self.loads.told(wanted.picture.id(), wanted.file, loaded);
    }

    fn fail(&mut self, wanted: &WantedPicture, failure: PictureFailure) {
        self.loads
            .told(wanted.picture.id(), wanted.file, Err(failure));
    }

    /// Frames until nothing is being decoded.
    fn settle(&mut self, pictures: &[&Arc<Picture>], width: f32) -> Vec<WantedPicture> {
        for _ in 0..2000 {
            let wanted = self.draw(pictures, width);
            if self.loads.decoding.is_none() {
                return wanted;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("decoding does not end")
    }

    fn held(&self) -> (usize, usize) {
        let photos = self.loads.photos.values();
        let files = photos.clone().map(Photo::file_bytes).sum();
        (files, photos.map(Photo::texture_bytes).sum())
    }
}

fn ids(wanted: &[WantedPicture]) -> Vec<i32> {
    wanted.iter().map(|w| w.message.0).collect()
}

#[test]
fn a_look_loads_the_newest_first_and_scrolling_past_loads_nothing() {
    let (a, b, c) = (picture(1, false), picture(2, false), picture(3, false));
    let mut s = Screen::new();
    assert!(s.draw(&[&a, &b], 400.).is_empty());
    s.wait(140);
    assert!(s.draw(&[&a, &b, &c], 400.).is_empty());
    s.wait(20);
    assert_eq!(ids(&s.draw(&[&a, &b, &c], 400.)), [2, 1]);
    s.wait(200);
    let wanted = s.draw(&[&a, &b, &c], 400.);
    assert_eq!(ids(&wanted), [3, 2, 1]);
    assert!(
        wanted
            .iter()
            .all(|w| w.peer == PeerId(7) && w.file == file(b'm', SMALL))
    );
    // Back after it has left: the look begins again.
    s.draw(&[&a], 400.);
    s.draw(&[&a], 400.);
    assert_eq!(ids(&s.draw(&[&a, &b], 400.)), [1]);
}

#[test]
fn a_loaded_picture_is_shown_in_the_size_of_its_place() {
    let a = picture(1, false);
    let mut s = Screen::new();
    let wanted = s.look(&[&a], 200.);
    s.answer(&wanted[0]);
    assert!(s.settle(&[&a], 200.).is_empty());
    s.draw(&[&a], 200.);
    assert_eq!(s.sizes, [Some([200, 150])]);
    assert!(s.states[0].word.is_none() && s.states[0].hint.is_none());
    // A little wider: the same texture. Much wider: another file, and the old
    // texture until it comes.
    assert!(s.settle(&[&a], 240.).is_empty());
    assert_eq!(s.sizes, [Some([200, 150])]);
    assert!(s.settle(&[&a], 300.).is_empty());
    s.draw(&[&a], 300.);
    assert_eq!(s.sizes, [Some([300, 225])]);
    let wanted = s.draw(&[&a], 700.);
    assert!(wanted[0].file == file(b'x', LARGE) && s.sizes[0].is_some());
    s.answer(&wanted[0]);
    s.settle(&[&a], 700.);
    s.draw(&[&a], 700.);
    assert_eq!(s.sizes, [Some([700, 525])]);
    // The file has hardly more than that.
    assert!(s.settle(&[&a], 2000.).is_empty());
    assert_eq!(s.sizes, [Some([700, 525])]);
}

#[test]
fn the_same_picture_twice_is_loaded_once_for_the_larger_place() {
    let a = picture(1, false);
    let mut s = Screen::new();
    for _ in 0..2 {
        let ctx = s.ctx.clone();
        let mut wanted = vec![];
        let mut out = ctx.run_ui(RawInput::default(), |ui| {
            s.loads.begin(ui.ctx());
            for (id, width) in [(1, 200.), (2, 700.), (3, 100.)] {
                let row = (PeerId(7), MessageId(id));
                s.loads.draw(ui.ctx(), row, &a, vec2(width, width * 0.75));
            }
            wanted = s.loads.wanted(ui.ctx());
        });
        out.textures_delta.clear();
        s.wait(200);
        if let [one] = wanted.as_slice() {
            assert!(one.message == MessageId(2) && one.file == file(b'x', LARGE));
        } else {
            assert!(wanted.is_empty());
        }
    }
}

#[test]
fn a_texture_goes_after_a_while_and_comes_back_without_the_network() {
    let (a, b) = (picture(1, false), picture(2, false));
    let mut s = Screen::new();
    let wanted = s.look(&[&a], 200.);
    s.answer(&wanted[0]);
    s.settle(&[&a], 200.);
    s.wait(29_000);
    s.draw(&[&b], 200.);
    s.draw(&[&b], 200.);
    assert!(s.held().1 > 0);
    s.wait(1_100);
    s.loads.tidy(&s.ctx.clone(), false);
    assert_eq!(s.held().1, 0);
    assert!(s.held().0 > 0);
    assert!(s.settle(&[&a], 200.).is_empty());
    s.draw(&[&a], 200.);
    assert!(s.sizes[0].is_some());
}

#[test]
fn a_picture_goes_with_its_last_message() {
    let (a, b) = (picture(1, false), picture(2, false));
    let mut s = Screen::new();
    let wanted = s.look(&[&a, &b], 200.);
    s.answer(&wanted[0]);
    s.answer(&wanted[1]);
    s.settle(&[&a, &b], 200.);
    s.settle(&[&a, &b], 200.);
    drop(wanted);
    // A new page brings the same photograph in another row.
    drop(a);
    let again = picture(1, false);
    assert!(s.draw(&[&again, &b], 200.).is_empty());
    assert!(s.sizes.iter().all(|size| size.is_some()));
    drop(b);
    s.draw(&[&again], 200.);
    assert_eq!(s.loads.photos.len(), 1);
    // Not on the screen, and in a window which is not drawn at all.
    s.draw(&[], 200.);
    s.draw(&[], 200.);
    drop(again);
    s.loads.tidy(&s.ctx.clone(), false);
    assert!(s.loads.photos.is_empty());
}

#[test]
fn a_late_answer_for_a_deleted_message_is_dropped() {
    let a = picture(1, false);
    let mut s = Screen::new();
    let wanted = s.look(&[&a], 200.).remove(0);
    let (id, file) = (wanted.picture.id(), wanted.file);
    drop((wanted, a));
    s.loads.told(id, file, Ok(LoadedPicture::lab(jpeg(SMALL))));
    assert_eq!(s.held(), (0, 0));
}

#[test]
fn memory_is_limited_and_the_screen_goes_first() {
    let all: Vec<_> = (1..=24).map(|id| picture(id, false)).collect();
    let mut s = Screen::new();
    for (index, one) in all.iter().enumerate() {
        let wanted = s.look(&[one], 800.);
        let mut bytes = jpeg(LARGE);
        bytes.resize(400 * 1024, 0);
        let loaded = Ok(LoadedPicture::lab(bytes));
        s.loads.told(one.id(), wanted[0].file, loaded);
        s.settle(&[one], 800.);
        s.draw(&[one], 800.);
        assert!(s.sizes[0].is_some(), "{index}");
        let (files, textures) = s.held();
        // One more until the next frame.
        assert!(files <= FILES + 400 * 1024 && textures <= TEXTURES + 1_920_000);
    }
    s.draw(&[], 800.);
    let (files, textures) = s.held();
    assert!((FILES - 400 * 1024..=FILES).contains(&files));
    assert!((TEXTURES - 1_920_000..=TEXTURES).contains(&textures));
    // All of them at once: the lower ones are sharp, the others stay blurred.
    let shown: Vec<_> = all[..15].iter().collect();
    for _ in 0..30 {
        let wanted = s.look(&shown, 800.);
        if let Some(want) = wanted.first() {
            s.answer(want);
        }
        s.settle(&shown, 800.);
    }
    s.draw(&shown, 800.);
    let sharp: Vec<_> = s.sizes.iter().map(Option::is_some).collect();
    assert_eq!(sharp, [[false; 2].as_slice(), &[true; 13]].concat());
    assert!(s.held().1 <= TEXTURES);
}

#[test]
fn trouble_is_retried_three_times_and_then_only_by_a_click() {
    let a = picture(1, false);
    let mut s = Screen::new();
    let mut wanted = s.look(&[&a], 200.);
    for seconds in [5, 30, 120] {
        s.fail(&wanted[0], PictureFailure::Later);
        assert!(s.draw(&[&a], 200.).is_empty());
        assert_eq!(s.states[0].action, Some(Action::Again));
        s.wait(seconds * 1000 - 100);
        assert!(s.draw(&[&a], 200.).is_empty());
        s.wait(200);
        wanted = s.draw(&[&a], 200.);
        assert_eq!(wanted.len(), 1);
    }
    s.fail(&wanted[0], PictureFailure::Later);
    s.wait(3_600_000);
    assert!(s.look(&[&a], 200.).is_empty());
    s.click(&a, 1, Action::Again);
    let wanted = s.draw(&[&a], 200.);
    assert_eq!(wanted.len(), 1);
    // The click begins a new series.
    s.fail(&wanted[0], PictureFailure::Later);
    s.wait(5_100);
    assert_eq!(s.draw(&[&a], 200.).len(), 1);
}

/// The worker answers every wish during a wait which Telegram demands.
#[test]
fn a_picture_comes_by_itself_after_a_demanded_wait() {
    let a = picture(1, false);
    let mut s = Screen::new();
    let wanted = s.look(&[&a], 200.);
    s.fail(&wanted[0], PictureFailure::Later);
    s.wait(5_100);
    let mut asked = vec![];
    for second in 0..601 {
        for want in s.draw(&[&a], 200.) {
            asked.push(second);
            if second < 600 {
                s.fail(&want, PictureFailure::Wait(600 - second));
                s.draw(&[&a], 200.);
                assert!(s.states[0].word == Some("Позже") && s.states[0].action.is_none());
            } else {
                s.fail(&want, PictureFailure::Later);
            }
        }
        s.wait(1000);
    }
    assert_eq!(asked, [0, 600]);
    // The wait has not counted as one of the three tries.
    s.wait(30_000);
    assert_eq!(s.draw(&[&a], 200.).len(), 1);
}

#[test]
fn a_picture_elsewhere_comes_by_itself_later() {
    let a = picture(1, false);
    let mut s = Screen::new();
    let mut wanted = s.look(&[&a], 200.);
    // More often than a picture is tried after other failures.
    for rest in [900, 120, 900, 600, 900] {
        s.fail(&wanted[0], PictureFailure::Elsewhere(rest));
        assert!(s.draw(&[&a], 200.).is_empty());
        assert!(s.states[0].word.is_none() && s.states[0].action.is_none());
        let hint = s.states[0].hint.unwrap();
        assert!(hint.contains("в другом центре данных") && hint.contains("попробует ещё раз сам"));
        s.wait(u64::from(rest) * 1000 - 2_000);
        // Not even for another file of the same photograph.
        assert!(s.look(&[&a], 700.).is_empty());
        s.wait(2_000);
        wanted = s.look(&[&a], 200.);
        assert_eq!(wanted.len(), 1);
    }
    s.answer(&wanted[0]);
    s.settle(&[&a], 200.);
    s.draw(&[&a], 200.);
    assert_eq!(s.sizes, [Some([200, 150])]);
}

/// Perhaps the person has found another way to this data centre.
#[test]
fn a_new_connection_ends_the_wait_for_another_data_centre() {
    use PictureFailure::{Elsewhere, Gone, Wait};
    for (failure, again) in [(Elsewhere(600), true), (Wait(600), false), (Gone, false)] {
        let a = picture(1, false);
        let mut s = Screen::new();
        let wanted = s.look(&[&a], 200.);
        s.fail(&wanted[0], failure);
        s.wait(5_000);
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 1, 0);
        m.hold();
        std::mem::swap(&mut m.loads, &mut s.loads);
        m.ingest(m.scope, Event::Auth(Auth::Authorized));
        std::mem::swap(&mut m.loads, &mut s.loads);
        assert_eq!(s.draw(&[&a], 200.).len(), usize::from(again), "{failure:?}");
    }
}

#[test]
fn what_telegram_does_not_give_is_not_asked_for_again() {
    let a = picture(1, false);
    let mut s = Screen::new();
    let wanted = s.look(&[&a], 200.);
    s.fail(&wanted[0], PictureFailure::Gone);
    s.wait(3_600_000);
    assert!(s.look(&[&a], 200.).is_empty());
    s.draw(&[], 200.);
    s.wait(3_600_000);
    assert!(s.look(&[&a], 200.).is_empty());
    assert!(s.states[0].action.is_none() && s.states[0].word.is_none());
    let hint = s.states[0].hint.unwrap();
    assert!(hint.starts_with("Виден только предпросмотр"));
}

#[test]
fn a_file_which_is_no_picture_ends_there() {
    let a = picture(1, false);
    let mut cut = jpeg(SMALL);
    cut.truncate(20);
    for bytes in [vec![0xff, 0xd8, 0xff], cut, vec![7; 5000]] {
        let mut s = Screen::new();
        let wanted = s.look(&[&a], 200.);
        let loaded = Ok(LoadedPicture::lab(bytes));
        s.loads.told(a.id(), wanted[0].file, loaded);
        s.settle(&[&a], 200.);
        assert!(s.look(&[&a], 200.).is_empty());
        assert_eq!(s.held(), (0, 0));
        assert!(s.states[0].hint.unwrap().contains("не смог прочитать"));
    }
}

#[test]
fn a_spoiler_waits_for_a_click() {
    let a = picture(1, true);
    let mut s = Screen::new();
    assert!(s.look(&[&a], 200.).is_empty());
    assert_eq!(s.states[0].action, Some(Action::Open));
    s.click(&a, 1, Action::Open);
    let wanted = s.draw(&[&a], 200.);
    s.answer(&wanted[0]);
    s.settle(&[&a], 200.);
    s.draw(&[&a], 200.);
    assert!(s.sizes[0].is_some() && s.states[0].action.is_none());
    // It stays open while its message is there.
    s.draw(&[], 200.);
    s.wait(3_600_000);
    s.settle(&[&a], 200.);
    s.draw(&[&a], 200.);
    assert!(s.sizes[0].is_some());
}

#[test]
fn a_loaded_spoiler_is_not_shown_through_another_message() {
    // The same photograph without and with a spoiler.
    let (open, closed) = (picture(1, false), picture(1, true));
    let mut s = Screen::new();
    let wanted = s.look(&[&open], 200.);
    s.answer(&wanted[0]);
    s.settle(&[&open], 200.);
    drop(open);
    s.settle(&[&closed], 200.);
    s.draw(&[&closed], 200.);
    assert_eq!(s.sizes, [None]);
    assert_eq!(s.states[0].action, Some(Action::Open));
}

#[test]
fn by_hand_nothing_is_loaded_before_a_click() {
    let (a, b) = (picture(1, false), picture(2, false));
    let mut s = Screen::new();
    s.loads.by_hand = true;
    assert!(s.look(&[&a, &b], 200.).is_empty());
    assert_eq!(s.states[0].action, Some(Action::Load));
    assert_eq!(s.states[0].word, Some("Загрузить"));
    s.click(&a, 1, Action::Load);
    assert_eq!(ids(&s.draw(&[&a, &b], 200.)), [1]);
    assert!(s.states[0].word.is_none());
    s.wait(1_100);
    s.draw(&[&a, &b], 200.);
    assert_eq!(s.states[0].word, Some("Загрузка…"));
    assert!(s.states[0].action.is_none());
}

/// It had failed before the automatic loading was turned off.
#[test]
fn by_hand_a_picture_which_has_to_wait_can_be_clicked_for() {
    for failure in [PictureFailure::Elsewhere(30), PictureFailure::Wait(30)] {
        let a = picture(1, false);
        let mut s = Screen::new();
        let wanted = s.look(&[&a], 200.);
        s.fail(&wanted[0], failure);
        s.loads.by_hand = true;
        s.wait(3_600_000);
        assert!(s.look(&[&a], 200.).is_empty());
        assert_eq!(s.states[0].action, Some(Action::Load), "{failure:?}");
        assert_eq!(s.states[0].word, Some("Загрузить"));
        s.click(&a, 1, Action::Load);
        let wanted = s.draw(&[&a], 200.);
        assert_eq!(ids(&wanted), [1]);
        // From now on it comes by itself.
        s.fail(&wanted[0], failure);
        s.draw(&[&a], 200.);
        assert_eq!(s.states[0].action, None);
        s.wait(30_000);
        assert_eq!(s.draw(&[&a], 200.).len(), 1);
    }
}

#[test]
fn nothing_is_left_of_a_hidden_picture() {
    let a = picture(1, false);
    let mut s = Screen::new();
    let wanted = s.look(&[&a], 200.);
    s.answer(&wanted[0]);
    s.settle(&[&a], 200.);
    let ctx = s.ctx.clone();
    s.loads.begin(&ctx);
    s.loads.hide(&a);
    assert!(s.loads.wanted(&ctx).is_empty());
    assert_eq!(s.held(), (0, 0));
}

#[test]
fn a_hidden_chat_leaves_the_same_picture_to_the_one_beside_it() {
    let a = picture(1, false);
    let mut s = Screen::new();
    let wanted = s.look(&[&a], 200.);
    s.answer(&wanted[0]);
    for _ in 0..2 {
        // In any order.
        s.loads.hide(&a);
        s.settle(&[&a], 200.);
    }
    s.draw(&[&a], 200.);
    assert!(s.sizes[0].is_some());
}

/// A minimised window sends no list which lacks the failed picture.
#[test]
fn every_new_try_is_another_wish_for_the_worker() {
    let a = picture(1, false);
    let mut s = Screen::new();
    let first = s.look(&[&a], 200.);
    s.fail(&first[0], PictureFailure::Later);
    s.wait(6_000);
    let second = s.draw(&[&a], 200.);
    assert_eq!((ids(&second), first == second), (vec![1], false));
    s.fail(&second[0], PictureFailure::Later);
    s.click(&a, 1, Action::Again);
    let third = s.draw(&[&a], 200.);
    assert_eq!((ids(&third), second == third), (vec![1], false));
    assert!(third == s.draw(&[&a], 200.));
}

#[test]
fn what_the_last_frame_has_shown_stays_a_little_longer() {
    let (a, b) = (picture(1, false), picture(2, false));
    let mut s = Screen::new();
    for wanted in s.look(&[&a, &b], 200.) {
        s.answer(&wanted);
        s.settle(&[&a, &b], 200.);
    }
    s.draw(&[&a, &b], 200.);
    // The timer comes late.
    s.wait(31_000);
    s.draw(&[&a, &b], 200.);
    assert!(s.sizes.iter().all(Option::is_some));
    // Not on the screen: the usual time.
    s.draw(&[&a], 200.);
    s.draw(&[&a], 200.);
    s.wait(31_000);
    s.draw(&[&a], 200.);
    assert_eq!(s.held().1, 200 * 150 * 4);
    // The window has been minimised.
    s.wait(36_000);
    s.loads.tidy(&s.ctx.clone(), true);
    assert_eq!(s.held().1, 0);
}

#[test]
fn a_minimised_window_forgets_a_deleted_picture_at_once() {
    let a = picture(1, false);
    let mut s = Screen::new();
    let wanted = s.look(&[&a], 200.);
    s.answer(&wanted[0]);
    s.settle(&[&a], 200.);
    drop((a, wanted));
    s.loads.tidy(&s.ctx.clone(), true);
    assert_eq!(s.held(), (0, 0));
}

#[test]
fn a_file_smaller_than_announced_is_decoded_once() {
    let a = picture(1, false);
    let mut s = Screen::new();
    let wanted = s.look(&[&a], 300.);
    let loaded = Ok(LoadedPicture::lab(jpeg((160, 120))));
    s.loads.told(a.id(), wanted[0].file, loaded);
    s.settle(&[&a], 300.);
    assert_eq!(s.loads.photos[&key(&a)].fits, (300, 225));
    for _ in 0..3 {
        assert!(s.draw(&[&a], 300.).is_empty());
        assert!(s.loads.decoding.is_none());
    }
    assert_eq!(s.sizes, [Some([160, 120])]);
}

#[test]
fn each_row_decides_about_its_own_spoiler() {
    let (open, closed) = (picture(1, false), picture(1, true));
    for rows in [[&open, &closed], [&closed, &open]] {
        let mut s = Screen::new();
        let wanted = s.look(&rows, 200.);
        s.answer(&wanted[0]);
        s.settle(&rows, 200.);
        s.draw(&rows, 200.);
        for (row, picture) in rows.iter().enumerate() {
            assert_eq!(s.sizes[row].is_some(), !picture.spoiler);
            let action = picture.spoiler.then_some(Action::Open);
            assert_eq!(s.states[row].action, action);
        }
    }
}

#[test]
fn a_click_opens_the_spoiler_of_one_message() {
    let a = picture(1, true);
    let mut s = Screen::new();
    s.look(&[&a, &a], 200.);
    s.click(&a, 2, Action::Open);
    let wanted = s.look(&[&a, &a], 200.);
    s.answer(&wanted[0]);
    s.settle(&[&a, &a], 200.);
    s.draw(&[&a, &a], 200.);
    assert_eq!(s.sizes, [None, Some([200, 150])]);
    assert_eq!(s.states[0].action, Some(Action::Open));
}

#[test]
fn a_click_in_vain_is_answered_without_the_pointer() {
    for (spoiler, action) in [(false, Action::Load), (true, Action::Open)] {
        let a = picture(1, spoiler);
        let mut s = Screen::new();
        s.loads.by_hand = !spoiler;
        s.look(&[&a], 200.);
        s.click(&a, 1, action);
        let wanted = s.look(&[&a], 200.);
        s.fail(&wanted[0], PictureFailure::Elsewhere(900));
        s.draw(&[&a], 200.);
        assert_eq!(s.states[0].word, Some("Недоступно"));
        assert!(s.states[0].action.is_none());
    }
}

#[test]
fn nothing_stands_over_a_picture_which_can_be_seen() {
    let a = picture(1, false);
    let mut s = Screen::new();
    let wanted = s.look(&[&a], 200.);
    s.answer(&wanted[0]);
    s.settle(&[&a], 200.);
    // A wider place needs the larger file.
    let wanted = s.look(&[&a], 700.);
    assert!(wanted[0].file == file(b'x', LARGE));
    s.wait(2_000);
    s.draw(&[&a], 700.);
    let silent =
        |s: &Screen| s.sizes[0].is_some() && s.states[0].word.or(s.states[0].hint).is_none();
    assert!(silent(&s));
    for failure in [PictureFailure::Later, PictureFailure::Gone] {
        s.fail(&wanted[0], failure);
        s.draw(&[&a], 700.);
        assert!(silent(&s));
    }
}

#[test]
fn a_screen_with_too_many_pictures_says_why_some_stay_blurred() {
    let all: Vec<_> = (1..=9)
        .map(|id| {
            let files = [file(b'y', (1280, 1280))];
            Picture::lab_with_files(id, (1280, 1280), &[], false, &files)
        })
        .collect();
    let rows: Vec<_> = all.iter().collect();
    let mut s = Screen::new();
    // 1280 x 1280 x 4 bytes, and 24 MiB hold three of them.
    for wanted in s.look(&rows, 1707.) {
        s.answer(&wanted);
    }
    for _ in 0..10 {
        s.settle(&rows, 1707.);
    }
    let shown = s.sizes.iter().filter(|size| size.is_some()).count();
    assert_eq!(shown, 3);
    let crowded = |state: &State| {
        state
            .hint
            .is_some_and(|hint| hint.contains("слишком много"))
    };
    assert_eq!(s.states.iter().filter(|state| crowded(state)).count(), 6);
}

#[test]
fn a_picture_without_a_usable_file_says_so() {
    let a = Picture::lab(800, 600, &[], false);
    let mut s = Screen::new();
    assert!(s.look(&[&a], 200.).is_empty());
    assert!(s.states[0].hint.unwrap().contains("слишком большая"));
}

#[test]
fn a_decoder_takes_no_giant_and_keeps_proportions() {
    assert_eq!(
        decode(&jpeg((800, 600)), (430, 323)).unwrap().resolution(),
        [431, 323]
    );
    assert_eq!(
        decode(&jpeg((800, 600)), (790, 590)).unwrap().resolution(),
        [800, 600]
    );
    assert_eq!(
        decode(&jpeg((900, 9)), (90, 1)).unwrap().resolution(),
        [100, 1]
    );
    assert!(decode(&jpeg((1280, 1280)), (10, 10)).is_some());
    assert!(decode(&jpeg((1281, 10)), (10, 10)).is_none());
    assert!(decode(&jpeg((10, 1281)), (10, 10)).is_none());
}

const WHOLE: (u16, u16) = (1280, 960);

fn whole(id: i64) -> Arc<Picture> {
    let files = [file(b'x', LARGE), file(b'y', WHOLE)];
    Picture::lab_with_files(id, WHOLE, &[], false, &files)
}

#[test]
fn a_look_at_each_photograph_in_large_leaves_all_of_them_sharp() {
    let all: Vec<_> = (1..=7).map(whole).collect();
    let rows: Vec<_> = all.iter().collect();
    let (small, large) = (jpeg(LARGE), jpeg(WHOLE));
    let mut s = Screen::new();
    let answer = |s: &mut Screen, want: &WantedPicture, bytes: &[u8]| {
        let loaded = Ok(LoadedPicture::lab(bytes.to_vec()));
        s.loads.told(want.picture.id(), want.file, loaded);
    };
    for want in s.look(&rows, 430.) {
        answer(&mut s, &want, &small);
    }
    for _ in 0..7 {
        s.settle(&rows, 430.);
    }
    assert_eq!(s.sizes, [Some([431, 323]); 7]);
    // Five of the large textures fill the whole memory. The next photograph is
    // opened before the chat had the time to do anything about it, and the
    // lowest ones have lost their textures in the end.
    for (id, one) in (1..8).zip(&all).rev() {
        s.enlarge(id, one, 1280.);
        // Until then there is the texture of the chat.
        assert!(id < 7 || s.sizes == [Some([431, 323])]);
        s.loads.click_large(one.id(), (PeerId(7), MessageId(id)));
        let wanted = s.enlarge(id, one, 1280.);
        assert!(wanted.len() == 1 && wanted[0].file == file(b'y', WHOLE));
        answer(&mut s, &wanted[0], &large);
        while s.sizes != [Some([1280, 960])] {
            std::thread::sleep(Duration::from_millis(5));
            assert!(s.enlarge(id, one, 1280.).is_empty());
        }
        assert!(s.held().1 <= TEXTURES);
    }
    for _ in 0..14 {
        assert!(s.settle(&rows, 430.).is_empty());
    }
    s.draw(&rows, 430.);
    assert_eq!(s.sizes, [Some([431, 323]); 7]);
}

/// Nobody knows yet what the group allows, and the larger file is here.
#[test]
fn a_frozen_view_shows_nothing_new_of_a_loaded_file() {
    let a = picture(1, false);
    let mut s = Screen::new();
    let wanted = s.look(&[&a], 480.);
    assert!(wanted[0].file == file(b'x', LARGE));
    s.answer(&wanted[0]);
    s.settle(&[&a], 480.);
    let before = s.sizes.clone();
    // One is being made when the connection breaks.
    s.enlarge(1, &a, 700.);
    assert!(s.loads.decoding.is_some());
    (s.loads.frozen, s.loads.waits) = (Some(a.id()), Some(Waits::Chat));
    for _ in 0..3 {
        s.wait(5_000);
        assert!(s.enlarge(1, &a, 800.).is_empty() && s.loads.decoding.is_none());
        assert_eq!(s.sizes, before);
    }
    assert_eq!(s.word, Some(STALE));
    // Not even a smaller one.
    assert!(s.enlarge(1, &a, 100.).is_empty() && s.loads.decoding.is_none());
    (s.loads.frozen, s.loads.waits) = (None, None);
    while s.sizes == before {
        assert!(s.enlarge(1, &a, 800.).is_empty());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(s.word, None);
}

#[test]
fn a_large_file_which_does_not_come_leaves_the_small_one() {
    for readable in [true, false] {
        let a = picture(1, false);
        let mut s = Screen::new();
        let wanted = s.look(&[&a], 200.);
        s.answer(&wanted[0]);
        s.settle(&[&a], 200.);
        s.enlarge(1, &a, 700.);
        s.wait(200);
        let wanted = s.enlarge(1, &a, 700.);
        assert!(wanted[0].file == file(b'x', LARGE));
        if readable {
            s.fail(&wanted[0], PictureFailure::Gone);
        } else {
            let loaded = Ok(LoadedPicture::lab(vec![1, 2, 3]));
            s.loads.told(a.id(), wanted[0].file, loaded);
        }
        while !s.enlarge(1, &a, 700.).is_empty() || s.loads.decoding.is_some() {
            std::thread::sleep(Duration::from_millis(5));
        }
        s.enlarge(1, &a, 700.);
        assert_eq!(s.sizes, [Some([200, 150])]);
        // Later nothing of it is left in the memory, and the chat asks for the
        // file which it has had before.
        let photo = s.loads.photos.values_mut().next().unwrap();
        (photo.bytes, photo.texture) = (None, None);
        let wanted = s.look(&[&a], 200.);
        assert!(wanted[0].file == file(b'm', SMALL));
        s.answer(&wanted[0]);
        s.settle(&[&a], 200.);
        assert_eq!(s.sizes, [Some([200, 150])]);
        // Another click tries the large one once more, if that has a point.
        s.loads.click_large(a.id(), (PeerId(7), MessageId(1)));
        assert_eq!(s.enlarge(1, &a, 700.).len(), usize::from(readable));
    }
}

#[test]
fn by_hand_the_click_which_opens_the_large_view_loads_its_file() {
    let a = picture(1, false);
    let mut s = Screen::new();
    let wanted = s.look(&[&a], 200.);
    s.answer(&wanted[0]);
    s.settle(&[&a], 200.);
    s.loads.by_hand = true;
    // A wider window is no click.
    assert!(s.look(&[&a], 700.).is_empty());
    s.loads.click_large(a.id(), (PeerId(7), MessageId(1)));
    assert!(s.enlarge(1, &a, 700.)[0].file == file(b'x', LARGE));
}

/// The small pictures of a list are drawn before the messages.
#[test]
fn a_photograph_without_room_does_not_hold_up_the_small_pictures() {
    let files = [file(b'y', (1280, 1280))];
    let giant = |id| Picture::lab_with_files(id, (1280, 1280), &[], false, &files);
    // 24 MiB hold three of them.
    let giants: Vec<_> = (1..=4).map(giant).collect();
    let face = |n| Picture::lab_face(PeerId(n), 1000 + n, &[]);
    let faces: Vec<_> = (1..=12).map(face).collect();
    let mut s = Screen::new();
    let frame = |s: &mut Screen| {
        let ctx = s.ctx.clone();
        let (mut wanted, mut sharp) = (vec![], [0, 0]);
        let mut out = ctx.run_ui(RawInput::default(), |ui| {
            s.loads.begin(ui.ctx());
            let small = faces.iter().map(|one| (0, one, 44.));
            let large = giants.iter().map(|one| (1, one, 1280.));
            for (row, (kind, one, side)) in (1..).zip(small.chain(large)) {
                let row = (PeerId(7), MessageId(row));
                let drawn = s.loads.draw(ui.ctx(), row, one, Vec2::splat(side));
                sharp[kind] += usize::from(drawn.0.is_some());
            }
            wanted = s.loads.wanted(ui.ctx());
        });
        out.textures_delta.clear();
        (wanted, sharp)
    };
    frame(&mut s);
    s.wait(200);
    for want in frame(&mut s).0 {
        s.answer(&want);
    }
    let start = Instant::now();
    while frame(&mut s).1 != [12, 3] {
        assert!(start.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(2));
    }
    // The upper one stays blurred and says why.
    assert!(s.loads.crowded && s.held().1 <= TEXTURES);
    assert_eq!(frame(&mut s).1, [12, 3]);
}

#[test]
fn a_copy_which_is_thrown_away_takes_nothing_along() {
    let a = picture(1, false);
    let mut s = Screen::new();
    let wanted = s.look(&[&a], 200.);
    s.answer(&wanted[0]);
    s.settle(&[&a], 200.);
    // The same photograph in a message which no chat keeps.
    s.loads.named(&picture(1, false));
    for _ in 0..3 {
        s.draw(&[], 200.);
    }
    assert!(s.look(&[&a], 200.).is_empty());
    assert_eq!(s.sizes, [Some([200, 150])]);
}

#[test]
fn a_square_photograph_gets_the_points_which_its_file_has() {
    // Of 2560 x 2560 points, which would not fit into the memory, the largest
    // file has a quarter.
    let files = [file(b'x', (800, 800)), file(b'y', (1280, 1280))];
    let a = Picture::lab_with_files(1, (2560, 2560), &[], false, &files);
    let mut s = Screen::new();
    let wanted = s.look(&[&a], 400.);
    s.answer(&wanted[0]);
    s.settle(&[&a], 400.);
    s.enlarge(1, &a, 2560.);
    s.wait(200);
    let wanted = s.enlarge(1, &a, 2560.);
    s.answer(&wanted[0]);
    let start = Instant::now();
    while s.sizes != [Some([1280, 1280])] {
        assert!(start.elapsed() < Duration::from_secs(60), "{:?}", s.sizes);
        std::thread::sleep(Duration::from_millis(5));
        s.enlarge(1, &a, 2560.);
    }
}

#[test]
fn a_word_says_why_the_large_view_is_not_sharp() {
    use PictureFailure::{Elsewhere, Gone, Later, Wait};
    let a = picture(1, false);
    let mut s = Screen::new();
    let wanted = s.look(&[&a], 200.);
    s.answer(&wanted[0]);
    s.settle(&[&a], 200.);
    // Sharp enough, however long it is open.
    s.wait(10_000);
    s.enlarge(1, &a, 200.);
    assert_eq!(s.word, None);
    // Mostly the larger file is here at once.
    let wanted = s.enlarge(1, &a, 700.);
    assert_eq!((wanted.len(), s.word), (1, None));
    s.wait(1000);
    s.enlarge(1, &a, 700.);
    assert_eq!(s.word, Some("Загрузка…"));
    for (waits, word) in [
        (Waits::Connection, "Нет соединения"),
        (Waits::Chat, "Не обновлено"),
        (Waits::Message, "Не обновлено"),
    ] {
        s.loads.waits = Some(waits);
        s.enlarge(1, &a, 700.);
        assert_eq!(s.word, Some(word));
    }
    s.loads.waits = None;
    for (failure, word) in [
        // The next tries come by themselves.
        (Later, "Загрузка…"),
        (Wait(5), "Позже"),
        (Gone, "Недоступно"),
        (Elsewhere(900), "Недоступно"),
    ] {
        s.fail(&wanted[0], failure);
        s.enlarge(1, &a, 700.);
        assert_eq!(s.word, Some(word), "{failure:?}");
    }
    s.loads.click_large(a.id(), (PeerId(7), MessageId(1)));
    for _ in 0..4 {
        s.fail(&wanted[0], Later);
    }
    s.enlarge(1, &a, 700.);
    assert_eq!(s.word, Some("Недоступно"));
    s.loads.click_large(a.id(), (PeerId(7), MessageId(1)));
    s.answer(&wanted[0]);
    s.enlarge(1, &a, 700.);
    assert_eq!(s.word, None);
}
