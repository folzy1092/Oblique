use super::*;
use egui::{Context, Event, FullOutput, PointerButton, RawInput, Shape, epaint::Primitive, pos2};

fn frame(ctx: &Context, events: Vec<Event>, draw: impl FnMut(&mut Ui)) -> FullOutput {
    let mut output = ctx.run_ui(
        RawInput {
            events,
            ..Default::default()
        },
        draw,
    );
    // Headless test driver owns no texture backend.
    output.textures_delta.clear();
    output
}

#[test]
fn opt_in_refresh_revocation_and_disable() {
    let mut arrows = Arrows::default();
    assert!(!arrows.refresh(SAMPLE).unwrap());
    assert!(!arrows.matches(Peer::User(MAX_ID)));

    arrows.enable(true);
    assert!(arrows.refresh(SAMPLE).unwrap());
    assert!(!arrows.refresh(SAMPLE).unwrap());
    assert!(arrows.matches(Peer::User(MAX_ID)));
    assert!(arrows.matches(Peer::Channel(MAX_ID - 1)));
    assert!(!arrows.matches(Peer::Channel(MAX_ID)));
    assert!(!arrows.matches(Peer::User(MAX_ID - 1)));

    let malformed = br#"{"supporters":[281474976710654],"supporterChannels":[false]}"#;
    assert!(arrows.refresh(malformed).is_err());
    assert!(arrows.matches(Peer::User(MAX_ID)));
    assert!(!arrows.matches(Peer::User(MAX_ID - 1)));
    let empty = br#"{"supporters":[],"supporterChannels":[]}"#;
    assert!(arrows.refresh(empty).unwrap());
    assert!(!arrows.matches(Peer::User(MAX_ID)));
    assert!(!arrows.matches(Peer::Channel(MAX_ID - 1)));
    assert!(arrows.refresh(SAMPLE).unwrap());
    arrows.enable(false);
    assert!(arrows.snapshot.is_none());
    assert!(!arrows.refresh(SAMPLE).unwrap());
    arrows.enable(true);
    assert!(!arrows.matches(Peer::User(MAX_ID)));
}

#[test]
fn occupied_or_invalid_slot_and_nonmatch_consume_no_space() {
    let mut arrows = Arrows::default();
    arrows.enable(true);
    arrows.refresh(SAMPLE).unwrap();
    let out = frame(&Context::default(), vec![], |ui| {
        let before = ui.cursor();
        for side in [None, Some(0.0), Some(100.0), Some(f32::NAN)] {
            arrows.secondary(ui, Peer::User(MAX_ID), side, Color32::RED);
        }
        arrows.secondary(ui, Peer::Channel(MAX_ID), Some(20.), Color32::RED);
        assert_eq!(ui.cursor(), before);
        ui.set_max_width(11.);
        let before = ui.cursor();
        arrows.secondary(ui, Peer::User(MAX_ID), Some(20.), Color32::RED);
        assert_eq!(ui.cursor(), before);
    });
    assert_eq!(arrow_segments(&out, Color32::RED), 0);
}

fn arrow_segments(out: &FullOutput, color: Color32) -> usize {
    out.shapes
        .iter()
        .filter(|s| matches!(&s.shape, Shape::LineSegment {stroke, ..} if stroke.color == color))
        .count()
}

#[test]
fn eight_sizes_and_colors_are_clipped_and_tessellate_at_multiple_scales() {
    let ctx = Context::default();
    for side in [12., 24., 48., 96.] {
        let rect = Rect::from_min_size(pos2(24., 24.), Vec2::splat(side));
        for color in [
            Color32::from_rgb(30, 90, 160),
            Color32::from_rgb(150, 210, 255),
        ] {
            let out = frame(&ctx, vec![], |ui| paint(ui, rect, color));
            assert_eq!(arrow_segments(&out, color), 3);
            let shapes: Vec<_> = out
                .shapes
                .into_iter()
                .filter(|s| s.clip_rect == rect)
                .collect();
            assert_eq!(shapes.len(), 7);
            for scale in [1., 1.25, 2.] {
                let primitives = ctx.tessellate(shapes.clone(), scale);
                assert!(!primitives.is_empty());
                for primitive in primitives {
                    assert_eq!(primitive.clip_rect, rect);
                    let Primitive::Mesh(mesh) = primitive.primitive else {
                        panic!("non-native arrow")
                    };
                    assert!(mesh.is_valid() && !mesh.indices.is_empty());
                    assert!(mesh.vertices.iter().any(|v| v.color == color));
                    assert!(mesh.vertices.iter().all(|v| v.pos.is_finite()));
                }
            }
        }
    }
}

#[test]
fn lab_pointer_toggle_is_explicit_temporary_and_clears_immediately() {
    let ctx = Context::default();
    let color = Color32::from_rgb(173, 29, 37);
    let draw = |events| frame(&ctx, events, |ui| preview(ui, color));
    let initial = draw(vec![]);
    assert_eq!(arrow_segments(&initial, color), 0);
    let pos = initial
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == TOGGLE => {
                Some(t.pos + t.galley.rect.center().to_vec2())
            }
            _ => None,
        })
        .unwrap();
    let click = || {
        let button = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Default::default(),
        };
        draw(vec![Event::PointerMoved(pos), button(true)]);
        draw(vec![button(false)])
    };
    let on = click();
    assert!(
        on.shapes
            .iter()
            .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == CAPTION))
    );
    assert_eq!(arrow_segments(&on, color), 6);
    assert_eq!(arrow_segments(&draw(vec![]), color), 6);
    assert_eq!(arrow_segments(&click(), color), 0);
    assert_eq!(arrow_segments(&draw(vec![]), color), 0);
}
