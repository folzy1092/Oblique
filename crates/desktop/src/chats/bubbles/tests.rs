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
use oblique_telegram::{AccountId, Author, Byline, Event, MessageId, PeerId, Scope, TextKind};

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
fn only_one_known_author_joins_across_uninterrupted_local_history() {
    let m = model();
    let mut earlier = m.timelines[&PEER].rows[0].clone();
    let mut later = m.timelines[&PEER].rows[1].clone();
    let joined = |prev: &Message, row: &Message, markers: &Markers<'_>| {
        markers.before(Some(row), Some(prev)).joined
    };
    let mut markers = Markers {
        missed: Default::default(),
        complete: false,
        unread: None,
        zone: &TimeZone::UTC,
        palette: Theme::default().palette(false),
    };
    earlier.date = 1_000;
    later.date = 1_899;
    assert!(!joined(&earlier, &later, &markers));
    later.outgoing = false;
    assert!(!joined(&earlier, &later, &markers));
    later.byline = earlier.byline.clone();
    assert!(joined(&earlier, &later, &markers));
    markers.unread = Some(later.id);
    assert!(!joined(&earlier, &later, &markers));
    markers.unread = None;
    assert!(joined(&earlier, &later, &markers));
    later.date += 1;
    assert!(!joined(&earlier, &later, &markers));
    earlier.date = 86_399;
    later.date = 86_400;
    assert!(!joined(&earlier, &later, &markers));
    let zone = TimeZone::fixed(jiff::tz::offset(3));
    markers.zone = &zone;
    assert!(joined(&earlier, &later, &markers));
    for (a, b, same) in [(1, 2, false), (-34, -34, true), (-34, -35, false)] {
        earlier.peer = PeerId(a);
        later.peer = PeerId(b);
        assert_eq!(joined(&earlier, &later, &markers), same);
    }
    earlier.peer = PEER;
    later.peer = PEER;
    // Captions, forwards and files belong to a group like any other row.
    later.text_kind = TextKind::Other;
    assert!(joined(&earlier, &later, &markers));
    // A caption above its picture still joins, buttons of a bot do not.
    earlier.byline.end = RowEnd::Media;
    assert!(joined(&earlier, &later, &markers));
    earlier.byline.end = RowEnd::Buttons;
    assert!(!joined(&earlier, &later, &markers));
    earlier.byline.end = RowEnd::Text;
    // An unknown author never joins, not even another unknown one.
    for row in [&mut earlier, &mut later] {
        row.byline.group = 0;
    }
    assert!(!joined(&earlier, &later, &markers));
    for row in [&mut earlier, &mut later] {
        row.byline.group = 5;
    }
    assert!(joined(&earlier, &later, &markers));
    // A sent row waits for the server's date.
    later.date = 0;
    assert!(!joined(&earlier, &later, &markers));
    later.date = earlier.date;
    later.id = MessageId(0);
    assert!(!joined(&earlier, &later, &markers));
}

#[test]
fn only_text_at_the_bottom_of_a_group_has_a_tail() {
    let mut row = model().timelines[&PEER].rows[0].clone();
    let radius = Theme::default().palette(false).bubble_radius;
    let tail = |row: &Message, joined_below| {
        let theme = Theme {
            mode: Mode::Classic,
            ..Default::default()
        };
        shape(row, false, joined_below, radius, theme).pointed
    };
    for kind in [TextKind::Plain, TextKind::Other, TextKind::Acknowledged] {
        row.text_kind = kind;
        assert!(tail(&row, false) && !tail(&row, true));
    }
    for end in [RowEnd::Media, RowEnd::Buttons] {
        row.byline.end = end;
        assert!(!tail(&row, false));
    }
}

#[test]
fn a_group_shows_each_author_once_inside_the_bubble() {
    const GROUP: PeerId = PeerId(-1_000_000_000_042);
    let long = "Очень длинное имя участника ".repeat(9);
    let mut m = model();
    let mut dialog = m.dialogs[0].clone();
    dialog.peer = GROUP;
    m.ingest(
        m.scope,
        Event::Dialogs {
            archived: false,
            dialogs: vec![dialog],
            more: false,
        },
    );
    let author = |name: &str, color| {
        Some(Author {
            name: name.into(),
            color,
        })
    };
    let rows = [
        (3, author("Анна", 2)),
        (3, author("Анна", 2)),
        (4, author(&long, 5)),
        (5, None),
        (6, author("", 1)),
    ];
    let messages = rows
        .into_iter()
        .zip(1..)
        .map(|((group, author), id)| Message {
            peer: GROUP,
            id: MessageId(id),
            text: format!("Текст {id}"),
            text_kind: TextKind::Plain,
            outgoing: group == 5,
            date: 1_800_000_000 + id,
            edited: false,
            document: None,
            byline: Byline {
                group,
                author,
                ..Default::default()
            },
            extra: Default::default(),
        })
        .collect();
    m.open(GROUP);
    fixture::history(&mut m, GROUP, None, messages);
    m.timelines.get_mut(&GROUP).unwrap().passive = true;
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(420., 640.));
    for mode in Mode::ALL {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut settings = Settings::default();
        settings.theme.mode = mode;
        let p = settings.theme.palette(false);
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let frame = ctx.run_ui(input, |ui| {
            p.apply(ui);
            chats::render(ui, &mut m, &mut settings, p, &mut Default::default());
        });
        let text = |wanted: &str| -> Vec<_> {
            let texts = frame.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == wanted => Some((
                    t.visual_bounding_rect(),
                    t.galley.job.sections[0].format.color,
                )),
                _ => None,
            });
            texts.collect()
        };
        let bubble = |inside: Rect| {
            let rects = frame.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Rect(r)
                    if r.fill == p.incoming.fill && r.rect.contains(inside.center()) =>
                {
                    Some(r.rect)
                }
                _ => None,
            });
            rects.min_by(|a, b| a.area().total_cmp(&b.area())).unwrap()
        };
        let anna = text("Анна");
        assert_eq!(anna.len(), 1, "{mode:?}");
        assert_eq!(anna[0].1, p.names[2]);
        let body = text("Текст 1")[0].0;
        assert!(anna[0].0.max.y <= body.min.y);
        assert_eq!(bubble(anna[0].0), bubble(body));
        // A long name is cut inside the bubble instead of widening it.
        let cut = text(long.trim_end());
        let cut = if cut.is_empty() { text(&long) } else { cut };
        assert_eq!((cut.len(), cut[0].1), (1, p.names[5]));
        let shell = bubble(text("Текст 3")[0].0);
        assert!(shell.contains_rect(cut[0].0) && screen.contains_rect(shell));
        let nodes = &frame
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes;
        let spoken = |wanted: &str| {
            nodes
                .iter()
                .any(|(_, n)| [n.label(), n.value()].contains(&Some(wanted)))
        };
        assert!(spoken("Анна: Текст 1") && spoken("Анна: Текст 2"));
        assert!(spoken("Текст 4. Отправлено") && spoken("Текст 5"));
        frame.drop_without_applying_deltas();
    }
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
                // Message 1 is incoming. The two outgoing texts form one group.
                assert_eq!(rects[3].top() - rects[1].bottom(), 8.);
                assert_eq!(rects[5].top() - rects[3].bottom(), 2.);
                let heights = &m.timelines[&PEER].heights;
                assert_eq!(heights.top(2) - heights.top(1), 46.);
                assert_eq!(heights.top(3) - heights.top(2), 40.);
                assert_eq!(geometry.get_or_insert_with(|| rects.clone()), &rects);
                frame.drop_without_applying_deltas();
            }
        }
    }
    assert!(m.timelines[&PEER].passive && m.commands.is_empty());
}

#[test]
fn restoring_a_grouped_row_preserves_deep_offsets_and_clamps_old_spacing() {
    for (offset, tall, expected) in [(47., false, 39.), (131., true, 131.)] {
        let mut m = model();
        fixture::populate(&mut m, PEER, 100);
        let t = m.timelines.get_mut(&PEER).unwrap();
        t.passive = true;
        t.rows[51].outgoing = true;
        t.rows[52].outgoing = true;
        t.rows[52].text = if tall {
            "строка\n".repeat(40)
        } else {
            "текст".into()
        };
        t.anchor = Some((MessageId(53), offset));
        t.restore = true;
        let ctx = Context::default();
        for _ in 0..4 {
            let frame = ctx.run_ui(
                egui::RawInput {
                    focused: true,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(420., 480.))),
                    ..Default::default()
                },
                |ui| {
                    let mut settings = Settings::default();
                    let p = settings.theme.palette(false);
                    p.apply(ui);
                    chats::render(ui, &mut m, &mut settings, p, &mut Default::default());
                },
            );
            frame.drop_without_applying_deltas();
        }
        let t = &m.timelines[&PEER];
        assert_eq!(t.anchor, Some((MessageId(53), expected)));
        assert!(!t.restore && t.passive && m.commands.is_empty());
    }
}

fn grouped_history() -> Model {
    let mut m = model();
    fixture::populate(&mut m, PEER, 100);
    let t = m.timelines.get_mut(&PEER).unwrap();
    t.passive = true;
    for row in &mut t.rows {
        row.outgoing = false;
        row.byline.group = 1;
        row.edited = false;
        row.text = format!("ряд {}", row.id.0);
    }
    m
}

fn draw_history(m: &mut Model, ctx: &Context, width: f32, height: f32) -> egui::FullOutput {
    ctx.run_ui(
        egui::RawInput {
            focused: true,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, height))),
            ..Default::default()
        },
        |ui| {
            let theme = Theme::default();
            let p = theme.palette(false);
            p.apply(ui);
            chats::history(ui, m, PEER, p, theme);
        },
    )
}

#[test]
fn resizing_after_measuring_groups_keeps_either_the_anchor_or_the_bottom() {
    for bottom in [false, true] {
        let mut m = grouped_history();
        let ctx = Context::default();
        let t = m.timelines.get_mut(&PEER).unwrap();
        t.heights.prepare(420. * 0.81, 100);
        for index in 0..100 {
            t.heights.measure(index, 40.);
        }
        if !bottom {
            t.restore = true;
            t.anchor = Some((MessageId(65), 3.));
        }
        for width in [420., 350., 510.] {
            for _ in 0..4 {
                draw_history(&mut m, &ctx, width, 160.).drop_without_applying_deltas();
            }
            let t = &m.timelines[&PEER];
            assert_eq!(t.at_bottom, bottom);
            assert_eq!(
                t.anchor,
                if bottom {
                    Some((MessageId(97), 0.))
                } else {
                    Some((MessageId(65), 3.))
                }
            );
            assert!(t.passive && m.commands.is_empty());
        }
    }
}

#[test]
fn overscan_measures_but_never_displays_or_acknowledges_the_next_row() {
    let mut m = grouped_history();
    m.dialogs[0].unread = 100;
    let ctx = Context::default();
    let t = m.timelines.get_mut(&PEER).unwrap();
    t.passive = false;
    t.restore = true;
    t.anchor = Some((MessageId(2), 0.));
    let frame = draw_history(&mut m, &ctx, 420., 80.);
    let has = |s: &str| {
        frame
            .shapes
            .iter()
            .any(|shape| matches!(&shape.shape, egui::Shape::Text(t) if t.galley.text() == s))
    };
    assert!(has("ряд 2") && has("ряд 3") && !has("ряд 4"));
    let h = &m.timelines[&PEER].heights;
    assert_eq!(h.top(4) - h.top(3), 40.);
    assert!(matches!(
        m.commands.as_slice(),
        [oblique_telegram::Command::Read {
            through: MessageId(3),
            ..
        }]
    ));
    frame.drop_without_applying_deltas();
}

#[test]
fn clearing_an_unread_heading_keeps_the_first_visible_message() {
    let mut m = grouped_history();
    m.dialogs[0].read_inbox_max_id = MessageId(24);
    m.dialogs[0].unread = 76;
    let ctx = Context::default();
    let t = m.timelines.get_mut(&PEER).unwrap();
    t.restore = true;
    t.anchor = Some((MessageId(25), 60.));
    for _ in 0..3 {
        draw_history(&mut m, &ctx, 420., 160.).drop_without_applying_deltas();
    }
    assert_eq!(m.timelines[&PEER].anchor, Some((MessageId(25), 60.)));
    m.dialogs[0].unread = 0;
    for _ in 0..3 {
        draw_history(&mut m, &ctx, 420., 160.).drop_without_applying_deltas();
    }
    let t = &m.timelines[&PEER];
    assert_eq!(t.anchor, Some((MessageId(25), 39.)));
    assert!(!t.restore && t.passive && m.commands.is_empty());
}

#[test]
fn promoting_wide_split_history_preserves_its_independent_anchor() {
    let mut m = grouped_history();
    let other = PeerId(2);
    m.split_pick = true;
    m.open(other);
    fixture::populate(&mut m, other, 100);
    m.commands.clear();
    let anchor = Some((MessageId(40), 3.));
    let t = m.timelines.get_mut(&other).unwrap();
    t.passive = true;
    t.anchor = anchor;
    t.restore = true;
    let ctx = Context::default();
    let mut settings = Settings {
        profile: false,
        ..Default::default()
    };
    let mut draw = |m: &mut Model| {
        for _ in 0..4 {
            let frame = ctx.run_ui(
                egui::RawInput {
                    focused: true,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1920., 800.))),
                    ..Default::default()
                },
                |ui| {
                    let p = settings.theme.palette(false);
                    p.apply(ui);
                    chats::render(ui, m, &mut settings, p, &mut Default::default());
                },
            );
            frame.drop_without_applying_deltas();
        }
        let t = &m.timelines[&other];
        assert_eq!(t.anchor, anchor);
        assert!(t.passive && !t.restore && m.commands.is_empty());
    };
    draw(&mut m);
    assert!(m.timelines[&PEER].at_bottom);
    // Same transition as the primary pane's Back button. Both before and
    // after the move, this history is wider than the maximum bubble width.
    m.primary = m.secondary.take();
    draw(&mut m);
}

#[test]
fn a_sent_row_joins_after_the_server_date_and_a_later_projection_wins() {
    let mut m = model();
    let own = m.timelines[&PEER].rows[2].clone();
    assert!(own.outgoing);
    let scope = m.scope;
    let id = MessageId(own.id.0 + 1);
    let send = |m: &mut Model| {
        m.drafts.insert(PEER.0, "Ещё".into());
        m.request_send(PEER);
        for event in [
            Event::Pending {
                reply_to: None,
                options: Default::default(),
                request: Some(1),
                peer: PEER,
                random_id: 9,
                text: "Ещё".into(),
            },
            Event::Sent {
                peer: PEER,
                random_id: 9,
                id,
            },
        ] {
            m.ingest(scope, event);
        }
    };
    let dated = |date, group| Event::SentAt {
        peer: PEER,
        id,
        date,
        byline: Byline {
            group,
            ..Default::default()
        },
        marks: Default::default(),
    };
    send(&mut m);
    let last = |m: &Model| m.timelines[&PEER].rows.back().unwrap().clone();
    assert_eq!((last(&m).id, last(&m).date), (id, 0));
    assert!(!can_join(&own, &last(&m)));
    m.ingest(scope, dated(own.date + 5, own.byline.group));
    assert_eq!(last(&m).date, own.date + 5);
    assert!(can_join(&own, &last(&m)));
    // Neither a repeated event nor a late one replaces known values.
    m.ingest(scope, dated(1, 77));
    assert_eq!(last(&m).date, own.date + 5);
    let mut live = last(&m);
    live.text_kind = TextKind::Plain;
    live.edited = true;
    live.date += 1;
    m.ingest(scope, Event::Message(live.clone()));
    m.ingest(scope, dated(1, 77));
    assert!(last(&m) == live);
}

#[test]
fn an_update_without_users_keeps_the_known_name_of_the_same_author() {
    let mut m = model();
    let named = |name: &str, group| Byline {
        group,
        author: Some(Author {
            name: name.into(),
            color: 3,
        }),
        ..Default::default()
    };
    let mut row = m.timelines[&PEER].rows[0].clone();
    let mut update = |byline: Byline| {
        row.byline = byline;
        m.ingest(m.scope, Event::Message(row.clone()));
        let rows = &m.timelines[&PEER].rows;
        rows[0].byline.author.as_ref().unwrap().name.to_string()
    };
    assert_eq!(update(named("Анна", 3)), "Анна");
    assert_eq!(update(named("", 3)), "Анна");
    assert_eq!(update(named("Анна Ильина", 3)), "Анна Ильина");
    assert_eq!(update(named("", 4)), "");
}
