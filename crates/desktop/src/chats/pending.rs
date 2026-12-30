// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{
    model::{Model, short_line},
    theme::Palette,
};
use eframe::egui::{Button, Frame, Label, Margin, Panel, RichText, ScrollArea, TextStyle, Ui};
use oblique_telegram::{Command, PeerId};

pub(super) fn row_height(ui: &Ui) -> f32 {
    ui.text_style_height(&TextStyle::Body)
        + ui.spacing().item_spacing.y
        + ui.spacing().interact_size.y
}

pub(super) fn show(ui: &mut Ui, m: &mut Model, peer: PeerId, unavailable: bool, p: Palette) {
    let items = || m.pending.iter().filter(|item| item.peer == peer);
    let count = items().count();
    if count == 0 {
        return;
    }
    let group = m.dialog(peer).and_then(|d| d.group.as_deref());
    let hide = p.streamer.elsewhere(peer, group);
    // Reserve at most two rows even when the server is unreachable. The
    // preview is display-only. Retry always refers to the complete intent.
    let row = row_height(ui);
    // Keep room for history in short windows with a reply or warning.
    let pair = 2. * row + ui.spacing().item_spacing.y;
    let single = count == 1 || ui.available_height() < pair + row;
    let height = if single { row } else { pair };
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
            if count == 1 || (!single && count == 2) {
                area = area.vertical_scroll_offset(0.);
            }
            area.min_scrolled_height(height)
                .max_height(height)
                .show_rows(ui, row, count, |ui, range| {
                    for item in items().skip(range.start).take(range.len()) {
                        ui.push_id((m.scope, peer, item.id), |ui| {
                            // Always describe the stored intent, even if the
                            // next draft has different options.
                            let status = match (item.options.silent, item.options.no_webpage) {
                                (false, false) => "Ожидает подтверждения",
                                (true, false) => "Ожидает · без звука",
                                (false, true) => "Ожидает · без превью",
                                (true, true) => "Ожидает · без звука · без превью",
                            };
                            let can_retry = item.options.check_schedule().is_ok();
                            let time = item.options.schedule_date.map_or_else(String::new, |date| {
                                let date = super::schedule::label(date);
                                if can_retry {
                                    format!("{date} · ")
                                } else {
                                    format!("Повтор недоступен · {date} · ")
                                }
                            });
                            ui.add(
                                Label::new(
                                    RichText::new(format!(
                                        "{time}{status}  {}",
                                        hide.text(&short_line(&item.text, 36))
                                    ))
                                    .color(p.muted),
                                )
                                .truncate()
                                .selectable(false),
                            );
                            ui.horizontal(|ui| {
                                if ui
                                    .add_enabled(!unavailable && can_retry, Button::new("Повторить").small())
                                    .clicked()
                                {
                                    m.commands.push(Command::Retry(item.id));
                                }
                                if ui.small_button("Отменить повтор")
                                    .on_hover_text("Убрать из локальной очереди. Это не отменяет отправку, уже принятую Telegram.")
                                    .clicked() {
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
                    options: Default::default(),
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
    fn search_reply_and_multiline_warning_leave_retry_and_options_visible() {
        let ctx = Context::default();
        let mut model = queue(2);
        model.drafts.insert(CHAT.0, "Черновик".into());
        model.update_composer(&ctx, CHAT, format!("pin=0000{}", "\nтекст".repeat(30)));
        assert!(model.guard.transient(CHAT));
        model.replies.insert(CHAT, oblique_telegram::MessageId(1));
        chat_keys::show_search(&ctx, model.scope, CHAT, true);
        for _ in 0..4 {
            render(&ctx, &mut model, vec![]).drop_without_applying_deltas();
        }
        let frame = render(&ctx, &mut model, vec![]);
        let editor = ctx
            .read_response(chat_keys::composer_id(model.scope, CHAT))
            .unwrap()
            .interact_rect;
        let search = hit(&frame, "Найти");
        let retry = hit(&frame, "Повторить");
        let reply = hit(&frame, "Отменить");
        let restore = hit(&frame, "Вернуть черновик");
        let options = hit(&frame, "Без превью ссылок");
        assert!(search.y < retry.y && retry.y < reply.y && reply.y < restore.y);
        assert!(restore.y < options.y && options.y < editor.top());
        assert!(editor.is_positive() && editor.bottom() <= 480.);
        assert!(model.commands.is_empty());
        frame.drop_without_applying_deltas();
    }

    #[test]
    fn options_are_clickable_in_a_narrow_pane_and_pending_keeps_its_own_flags() {
        use egui::{Event as Input, Modifiers};
        use oblique_telegram::{Command, SendOptions};
        let ctx = Context::default();
        let mut model = queue(0);
        model.drafts.insert(CHAT.0, "https://example.test".into());
        model.ingest(
            model.scope,
            Event::Pending {
                options: SendOptions {
                    silent: true,
                    no_webpage: false,
                    schedule_date: None,
                },
                request: None,
                peer: CHAT,
                random_id: 7,
                text: "Тест".into(),
            },
        );
        let editor = chat_keys::composer_id(model.scope, CHAT);
        for _ in 0..2 {
            render(&ctx, &mut model, vec![]).drop_without_applying_deltas();
        }
        for caption in ["Без звука", "Без превью ссылок"] {
            let frame = render(&ctx, &mut model, vec![]);
            let pos = hit(&frame, caption);
            hit(&frame, "Ожидает · без звука  Тест");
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
            assert!(ctx.memory(|mem| mem.has_focus(editor)));
            assert!(model.commands.is_empty());
        }
        model.request_send(CHAT);
        assert!(
            matches!(model.commands.as_slice(), [Command::Send {options, ..}]
            if options.silent && options.no_webpage)
        );
        let frame = render(&ctx, &mut model, vec![]);
        hit(&frame, "Ожидает · без звука  Тест");
        frame.drop_without_applying_deltas();
    }

    #[test]
    fn stale_schedule_blocks_retry_but_still_allows_local_abort() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut model = queue(1);
        model.pending[0].options.schedule_date = Some(1);
        let mut frame = render(&ctx, &mut model, vec![]);
        let nodes = frame.platform_output.accesskit_update.take().unwrap().nodes;
        frame.drop_without_applying_deltas();
        for (name, disabled) in [("Повторить", true), ("Отменить повтор", false)]
        {
            let node = nodes.iter().find(|(_, n)| n.label() == Some(name)).unwrap();
            assert_eq!(node.1.is_disabled(), disabled);
        }
        assert!(model.commands.is_empty());
    }

    #[test]
    fn schedule_menu_binds_time_to_this_chat_without_sending_and_can_be_cleared() {
        let ctx = Context::default();
        let mut model = queue(0);
        model.drafts.insert(CHAT.0, "test".into());
        let click = |model: &mut Model, title: &str| {
            for _ in 0..3 {
                render(&ctx, model, vec![]).drop_without_applying_deltas();
            }
            let frame = render(&ctx, model, vec![]);
            let pos = hit(&frame, title);
            frame.drop_without_applying_deltas();
            let button = |pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            };
            render(
                &ctx,
                model,
                vec![egui::Event::PointerMoved(pos), button(true)],
            )
            .drop_without_applying_deltas();
            render(&ctx, model, vec![button(false)]).drop_without_applying_deltas();
        };
        click(&mut model, "Без звука");
        click(&mut model, "Отложить");
        click(&mut model, "Через 10 минут");
        let selected = model.send_options(CHAT);
        let date = selected.schedule_date.unwrap();
        assert!(selected.silent && selected.check_schedule().is_ok());
        assert!(model.send_options(PeerId(2)).schedule_date.is_none());
        click(&mut model, &crate::chats::schedule::label(date));
        click(&mut model, "Снять отсрочку");
        let after = model.send_options(CHAT);
        assert!(after.silent && after.schedule_date.is_none());
        assert_eq!(model.composer(CHAT), "test");
        assert!(model.commands.is_empty());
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
