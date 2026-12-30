// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{
    model::{Model, short_line},
    theme::Palette,
};
use eframe::egui::{Button, Frame, Label, Margin, Panel, RichText, ScrollArea, TextStyle, Ui};
use oblique_telegram::{Command, PeerId};

pub(super) fn show(ui: &mut Ui, m: &mut Model, peer: PeerId, unavailable: bool, p: Palette) {
    let items = || m.pending.iter().filter(|item| item.peer == peer);
    let count = items().count();
    if count == 0 {
        return;
    }
    // Reserve at most two rows even when the server is unreachable. The
    // preview is display-only. Retry always refers to the complete intent.
    let row = ui.text_style_height(&TextStyle::Body)
        + ui.spacing().item_spacing.y
        + ui.spacing().interact_size.y;
    let height = if count == 1 {
        row
    } else {
        2. * row + ui.spacing().item_spacing.y
    };
    // Lay out this strip above the editor. An arriving or acknowledged
    // intent must not move the editor or its send button under the pointer.
    Panel::bottom(("pending", m.scope, peer))
        .exact_size(height)
        .show_separator_line(false)
        .frame(
            Frame::new()
                .fill(p.surface)
                .inner_margin(Margin::symmetric(9, 0)),
        )
        .show(ui, |ui| {
            // Discard the previous offset immediately when the queue shrinks
            // to fit. Otherwise the sole remaining row disappears for a frame.
            let mut area = ScrollArea::vertical().id_salt(("queue", m.scope, peer));
            if count <= 2 {
                area = area.vertical_scroll_offset(0.);
            }
            area.min_scrolled_height(height)
                .max_height(height)
                .show_rows(ui, row, count, |ui, range| {
                    for item in items().skip(range.start).take(range.len()) {
                        ui.push_id((m.scope, peer, item.id), |ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(format!(
                                        "Ожидает подтверждения  {}",
                                        short_line(&item.text, 36)
                                    ))
                                    .color(p.muted),
                                )
                                .truncate()
                                .selectable(false),
                            );
                            ui.horizontal(|ui| {
                                if ui
                                    .add_enabled(!unavailable, Button::new("Повторить").small())
                                    .clicked()
                                {
                                    m.commands.push(Command::Retry(item.id));
                                }
                                if ui.small_button("Отменить повтор").clicked() {
                                    m.commands.push(Command::Abort(item.id));
                                }
                            });
                        });
                    }
                });
        });
}

#[cfg(test)]
mod tests {
    use crate::{
        chat_keys, chats,
        model::{Model, fixture},
        profile::Settings,
    };
    use eframe::egui::{self, Context, Pos2, Rect, Shape, vec2};
    use oblique_telegram::{AccountId, Event, PeerId, Scope};

    const CHAT: PeerId = PeerId(1);
    fn queue(count: i64) -> Model {
        let mut model = Model::new(Scope {
            account: AccountId(1),
            generation: 3,
        });
        fixture::load(&mut model, 2, 2);
        model.timelines.get_mut(&CHAT).unwrap().passive = true;
        for id in 1..=count {
            model.ingest(
                model.scope,
                Event::Pending {
                    request: None,
                    peer: CHAT,
                    random_id: id,
                    text: format!("А{}Б {id}", "\n".repeat(34)),
                },
            );
        }
        model
    }

    fn render(ctx: &Context, model: &mut Model, events: Vec<egui::Event>) -> egui::FullOutput {
        let input = egui::RawInput {
            focused: true,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(420., 480.))),
            events,
            ..Default::default()
        };
        let mut settings = Settings::default();
        let mut wallpaper = Default::default();
        ctx.run_ui(input, |ui| {
            let palette = settings.theme.palette(false);
            palette.apply(ui);
            chats::render(ui, model, &mut settings, palette, &mut wallpaper);
        })
    }

    #[test]
    fn multiline_queue_keeps_actions_and_editor_on_screen_at_minimum_size() {
        for count in [1, 128] {
            let ctx = Context::default();
            let mut model = queue(count);
            for _ in 0..2 {
                render(&ctx, &mut model, vec![]).drop_without_applying_deltas();
            }
            let frame = render(&ctx, &mut model, vec![]);
            let editor = ctx
                .read_response(chat_keys::composer_id(model.scope, CHAT))
                .unwrap()
                .interact_rect;
            assert!(
                editor.is_positive() && editor.top() > 75. && editor.bottom() <= 480.,
                "{count} messages, {editor:?}"
            );
            for caption in ["Повторить", "Отменить повтор"] {
                let visible = frame
                    .shapes
                    .iter()
                    .filter(|s| {
                        let Shape::Text(t) = &s.shape else {
                            return false;
                        };
                        let bounds = t.visual_bounding_rect();
                        t.galley.text() == caption
                            && bounds.top() > 74.
                            && bounds.bottom() < editor.top()
                            && s.clip_rect.contains_rect(bounds)
                    })
                    .count();
                assert_eq!(
                    visible,
                    count.min(2) as usize,
                    "{caption} with {count} messages, {editor:?}"
                );
            }
            assert!(model.commands.is_empty());
            assert_eq!(model.pending.len(), count as usize);
            frame.drop_without_applying_deltas();
        }
    }
    fn hit(frame: &egui::FullOutput, caption: &str) -> Pos2 {
        frame
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t)
                    if t.galley.text() == caption
                        && s.clip_rect.contains_rect(t.visual_bounding_rect()) =>
                {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .next_back()
            .expect("fully visible button")
    }

    #[test]
    fn scroll_and_click_last_intent_without_shifting_composer() {
        use egui::{Event as Input, Modifiers};
        use oblique_telegram::Command;
        let ctx = Context::default();
        let mut model = queue(0);
        let id = chat_keys::composer_id(model.scope, CHAT);
        for _ in 0..3 {
            render(&ctx, &mut model, vec![]).drop_without_applying_deltas();
        }
        let original = ctx.read_response(id).unwrap().rect;
        model.pending = queue(128).pending;
        let frame = render(&ctx, &mut model, vec![]);
        let pos = hit(&frame, "Повторить");
        frame.drop_without_applying_deltas();
        assert_eq!(ctx.read_response(id).unwrap().rect, original);
        render(
            &ctx,
            &mut model,
            vec![
                Input::PointerMoved(pos),
                Input::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0., -100_000.),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: Modifiers::NONE,
                },
            ],
        )
        .drop_without_applying_deltas();
        for caption in ["Повторить", "Отменить повтор"] {
            for _ in 0..3 {
                render(&ctx, &mut model, vec![]).drop_without_applying_deltas();
            }
            let frame = render(&ctx, &mut model, vec![]);
            let pos = hit(&frame, caption);
            frame.drop_without_applying_deltas();
            let button = |pressed| Input::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: Modifiers::NONE,
            };
            render(
                &ctx,
                &mut model,
                vec![Input::PointerMoved(pos), button(true)],
            )
            .drop_without_applying_deltas();
            render(&ctx, &mut model, vec![button(false)]).drop_without_applying_deltas();
        }
        assert!(matches!(
            model.commands.as_slice(),
            [Command::Retry(128), Command::Abort(128)]
        ));
        assert!(model.pending[127].text.contains('\n'));
        for n in [1, 0] {
            model.pending.truncate(n);
            let frame = render(&ctx, &mut model, vec![]);
            if n == 1 {
                hit(&frame, "Отменить повтор");
            }
            frame.drop_without_applying_deltas();
            assert_eq!(ctx.read_response(id).unwrap().rect, original);
        }
    }

    #[test]
    fn losing_access_during_retry_click_does_not_abort_the_pending_item() {
        use egui::{Event as Input, Modifiers};
        let ctx = Context::default();
        let mut model = queue(1);
        for _ in 0..3 {
            render(&ctx, &mut model, vec![]).drop_without_applying_deltas();
        }
        let frame = render(&ctx, &mut model, vec![]);
        let pos = hit(&frame, "Повторить");
        frame.drop_without_applying_deltas();
        let button = |pressed| Input::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        render(
            &ctx,
            &mut model,
            vec![Input::PointerMoved(pos), button(true)],
        )
        .drop_without_applying_deltas();
        model
            .dialogs
            .iter_mut()
            .find(|d| d.peer == CHAT)
            .unwrap()
            .group = Some(oblique_telegram::GroupInfo::Unavailable.into());
        assert!(model.group_unavailable(CHAT));
        render(&ctx, &mut model, vec![button(false)]).drop_without_applying_deltas();
        assert!(model.commands.is_empty());
        assert_eq!(model.pending.len(), 1);
    }
}
