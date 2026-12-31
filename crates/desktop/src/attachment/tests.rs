// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::{chats, profile::Settings};
use egui::{Context, Event, Modifiers, PointerButton, Pos2};
use image::{ExtendedColorType, ImageEncoder};
use oblique_telegram::{AccountId, MessageId, PeerId};

const PEER: PeerId = PeerId(1);

fn model() -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 1,
    });
    crate::model::fixture::load(&mut m, 2, 4);
    fixture::install(&mut m, PEER);
    m.dialogs[0].read_inbox_max_id = MessageId(4);
    m.timelines.get_mut(&PEER).unwrap().passive = true;
    m
}

/// Small enough for the buttons of the preview to cover the message.
fn frame(ctx: &Context, m: &mut Model, events: Vec<Event>) -> egui::FullOutput {
    let mut settings = Settings::default();
    let raw = egui::RawInput {
        focused: true,
        events,
        screen_rect: Some(egui::Rect::from_min_size(
            Pos2::ZERO,
            egui::vec2(420., 480.),
        )),
        ..Default::default()
    };
    ctx.run_ui(raw, |ui| {
        let p = settings.theme.palette(false);
        p.apply(ui);
        chats::render(ui, m, &mut settings, p, &mut Default::default());
    })
}

fn label(frame: &egui::FullOutput, value: &str) -> Option<Pos2> {
    frame.shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.text().contains(value) => {
            let rect = crate::text_layout_bounds(t).intersect(s.clip_rect);
            rect.is_positive().then(|| rect.center())
        }
        _ => None,
    })
}

fn click(ctx: &Context, m: &mut Model, name: &str) {
    for _ in 0..3 {
        frame(ctx, m, vec![]).drop_without_applying_deltas();
    }
    let output = frame(ctx, m, vec![]);
    let pos = label(&output, name).unwrap_or_else(|| panic!("missing {name}"));
    output.drop_without_applying_deltas();
    for pressed in [true, false] {
        frame(
            ctx,
            m,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                },
            ],
        )
        .drop_without_applying_deltas();
    }
}

#[test]
fn explicit_click_shows_a_bounded_preview_then_revokes_the_ticket() {
    let ctx = Context::default();
    let mut m = model();
    for _ in 0..3 {
        frame(&ctx, &mut m, vec![]).drop_without_applying_deltas();
    }
    assert!(m.commands.is_empty() && m.save_document.is_none());
    click(&ctx, &mut m, "Пейзаж.png");
    let Some(Command::Download {
        ref document,
        ref ticket,
        ..
    }) = m.commands.pop()
    else {
        panic!("no download")
    };
    assert!(m.commands.is_empty() && ticket.strong_count() == 1);
    fixture::deliver(&mut m, document, ticket);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let output = frame(&ctx, &mut m, vec![]);
        let ready = label(&output, "320 × 180").is_some();
        output.drop_without_applying_deltas();
        if ready {
            break;
        }
        assert!(Instant::now() < deadline && m.save_document.is_some());
        std::thread::sleep(Duration::from_millis(5));
    }
    let texture = match &m.save_document.as_ref().unwrap().stage {
        Stage::Image(preview::Preview::Ready { texture, .. }) => texture.id(),
        _ => panic!("missing texture"),
    };
    let bounds = |m: &mut Model, events| {
        let output = frame(&ctx, m, events);
        let bounds = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Mesh(mesh) if mesh.texture_id == texture => {
                    Some((mesh.calc_bounds(), s.clip_rect))
                }
                _ => None,
            })
            .expect("same texture");
        output.drop_without_applying_deltas();
        bounds
    };
    let (initial, _) = bounds(&mut m, vec![]);
    click(&ctx, &mut m, "+");
    let (zoomed, clip) = bounds(&mut m, vec![]);
    assert_eq!(zoomed.size(), egui::vec2(480., 270.));
    let center = zoomed.center();
    let press = |pos, pressed| Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::NONE,
    };
    bounds(
        &mut m,
        vec![Event::PointerMoved(center), press(center, true)],
    );
    let pos = center + egui::vec2(120., 70.);
    let (panned, _) = bounds(&mut m, vec![Event::PointerMoved(pos)]);
    bounds(&mut m, vec![press(pos, false)]);
    assert!(panned.center().x > center.x && panned.center().y > center.y);
    assert!(panned.contains_rect(clip));
    click(&ctx, &mut m, "Вписать");
    assert_eq!(bounds(&mut m, vec![]).0, initial);
    settle(&mut m);
    click(&ctx, &mut m, "Закрыть");
    assert!(m.save_document.is_none() && ticket.strong_count() == 0 && m.commands.is_empty());
}

#[test]
fn cancelled_stale_and_replaced_image_requests_cannot_reopen() {
    for change in 0..5 {
        let ctx = Context::default();
        let mut m = model();
        click(&ctx, &mut m, "Пейзаж.png");
        let Some(Command::Download {
            ref document,
            ref ticket,
            ..
        }) = m.commands.pop()
        else {
            panic!()
        };
        settle(&mut m);
        match change {
            0 => click(&ctx, &mut m, "Отмена"),
            1 => m.scope.generation += 1,
            2 => m.auth = Auth::Offline,
            3 => fixture::install(&mut m, PEER),
            _ => m.ingest(
                m.scope,
                oblique_telegram::Event::Deleted {
                    peer: Some(PEER),
                    ids: vec![MessageId(4)],
                },
            ),
        }
        revoke_if_stale(&mut m);
        assert!(ticket.strong_count() == 0 && m.save_document.is_none());
        received(
            &mut m,
            document.clone(),
            ticket.clone(),
            Zeroizing::new(fixture::PNG.clone()),
        );
        assert!(m.save_document.is_none() && m.commands.is_empty());
    }
}

#[test]
fn jpeg_png_dimensions_and_decoding_must_match_the_selected_file() {
    use DocumentKind::*;
    let png = &fixture::PNG;
    let mut jpeg = vec![];
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
        .write_image(&[97; 18], 3, 2, ExtendedColorType::Rgb8)
        .unwrap();
    let mut wide = vec![];
    image::codecs::png::PngEncoder::new(&mut wide)
        .write_image(&[0; 2049], 2049, 1, ExtendedColorType::L8)
        .unwrap();
    assert_eq!(
        preview::decode(Jpeg, Some((3, 2)), &jpeg)
            .unwrap()
            .resolution(),
        [3, 2]
    );
    assert_eq!(
        preview::decode(Png, None, png).unwrap().resolution(),
        [320, 180]
    );
    assert!(preview::decode(Png, None, &wide).is_none());
    assert!(preview::decode(Png, Some((2, 2)), png).is_none());
    assert!(preview::decode(Jpeg, Some((2, 3)), &jpeg).is_none());
    assert!(preview::decode(Jpeg, None, png).is_none());
    assert!(preview::decode(Png, None, &jpeg).is_none());
    assert!(preview::decode(Text, None, png).is_none());
    assert!(preview::decode(Png, None, &png[..32]).is_none());
    assert!(preview::decode(Jpeg, None, &[0; 256 * 1024 + 1]).is_none());
}

fn press(ctx: &Context, m: &mut Model, pos: Pos2) {
    for pressed in [true, false] {
        let button = Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        frame(ctx, m, vec![Event::PointerMoved(pos), button]).drop_without_applying_deltas();
    }
}

fn shows(ctx: &Context, m: &mut Model, text: &str) -> bool {
    let output = frame(ctx, m, vec![]);
    let found = label(&output, text).is_some();
    output.drop_without_applying_deltas();
    found
}

/// Longer than a double-click takes.
fn settle(m: &mut Model) {
    let opened = &mut m.save_document.as_mut().unwrap().opened;
    *opened = opened.checked_sub(Duration::from_secs(1)).unwrap();
}

fn asked(m: &mut Model) -> (u64, Document, Weak<()>) {
    match m.commands.pop() {
        Some(Command::Download {
            request,
            ref document,
            ref ticket,
        }) => (request, document.clone(), ticket.clone()),
        _ => panic!("no download"),
    }
}

fn refused(m: &mut Model, request: u64, error: Failure) {
    let event = oblique_telegram::Event::DownloadFailed { request, error };
    m.ingest(m.scope, event);
}

#[test]
fn the_second_click_of_a_double_click_keeps_the_preview_open() {
    let ctx = Context::default();
    let mut m = model();
    for _ in 0..3 {
        frame(&ctx, &mut m, vec![]).drop_without_applying_deltas();
    }
    let output = frame(&ctx, &mut m, vec![]);
    let row = label(&output, "Пейзаж.png").unwrap();
    output.drop_without_applying_deltas();
    press(&ctx, &mut m, row);
    let (_, _, ticket) = asked(&mut m);
    press(&ctx, &mut m, row);
    assert!(m.save_document.is_some() && ticket.strong_count() == 1);
    // Later the same click closes it, and Escape always does.
    let corner = egui::pos2(3., 3.);
    press(&ctx, &mut m, corner);
    assert!(m.save_document.is_some());
    settle(&mut m);
    press(&ctx, &mut m, corner);
    assert!(m.save_document.is_none() && ticket.strong_count() == 0);
    let key = |key| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    // Neither does the keyboard have to wait.
    use egui::Key::{Enter, Escape, Tab};
    for keys in [&[Escape][..], &[Tab, Enter]] {
        click(&ctx, &mut m, "Пейзаж.png");
        assert!(m.save_document.is_some());
        for &pressed in keys {
            frame(&ctx, &mut m, vec![]).drop_without_applying_deltas();
            frame(&ctx, &mut m, vec![key(pressed)]).drop_without_applying_deltas();
        }
        assert!(m.save_document.is_none(), "{keys:?}");
        m.commands.clear();
        frame(&ctx, &mut m, vec![]).drop_without_applying_deltas();
    }
}

#[test]
fn only_the_refusal_of_the_open_picture_reaches_it_and_offers_a_retry() {
    let ctx = Context::default();
    let mut m = model();
    click(&ctx, &mut m, "Пейзаж.png");
    let (first, _, old) = asked(&mut m);
    // Nor does a second click on a button that has just appeared under it.
    click(&ctx, &mut m, "Отмена");
    assert!(m.save_document.is_some());
    settle(&mut m);
    click(&ctx, &mut m, "Отмена");
    assert!(m.save_document.is_none());
    click(&ctx, &mut m, "Пейзаж.png");
    let (second, _, slow) = asked(&mut m);
    assert!(first != second && old.strong_count() == 0);
    refused(&mut m, first, Failure::Stale);
    assert!(m.notice.is_none() && shows(&ctx, &mut m, "Проверяем изображение"));

    refused(&mut m, second, Failure::Slow);
    settle(&mut m);
    assert!(m.notice.is_none() && shows(&ctx, &mut m, "слишком медленно"));
    assert!(!shows(&ctx, &mut m, "PNG и JPEG"));
    click(&ctx, &mut m, "Повторить");
    let (third, document, ticket) = asked(&mut m);
    // The new button takes the place of the pressed one.
    click(&ctx, &mut m, "Отмена");
    assert!(m.save_document.is_some());
    assert!(third > second && ticket.strong_count() == 1);
    // Whatever is left of the slow request must not arrive any more.
    assert_eq!(slow.strong_count(), 0);
    refused(&mut m, second, Failure::Slow);
    fixture::deliver(&mut m, &document, &ticket);
    let stage = &m.save_document.as_ref().unwrap().stage;
    assert!(matches!(
        stage,
        Stage::Image(preview::Preview::Decoding(..))
    ));
    // The bytes are here, so nothing about the request matters any more.
    refused(&mut m, third, Failure::Slow);
    let stage = &m.save_document.as_ref().unwrap().stage;
    assert!(matches!(
        stage,
        Stage::Image(preview::Preview::Decoding(..))
    ));
}

#[test]
fn a_refused_picture_has_no_retry_and_a_silent_server_is_given_up() {
    let ctx = Context::default();
    let mut m = model();
    click(&ctx, &mut m, "Пейзаж.png");
    let (request, ..) = asked(&mut m);
    refused(&mut m, request, Failure::Denied);
    assert!(shows(&ctx, &mut m, "не разрешают"));
    assert!(!shows(&ctx, &mut m, "Повторить"));
    settle(&mut m);
    click(&ctx, &mut m, "Закрыть");

    click(&ctx, &mut m, "Пейзаж.png");
    let (request, document, ticket) = asked(&mut m);
    let past = Instant::now().checked_sub(PATIENCE).unwrap();
    m.save_document.as_mut().unwrap().stage = Stage::Image(preview::Preview::Downloading(past));
    assert!(shows(&ctx, &mut m, "слишком медленно"));
    assert_eq!(ticket.strong_count(), 0);
    refused(&mut m, request, Failure::Stale);
    received(
        &mut m,
        document,
        ticket,
        Zeroizing::new(fixture::PNG.clone()),
    );
    assert!(shows(&ctx, &mut m, "слишком медленно"));
    click(&ctx, &mut m, "Повторить");
    assert!(asked(&mut m).0 > request);
}

/// The dialog has answered with this path.
fn chosen(ctx: &Context, m: &mut Model, path: PathBuf) {
    let row = m.timelines[&PEER]
        .rows
        .iter()
        .find(|r| r.document.is_some());
    let document = row.unwrap().document.clone().unwrap();
    let picker = Picker::new(ctx, async { Some(path) });
    m.save_document = Some(Save::new(m, document, Stage::Choosing(picker)));
}

fn until(ctx: &Context, m: &mut Model, done: impl Fn(&Model) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(m) {
        assert!(Instant::now() < deadline);
        frame(ctx, m, vec![]).drop_without_applying_deltas();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn folder() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let root = dir.path().canonicalize().unwrap();
    #[cfg(not(unix))]
    let root = dir.path().to_path_buf();
    (dir, root)
}

#[test]
fn an_unsuitable_destination_is_refused_before_the_download() {
    let (_dir, root) = folder();
    let ctx = Context::default();
    let mut m = model();
    std::fs::write(root.join("Есть.txt"), "x").unwrap();
    for (name, reason) in [
        ("Отчёт (1).txt", "простое имя"),
        ("нет/Отчёт.txt", "Папка не найдена"),
        ("Есть.txt", "уже есть"),
    ] {
        m.notice = None;
        chosen(&ctx, &mut m, root.join(name));
        until(&ctx, &mut m, |m| m.save_document.is_none());
        let notice = m.notice.clone().unwrap();
        assert!(m.error && notice.contains(reason), "{notice}");
        assert!(m.commands.is_empty());
    }
}

#[test]
fn a_text_file_is_saved_and_a_refusal_ends_only_this_save() {
    let (_dir, root) = folder();
    let path = root.join("Отчёт.txt");
    let ctx = Context::default();
    let refusals = [Failure::Slow, Failure::Timeout, Failure::Denied].map(Some);
    for refusal in refusals.into_iter().chain([None]) {
        let mut m = model();
        chosen(&ctx, &mut m, path.clone());
        until(&ctx, &mut m, |m| !m.commands.is_empty());
        assert!(!path.exists());
        let (request, document, ticket) = asked(&mut m);
        refused(&mut m, request - 1, Failure::Stale);
        assert!(m.notice.is_none() && m.save_document.is_some());
        if let Some(error) = refusal {
            refused(&mut m, request, error);
            assert!(m.error && m.save_document.is_none() && ticket.strong_count() == 0);
            let notice = m.notice.unwrap();
            assert!(notice.starts_with(UNSAVED));
            // The general text for a timeout warns about a change.
            assert!(!notice.contains("Проверьте результат"), "{notice}");
            continue;
        }
        received(&mut m, document, ticket, Zeroizing::new(b"text".to_vec()));
        until(&ctx, &mut m, |m| m.save_document.is_none());
        assert!(!m.error && m.notice.as_deref() == Some("Текстовый файл сохранён."));
        assert_eq!(std::fs::read(&path).unwrap(), b"text");
    }
}

#[test]
fn a_save_dropped_by_another_chat_says_so() {
    let ctx = Context::default();
    let started = Instant::now();
    type Make = fn(&Context, Instant) -> Stage;
    let stages: [(Make, Option<&str>); 5] = [
        (
            |ctx, _| Stage::Choosing(Picker::new(ctx, std::future::pending())),
            Some("не сохранён"),
        ),
        (
            |_, _| Stage::Checking(mpsc::sync_channel(1).1, PathBuf::new()),
            Some("не сохранён"),
        ),
        (
            |_, started| Stage::Downloading {
                path: PathBuf::new(),
                started,
            },
            Some("не сохранён"),
        ),
        (
            |_, _| Stage::Saving(mpsc::sync_channel(1).1),
            Some("Проверьте, появился ли файл"),
        ),
        (
            |_, started| Stage::Image(preview::Preview::Downloading(started)),
            None,
        ),
    ];
    for (stage, expected) in stages {
        let of = |m: &mut Model| {
            chosen(&ctx, m, PathBuf::new());
            m.save_document.as_mut().unwrap().stage = stage(&ctx, started);
        };
        let transfer = matches!(stage(&ctx, started), Stage::Downloading { .. })
            || expected.is_some_and(|text| text.contains("Проверьте"));
        type End = fn(&mut Model);
        let ends: [(End, bool, bool); 7] = [
            (|m| m.primary = Some(PeerId(2)), true, false),
            // The folder of an open transfer is known already.
            (cancel_picker, !transfer, transfer),
            (|m| m.fail("Сбой."), true, false),
            // The reason of the lost connection comes right after it.
            (
                |m| {
                    m.ingest(m.scope, oblique_telegram::Event::Auth(Auth::Offline));
                    m.network_error(Failure::Offline);
                },
                true,
                false,
            ),
            // The lock, a sign-out and another account say nothing.
            (|m| m.auth = Auth::Offline, false, false),
            (
                |m| m.ingest(m.scope, oblique_telegram::Event::Auth(Auth::Login)),
                false,
                false,
            ),
            (|m| m.scope.generation += 1, false, false),
        ];
        for (n, (end, told, open)) in ends.into_iter().enumerate() {
            let mut m = model();
            of(&mut m);
            end(&mut m);
            revoke_if_stale(&mut m);
            assert_eq!(m.save_document.is_some(), open, "{n} {expected:?}");
            let notice = m.notice.clone().unwrap_or_default().to_lowercase();
            let said = expected.filter(|_| told);
            assert_eq!(notice.contains("файл"), said.is_some(), "{n} {notice}");
            assert!(said.is_none_or(|text| m.error && notice.contains(&text.to_lowercase())));
        }
    }
    // It stays until the user reads it or tries again.
    let mut m = model();
    chosen(&ctx, &mut m, PathBuf::new());
    m.ingest(m.scope, oblique_telegram::Event::Auth(Auth::Offline));
    m.network_error(Failure::Offline);
    m.ingest(m.scope, oblique_telegram::Event::Auth(Auth::Authorized));
    m.say("Готово.");
    let notice = m.notice.clone().unwrap();
    assert!(m.error && notice.starts_with("Готово.") && notice.contains(DROPPED));
    let (_dir, root) = folder();
    let mut m = model();
    m.notice = Some(notice);
    chosen(&ctx, &mut m, root.join("a.txt"));
    until(&ctx, &mut m, |m| !m.commands.is_empty());
    assert_eq!(m.notice.as_deref(), Some("Готово."));
}

/// The session ends before its last answer, which carries the reason.
#[test]
fn a_download_that_ends_the_session_still_names_the_reason() {
    let ctx = Context::default();
    for error in [
        Failure::ConflictingSession,
        Failure::Revoked,
        Failure::Protocol,
        Failure::Timeout,
    ] {
        let mut m = model();
        click(&ctx, &mut m, "Пейзаж.png");
        let (request, ..) = asked(&mut m);
        m.ingest(m.scope, oblique_telegram::Event::Auth(Auth::Offline));
        assert!(m.save_document.is_none());
        refused(&mut m, request, error);
        assert!(m.error);
        assert_eq!(m.notice, Some(crate::errors::network(error).into()));
    }
}

/// Nothing was downloaded yet, so there is no file to look for.
#[test]
fn a_check_that_breaks_off_does_not_send_the_user_to_look_for_the_file() {
    let ctx = Context::default();
    let mut m = model();
    chosen(&ctx, &mut m, PathBuf::new());
    let gone = mpsc::sync_channel(1).1;
    m.save_document.as_mut().unwrap().stage = Stage::Checking(gone, PathBuf::new());
    until(&ctx, &mut m, |m| m.save_document.is_none());
    let notice = m.notice.unwrap();
    assert!(!notice.contains("появился"), "{notice}");
}

#[test]
fn refusals_speak_of_this_file_and_not_of_an_import() {
    use oblique_migration::Error::*;
    let all = [
        UnsupportedSource,
        UnsupportedSchema,
        UnsafePath,
        Missing,
        Permission,
        Busy,
        TooLarge,
        Malformed,
        InvalidSetting,
        NoSettings,
        ExportExists,
        JournalDestination,
        Checksum,
        SourceChanged,
        InvalidRoster,
        ProfileConflict,
        NoSpace,
        Cancelled,
        CorruptJournal,
        StorageLimit,
        CheckAfterRestart,
        Io,
    ];
    for error in all {
        let text = saving(error).to_lowercase();
        for foreign in ["tdata", "пресет", "импорт", "перенос", "исходн", "настро"]
        {
            assert!(!text.contains(foreign), "{text}");
        }
        assert!(text.contains("сохран"), "{text}");
    }
    assert!(saving(Permission).contains("Документы"));
}

/// A camera writes this mark for a picture taken with the phone upright.
fn turned(jpeg: &[u8], orientation: u8) -> Vec<u8> {
    let mut exif = b"Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
    exif.extend_from_slice(&[orientation, 0, 0, 0, 0, 0, 0, 0]);
    let mut out = jpeg[..2].to_vec();
    out.extend_from_slice(&[0xff, 0xe1]);
    out.extend_from_slice(&(exif.len() as u16 + 2).to_be_bytes());
    out.extend_from_slice(&exif);
    out.extend_from_slice(&jpeg[2..]);
    out
}

#[test]
fn a_turned_photo_is_shown_upright_with_either_declared_size() {
    // The left half is black, the right half is white.
    let mut rgb = vec![];
    for _ in 0..16 {
        rgb.extend_from_slice(&[0; 48]);
        rgb.extend_from_slice(&[255; 48]);
    }
    let mut jpeg = vec![];
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
        .write_image(&rgb, 32, 16, ExtendedColorType::Rgb8)
        .unwrap();
    let open = |orientation, declared| {
        preview::decode(DocumentKind::Jpeg, declared, &turned(&jpeg, orientation))
    };
    for declared in [None, Some((32, 16)), Some((16, 32))] {
        let image = open(6, declared).unwrap();
        assert_eq!(image.resolution(), [16, 32]);
        // A quarter turn clockwise brings the left side to the top.
        assert!(image[(8, 2)].r() < 40 && image[(8, 29)].r() > 215);
    }
    let image = open(3, Some((32, 16))).unwrap();
    assert!(image.resolution() == [32, 16] && image[(2, 8)].r() > 215);
    assert!(open(3, Some((16, 32))).is_none() && open(1, Some((16, 32))).is_none());
    assert!(open(6, Some((32, 32))).is_none());
}

#[test]
fn an_enlarged_picture_moves_with_the_arrow_keys() {
    let ctx = Context::default();
    let mut m = model();
    click(&ctx, &mut m, "Пейзаж.png");
    let (_, document, ticket) = asked(&mut m);
    fixture::deliver(&mut m, &document, &ticket);
    until(&ctx, &mut m, |m| {
        let stage = &m.save_document.as_ref().unwrap().stage;
        matches!(stage, Stage::Image(preview::Preview::Ready { .. }))
    });
    let key = |key| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let offset = |m: &Model| match &m.save_document.as_ref().unwrap().stage {
        Stage::Image(preview::Preview::Ready { view, .. }) => view.offset(),
        _ => panic!("no picture"),
    };
    let send = |m: &mut Model, k| {
        frame(&ctx, m, vec![key(k)]).drop_without_applying_deltas();
        frame(&ctx, m, vec![]).drop_without_applying_deltas();
    };
    click(&ctx, &mut m, "+");
    // Tab reaches the picture, the only tall thing there.
    let mut tabs = 0;
    let picture = loop {
        send(&mut m, egui::Key::Tab);
        let focused = ctx.memory(|memory| memory.focused());
        if let Some(id) = focused
            && ctx.read_response(id).unwrap().rect.height() > 100.
        {
            break id;
        }
        tabs += 1;
        assert!(tabs < 20, "the picture has no focus");
    };
    use egui::Key::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp};
    for (k, x, y) in [
        (ArrowRight, -40., 0.),
        (ArrowLeft, 0., 0.),
        (ArrowLeft, 40., 0.),
        (ArrowDown, 40., -40.),
        (ArrowUp, 40., 0.),
    ] {
        send(&mut m, k);
        assert_eq!(offset(&m), egui::vec2(x, y), "{k:?}");
        assert_eq!(ctx.memory(|memory| memory.focused()), Some(picture));
    }
    send(&mut m, egui::Key::Tab);
    assert_ne!(ctx.memory(|memory| memory.focused()), Some(picture));
}
