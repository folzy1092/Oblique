// SPDX-License-Identifier: GPL-3.0-or-later
//! Left-button gestures for passive text bubbles. MawGram 005e8da8,
//! history/history_inner_widget.cpp, mouseDoubleClickEvent and exteraDoubleAction.
use crate::{
    actions::{Change, Operation},
    chat_keys,
    model::Model,
    theme::{DoubleClick, Theme},
};
use eframe::egui::{self, Id, PointerButton, Response};
use oblique_telegram::PeerId;
use std::hash::{BuildHasher, RandomState};

// egui detects the second click by position and time, even if the pane or
// revision under the pointer changed. Remember one target, never its text.
#[derive(Clone)]
struct FirstClick {
    widget: Id,
    at: f64,
    action: DoubleClick,
    hasher: RandomState,
    revision: u64,
}

pub(super) fn handle(m: &mut Model, peer: PeerId, index: usize, response: &Response, theme: Theme) {
    let ctx = &response.ctx;
    let key = Id::unique("history-first-click");
    let first = ctx.data_mut(|d| {
        let prior = d.get_temp::<FirstClick>(key);
        d.remove::<FirstClick>(key);
        prior
    });
    if !super::may_copy(m, peer)
        || m.change.is_some()
        || m.guard.pending.is_some()
        || m.details.is_some()
        || m.split_pick
        || !ctx.input(super::active_window)
        || ctx.memory(|mem| mem.top_modal_layer().is_some())
        || egui::Popup::is_any_open(ctx)
        || !response
            .interact_pointer_pos()
            .is_some_and(|p| response.interact_rect.contains(p))
    {
        return;
    }
    let Some(row) = m.timelines.get(&peer).and_then(|t| t.rows.get(index)) else {
        return;
    };
    // While chats are held a reply can be chosen. It is checked before sending.
    let known = m.held.is_some() || m.confirmed(peer, row.id);
    let action = theme.double_click(row.outgoing);
    // The other actions need a text which this account may take out.
    let ordinary = row.text_kind.ordinary() && !row.text.is_empty() && super::content::free(row);
    let suits = ordinary || action == DoubleClick::Forward && super::forward::goes(row);
    // A click on a file opens it.
    if row.peer != peer || !known || row.id.0 <= 0 || row.document.is_some() || !suits {
        return;
    }
    if !action.available(row.outgoing) || action == DoubleClick::Disabled {
        return;
    }
    let now = ctx.input(|i| i.time);
    let revision = |hasher: &RandomState| {
        hasher.hash_one((
            &row.text,
            row.outgoing,
            row.date,
            row.edited,
            row.extra.mark,
        ))
    };
    if !response.double_clicked_by(PointerButton::Primary) {
        let hasher = RandomState::new();
        let first = FirstClick {
            widget: response.id,
            at: now,
            action,
            revision: revision(&hasher),
            hasher,
        };
        ctx.data_mut(|d| d.insert_temp(key, first));
        return;
    }
    let delay = ctx.options(|o| o.input_options.max_double_click_delay);
    if !first.is_some_and(|click| {
        click.widget == response.id
            && click.action == action
            && (0.0..delay).contains(&(now - click.at))
            && click.revision == revision(&click.hasher)
    }) {
        return;
    }
    let waits = match action {
        DoubleClick::Edit | DoubleClick::Forward => m.waits_for(peer, row.id),
        _ => None,
    };
    if let Some(waits) = waits {
        return m.not_yet(waits);
    }
    match action {
        DoubleClick::Reply if m.drafts_ready => {
            m.replies.insert(peer, row.id);
            ctx.memory_mut(|mem| mem.request_focus(chat_keys::composer_id(m.scope, peer)));
            ctx.request_repaint();
        }
        DoubleClick::Edit if row.outgoing => {
            m.change = Change::new(m.scope, row, Operation::Edit);
        }
        DoubleClick::Forward => super::forward::begin(m, peer, row.id),
        DoubleClick::Copy => ctx.copy_text(row.text.clone()),
        // In particular, an unavailable Edit must never toggle a reaction.
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{chats, model::fixture, profile::Settings};
    use egui::{Context, Event, FullOutput, OutputCommand, Pos2, Rect, Shape, vec2};
    use oblique_telegram::{AccountId, Event as Network, GroupInfo, MessageId, Scope, TextKind};

    const PEER: PeerId = PeerId(1);

    struct Chat {
        ctx: Context,
        model: Model,
        settings: Settings,
        occluded: bool,
    }

    impl Chat {
        fn new(incoming: DoubleClick, outgoing: DoubleClick) -> Self {
            let mut model = Model::new(Scope {
                account: AccountId(1),
                generation: 1,
            });
            fixture::load(&mut model, 2, 2);
            model.dialogs[0].read_inbox_max_id = MessageId(2);
            model.drafts.insert(PEER.0, "Черновик".into());
            let mut settings = Settings::default();
            settings.theme.double_click_incoming = incoming;
            settings.theme.double_click_outgoing = outgoing;
            Self {
                ctx: Context::default(),
                model,
                settings,
                occluded: false,
            }
        }

        // A bare egui context has no platform integration. Inspect the queued
        // output here and drop it without ever touching the system clipboard.
        fn draw(&mut self, events: Vec<Event>) -> FullOutput {
            let width = if self.model.secondary.is_some() {
                1440.
            } else {
                470.
            };
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 680.))),
                focused: true,
                events,
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .occluded = Some(self.occluded);
            let mut frame = self.ctx.run_ui(input, |ui| {
                let p = self.settings.theme.palette(false);
                p.apply(ui);
                chats::render(
                    ui,
                    &mut self.model,
                    &mut self.settings,
                    p,
                    &mut Default::default(),
                );
                crate::actions::confirm(ui.ctx(), &mut self.model, p);
            });
            frame.textures_delta.clear();
            assert!(self.model.commands.is_empty());
            assert!(self.model.send_requested.is_empty());
            assert_eq!(self.model.composer(PEER), "Черновик");
            assert!(
                !frame
                    .platform_output
                    .commands
                    .iter()
                    .any(|command| matches!(command, OutputCommand::TextSelectionSettled(_)))
            );
            frame
        }

        fn position(&mut self, peer: PeerId, index: usize) -> Pos2 {
            self.draw(vec![]);
            let frame = self.draw(vec![]);
            let row = &self.model.timelines[&peer].rows[index];
            let line = row.extra.kind.line();
            let label = if row.text.is_empty() {
                &*line
            } else {
                &row.text
            };
            frame
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == label => {
                        Some(t.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .max_by(|a, b| a.x.total_cmp(&b.x))
                .unwrap()
        }

        fn pointer(&mut self, pos: Pos2, which: PointerButton) -> FullOutput {
            let button = |pressed| Event::PointerButton {
                pos,
                pressed,
                button: which,
                modifiers: Default::default(),
            };
            let down = self.draw(vec![Event::PointerMoved(pos), button(true)]);
            assert!(
                !down
                    .platform_output
                    .commands
                    .iter()
                    .any(|c| matches!(c, OutputCommand::CopyText(_)))
            );
            self.draw(vec![button(false)])
        }

        fn click(&mut self, pos: Pos2) -> Vec<String> {
            self.pointer(pos, PointerButton::Primary)
                .platform_output
                .commands
                .into_iter()
                .filter_map(|c| match c {
                    OutputCommand::CopyText(text) => Some(text),
                    _ => None,
                })
                .collect()
        }

        fn first_click(&mut self, index: usize) -> Pos2 {
            let pos = self.position(PEER, index);
            assert!(self.click(pos).is_empty());
            assert!(self.model.replies.is_empty() && self.model.change.is_none());
            pos
        }
    }

    #[test]
    fn grouped_text_hit_targets_leave_the_two_point_gap_inert() {
        for (dy, id) in [(-1., Some(1)), (1., None), (3., Some(2))] {
            let mut chat = Chat::new(DoubleClick::Reply, DoubleClick::Disabled);
            let rows = &mut chat.model.timelines.get_mut(&PEER).unwrap().rows;
            rows[1].outgoing = false;
            rows[1].byline = rows[0].byline.clone();
            let center = chat.position(PEER, 0);
            let frame = chat.draw(vec![]);
            let fill = chat.settings.theme.palette(false).incoming.fill;
            let first = frame
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Rect(r) if r.fill == fill && r.rect.contains(center) => Some(r.rect),
                    _ => None,
                })
                .unwrap();
            let pos = first.left_bottom() + vec2(33., dy);
            assert!(chat.click(pos).is_empty());
            assert!(chat.click(pos).is_empty());
            assert_eq!(chat.model.replies.get(&PEER).copied(), id.map(MessageId));
        }
    }

    #[test]
    fn a_forward_takes_what_the_other_actions_cannot() {
        use oblique_telegram::Kind;
        for (kind, action, opens) in [
            (Kind::Text, DoubleClick::Forward, true),
            (Kind::Location, DoubleClick::Forward, true),
            (Kind::Location, DoubleClick::Copy, false),
            (Kind::Location, DoubleClick::Reply, false),
            (Kind::Story, DoubleClick::Forward, false),
        ] {
            let mut chat = Chat::new(action, DoubleClick::Disabled);
            let row = &mut chat.model.timelines.get_mut(&PEER).unwrap().rows[0];
            if kind != Kind::Text {
                row.text_kind = TextKind::Other;
                row.text.clear();
            }
            row.extra.kind = kind.clone();
            let pos = chat.position(PEER, 0);
            assert!(chat.click(pos).is_empty() && chat.model.forward.is_none());
            assert!(chat.click(pos).is_empty());
            assert_eq!(chat.model.forward.is_some(), opens, "{}", kind.line());
            assert!(chat.model.replies.is_empty());
        }
    }

    #[test]
    fn hidden_second_click_cannot_copy_or_mark_messages_read() {
        let mut chat = Chat::new(DoubleClick::Copy, DoubleClick::Disabled);
        let pos = chat.first_click(0);
        chat.model.dialogs[0].read_inbox_max_id = MessageId(0);
        chat.occluded = true;
        assert!(chat.click(pos).is_empty());
        assert!(chat.model.commands.is_empty());
    }

    #[test]
    fn reply_targets_only_the_clicked_split_pane() {
        let mut chat = Chat::new(DoubleClick::Reply, DoubleClick::Disabled);
        let second = PeerId(2);
        let m = &mut chat.model;
        m.dialogs[1].read_inbox_max_id = MessageId(2);
        m.split_pick = true;
        m.open(second);
        m.commands.clear();
        fixture::populate(m, second, 2);
        let pos = chat.position(second, 0);
        assert!(chat.click(pos).is_empty() && chat.model.replies.is_empty());
        assert!(chat.click(pos).is_empty());
        assert_eq!(chat.model.replies.len(), 1);
        assert_eq!(chat.model.replies.get(&second), Some(&MessageId(1)));
        let editor = chat_keys::composer_id(chat.model.scope, second);
        assert!(chat.ctx.memory(|mem| mem.has_focus(editor)));
    }

    #[test]
    fn an_acknowledged_send_needs_a_plain_projection_for_shortcuts() {
        for action in [DoubleClick::Edit, DoubleClick::Reply, DoubleClick::Copy] {
            let mut chat = Chat::new(DoubleClick::Disabled, action);
            let m = &mut chat.model;
            let id = MessageId(3);
            m.ingest(
                m.scope,
                Network::Pending {
                    reply_to: None,
                    options: Default::default(),
                    peer: PEER,
                    request: None,
                    random_id: 7,
                    text: "Отправленный текст".into(),
                },
            );
            m.ingest(
                m.scope,
                Network::Sent {
                    peer: PEER,
                    random_id: 7,
                    id,
                },
            );
            let mut row = m.timelines[&PEER].rows[2].clone();
            assert_eq!(row.text_kind, TextKind::Acknowledged);
            let pos = chat.first_click(2);
            assert!(chat.click(pos).is_empty());
            assert!(chat.model.replies.is_empty() && chat.model.change.is_none());

            // A later full message enables a new pair of clicks.
            row.text_kind = TextKind::Plain;
            row.date = 1_800_000_100;
            let text = row.text.clone();
            chat.model.ingest(chat.model.scope, Network::Message(row));
            chat.ctx = Context::default();
            let pos = chat.first_click(2);
            let copies = chat.click(pos);
            match action {
                DoubleClick::Edit => assert_eq!(chat.model.change.as_ref().unwrap().id, id),
                DoubleClick::Reply => assert_eq!(chat.model.replies.get(&PEER), Some(&id)),
                DoubleClick::Copy => assert_eq!(copies, [text]),
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn secondary_click_keeps_the_menu_and_hides_unsupported_mutations() {
        for kind in [TextKind::Plain, TextKind::Acknowledged, TextKind::Other] {
            let mut chat = Chat::new(DoubleClick::Copy, DoubleClick::Copy);
            chat.model.timelines.get_mut(&PEER).unwrap().rows[1].text_kind = kind;
            let pos = chat.position(PEER, 1);
            let frame = chat.pointer(pos, PointerButton::Secondary);
            assert!(
                !frame
                    .platform_output
                    .commands
                    .iter()
                    .any(|c| matches!(c, OutputCommand::CopyText(_)))
            );
            let menu = chat.draw(vec![]);
            let visible = |label| {
                menu.shapes
                    .iter()
                    .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == label))
            };
            assert!(visible("Ответить"));
            assert_eq!(visible("Изменить…"), kind != TextKind::Other);
            assert!(visible("Удалить…"));
            assert!(chat.model.replies.is_empty() && chat.model.change.is_none());
        }
    }

    #[test]
    fn reply_and_edit_only_prepare_the_requested_message_and_deletion_revokes_both() {
        for index in 0..=1 {
            let mut chat = Chat::new(DoubleClick::Reply, DoubleClick::Edit);
            let pos = chat.first_click(index);
            assert!(chat.click(pos).is_empty());
            let id = chat.model.timelines[&PEER].rows[index].id;
            if index == 0 {
                assert_eq!(chat.model.replies.get(&PEER), Some(&id));
                assert!(chat.model.change.is_none());
                let editor = chat_keys::composer_id(chat.model.scope, PEER);
                assert!(chat.ctx.memory(|mem| mem.has_focus(editor)));
            } else {
                assert!(chat.model.replies.is_empty());
                let edit = chat.model.change.as_ref().unwrap();
                assert_eq!((edit.peer, edit.id), (PEER, id));
                let dialog = chat.draw(vec![]);
                assert!(dialog.shapes.iter().any(|s| {
                    matches!(&s.shape, Shape::Text(t) if t.galley.text() == "Изменить сообщение")
                }));
            }
            chat.model.ingest(
                chat.model.scope,
                Network::Deleted {
                    peer: Some(PEER),
                    ids: vec![id],
                },
            );
            assert!(chat.model.replies.is_empty() && chat.model.change.is_none());
        }
    }

    #[test]
    fn forward_double_click_only_opens_the_recipient_picker() {
        let mut chat = Chat::new(DoubleClick::Reply, DoubleClick::Forward);
        let pos = chat.first_click(1);
        assert!(chat.click(pos).is_empty());
        assert!(chat.model.forward.is_some());
        assert!(
            !chat
                .model
                .commands
                .iter()
                .any(|c| matches!(c, oblique_telegram::Command::Forward { .. }))
        );
    }

    #[test]
    fn copy_is_directional_and_unsupported_choices_have_no_fallback() {
        for (incoming, outgoing, index, copy) in [
            (DoubleClick::Copy, DoubleClick::Reply, 0, true),
            (DoubleClick::Reply, DoubleClick::Copy, 1, true),
            (DoubleClick::Edit, DoubleClick::Reply, 0, false),
            (DoubleClick::Reaction, DoubleClick::Reply, 0, false),
            (DoubleClick::Reply, DoubleClick::Disabled, 1, false),
        ] {
            let mut chat = Chat::new(incoming, outgoing);
            let pos = chat.first_click(index);
            let copies = chat.click(pos);
            if copy {
                assert_eq!(
                    copies,
                    [chat.model.timelines[&PEER].rows[index].text.clone()]
                );
            } else {
                assert!(copies.is_empty());
            }
            assert!(chat.model.replies.is_empty() && chat.model.change.is_none());
        }
    }

    #[test]
    fn gestures_reject_restricted_stale_or_non_text_targets() {
        for scenario in [
            "partial", "non-text", "revision", "scope", "setting", "deletion",
        ] {
            let mut chat = Chat::new(DoubleClick::Copy, DoubleClick::Copy);
            let pos = chat.first_click(0);
            let m = &mut chat.model;
            let mut row = m.timelines[&PEER].rows[0].clone();
            match scenario {
                "partial" => m.dialogs[0].group = Some(GroupInfo::Partial.into()),
                "non-text" => row.text_kind = TextKind::Other,
                "revision" => row.text.push('!'),
                "scope" => m.scope.generation += 1,
                "setting" => chat.settings.theme.double_click_incoming = DoubleClick::Reply,
                "deletion" => {
                    // Paint identical text in the same position under a new ID.
                    m.ingest(
                        m.scope,
                        Network::Deleted {
                            peer: Some(PEER),
                            ids: vec![row.id, MessageId(2)],
                        },
                    );
                    row.id = MessageId(3);
                    m.dialogs[0].read_inbox_max_id = row.id;
                }
                _ => unreachable!(),
            }
            m.ingest(m.scope, Network::Message(row));
            chat.draw(vec![]);
            assert!(chat.click(pos).is_empty(), "{scenario}");
            assert!(chat.model.replies.is_empty() && chat.model.change.is_none());
        }
    }
}
