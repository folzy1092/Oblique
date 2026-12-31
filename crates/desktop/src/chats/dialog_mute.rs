// SPDX-License-Identifier: GPL-3.0-or-later
//! Read-only dialog list decoration. The existing row owns input and accessibility.
use eframe::egui::{Color32, Context, Painter, Response, Shape, Stroke, Ui, pos2, vec2};
use std::time::{Duration, SystemTime};

pub(super) struct Badges {
    sampled: Option<Duration>,
    earliest: Option<Duration>,
}

impl Badges {
    /// Deadlines are dates of the server, whose clock may be ahead of ours.
    pub(super) fn new(ahead: i64) -> Self {
        let shift = Duration::from_secs(ahead.unsigned_abs());
        let sampled = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        Self {
            sampled: sampled.ok().and_then(|now| match ahead {
                0.. => now.checked_add(shift),
                _ => now.checked_sub(shift),
            }),
            earliest: None,
        }
    }

    pub(super) fn now(&self) -> Option<i64> {
        i64::try_from(self.sampled?.as_secs()).ok()
    }

    pub(super) fn paint(
        &mut self,
        ui: &Ui,
        row: &Response,
        pinned: bool,
        color: Color32,
        until: i64,
        title: &mut Painter,
    ) {
        let Some(now) = self.sampled else { return };
        let description = if until == i64::MAX {
            "Уведомления отключены бессрочно"
        } else {
            let Ok(seconds) = u64::try_from(until) else {
                return;
            };
            let Some(delay) = Duration::from_secs(seconds).checked_sub(now) else {
                return;
            };
            if delay.is_zero() {
                return;
            }
            self.earliest = Some(self.earliest.map_or(delay, |old| old.min(delay)));
            "Уведомления временно отключены"
        };
        ui.ctx()
            .accesskit_node_builder(row.id, |node| node.set_description(description));

        // Use the upper line only. Leave the pin, unread badge and preview in place.
        let center = pos2(
            row.rect.right() - if pinned { 36. } else { 19. },
            row.rect.center().y - 11.,
        );
        let mut clip = title.clip_rect();
        clip.max.x = clip.max.x.min(center.x - 12.);
        title.shrink_clip_rect(clip);
        let painter = ui.painter_at(row.rect);
        let stroke = Stroke::new(1.5, color);
        let at = |x, y| center + vec2(x, y);
        painter.add(Shape::line(
            vec![
                at(-2.2, -4.8),
                at(0., -5.5),
                at(2.4, -4.8),
                at(4., -3.1),
                at(4.5, -1.),
                at(4.5, 0.6),
                at(5.8, 2.4),
            ],
            stroke,
        ));
        painter.add(Shape::line(
            vec![at(-4.4, -1.7), at(-4.5, 0.8), at(-6., 3.5), at(1., 3.5)],
            stroke,
        ));
        painter.circle_filled(at(0., 6.), 1.2, color);
        painter.line_segment([at(-6.5, -6.5), at(6.5, 6.5)], stroke);
    }

    pub(super) fn schedule(self, ctx: &Context) {
        if let Some(delay) = self.earliest {
            ctx.request_repaint_after(delay);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        chat_keys,
        chats::list,
        model::{Model, fixture},
        profile::Settings,
    };
    use eframe::egui::{Pos2, RawInput, Rect, Sense, ViewportId};
    use oblique_telegram::{
        AccountId, Event, PeerId, Scope,
        dialog_mute::{DialogMute, MuteSetting},
    };

    #[test]
    fn list_marks_only_confirmed_mutes_and_preserves_pin_unread_and_preview() {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 3, 5);
        let peer = PeerId(2);
        let id = chat_keys::row_id(m.scope, peer);
        let index = m.dialogs.iter().position(|d| d.peer == peer).unwrap();
        m.dialogs[index].unread = 7;
        m.dialogs[index].title = "Очень длинное название переписки".into();
        let mut settings = Settings::default();
        for pinned in [false, true] {
            let ctx = Context::default();
            ctx.enable_accesskit();
            m.dialogs[index].pinned = pinned;
            settings.compact = pinned;
            settings.theme.hide_avatars = !pinned;
            let p = settings.theme.palette(false);
            let mut geometry = None;
            for mute in [
                DialogMute::Explicit(MuteSetting::Forever),
                DialogMute::Explicit(MuteSetting::Audible),
                DialogMute::Inherit,
                DialogMute::Unknown,
            ] {
                m.ingest(m.scope, Event::DialogMute { peer, mute });
                let marked = matches!(mute, DialogMute::Explicit(MuteSetting::Forever));
                let mut out = ctx.run_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(224., 360.))),
                        ..Default::default()
                    },
                    |ui| list(ui, &mut m, &settings, p, None),
                );
                out.textures_delta.clear();
                let row = ctx.read_response(id).unwrap().rect;
                let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
                let node = &nodes
                    .iter()
                    .find(|(key, _)| *key == id.accesskit_id())
                    .unwrap()
                    .1;
                assert_eq!(node.label(), Some(m.dialogs[index].title.as_str()));
                assert_eq!(
                    node.description(),
                    marked.then_some("Уведомления отключены бессрочно")
                );
                let text = |value: &str| {
                    out.shapes
                        .iter()
                        .find_map(|s| match &s.shape {
                            Shape::Text(t) if t.galley.text() == value => {
                                Some((t.pos, s.clip_rect))
                            }
                            _ => None,
                        })
                        .unwrap()
                };
                let pin = pos2(row.right() - 19., row.center().y - 11.);
                assert_eq!(
                    out.shapes.iter().any(
                        |s| matches!(&s.shape, Shape::Circle(c) if c.radius == 3. && c.center.distance(pin) < 0.6)
                    ),
                    pinned
                );
                let unread = text("7");
                let preview = text(&m.dialogs[index].preview);
                let layout = (row, unread, preview);
                assert_eq!(*geometry.get_or_insert(layout), layout);
                let slashes: Vec<_> = out
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        Shape::LineSegment { points, stroke }
                            if stroke.color == p.muted && row.contains(points[0]) =>
                        {
                            Some(points)
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(slashes.len(), usize::from(marked));
                if let Some([a, b]) = slashes.first() {
                    assert!(text(&m.dialogs[index].title).1.right() < a.x);
                    assert!(b.y < unread.0.y);
                    assert!(!pinned || b.x < pin.x - 3.);
                }
            }
        }
        assert_eq!(m.primary, Some(PeerId(1)));
        assert_eq!(m.dialogs[index].unread, 7);
        assert!(m.commands.is_empty());
    }

    #[test]
    fn repaint_once_at_first_fractional_expiry_and_stop_when_only_forever_remains() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        for _ in 0..3 {
            ctx.run_ui(RawInput::default(), |_| {})
                .drop_without_applying_deltas();
        }
        for (now, delay) in [
            (100_750, Duration::from_millis(250)),
            (101_000, Duration::from_secs(3)),
            (104_000, Duration::MAX),
        ] {
            let mut out = ctx.run_ui(RawInput::default(), |ui| {
                let mut badges = Badges {
                    sampled: Some(Duration::from_millis(now)),
                    earliest: None,
                };
                assert_eq!(badges.now(), Some((now / 1000) as i64));
                for until in [i64::MAX, 104, 101] {
                    let (r, row) = ui.allocate_exact_size(vec2(224., 54.), Sense::click());
                    badges.paint(ui, &row, false, Color32::RED, until, &mut ui.painter_at(r));
                }
                badges.schedule(ui.ctx());
            });
            out.textures_delta.clear();
            assert_eq!(out.viewport_output[&ViewportId::ROOT].repaint_delay, delay);
            let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
            assert_eq!(
                nodes
                    .iter()
                    .filter(|(_, n)| n.description() == Some("Уведомления временно отключены"))
                    .count(),
                usize::from(now < 104_000) + usize::from(now < 101_000)
            );
        }
    }
}
