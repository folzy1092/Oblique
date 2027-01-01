// SPDX-License-Identifier: GPL-3.0-or-later
//! Paint on the existing dialog button and return the right edge for row text.
use crate::theme::Palette;
use eframe::egui::{FontId, Rect, Response, Ui, pos2, vec2};

pub(super) mod mention;

const MARK: &str = "Чат отмечен как непрочитанный";

pub(super) fn paint(ui: &Ui, row: &Response, p: &Palette, label: String) -> f32 {
    let y = row.rect.center().y + 10.;
    if label.is_empty() {
        // Keep the mute description on the same accessible, keyboard-focusable row.
        ui.ctx().accesskit_node_builder(row.id, |node| {
            if let Some(mute) = node.description() {
                node.set_description(format!("{MARK}. {mute}"));
            } else {
                node.set_description(MARK);
            }
        });
        let center = pos2(row.rect.right() - 19., y);
        let radius = 6.;
        ui.painter().circle_filled(center, radius, p.primary);
        return center.x - radius - 6.;
    }

    let right = row.rect.right() - 10.;
    let galley = ui
        .painter()
        .layout_no_wrap(label, FontId::proportional(12.), p.on_primary);
    let width = (14. + galley.size().x).max(22.);
    let badge = Rect::from_center_size(pos2(right - width * 0.5, y), vec2(width, 22.));
    ui.painter().rect_filled(badge, 11, p.primary);
    ui.painter()
        .galley(badge.center() - galley.size() * 0.5, galley, p.on_primary);
    right - width - 6.
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        chat_keys,
        chats::list,
        model::{Model, fixture},
        profile::Settings,
        theme::Mode,
    };
    use eframe::egui::{
        Context, Event as Input, FullOutput, Id, Key, Modifiers, Pos2, RawInput, Shape,
    };
    use oblique_telegram::{
        AccountId, Event, MessageId, PeerId, Scope,
        dialog_mute::{DialogMute, MuteSetting},
    };

    const PEER: PeerId = PeerId(4);

    fn model() -> Model {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 4, 3);
        m.ingest(
            m.scope,
            Event::DialogUnreadMark {
                peer: PEER,
                marked: Some(true),
            },
        );
        m
    }

    fn draw(
        ctx: &Context,
        m: &mut Model,
        s: &Settings,
        p: Palette,
        key: Option<Key>,
    ) -> FullOutput {
        let events = key
            .into_iter()
            .flat_map(|key| {
                [true, false].map(|pressed| Input::Key {
                    key,
                    pressed,
                    physical_key: None,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                })
            })
            .collect();
        let mut out = ctx.run_ui(
            RawInput {
                focused: true,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(224., 440.))),
                events,
                ..Default::default()
            },
            |ui| {
                p.apply(ui);
                list(ui, m, s, p, None);
            },
        );
        out.textures_delta.clear();
        out
    }

    fn row_node(out: &FullOutput, id: Id) -> &eframe::egui::accesskit::Node {
        let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
        &nodes
            .iter()
            .find(|(k, _)| *k == id.accesskit_id())
            .unwrap()
            .1
    }

    #[test]
    fn dot_shares_the_row_with_mute_takes_the_place_of_the_pin_and_yields_to_real_counts() {
        let mut m = model();
        let dialog = m.dialogs.iter_mut().find(|d| d.peer == PEER).unwrap();
        dialog.title = "Очень длинное название переписки".into();
        dialog.preview = "Пример длинного текста для предпросмотра".into();
        dialog.pinned = true;
        let id = chat_keys::row_id(m.scope, PEER);
        m.ingest(
            m.scope,
            Event::DialogMute {
                peer: PEER,
                mute: DialogMute::Explicit(MuteSetting::Forever),
            },
        );
        for dark in [false, true] {
            for mode in Mode::ALL {
                let ctx = Context::default();
                ctx.enable_accesskit();
                let mut s = Settings {
                    compact: dark,
                    ..Default::default()
                };
                s.theme.mode = mode;
                let p = s.theme.palette(dark);
                let mut geometry = None;
                for (unread, exact, label) in [
                    (0, false, None),
                    (7, false, Some("7")),
                    (1000, false, Some("999+")),
                    (1000, true, Some("1000")),
                    (u32::MAX, true, Some("4294967295")),
                    (0, true, None),
                ] {
                    m.ingest(
                        m.scope,
                        Event::Inbox {
                            peer: PEER,
                            through: MessageId(1),
                            unread,
                        },
                    );
                    s.theme.disable_number_rounding = exact;
                    let out = draw(&ctx, &mut m, &s, p, None);
                    let row = ctx.read_response(id).unwrap().rect;
                    assert_eq!(*geometry.get_or_insert(row), row);
                    let d = m.dialog(PEER).unwrap();
                    let node = row_node(&out, id);
                    assert_eq!(node.label(), Some(d.title.as_str()));
                    assert_eq!(
                        node.description(),
                        Some(if unread == 0 {
                            "Чат отмечен как непрочитанный. Уведомления отключены бессрочно"
                        } else {
                            "Уведомления отключены бессрочно"
                        })
                    );
                    let circle = |radius| {
                        out.shapes.iter().find_map(|s| match &s.shape {
                            Shape::Circle(c)
                                if c.radius == radius
                                    && c.fill == p.primary
                                    && row.contains(c.center) =>
                            {
                                Some(c.center)
                            }
                            _ => None,
                        })
                    };
                    assert!(circle(3.).is_none(), "the pin has no place of its own");
                    let dot = circle(6.);
                    let preview = out
                        .shapes
                        .iter()
                        .find(
                            |s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == d.preview),
                        )
                        .unwrap();
                    let badge = out.shapes.iter().find_map(|s| match &s.shape {
                        Shape::Rect(b)
                            if b.fill == p.primary
                                && b.rect.height() == 22.
                                && row.contains(b.rect.center()) =>
                        {
                            Some(b.rect)
                        }
                        _ => None,
                    });
                    if let Some(label) = label {
                        assert!(dot.is_none());
                        let badge = badge.unwrap();
                        assert!((badge.right() - row.right() + 10.).abs() < 0.6);
                        assert!(preview.clip_rect.right() < badge.left());
                        assert!(out.shapes.iter().any(|s| matches!(
                            &s.shape,
                            Shape::Text(t)
                                if t.galley.text() == label
                                    && badge.contains_rect(crate::text_layout_bounds(t))
                        )));
                    } else {
                        assert!(badge.is_none());
                        let dot = dot.unwrap();
                        assert!((row.right() - 19. - dot.x).abs() < 0.6);
                        assert!(dot.y - 6. > row.center().y && row.bottom() > dot.y + 6.);
                        assert!(preview.clip_rect.right() < dot.x - 6.);
                    }
                }
            }
        }
        assert!(m.commands.is_empty());
    }

    #[test]
    fn keyboard_opens_the_marked_row_passively_without_extra_focus_stops() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut m = model();
        chat_keys::open_passive(&mut m, PEER);
        fixture::populate(&mut m, PEER, 3);
        m.open(PeerId(1));
        m.commands.clear();
        let id = chat_keys::row_id(m.scope, PEER);
        let s = Settings::default();
        let p = s.theme.palette(false);
        draw(&ctx, &mut m, &s, p, None);
        ctx.memory_mut(|mem| mem.request_focus(chat_keys::row_id(m.scope, PeerId(3))));
        draw(&ctx, &mut m, &s, p, Some(Key::Tab));
        assert!(ctx.memory(|mem| mem.has_focus(id)));
        draw(&ctx, &mut m, &s, p, Some(Key::Enter));
        assert_eq!(m.primary, Some(PEER));
        assert!(m.timelines[&PEER].passive);
        assert_eq!(m.dialog(PEER).unwrap().unread_mark, Some(true));
        for marked in [Some(true), Some(false), None] {
            m.ingest(m.scope, Event::DialogUnreadMark { peer: PEER, marked });
            let out = draw(&ctx, &mut m, &s, p, None);
            let visible = marked == Some(true);
            assert_eq!(row_node(&out, id).description(), visible.then_some(MARK));
            assert_eq!(
                out.shapes.iter().any(
                    |s| matches!(&s.shape, Shape::Circle(c) if c.radius == 6. && c.fill == p.primary)
                ),
                visible
            );
            assert!(ctx.memory(|mem| mem.has_focus(id)));
        }
        assert_eq!(m.dialog(PEER).unwrap().unread, 0);
        assert!(m.commands.is_empty());
    }
}
