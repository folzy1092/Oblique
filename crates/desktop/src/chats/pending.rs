// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{
    model::{Model, held::Waits, short_line, stored_forward::StoredForward},
    theme::Palette,
};
use eframe::egui::{
    Button, Frame, Id, Label, Margin, Panel, Response, RichText, ScrollArea, TextStyle, Ui,
};
use oblique_telegram::{Command, ForwardOutcome, MessageId, PeerId};
use std::time::Duration;

use super::{presence::messages, question::meant};

const WAIT: &str = "Дождитесь ответа Telegram.";
/// Telegram does not say for how long it remembers a repeated forward.
const CHECK_FIRST: &str = "Сначала проверьте, не дошла ли пересылка до этого чата.";

/// A line which comes or goes moves the others below the pointer, and so does a
/// window which closes. A second click was not meant for them.
const SETTLE: f64 = 0.5;

/// A stored forward names neither the messages nor their chat.
fn forwarded(forward: &StoredForward, silent: bool, time: &str, status: &str) -> String {
    let count = u32::try_from(forward.left).unwrap_or(u32::MAX);
    let count = messages(count);
    let status = match super::forward::trouble(forward.outcome) {
        _ if forward.under_way => "Пересылаем…".into(),
        None => status.into(),
        // It was taken before, so nothing is left in doubt.
        Some(reason) if !forward.doubt || forward.outcome == ForwardOutcome::Known => reason,
        // The reason is only about the last attempt.
        Some(reason) => {
            let silent = if silent { " · без звука" } else { "" };
            format!("Не подтверждена{silent} · повтор не удался: {reason}")
        }
    };
    format!("Пересылка · {count} · {time}{status}")
}

/// Whether the lines of this chat have been on the screen for long enough, with
/// nothing in front of them and without a change.
fn settled(ui: &Ui, m: &Model, peer: PeerId) -> bool {
    let own = m.pending.iter().filter(|item| item.peer == peer);
    let ids: Vec<_> = own.map(|item| item.id).collect();
    if ids.is_empty() {
        return false;
    }
    let now = ui.input(|i| i.time);
    let pass = ui.ctx().cumulative_pass_nr();
    let covered = ui.memory(|memory| memory.top_modal_layer().is_some());
    let key = Id::unique(("pending-lines", m.scope, peer));
    let since = ui.data_mut(|data| {
        let (shown, since, last) = data.get_temp_mut_or(key, (vec![], now, pass));
        // In a narrow window the list of chats can have stood here instead.
        if covered || *last + 1 < pass || *shown != ids {
            (*shown, *since) = (ids, now);
        }
        *last = pass;
        *since
    });
    let left = SETTLE - (now - since);
    if left > 0. {
        ui.request_repaint_after(Duration::from_secs_f64(left));
    }
    left <= 0.
}

pub(super) fn row_height(ui: &Ui) -> f32 {
    ui.text_style_height(&TextStyle::Body)
        + ui.spacing().item_spacing.y
        + ui.spacing().interact_size.y
}

pub(super) fn show(ui: &mut Ui, m: &mut Model, peer: PeerId, unavailable: bool, p: Palette) {
    let items = || m.pending.iter().filter(|item| item.peer == peer);
    let count = items().count();
    let preparing = m.send_requested.get(&peer);
    let follows = m.sends_next(peer);
    let waits = m.offline();
    let settled = settled(ui, m, peer);
    if count == 0 && preparing.is_none() {
        return;
    }
    let group = m.dialog(peer).and_then(|d| d.group.as_deref());
    let hide = p.streamer.elsewhere(peer, group);
    let answer = |id: Option<MessageId>| {
        let line = id.and_then(|id| super::reply_line(m, peer, id, &p));
        line.map_or_else(String::new, |line| {
            format!(" · ответ на «{}»", short_line(&line, 24))
        })
    };
    // Reserve at most two rows even when the server is unreachable. The
    // preview is display-only. Retry always refers to the complete intent.
    let row = row_height(ui);
    // Keep room for history in short windows with a reply or warning.
    let pair = 2. * row + ui.spacing().item_spacing.y;
    let single = preparing.is_some() || count == 1 || ui.available_height() < pair + row;
    let height = if single { row } else { pair };
    // Keep preparation visible outside the scroll area. Only stored
    // intents have an id and can be retried or removed.
    let strip = if preparing.is_some() {
        let line = ui.text_style_height(&TextStyle::Body);
        if count == 0 {
            line
        } else {
            line + ui.spacing().item_spacing.y + row
        }
    } else {
        height
    };
    let mut command = None;
    // Lay out this strip above the editor. An arriving or acknowledged
    // intent must not move the editor or its send button under the pointer.
    Panel::bottom(("pending", m.scope, peer))
        .exact_size(strip)
        .show_separator_line(false)
        .frame(
            Frame::new()
                .fill(p.surface)
                .inner_margin(Margin::symmetric(9, 0)),
        )
        .show(ui, |ui| {
            if let Some(submitted) = preparing {
                let mut status = "Подготовка…".to_owned();
                if follows {
                    status.push_str(" Следующее уйдёт сразу за ним.");
                }
                if !unavailable
                    && let Some(text) = submitted.preparing_preview()
                {
                    status.push_str("  ");
                    status.push_str(hide.text(&short_line(text, 36)));
                }
                // The own words tell two answers apart, so they come first.
                status.push_str(&answer(submitted.reply));
                ui.add(
                    Label::new(RichText::new(status).color(p.muted))
                        .truncate()
                        .selectable(false),
                );
                if count == 0 {
                    return;
                }
            }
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
                            let busy = item.forward.as_ref().is_some_and(|f| f.under_way);
                            let time = item.options.schedule_date.map_or_else(String::new, |date| {
                                let date = super::schedule::label(date);
                                if can_retry {
                                    format!("{date} · ")
                                } else {
                                    format!("Повтор недоступен · {date} · ")
                                }
                            });
                            let line = match &item.forward {
                                Some(forward) => {
                                    forwarded(forward, item.options.silent, &time, status)
                                }
                                None => format!(
                                    "{time}{status}  {}{}",
                                    hide.text(&short_line(&item.text, 36)),
                                    answer(item.reply_to)
                                ),
                            };
                            ui.add(
                                Label::new(RichText::new(line).color(p.muted))
                                .truncate()
                                .selectable(false),
                            );
                            ui.horizontal(|ui| {
                                let why = |button: Response| match waits {
                                    None if busy => button.on_disabled_hover_text(WAIT),
                                    _ => Waits::over(waits, button),
                                };
                                let ready = waits.is_none() && !busy && settled;
                                let retry = Button::new("Повторить").small();
                                let retry =
                                    ui.add_enabled(ready && !unavailable && can_retry, retry);
                                let mut retry = why(retry);
                                if item.forward.is_some() {
                                    retry = retry.on_hover_text(CHECK_FIRST);
                                }
                                if meant(&retry) {
                                    command = Some(match item.forward {
                                        Some(_) => Command::RetryForward(item.id),
                                        None => Command::Retry(item.id),
                                    });
                                }
                                let abort = Button::new("Отменить повтор").small();
                                let abort = ui
                                    .add_enabled(ready, abort)
                                    .on_hover_text("Убрать из локальной очереди. Это не отменяет отправку, уже принятую Telegram.");
                                if meant(&why(abort)) {
                                    command = Some(Command::Abort(item.id));
                                }
                            });
                        });
                    }
                });
        });
    if let Some(Command::RetryForward(id)) = command {
        let mut items = m.pending.iter_mut().filter(|item| item.id == id);
        if let Some(forward) = items.next().and_then(|item| item.forward.as_mut()) {
            forward.under_way = true;
        }
    }
    m.commands.extend(command);
}

#[cfg(test)]
mod tests {
    use crate::model::held::OFFLINE;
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
                    reply_to: None,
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
        // Two clicks are far from a double click.
        render_after(ctx, model, events, 0.2)
    }

    fn render_after(
        ctx: &Context,
        model: &mut Model,
        events: Vec<egui::Event>,
        seconds: f64,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            focused: true,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(420., 480.))),
            time: Some(ctx.input(|i| i.time) + seconds),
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

    /// The window was busy, and egui gives the click to the place where the
    /// pointer has gone in the meantime.
    #[test]
    fn a_click_on_one_button_never_counts_for_the_other() {
        use oblique_telegram::Command::{Abort, Retry};
        const BOTH: [&str; 2] = ["Повторить", "Отменить повтор"];
        for (n, label) in BOTH.into_iter().enumerate() {
            let ctx = Context::default();
            let mut m = queue(1);
            for _ in 0..4 {
                render(&ctx, &mut m, vec![]).drop_without_applying_deltas();
            }
            let frame = render(&ctx, &mut m, vec![]);
            let (pos, end) = (hit(&frame, label), hit(&frame, BOTH[1 - n]));
            frame.drop_without_applying_deltas();
            m.commands.clear();
            let part = |pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: Default::default(),
            };
            let whole = vec![egui::Event::PointerMoved(pos), part(true), part(false)];
            let answers = |m: &Model| {
                let commands = m.commands.iter();
                commands
                    .filter(|c| matches!(c, Abort(_) | Retry(_)))
                    .count()
            };
            let mut events = whole.clone();
            events.push(egui::Event::PointerMoved(end));
            render(&ctx, &mut m, events).drop_without_applying_deltas();
            assert_eq!(answers(&m), 0, "{label}");
            // Later than a double click would come.
            for _ in 0..30 {
                render(&ctx, &mut m, vec![]).drop_without_applying_deltas();
            }
            render(&ctx, &mut m, whole).drop_without_applying_deltas();
            assert_eq!(answers(&m), 1, "{label}");
        }
    }

    fn prepare(ctx: &Context, model: &mut Model, text: &str) -> oblique_telegram::Command {
        model.update_composer(ctx, CHAT, text.into());
        model.request_send(CHAT);
        model.confirm_send();
        let cmd = model.commands.pop().unwrap();
        assert!(matches!(
            &cmd,
            oblique_telegram::Command::Send { peer: CHAT, .. }
        ));
        cmd
    }

    fn labels(frame: &egui::FullOutput) -> impl Iterator<Item = &str> {
        frame.shapes.iter().filter_map(|s| match &s.shape {
            Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        })
    }

    #[test]
    fn preparing_hands_off_one_preview_to_pending_without_moving_the_editor() {
        let ctx = Context::default();
        let mut m = queue(0);
        let editor = chat_keys::composer_id(m.scope, CHAT);
        for _ in 0..3 {
            render(&ctx, &mut m, vec![]).drop_without_applying_deltas();
        }
        let original = ctx.read_response(editor).unwrap().rect;
        let cmd = prepare(&ctx, &mut m, "Первая\nстрока");
        m.update_composer(&ctx, CHAT, "Следующая".into());
        let frame = render(&ctx, &mut m, vec![]);
        hit(&frame, "Подготовка…  Первая строка");
        assert!(!labels(&frame).any(|s| matches!(s, "Повторить" | "Отменить повтор")));
        assert_eq!(ctx.read_response(editor).unwrap().rect, original);
        frame.drop_without_applying_deltas();
        let oblique_telegram::Command::Send {
            request,
            text,
            options,
            ..
        } = &cmd
        else {
            unreachable!()
        };
        m.ingest(
            m.scope,
            Event::Pending {
                reply_to: None,
                options: *options,
                request: Some(*request),
                peer: CHAT,
                random_id: 7,
                text: text.clone(),
            },
        );
        let frame = render(&ctx, &mut m, vec![]);
        hit(&frame, "Ожидает подтверждения  Первая строка");
        hit(&frame, "Повторить");
        assert!(!labels(&frame).any(|s| s.starts_with("Подготовка…")));
        assert_eq!(labels(&frame).filter(|s| s.contains("Первая")).count(), 1);
        assert_eq!(ctx.read_response(editor).unwrap().rect, original);
        assert!(m.commands.is_empty());
        frame.drop_without_applying_deltas();
    }

    #[test]
    fn a_private_submission_stays_hidden_after_new_input_and_a_refusal_clears_the_status() {
        for secret in ["pin=0000", "фрагмент"] {
            private_submission(secret);
        }
    }

    fn private_submission(secret: &str) {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut m = queue(0);
        // Even a fragment no longer matching a signature stays volatile.
        m.update_composer(&ctx, CHAT, "pin=0000".into());
        let cmd = prepare(&ctx, &mut m, secret);
        assert!(m.guard.transient(CHAT));
        m.update_composer(&ctx, CHAT, "Обычное сообщение".into());
        assert!(!m.guard.transient(CHAT));
        let mut frame = render(&ctx, &mut m, vec![]);
        hit(&frame, "Подготовка…");
        assert!(!labels(&frame).any(|s| s.contains(secret)));
        let nodes = frame.platform_output.accesskit_update.take().unwrap().nodes;
        for (_, node) in nodes {
            assert!(
                ![node.label(), node.value(), node.description()]
                    .into_iter()
                    .flatten()
                    .any(|s| s.contains(secret))
            );
        }
        frame.drop_without_applying_deltas();
        m.ingest(
            m.scope,
            cmd.failure_scope().failed(oblique_telegram::Failure::Busy),
        );
        let frame = render(&ctx, &mut m, vec![]);
        assert!(!labels(&frame).any(|s| s.contains(secret) || s.starts_with("Подготовка…")));
        assert_eq!(m.composer(CHAT), "Обычное сообщение");
        assert!(m.commands.is_empty());
        frame.drop_without_applying_deltas();
    }

    #[test]
    fn preparing_is_short_and_visible_above_a_long_queue_only_in_its_chat() {
        let ctx = Context::default();
        let mut m = queue(128);
        let text = format!("Старт{}Хвост", "\n".repeat(34));
        let _cmd = prepare(&ctx, &mut m, &text);
        for _ in 0..2 {
            render(&ctx, &mut m, vec![]).drop_without_applying_deltas();
        }
        let frame = render(&ctx, &mut m, vec![]);
        let status = hit(&frame, "Подготовка…  Старт…");
        let retry = hit(&frame, "Повторить");
        assert!(status.y < retry.y);
        hit(&frame, "Отменить повтор");
        assert!(m.commands.is_empty());
        frame.drop_without_applying_deltas();
        m.dialogs.iter_mut().find(|d| d.peer == CHAT).unwrap().group =
            Some(oblique_telegram::GroupInfo::Unavailable.into());
        let frame = render(&ctx, &mut m, vec![]);
        hit(&frame, "Подготовка…");
        assert!(!labels(&frame).any(|s| s.starts_with("Подготовка…  Старт")));
        frame.drop_without_applying_deltas();
        m.open(PeerId(2));
        let frame = render(&ctx, &mut m, vec![]);
        assert!(!labels(&frame).any(|s| s.starts_with("Подготовка…")));
        frame.drop_without_applying_deltas();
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
                reply_to: None,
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
        for _ in 0..3 {
            render(&ctx, &mut model, vec![]).drop_without_applying_deltas();
        }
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
    fn a_stored_forward_is_repeated_only_by_a_press_and_once_at_a_time() {
        use oblique_telegram::{Command, ForwardOutcome, ForwardStop, SendOptions, SourceBar};
        let ctx = Context::default();
        let mut m = queue(0);
        let scope = m.scope;
        m.ingest(
            scope,
            Event::ForwardPending {
                request: None,
                peer: CHAT,
                random_id: 7,
                left: 3,
                options: SendOptions {
                    silent: true,
                    ..Default::default()
                },
            },
        );
        let line = |left, outcome| Event::ForwardLine {
            random_id: 7,
            left,
            outcome,
        };
        for _ in 0..3 {
            render(&ctx, &mut m, vec![]).drop_without_applying_deltas();
        }
        let press = |m: &mut Model, caption: &str| {
            let frame = render(&ctx, m, vec![]);
            let pos = hit(&frame, caption);
            frame.drop_without_applying_deltas();
            for pressed in [true, false] {
                let button = egui::Event::PointerButton {
                    pos,
                    pressed,
                    button: egui::PointerButton::Primary,
                    modifiers: egui::Modifiers::NONE,
                };
                let events = vec![egui::Event::PointerMoved(pos), button];
                render(&ctx, m, events).drop_without_applying_deltas();
            }
        };
        let shown = |m: &mut Model, text: &str| {
            let frame = render(&ctx, m, vec![]);
            let found = labels(&frame).any(|label| label == text);
            frame.drop_without_applying_deltas();
            assert!(found, "{text}");
        };
        shown(&mut m, "Пересылка · 3 сообщения · Ожидает · без звука");
        assert!(m.commands.is_empty());

        press(&mut m, "Повторить");
        assert!(matches!(m.commands[..], [Command::RetryForward(7)]));
        shown(&mut m, "Пересылка · 3 сообщения · Пересылаем…");
        // Neither button does anything until the answer.
        press(&mut m, "Повторить");
        press(&mut m, "Отменить повтор");
        assert_eq!(m.commands.len(), 1);
        let bar = ForwardStop::Message(oblique_telegram::MessageId(5), SourceBar::Changed);
        m.ingest(scope, line(None, ForwardOutcome::NotSent(bar)));
        // Nobody knows more about the attempts before.
        shown(
            &mut m,
            "Пересылка · 3 сообщения · Не подтверждена · без звука · повтор не удался: Сообщение изменилось или удалено.",
        );
        m.ingest(scope, line(Some(1), ForwardOutcome::Unknown));
        shown(&mut m, "Пересылка · 1 сообщение · Ожидает · без звука");

        // The command has not even reached the worker.
        press(&mut m, "Повторить");
        let busy = Command::RetryForward(7).failure_scope();
        m.ingest(scope, busy.failed(oblique_telegram::Failure::Busy));
        assert!(!m.pending[0].forward.as_ref().unwrap().under_way);
        press(&mut m, "Отменить повтор");
        assert!(matches!(
            m.commands[..],
            [_, Command::RetryForward(7), Command::Abort(7)]
        ));

        // Telegram has not taken this one, so there is nothing to doubt.
        let first = m.pending[0].forward.as_mut().unwrap();
        (first.doubt, first.under_way) = (false, true);
        m.ingest(scope, line(None, ForwardOutcome::Waits(30)));
        let wait = crate::errors::network(oblique_telegram::Failure::FloodWait(30));
        shown(&mut m, &format!("Пересылка · 1 сообщение · {wait}"));
    }

    fn forward(m: &mut Model, id: i64) {
        let line = Event::ForwardPending {
            request: None,
            peer: CHAT,
            random_id: id,
            left: 1,
            options: Default::default(),
        };
        m.ingest(m.scope, line);
    }

    #[test]
    fn a_button_which_waits_says_what_for() {
        use oblique_telegram::Auth;
        for (busy, auth, reason) in [
            (true, Auth::Authorized, super::WAIT),
            (false, Auth::Offline, OFFLINE),
            (true, Auth::Offline, OFFLINE),
        ] {
            for caption in ["Повторить", "Отменить повтор"] {
                let ctx = Context::default();
                let mut m = queue(0);
                forward(&mut m, 7);
                m.pending[0].forward.as_mut().unwrap().under_way = busy;
                m.auth = auth;
                for _ in 0..3 {
                    render(&ctx, &mut m, vec![]).drop_without_applying_deltas();
                }
                let frame = render(&ctx, &mut m, vec![]);
                let over = egui::Event::PointerMoved(hit(&frame, caption));
                frame.drop_without_applying_deltas();
                render(&ctx, &mut m, vec![over]).drop_without_applying_deltas();
                for _ in 0..8 {
                    render(&ctx, &mut m, vec![]).drop_without_applying_deltas();
                }
                let frame = render(&ctx, &mut m, vec![]);
                let other = if reason == super::WAIT {
                    OFFLINE
                } else {
                    super::WAIT
                };
                let hint = |text: &str| labels(&frame).any(|label| label == text);
                assert!(hint(reason) && !hint(other), "{caption} {busy} {auth:?}");
                frame.drop_without_applying_deltas();
            }
        }
    }

    /// The worker answers between the two clicks, and the next line comes under
    /// the pointer.
    #[test]
    fn a_double_click_takes_only_one_line_away() {
        use oblique_telegram::Command;
        for forwards in [false, true] {
            for lines in 2..=4 {
                let ctx = Context::default();
                let mut m = queue(if forwards { 0 } else { lines });
                for id in 1..=lines {
                    if forwards {
                        forward(&mut m, id);
                    }
                }
                for _ in 0..3 {
                    render(&ctx, &mut m, vec![]).drop_without_applying_deltas();
                }
                let frame = render(&ctx, &mut m, vec![]);
                let pos = hit(&frame, "Отменить повтор");
                frame.drop_without_applying_deltas();
                let mut gone = vec![];
                let mut click = |m: &mut Model| {
                    for pressed in [true, false] {
                        let button = egui::Event::PointerButton {
                            pos,
                            pressed,
                            button: egui::PointerButton::Primary,
                            modifiers: egui::Modifiers::NONE,
                        };
                        let events = vec![egui::Event::PointerMoved(pos), button];
                        render_after(&ctx, m, events, 0.03).drop_without_applying_deltas();
                    }
                    for command in std::mem::take(&mut m.commands) {
                        let Command::Abort(id) = command else {
                            panic!("only one button was pressed")
                        };
                        gone.push(id);
                        m.ingest(m.scope, Event::Aborted(id));
                    }
                    render_after(&ctx, m, vec![], 0.03).drop_without_applying_deltas();
                };
                click(&mut m);
                click(&mut m);
                assert_eq!(gone.len(), 1, "{lines} lines, forwards: {forwards}");
                // A while later it is meant.
                for _ in 0..4 {
                    render(&ctx, &mut m, vec![]).drop_without_applying_deltas();
                }
                let frame = render(&ctx, &mut m, vec![]);
                let pos = hit(&frame, "Отменить повтор");
                frame.drop_without_applying_deltas();
                for pressed in [true, false] {
                    let button = egui::Event::PointerButton {
                        pos,
                        pressed,
                        button: egui::PointerButton::Primary,
                        modifiers: egui::Modifiers::NONE,
                    };
                    let events = vec![egui::Event::PointerMoved(pos), button];
                    render(&ctx, &mut m, events).drop_without_applying_deltas();
                }
                assert_eq!(m.commands.len(), 1);
            }
        }
    }

    #[test]
    fn a_line_which_arrives_moves_the_buttons_and_they_wait_again() {
        let ctx = Context::default();
        let mut m = queue(0);
        let click = |pos| {
            let button = |pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            };
            vec![egui::Event::PointerMoved(pos), button(true), button(false)]
        };
        for id in 1..=3 {
            forward(&mut m, id);
            render_after(&ctx, &mut m, vec![], 0.03).drop_without_applying_deltas();
            let frame = render_after(&ctx, &mut m, vec![], 0.03);
            let place = hit(&frame, "Отменить повтор");
            frame.drop_without_applying_deltas();
            render_after(&ctx, &mut m, click(place), 0.03).drop_without_applying_deltas();
            assert!(m.commands.is_empty(), "{id} lines");
            for _ in 0..4 {
                render(&ctx, &mut m, vec![]).drop_without_applying_deltas();
            }
            render(&ctx, &mut m, click(place)).drop_without_applying_deltas();
            assert_eq!(std::mem::take(&mut m.commands).len(), 1, "{id} lines");
        }
        // The way from one button to the other in a busy frame.
        let frame = render(&ctx, &mut m, vec![]);
        let [retry, abort] = ["Повторить", "Отменить повтор"].map(|label| hit(&frame, label));
        frame.drop_without_applying_deltas();
        for (from, to) in [(retry, abort), (abort, retry)] {
            let mut events = click(from);
            events.push(egui::Event::PointerMoved(to));
            render(&ctx, &mut m, events).drop_without_applying_deltas();
            assert!(m.commands.is_empty());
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
