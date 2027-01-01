// SPDX-License-Identifier: GPL-3.0-or-later
//! The ordinary Telegram chat-row @ mark beside its existing unread badge.
//! MawGram 005e8da8: dialogs/ui/dialogs_layout.cpp:252–273 and
//! history/history.cpp:3097–3128. Reuse Oblique row styling, spacing, and hit
//! target; no new widget, message lookup, read or navigation command.
use crate::theme::Palette;
use eframe::egui::{Align2, FontId, Response, Ui, pos2};

const MENTION: &str = "Непрочитанное упоминание";
const ROOM: f32 = 18.;
const GAP: f32 = 6.;

pub(crate) struct Badges {
    pub(crate) unread: Option<String>,
    pub(crate) pinned: bool,
    pub(crate) mention: bool,
    pub(crate) archived: bool,
}

/// Returns the right clip edge for the preview. The existing unread badge
/// (including its manual mark) or pin owns its former rect; the @ is placed
/// beside it, never on top of it. A very narrow row may not fit the extra
/// mark without covering the avatar; keep its accessible description but
/// never truncate/replace the user's exact-number badge or add a focus stop.
/// The enclosing row already handles full Streamer masks before this call.
pub(crate) fn paint(
    ui: &Ui,
    row: &Response,
    p: &Palette,
    preview_left: f32,
    badges: Badges,
) -> f32 {
    let y = row.rect.center().y + 10.;
    let right = if let Some(label) = badges.unread {
        super::paint(ui, row, p, label)
    } else if badges.pinned {
        let pin = pos2(row.rect.right() - 16., row.rect.center().y + 12.);
        ui.painter().circle_filled(pin, 3., p.primary);
        pin.x - 9.
    } else {
        row.rect.right() - 10.
    };
    if !badges.mention {
        return right.max(preview_left);
    }
    ui.ctx().accesskit_node_builder(row.id, |node| {
        if let Some(existing) = node.description() {
            node.set_description(format!("{existing}. {MENTION}"));
        } else {
            node.set_description(MENTION);
        }
    });
    let left = right - ROOM;
    if left < preview_left {
        return right.max(preview_left);
    }
    // Ordinary mentions remain highlighted even when the chat is muted.
    // The pinned reference dims archive mentions independently of chat mute.
    let color = if badges.archived {
        p.muted
    } else {
        p.list_accent
    };
    let painter = ui.painter();
    painter.text(
        pos2(left + ROOM * 0.5, y),
        Align2::CENTER_CENTER,
        "@",
        FontId::proportional(16.),
        color,
    );
    (left - GAP).max(preview_left)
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
    use eframe::egui::{Context, FullOutput, Id, Pos2, RawInput, Rect, Shape, vec2};
    use oblique_telegram::{
        AccountId, Event, MessageId, PeerId, Scope,
        dialog_mute::{DialogMute, MuteSetting},
        folder_projection::{DialogMetadata, Kind},
    };
    const PEER: PeerId = PeerId(4);
    fn setup() -> Model {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 4, 3);
        let row = m.dialogs.iter_mut().find(|d| d.peer == PEER).unwrap();
        row.title = "Очень длинное название переписки".into();
        row.preview = "Пример длинного текста для предпросмотра".into();
        row.pinned = true;
        m.ingest(
            m.scope,
            Event::DialogMute {
                peer: PEER,
                mute: DialogMute::Explicit(MuteSetting::Forever),
            },
        );
        m.commands.clear();
        m
    }
    fn mention(m: &mut Model, known: Option<bool>) {
        let fact = DialogMetadata {
            peer: PEER,
            kind: Kind::Contact,
            has_unread_mention: known,
            activity: Some((3, 23)),
        };
        m.ingest(m.scope, Event::FolderMetadata(vec![fact]));
    }
    fn draw(ctx: &Context, m: &mut Model, s: &Settings, p: Palette, width: f32) -> FullOutput {
        let mut out = ctx.run_ui(
            RawInput {
                focused: true,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 440.))),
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
    fn node(out: &FullOutput, id: Id) -> &eframe::egui::accesskit::Node {
        let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
        &nodes
            .iter()
            .find(|(k, _)| *k == id.accesskit_id())
            .unwrap()
            .1
    }
    fn at_mark(out: &FullOutput, row: Rect) -> Option<(Rect, eframe::egui::Color32)> {
        out.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == "@" => {
                let bounds = crate::text_layout_bounds(t);
                row.contains_rect(bounds)
                    .then_some((bounds, t.fallback_color))
            }
            _ => None,
        })
    }
    #[test]
    fn actual_list_mention_badge_coexists_with_count_dot_pin_and_mute() {
        for dark in [false, true] {
            for mode in Mode::ALL {
                for width in [180., 224., 320.] {
                    let mut m = setup();
                    let ctx = Context::default();
                    ctx.enable_accesskit();
                    let mut s = Settings {
                        compact: dark,
                        ..Default::default()
                    };
                    s.theme.mode = mode;
                    let p = s.theme.palette(dark);
                    let id = chat_keys::row_id(m.scope, PEER);
                    mention(&mut m, Some(true));
                    let mut geometry = None;
                    for (n, manual, exact, label) in [
                        (0, false, false, None),
                        (0, true, false, None),
                        (7, false, false, Some("7")),
                        (1000, false, false, Some("999+")),
                        (1000, false, true, Some("1000")),
                        (u32::MAX, false, true, Some("4294967295")),
                    ] {
                        m.ingest(
                            m.scope,
                            Event::Inbox {
                                peer: PEER,
                                through: MessageId(1),
                                unread: n,
                            },
                        );
                        m.ingest(
                            m.scope,
                            Event::DialogUnreadMark {
                                peer: PEER,
                                marked: Some(manual),
                            },
                        );
                        s.theme.disable_number_rounding = exact;
                        let out = draw(&ctx, &mut m, &s, p, width);
                        let row = ctx.read_response(id).unwrap().rect;
                        assert_eq!(*geometry.get_or_insert(row), row);
                        let description = node(&out, id).description().unwrap();
                        assert!(
                            description.contains(MENTION)
                                && description.contains("Уведомления отключены")
                        );
                        assert_eq!(description.contains(super::super::MARK), manual && n == 0);
                        let prior = out
                            .shapes
                            .iter()
                            .find_map(|shape| match &shape.shape {
                                Shape::Rect(b)
                                    if b.fill == p.primary
                                        && b.rect.height() == 22.
                                        && row.contains(b.rect.center()) =>
                                {
                                    Some(b.rect)
                                }
                                Shape::Circle(c)
                                    if [3., 6.].contains(&c.radius)
                                        && c.fill == p.primary
                                        && row.contains(c.center) =>
                                {
                                    Some(Rect::from_center_size(
                                        c.center,
                                        vec2(c.radius * 2., c.radius * 2.),
                                    ))
                                }
                                _ => None,
                            })
                            .expect("existing pin, manual dot or count");
                        if let Some(label) = label {
                            assert!(out.shapes.iter().any(|sh|matches!(&sh.shape,Shape::Text(t) if t.galley.text()==label && prior.contains_rect(crate::text_layout_bounds(t)))));
                        }
                        if let Some((at, color)) = at_mark(&out, row) {
                            assert_eq!(color, p.list_accent);
                            assert!(
                                at.right() < prior.left(),
                                "mention never overlaps count/pin/dot"
                            );
                            let preview=out.shapes.iter().find(|sh|matches!(&sh.shape,Shape::Text(t) if t.galley.text()==m.dialog(PEER).unwrap().preview)).unwrap();
                            assert!(preview.clip_rect.right() <= at.left());
                        } else {
                            assert!(
                                width == 180. && n == u32::MAX,
                                "unexpectedly hidden @ width={width}, n={n}"
                            );
                        }
                    }
                    assert!(m.commands.is_empty());
                }
            }
        }
    }

    #[test]
    fn actual_list_never_paints_stale_or_full_streamer_hidden_mark() {
        let mut m = setup();
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut s = Settings::default();
        let id = chat_keys::row_id(m.scope, PEER);
        for (fact, visible) in [
            (None, false),
            (Some(true), true),
            (None, false),
            (Some(true), true),
            (Some(false), false),
        ] {
            mention(&mut m, fact);
            let out = draw(&ctx, &mut m, &s, s.theme.palette(false), 224.);
            let row = ctx.read_response(id).unwrap().rect;
            assert_eq!(at_mark(&out, row).is_some(), visible);
            assert_eq!(
                node(&out, id).description().unwrap().contains(MENTION),
                visible
            );
        }
        mention(&mut m, Some(true));
        m.folders.history_reset(m.scope, Some(PEER), &m.dialogs);
        let out = draw(&ctx, &mut m, &s, s.theme.palette(false), 224.);
        assert!(at_mark(&out, ctx.read_response(id).unwrap().rect).is_none());
        mention(&mut m, Some(true));
        let out = draw(&ctx, &mut m, &s, s.theme.palette(false), 224.);
        assert!(at_mark(&out, ctx.read_response(id).unwrap().rect).is_some());
        // Streamer full row masks all notification marks, not only names.
        s.theme.streamer = crate::streamer::Streamer::from(1u32 | 2u32);
        assert!(s.theme.streamer.list(PEER, None).all());
        let out = draw(&ctx, &mut m, &s, s.theme.palette(false), 224.);
        assert!(at_mark(&out, ctx.read_response(id).unwrap().rect).is_none());
        assert!(
            !node(&out, id)
                .description()
                .is_some_and(|d| d.contains(MENTION))
        );
        assert!(m.commands.is_empty());
    }

    #[test]
    fn actual_list_never_flashes_after_delay_exit_or_same_scope_owner_conflict() {
        let mut m = setup();
        let ctx = Context::default();
        ctx.enable_accesskit();
        let s = Settings::default();
        let id = chat_keys::row_id(m.scope, PEER);
        let draw_mark = |m: &mut Model, expected: bool| {
            let out = draw(&ctx, m, &s, s.theme.palette(false), 224.);
            let row = ctx.read_response(id).unwrap().rect;
            assert_eq!(at_mark(&out, row).is_some(), expected);
            assert_eq!(
                node(&out, id).description().unwrap().contains(MENTION),
                expected
            );
        };
        m.ingest(m.scope, Event::Owner(PeerId(17)));
        mention(&mut m, Some(true));
        draw_mark(&mut m, true);
        m.ingest(m.scope, Event::SyncDelayed(true));
        draw_mark(&mut m, false);
        mention(&mut m, Some(true));
        draw_mark(&mut m, false);
        m.ingest(m.scope, Event::SyncDelayed(false));
        draw_mark(&mut m, false);
        mention(&mut m, Some(true));
        draw_mark(&mut m, true);
        m.ingest(m.scope, Event::Owner(PeerId(23)));
        draw_mark(&mut m, false);
        mention(&mut m, Some(true));
        draw_mark(&mut m, false);
        assert!(m.commands.is_empty());
    }

    #[test]
    fn mention_keeps_the_existing_keyboard_row_and_passive_open() {
        let mut m = setup();
        chat_keys::open_passive(&mut m, PEER);
        fixture::populate(&mut m, PEER, 3);
        m.open(PeerId(1));
        m.commands.clear();
        mention(&mut m, Some(true));
        let count = m.dialog(PEER).unwrap().unread;
        let ctx = Context::default();
        ctx.enable_accesskit();
        let s = Settings::default();
        let p = s.theme.palette(false);
        let previous = chat_keys::row_id(m.scope, PeerId(3));
        let id = chat_keys::row_id(m.scope, PEER);
        draw(&ctx, &mut m, &s, p, 224.);
        ctx.memory_mut(|mem| mem.request_focus(previous));
        let step = |m: &mut Model, key| {
            ctx.run_ui(
                RawInput {
                    focused: true,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(224., 440.))),
                    events: [true, false]
                        .map(|pressed| eframe::egui::Event::Key {
                            key,
                            physical_key: None,
                            pressed,
                            repeat: false,
                            modifiers: Default::default(),
                        })
                        .to_vec(),
                    ..Default::default()
                },
                |ui| {
                    p.apply(ui);
                    list(ui, m, &s, p, None);
                },
            )
        };
        let out = step(&mut m, eframe::egui::Key::Tab);
        assert!(ctx.memory(|mem| mem.has_focus(id)));
        assert!(node(&out, id).description().unwrap().contains(MENTION));
        step(&mut m, eframe::egui::Key::Enter);
        assert_eq!(m.primary, Some(PEER));
        assert!(m.timelines[&PEER].passive);
        assert_eq!(m.dialog(PEER).unwrap().unread, count);
        assert!(m.commands.is_empty());
    }

    #[test]
    fn archived_mention_uses_muted_ink_and_same_existing_row() {
        let mut m = setup();
        let row = m.dialogs.iter_mut().find(|d| d.peer == PEER).unwrap();
        row.archived = true;
        m.archived = true;
        m.refilter();
        m.commands.clear();
        mention(&mut m, Some(true));
        let ctx = Context::default();
        ctx.enable_accesskit();
        let s = Settings::default();
        let p = s.theme.palette(false);
        let id = chat_keys::row_id(m.scope, PEER);
        let out = draw(&ctx, &mut m, &s, p, 260.);
        let row = ctx.read_response(id).unwrap().rect;
        let (mark, color) = at_mark(&out, row).unwrap();
        assert_eq!(color, p.muted);
        assert!(node(&out, id).description().unwrap().contains(MENTION));
        let preview = out.shapes.iter().find(|sh| matches!(&sh.shape,Shape::Text(t) if t.galley.text()==m.dialog(PEER).unwrap().preview)).unwrap();
        assert!(preview.clip_rect.right() <= mark.left());
        assert!(m.commands.is_empty());
    }
}
