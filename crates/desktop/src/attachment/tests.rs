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
        }) = m.commands.pop()
        else {
            panic!()
        };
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
