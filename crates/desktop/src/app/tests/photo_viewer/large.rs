// SPDX-License-Identifier: GPL-3.0-or-later
//! What a person sees of the large view: its detail and size, what closes it
//! and what does not.
use super::super::new_group::{focused, tab_to};
use super::*;
use crate::streamer::Streamer;
use egui::CursorIcon;

mod busy;

const WHOLE: (u16, u16) = (1280, 960);

/// With the usual files of one photograph: m, x and y.
fn photo(id: i32, photo: i64, (w, h): (u16, u16)) -> Message {
    let of = |letter, most: u32| {
        let side = u32::from(w.max(h));
        let part = |n: u16| (u32::from(n) * most.min(side) / side).max(1) as u16;
        PictureFile::lab(letter, part(w), part(h), 1000)
    };
    let files = [of(b'm', 320), of(b'x', 800), of(b'y', 1280)];
    Message {
        document: None,
        peer: PEER,
        id: MessageId(id),
        text: String::new(),
        date: 1_800_000_000 + id * 600,
        outgoing: false,
        text_kind: tg::TextKind::Other,
        edited: false,
        byline: Default::default(),
        extra: Extra {
            kind: tg::Kind::Photo,
            picture: Some(Picture::lab_with_files(photo, (w, h), &[], false, &files)),
            ..Default::default()
        },
    }
}

fn covered(row: &mut Message) {
    let picture = row.extra.picture.as_mut().unwrap();
    std::sync::Arc::get_mut(picture).unwrap().spoiler = true;
}

fn lab(rows: Vec<Message>) -> (tempfile::TempDir, Lab) {
    let dir = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&dir).unwrap().join("large"), false);
    crate::model::fixture::load(&mut lab.app.model, 3, 1);
    lab.app.go(Page::Chats);
    lab.app.settings.profile = false;
    lab.app.model.notice = None;
    lab.app.model.drafts.insert(PEER.0, DRAFT.into());
    for row in rows {
        tell(&mut lab, WireEvent::Message(row));
    }
    lab.app.model.commands.clear();
    // Each look has lasted long enough.
    lab.app.model.loads.ahead = Duration::from_secs(2);
    without_pins(&mut lab);
    (dir, lab)
}

/// The stand pins the last rows, and their panel takes a part of the chat.
fn without_pins(lab: &mut Lab) {
    let m = &mut lab.app.model;
    let [key, _] = crate::chats::pinned_bar::current_keys(m, Streamer::default(), [true, false]);
    let _ = m.pinned_bars.dismiss(key.unwrap());
}

fn tell(lab: &mut Lab, event: WireEvent) {
    let scope = lab.app.model.scope;
    lab.app.model.ingest(scope, event);
}

/// The photographs of this frame, from the top, and the width of each texture.
fn shown(lab: &mut Lab) -> Vec<(Rect, usize)> {
    let out = lab.draw(vec![]);
    let manager = lab.ctx.tex_manager();
    let manager = manager.read();
    let width = |id| manager.meta(id).map(|meta| meta.resolution[0]);
    let of = |s: &egui::epaint::ClippedShape| match &s.shape {
        Shape::Rect(r) if r.fill_texture_id() != TextureId::default() => {
            Some((r.rect, width(r.fill_texture_id())?))
        }
        // The large view paints with `Painter::image`.
        Shape::Mesh(m) if m.texture_id != TextureId::default() => {
            Some((m.calc_bounds(), width(m.texture_id)?))
        }
        _ => None,
    };
    let mut found: Vec<_> = out.shapes.iter().filter_map(of).collect();
    found.sort_by(|a, b| a.0.top().total_cmp(&b.0.top()));
    found
}

fn until<T>(lab: &mut Lab, what: &str, mut done: impl FnMut(&mut Lab) -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(result) = done(lab) {
            return result;
        }
        assert!(start.elapsed() < Duration::from_secs(60), "{what}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// All of them are loaded, and the list has come to rest.
fn loaded(lab: &mut Lab, count: usize) -> Vec<Rect> {
    until(lab, "the photographs do not come", |lab| {
        (shown(lab).len() == count).then_some(())
    });
    rest(lab);
    shown(lab).into_iter().map(|(rect, _)| rect).collect()
}

/// Longer than the time between the clicks of a double click.
fn rest(lab: &mut Lab) {
    for _ in 0..40 {
        lab.draw(vec![]);
    }
}

fn opens(lab: &mut Lab, at: Pos2) -> bool {
    rest(lab);
    click(lab, at, PointerButton::Primary);
    lab.app.photo_viewer.is_open()
}

/// One loaded photograph, already open.
fn opened(row: Message, view: Vec2) -> (tempfile::TempDir, Lab) {
    let (dir, mut lab) = lab(vec![row]);
    lab.viewport = view;
    let at = loaded(&mut lab, 1)[0].center();
    assert!(opens(&mut lab, at));
    (dir, lab)
}

const WINDOW: Vec2 = vec2(1340., 820.);

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn held(key: Key, pressed: bool, repeat: bool) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat,
        modifiers: Modifiers::NONE,
    }
}

fn words(out: &egui::FullOutput) -> usize {
    let text = |s: &&egui::epaint::ClippedShape| matches!(s.shape, Shape::Text(_));
    out.shapes.iter().filter(text).count()
}

#[test]
fn the_large_view_has_the_detail_which_the_window_needs() {
    for (size, view, scale) in [
        (WHOLE, WINDOW, 1.),
        ((960, 1280), WINDOW, 1.),
        (WHOLE, vec2(1920., 1080.), 1.),
        (WHOLE, WINDOW, 2.),
    ] {
        let (_dir, mut lab) = lab(vec![photo(2, 9001, size)]);
        (lab.viewport, _) = (view, lab.ctx.set_pixels_per_point(scale));
        let chat = loaded(&mut lab, 1)[0];
        rest(&mut lab);
        let small = shown(&mut lab)[0].1;
        lab.draw(vec![
            Event::PointerMoved(chat.center()),
            button(chat.center(), true),
        ]);
        lab.draw(vec![button(chat.center(), false)]);
        // egui measures a new window for one frame before it paints it.
        lab.draw(vec![]);
        let (first, _) = shown(&mut lab)[0];
        assert!(lab.app.photo_viewer.is_open());
        assert!(first.width() > chat.width() * 1.4, "{first:?}");
        let whole = f32::from(size.0) / f32::from(size.1);
        assert!((first.width() / first.height() - whole).abs() < 0.001);
        assert!(Rect::from_min_size(Pos2::ZERO, view).contains_rect(first));
        // As in `Picture::file`.
        let enough = |width: usize| {
            let needed = (first.width() * scale).min(size.0.into());
            width as f32 * 5. >= needed * 4.
        };
        assert!(!enough(small), "{small}");
        until(&mut lab, "no more detail comes", |lab| {
            let (rect, width) = shown(lab)[0];
            assert_eq!(rect, first, "it jumps");
            enough(width).then_some(())
        });
    }
}

#[test]
fn more_detail_comes_with_the_zoom_and_goes_with_the_view() {
    // A small window needs only the middle file.
    let (_dir, mut lab) = opened(photo(2, 9001, WHOLE), vec2(700., 600.));
    let (fit, _) = shown(&mut lab)[0];
    let needed = fit.width() as usize;
    until(&mut lab, "the view stays blurred", |lab| {
        (shown(lab)[0].1 >= needed).then_some(())
    });
    assert!(shown(&mut lab)[0].1 <= 800);
    let closer = Event::Zoom(2.);
    lab.draw(vec![Event::PointerMoved(fit.center()), closer]);
    until(&mut lab, "the zoom brings no detail", |lab| {
        (shown(lab)[0].1 >= needed * 2).then_some(())
    });
    // The chat gets back what it has had.
    escape(&mut lab);
    let chat = loaded(&mut lab, 1)[0].width() as usize;
    until(&mut lab, "the large texture stays in the chat", |lab| {
        let width = shown(lab)[0].1;
        assert!(width >= chat);
        (width <= chat + 2).then_some(())
    });
}

#[test]
fn the_last_frame_of_the_view_asks_for_nothing() {
    let (_dir, mut lab) = opened(photo(2, 9001, WHOLE), vec2(700., 600.));
    let (fit, _) = shown(&mut lab)[0];
    until(&mut lab, "the view stays blurred", |lab| {
        (shown(lab)[0].1 >= fit.width() as usize).then_some(())
    });
    let files = lab.app.model.loads.answered();
    // The next frame would ask for the largest file, and it is the last one.
    lab.draw(vec![Event::PointerMoved(fit.center()), Event::Zoom(2.)]);
    lab.draw(vec![held(Key::Escape, true, false)]);
    assert!(!lab.app.photo_viewer.is_open());
    lab.draw(vec![held(Key::Escape, false, false)]);
    rest(&mut lab);
    assert_eq!(lab.app.model.loads.answered(), files);
}

#[test]
fn a_break_of_the_connection_leaves_the_photograph_open_and_asks_for_nothing() {
    let (_dir, mut lab) = opened(photo(2, 9001, WHOLE), vec2(700., 600.));
    let needed = shown(&mut lab)[0].0.width() as usize;
    until(&mut lab, "the view stays blurred", |lab| {
        (shown(lab)[0].1 >= needed).then_some(())
    });
    let files = lab.app.model.loads.answered();
    tell(&mut lab, WireEvent::Repairing);
    let at = shown(&mut lab)[0].0.center();
    lab.draw(vec![Event::PointerMoved(at), Event::Zoom(2.)]);
    rest(&mut lab);
    assert!(lab.app.photo_viewer.is_open());
    assert_eq!(lab.app.model.loads.answered(), files);
    assert!(lab.app.model.commands.is_empty());
    // Nobody knows yet whether the message is still the same.
    tell(&mut lab, WireEvent::Auth(tg::Auth::Authorized));
    rest(&mut lab);
    assert!(lab.app.photo_viewer.is_open());
    assert_eq!(lab.app.model.loads.answered(), files);
    // A sign-out is no break.
    tell(&mut lab, WireEvent::Auth(tg::Auth::Login));
    lab.draw(vec![]);
    assert!(!lab.app.photo_viewer.is_open());
}

#[test]
fn a_photograph_which_may_not_be_opened_is_not_fetched_for_a_click() {
    for case in ["timer", "protected", "closed chat", "by hand", "plain"] {
        let mut row = photo(2, 9001, WHOLE);
        match case {
            "timer" => row.extra.expires = Some(i32::MAX),
            "protected" => row.extra.protected = true,
            _ => (),
        }
        let (_dir, mut lab) = lab(vec![row]);
        if case == "closed chat" {
            lab.app.model.closed_sharing.insert(PEER);
        }
        let at = loaded(&mut lab, 1)[0].center();
        // Loaded before the switch was changed.
        lab.app.settings.photos_by_hand = case == "by hand";
        rest(&mut lab);
        assert_eq!(lab.app.model.loads.answered(), 1);
        let may = ["by hand", "plain"].contains(&case);
        assert_eq!(opens(&mut lab, at), may, "{case}");
        rest(&mut lab);
        let files = lab.app.model.loads.answered();
        assert_eq!(files, if may { 2 } else { 1 }, "{case}");
    }
}

#[test]
fn a_small_photograph_stays_at_its_own_size() {
    let (_dir, mut lab) = opened(photo(2, 9001, (160, 120)), WINDOW);
    let (rect, width) = shown(&mut lab)[0];
    assert_eq!(rect.size().round(), vec2(160., 120.));
    assert_eq!(width, 160);
    // Until somebody wants to see it larger.
    let fit = label(&mut lab, "По размеру окна");
    rest(&mut lab);
    click(&mut lab, fit, PointerButton::Primary);
    let (large, _) = shown(&mut lab)[0];
    assert_eq!(large.size().round(), vec2(933., 700.));
    assert_eq!(large.center().round(), rect.center().round());
}

/// Pressed and released.
fn stroke(lab: &mut Lab, key: Key, modifiers: Modifiers) {
    for pressed in [true, false] {
        lab.draw(vec![Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        }]);
    }
}

#[test]
fn the_keys_change_the_photograph_and_not_the_interface() {
    let (_dir, mut lab) = opened(photo(2, 9001, WHOLE), WINDOW);
    lab.ctx.enable_accesskit();
    rest(&mut lab);
    let place = |lab: &mut Lab| shown(lab)[0].0;
    let fit = place(&mut lab);
    for (key, zoom) in [
        (Key::Plus, 1.25),
        (Key::Equals, 1.5625),
        (Key::Minus, 1.25),
        (Key::Num0, 1.),
        (Key::Plus, 1.25),
        (Key::Plus, 1.5625),
    ] {
        stroke(&mut lab, key, Modifiers::COMMAND);
        let width = place(&mut lab).width();
        assert!((width - fit.width() * zoom).abs() < 0.5, "{key:?} {width}");
        assert_eq!(lab.ctx.zoom_factor(), 1., "{key:?}");
    }
    // Nothing has the focus. The view goes to the right, so the photograph
    // goes to the left.
    assert_eq!(focused(&mut lab), None);
    let before = place(&mut lab);
    stroke(&mut lab, Key::ArrowRight, Modifiers::NONE);
    stroke(&mut lab, Key::ArrowDown, Modifiers::NONE);
    let moved = place(&mut lab).min - before.min;
    assert_eq!(moved.round(), vec2(-32., -32.));
    // The same with the focus, which has a name and stays there.
    tab_to(&mut lab, "Фотография");
    for key in [Key::ArrowLeft, Key::ArrowUp] {
        stroke(&mut lab, key, Modifiers::NONE);
    }
    assert_eq!(place(&mut lab).min.round(), before.min.round());
    assert_eq!(focused(&mut lab).as_deref(), Some("Фотография"));
    // Without the photograph they are for the interface again.
    escape(&mut lab);
    stroke(&mut lab, Key::Plus, Modifiers::COMMAND);
    lab.draw(vec![]);
    assert!(lab.ctx.zoom_factor() > 1.);
}

#[test]
fn an_edited_caption_or_a_repeated_message_leaves_it_open() {
    let (_dir, mut lab) = opened(photo(2, 9001, WHOLE), WINDOW);
    let edit = || {
        let mut row = photo(2, 9001, WHOLE);
        (row.text, row.edited) = ("Другая подпись".into(), true);
        row
    };
    for event in [
        WireEvent::Message(edit()),
        WireEvent::RecoveredMessage(edit()),
    ] {
        tell(&mut lab, event);
        for _ in 0..3 {
            assert_eq!(shown(&mut lab).len(), 1);
            assert!(lab.app.photo_viewer.is_open());
        }
    }
}

#[test]
fn it_closes_when_the_photograph_may_no_longer_be_seen() {
    for case in [
        "closed chat",
        "protected",
        "timer",
        "no chat",
        "another photograph",
        "spoiler",
        "another account",
    ] {
        let (_dir, mut lab) = opened(photo(2, 9001, WHOLE), WINDOW);
        let mut row = photo(2, 9001, WHOLE);
        match case {
            "closed chat" => _ = lab.app.model.closed_sharing.insert(PEER),
            "no chat" => _ = lab.app.model.indices.remove(&PEER),
            "another account" => lab.app.model.scope.generation += 1,
            "protected" => row.extra.protected = true,
            "timer" => row.extra.expires = Some(i32::MAX),
            "another photograph" => row = photo(2, 9002, WHOLE),
            _ => covered(&mut row),
        }
        if !["closed chat", "no chat", "another account"].contains(&case) {
            tell(&mut lab, WireEvent::Message(row));
        }
        assert!(shown(&mut lab).is_empty(), "{case}");
        assert!(!lab.app.photo_viewer.is_open(), "{case}");
    }
}

#[test]
fn each_message_has_its_own_spoiler_in_the_large_view_too() {
    let mut rows = vec![photo(2, 9001, (640, 480)), photo(3, 9001, (640, 480))];
    rows.iter_mut().for_each(covered);
    let (_dir, mut lab) = lab(rows);
    let spoilers = |lab: &mut Lab| {
        let out = lab.draw(vec![]);
        let place = |s: &egui::epaint::ClippedShape| match &s.shape {
            Shape::Text(t) if t.galley.text() == "Спойлер" => {
                Some(crate::text_layout_bounds(t).center())
            }
            _ => None,
        };
        out.shapes.iter().filter_map(place).collect::<Vec<_>>()
    };
    rest(&mut lab);
    let places = spoilers(&mut lab);
    assert_eq!(places.len(), 2);
    // The click which uncovers it opens nothing.
    assert!(!opens(&mut lab, places[0]));
    loaded(&mut lab, 1);
    assert!(!opens(&mut lab, places[1]));
    loaded(&mut lab, 2);
    assert!(opens(&mut lab, places[1]));
}

#[test]
fn the_same_photograph_opens_from_each_of_its_messages() {
    let rows = vec![photo(2, 9001, (640, 480)), photo(3, 9001, (640, 480))];
    let (_dir, mut lab) = lab(rows);
    for place in loaded(&mut lab, 2) {
        assert!(opens(&mut lab, place.center()), "{place:?}");
        escape(&mut lab);
    }
}

#[test]
fn a_photograph_whose_better_file_does_not_come_opens() {
    use tg::PictureFailure::{Gone, Later};
    for failure in [Later, Gone] {
        // The narrow chat has the smallest file. A wider one needs more.
        let (_dir, mut lab) = lab(vec![photo(2, 9001, WHOLE)]);
        lab.viewport = vec2(380., 820.);
        loaded(&mut lab, 1);
        let rows = &lab.app.model.timelines[&PEER].rows;
        let row = rows.iter().find(|row| row.id == PHOTO).unwrap();
        let picture = row.extra.picture.clone().unwrap();
        lab.viewport = WINDOW;
        let better = picture.file((430, 323)).unwrap();
        lab.app.model.loads.told(picture.id(), better, Err(failure));
        rest(&mut lab);
        let (place, width) = shown(&mut lab)[0];
        assert!(width < 400, "{width}");
        assert!(opens(&mut lab, place.center()), "{failure:?}");
    }
}

#[test]
fn a_wider_window_leaves_the_photograph_of_each_pane_open() {
    for right in [false, true] {
        let (_dir, mut lab) = lab(vec![photo(2, 9001, WHOLE)]);
        let panes = if right { [2, 1] } else { [1, 2] };
        lab.app.model.primary = Some(PeerId(panes[0]));
        lab.app.model.secondary = Some(PeerId(panes[1]));
        let at = loaded(&mut lab, 1)[0].center();
        assert!(opens(&mut lab, at));
        lab.viewport.x += 60.;
        for _ in 0..3 {
            lab.draw(vec![]);
        }
        assert!(lab.app.photo_viewer.is_open(), "{right}");
    }
}

#[test]
fn quick_clicks_leave_the_photograph_open() {
    // In the first window the next clicks fall beside the photograph, in the
    // second one beside the whole view.
    for (view, at) in [
        (vec2(1920., 1080.), vec2(0.5, 0.5)),
        (WINDOW, vec2(0.98, 0.5)),
    ] {
        let mut row = photo(2, 9001, (960, 1280));
        row.outgoing = true;
        let (_dir, mut lab) = lab(vec![row]);
        lab.viewport = view;
        let chat = loaded(&mut lab, 1)[0];
        let at = chat.min + chat.size() * at;
        rest(&mut lab);
        lab.draw(vec![Event::PointerMoved(at)]);
        for _ in 0..4 {
            lab.draw(vec![button(at, true)]);
            lab.draw(vec![button(at, false)]);
            for _ in 0..4 {
                lab.draw(vec![]);
            }
            assert!(lab.app.photo_viewer.is_open(), "{view:?}");
        }
        assert!(!shown(&mut lab)[0].0.contains(at));
        // Later a single click there closes it.
        rest(&mut lab);
        click(&mut lab, at, PointerButton::Primary);
        assert!(!lab.app.photo_viewer.is_open(), "{view:?}");
    }
}

#[test]
fn the_pointer_says_that_a_photograph_opens() {
    for opens in [true, false] {
        let mut row = photo(2, 9001, WHOLE);
        row.text = "Подпись".into();
        row.extra.protected = !opens;
        let (_dir, mut lab) = lab(vec![row]);
        let chat = loaded(&mut lab, 1)[0];
        let mut over = |at| {
            lab.draw(vec![Event::PointerMoved(at)]);
            lab.draw(vec![]).platform_output.cursor_icon
        };
        let hand = over(chat.center()) == CursorIcon::PointingHand;
        assert_eq!(hand, opens);
        // Its caption does not open it.
        let caption = chat.center_bottom() + vec2(0., 15.);
        assert_eq!(over(caption), CursorIcon::Default);
    }
}

#[test]
fn a_held_key_closes_it_and_does_nothing_else() {
    for key in [Key::Escape, Key::Enter, Key::Space] {
        let (_dir, mut lab) = opened(photo(2, 9001, WHOLE), WINDOW);
        lab.ctx.enable_accesskit();
        if key != Key::Escape {
            tab_to(&mut lab, "Закрыть");
        }
        lab.draw(vec![held(key, true, false)]);
        for n in 0..40 {
            let repeats = vec![held(key, true, true)];
            let out = lab.draw(if n % 2 == 0 { repeats } else { vec![] });
            // The chat is back at once.
            assert!(words(&out) > 5, "{key:?} {n}");
            assert!(!lab.app.photo_viewer.is_open(), "{key:?} {n}");
        }
        assert_eq!(shown(&mut lab).len(), 1);
        lab.draw(vec![held(key, false, false)]);
        for _ in 0..3 {
            lab.draw(vec![]);
        }
        let row = focused(&mut lab).unwrap_or_default();
        assert!(row.starts_with("Открыть фотографию."), "{key:?} {row}");
        untouched(&lab);
    }
}

#[test]
fn whatever_is_clicked_next_keeps_the_focus() {
    let (_dir, mut lab) = opened(photo(2, 9001, WHOLE), WINDOW);
    lab.ctx.enable_accesskit();
    lab.draw(vec![held(Key::Escape, true, false)]);
    let field = label(&mut lab, DRAFT);
    lab.draw(vec![Event::PointerMoved(field), button(field, true)]);
    lab.draw(vec![button(field, false), held(Key::Escape, false, false)]);
    for _ in 0..5 {
        lab.draw(vec![]);
    }
    let row = focused(&mut lab).unwrap_or_default();
    assert!(!row.starts_with("Открыть фотографию."), "{row}");
    assert!(lab.ctx.memory(|m| m.focused().is_some()));
}

#[test]
fn only_the_open_photograph_stays_in_the_memory() {
    let mut rows: Vec<_> = (2..5)
        .map(|id| photo(id, 9000 + i64::from(id), (640, 200)))
        .collect();
    rows.push(photo(5, 9005, (640, 480)));
    let (_dir, mut lab) = lab(rows);
    let places = loaded(&mut lab, 4);
    assert!(opens(&mut lab, places[3].center()));
    for _ in 0..8 {
        lab.app.model.loads.ahead += Duration::from_secs(10);
        assert_eq!(shown(&mut lab).len(), 1);
    }
    let manager = lab.ctx.tex_manager();
    let manager = manager.read();
    let photos = manager.allocated().filter(|(_, meta)| meta.name == "photo");
    assert_eq!(photos.count(), 1);
}

#[test]
fn a_quiet_large_view_asks_for_no_frames() {
    let (_dir, mut lab) = opened(photo(2, 9001, WHOLE), WINDOW);
    until(&mut lab, "no more detail comes", |lab| {
        (shown(lab)[0].1 >= 800).then_some(())
    });
    rest(&mut lab);
    let soonest = std::sync::Arc::new(std::sync::Mutex::new(Duration::MAX));
    let seen = soonest.clone();
    lab.ctx.set_repaint_observer(move |request| {
        let mut soonest = seen.lock().unwrap();
        *soonest = (*soonest).min(request.delay);
    });
    rest(&mut lab);
    // Before its texture would be given back.
    let soonest = *soonest.lock().unwrap();
    let expected = Duration::from_secs(5)..=Duration::from_secs(35);
    assert!(expected.contains(&soonest), "{soonest:?}");
}

#[test]
fn the_streamer_mode_closes_it_and_drops_its_texture() {
    let (_dir, mut lab) = opened(photo(2, 9001, WHOLE), WINDOW);
    lab.app.settings.theme.streamer = (u32::from(Streamer::default()) | 1 | (1 << 2)).into();
    rest(&mut lab);
    assert!(!lab.app.photo_viewer.is_open() && shown(&mut lab).is_empty());
    let manager = lab.ctx.tex_manager();
    let manager = manager.read();
    let left = manager.allocated().any(|(_, meta)| meta.name == "photo");
    assert!(!left);
}

/// While one photograph is open, the others of its chat are not drawn.
#[test]
fn a_message_which_comes_again_keeps_its_loaded_photograph() {
    for page in [false, true] {
        let rows = vec![photo(2, 9001, (640, 480)), photo(3, 9002, (640, 480))];
        let (_dir, mut lab) = lab(rows);
        let places = loaded(&mut lab, 2);
        assert!(opens(&mut lab, places[1].center()));
        rest(&mut lab);
        let mut row = photo(2, 9001, (640, 480));
        (row.text, row.edited) = ("Подпись".into(), true);
        if page {
            let m = &mut lab.app.model;
            m.timelines.get_mut(&PEER).unwrap().end = false;
            m.request_history(PEER);
            // The stand itself would answer with other rows.
            let asked = m.commands.drain(..).find_map(|command| match command {
                Command::History { request, .. } => Some(request),
                _ => None,
            });
            let event = WireEvent::History {
                peer: PEER,
                request: asked.unwrap(),
                head: None,
                next: None,
                messages: vec![row],
            };
            tell(&mut lab, event);
        } else {
            tell(&mut lab, WireEvent::Message(row));
        }
        rest(&mut lab);
        assert!(lab.app.photo_viewer.is_open());
        escape(&mut lab);
        // At once, without another look at it.
        assert_eq!(shown(&mut lab).len(), 2, "{page}");
    }
}
