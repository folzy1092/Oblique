// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::chats::markers::Markers;
use crate::{
    chat_keys, chats,
    model::{Model, fixture},
    profile::Settings,
};
use eframe::egui::{self, Context, Pos2};
use jiff::tz::TimeZone;
use oblique_telegram::{AccountId, MessageId, PeerId, Scope};

const PEER: PeerId = PeerId(1);

fn model() -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 1,
    });
    fixture::load(&mut m, 2, 3);
    let timeline = m.timelines.get_mut(&PEER).unwrap();
    timeline.passive = true;
    timeline.rows[0].text = "👋 Доброе утро!".into();
    timeline.rows[1].text = "Привет!".into();
    timeline.rows[2].text = "Как дела? 🌤".into();
    m
}

#[test]
fn only_known_direct_text_senders_join_across_uninterrupted_local_history() {
    let m = model();
    let mut earlier = m.timelines[&PEER].rows[0].clone();
    let mut later = m.timelines[&PEER].rows[1].clone();
    let joined = |prev: &Message, row: &Message, markers: &Markers<'_>| {
        markers.before(Some(row), Some(prev)).joined
    };
    let mut markers = Markers {
        complete: false,
        read: None,
        zone: &TimeZone::UTC,
        palette: Theme::default().palette(false),
    };
    earlier.date = 1_000;
    later.date = 1_899;
    assert!(!joined(&earlier, &later, &markers));
    later.outgoing = false;
    assert!(joined(&earlier, &later, &markers));
    markers.read = Some(earlier.id);
    assert!(!joined(&earlier, &later, &markers));
    markers.read = Some(later.id);
    assert!(joined(&earlier, &later, &markers));
    later.date += 1;
    assert!(!joined(&earlier, &later, &markers));
    earlier.date = 86_399;
    later.date = 86_400;
    assert!(!joined(&earlier, &later, &markers));
    let zone = TimeZone::fixed(jiff::tz::offset(3));
    markers.zone = &zone;
    assert!(joined(&earlier, &later, &markers));
    for (a, b) in [(1, 2), (-34, -34), (-1_000_000_000_007, -1_000_000_000_007)] {
        earlier.peer = PeerId(a);
        later.peer = PeerId(b);
        assert!(!joined(&earlier, &later, &markers));
    }
    earlier.peer = PEER;
    later.peer = PEER;
    for kind in [TextKind::Other, TextKind::Acknowledged] {
        later.text_kind = kind;
        assert!(!joined(&earlier, &later, &markers));
        let geometry = shape(
            &later,
            false,
            false,
            markers.palette.bubble_radius,
            Theme::default(),
        );
        assert_eq!(geometry.corners, markers.palette.bubble_radius.into());
    }
    later.text_kind = TextKind::Plain;
    later.id = MessageId(0);
    assert!(!joined(&earlier, &later, &markers));
}

#[test]
fn tails_follow_direction_and_groups_without_moving_narrow_chat_contents() {
    let mut m = model();
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(420., 480.));
    let editor = chat_keys::composer_id(m.scope, PEER);
    for mode in Mode::ALL {
        for dark in [false, true] {
            let ctx = Context::default();
            let mut geometry = None;
            for remove_message_tail in [false, true, false] {
                let theme = Theme {
                    mode,
                    glass_border: true,
                    remove_message_tail,
                    ..Default::default()
                };
                let mut settings = Settings {
                    theme,
                    ..Default::default()
                };
                let p = theme.palette(dark);
                let input = egui::RawInput {
                    focused: true,
                    screen_rect: Some(screen),
                    ..Default::default()
                };
                let frame = ctx.run_ui(input, |ui| {
                    p.apply(ui);
                    chats::render(ui, &mut m, &mut settings, p, &mut Default::default());
                });
                let mut rects = vec![ctx.read_response(editor).unwrap().rect];
                assert!(screen.contains_rect(rects[0]));
                let tail = if remove_message_tail {
                    p.bubble_radius
                } else if mode == Mode::Classic {
                    0
                } else {
                    4
                };
                let mut expected = [CornerRadius::same(p.bubble_radius); 3];
                expected[0].sw = tail;
                expected[1].se = 6;
                expected[2].ne = 6;
                expected[2].se = tail;
                for (msg, corners) in m.timelines[&PEER].rows.iter().zip(expected) {
                    let tone = if msg.outgoing { p.outgoing } else { p.incoming };
                    let text = frame
                        .shapes
                        .iter()
                        .find_map(|s| match &s.shape {
                            egui::Shape::Text(t) if t.galley.text() == msg.text => {
                                Some(t.visual_bounding_rect())
                            }
                            _ => None,
                        })
                        .unwrap();
                    let bubble = frame
                        .shapes
                        .iter()
                        .find_map(|s| match &s.shape {
                            egui::Shape::Rect(r)
                                if r.fill == tone.fill && r.rect.contains(text.center()) =>
                            {
                                Some(r)
                            }
                            _ => None,
                        })
                        .unwrap();
                    assert_eq!(bubble.corner_radius, corners);
                    assert_eq!(bubble.stroke, tone.border);
                    assert!(bubble.rect.contains_rect(text));
                    assert!(screen.contains_rect(bubble.rect));
                    rects.extend([bubble.rect, text]);
                    let meshes: Vec<_> = frame
                        .shapes
                        .iter()
                        .filter_map(|s| match &s.shape {
                            egui::Shape::Mesh(mesh)
                                if mesh.vertices[0].color == tone.fill
                                    && mesh.vertices[0].pos.y == bubble.rect.bottom() =>
                            {
                                assert!(mesh.is_valid());
                                let bounds = mesh.calc_bounds();
                                assert!(s.clip_rect.intersect(screen).contains_rect(bounds));
                                Some(bounds)
                            }
                            _ => None,
                        })
                        .collect();
                    if corners.se == 0 || corners.sw == 0 {
                        let [tail] = meshes.as_slice() else {
                            panic!("missing or duplicated tail")
                        };
                        let span = if msg.outgoing {
                            tail.right() - bubble.rect.right()
                        } else {
                            bubble.rect.left() - tail.left()
                        };
                        assert!((span - 6.).abs() < 0.1);
                        assert!((tail.height() - 10.).abs() < 0.1);
                    } else {
                        assert!(meshes.is_empty());
                    }
                }
                assert_eq!(geometry.get_or_insert_with(|| rects.clone()), &rects);
                frame.drop_without_applying_deltas();
            }
        }
    }
    assert!(m.timelines[&PEER].passive && m.commands.is_empty());
}
