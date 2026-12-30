//! A message mutation targets one visible revision. The connection performs
//! a second check against Telegram before attempting the write.
use crate::{chats::indicators, model::Model, theme::Palette};
use eframe::egui::{self, Button, TextEdit};
use oblique_telegram::{Auth, Command, Message, MessageId, PeerId, Scope, TextKind};
use zeroize::Zeroize;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Edit,
    // An empty editor keeps protected history out of egui's clipboard and undo state.
    Replace,
    Delete,
}

pub struct Change {
    scope: Scope,
    pub peer: PeerId,
    pub id: MessageId,
    expected: String,
    replacement: Option<String>,
    operation: Operation,
    fresh: bool,
    sensitive: bool,
    confirmed: bool,
}

impl Change {
    // The worker remembers durably acknowledged sends and performs a fresh
    // peer, author, content and text check before any edit or deletion.
    pub fn eligible(row: &Message, operation: Operation) -> bool {
        row.outgoing
            && matches!(row.text_kind, TextKind::Plain | TextKind::Acknowledged)
            && row.document.is_none()
            && row.id.0 > 0
            && (operation != Operation::Delete || row.peer.0 > -1_000_000_000_000)
    }

    pub fn new(scope: Scope, row: &Message, operation: Operation) -> Option<Self> {
        if !Self::eligible(row, operation) {
            return None;
        }
        Some(Self {
            scope,
            peer: row.peer,
            id: row.id,
            expected: row.text.clone(),
            replacement: match operation {
                Operation::Edit => Some(row.text.clone()),
                Operation::Replace => Some(String::new()),
                Operation::Delete => None,
            },
            operation,
            fresh: true,
            sensitive: false,
            confirmed: false,
        })
    }

    fn current(&self, model: &Model) -> bool {
        if self.scope != model.scope
            || model.auth != Auth::Authorized
            || !(model.primary == Some(self.peer) || model.secondary == Some(self.peer))
            || model.dialog(self.peer).is_none()
            || model.group_unavailable(self.peer)
            || (self.operation == Operation::Edit && !crate::chats::may_copy(model, self.peer))
        {
            return false;
        }
        let Some(t) = model.timelines.get(&self.peer) else {
            return false;
        };
        t.rows
            .binary_search_by_key(&self.id.0, |m| m.id.0)
            .is_ok_and(|i| {
                let row = &t.rows[i];
                Self::eligible(row, self.operation)
                    && row.peer == self.peer
                    && row.text == self.expected
            })
    }
    fn command(&mut self, model: &Model) -> Option<Command> {
        if !self.current(model) {
            return None;
        }
        let (peer, id, expected) = (self.peer, self.id, self.expected.clone());
        match self.replacement.as_ref() {
            Some(text)
                if !text.trim().is_empty()
                    && text != &expected
                    && indicators::excess(text) == 0
                    && (!model.guard.enabled
                        || self.confirmed
                        || !(self.sensitive || crate::paste_guard::looks_like_secret(text))) =>
            {
                Some(Command::Edit {
                    peer,
                    id,
                    expected,
                    text: text.clone(),
                })
            }
            Some(_) => None,
            None => Some(Command::DeleteForMe { peer, id, expected }),
        }
    }
}
impl Drop for Change {
    fn drop(&mut self) {
        self.expected.zeroize();
        if let Some(value) = &mut self.replacement {
            value.zeroize();
        }
    }
}

pub fn confirm(ctx: &egui::Context, m: &mut Model, p: Palette) {
    let Some(mut change) = m.change.take() else {
        return;
    };
    let dialog = egui::Id::unique(("change", change.scope, change.peer, change.id));
    let editor = dialog.with("edit");
    let forget = || ctx.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(editor));
    if !change.current(m) {
        forget();
        return;
    }
    // A deletion, revocation or disconnect can remove the old modal without
    // a cancel click. Never inherit its selection or undo history on reopening.
    if std::mem::take(&mut change.fresh) {
        forget();
    }
    let mut ok = false;
    let mut cancel = false;
    let result = egui::Modal::new(dialog).show(ctx, |ui| {
        let screen = ctx.content_rect();
        ui.set_width((screen.width() - 64.).clamp(210., 396.));
        let editing = change.replacement.is_some();
        ui.heading(if editing {
            "Изменить сообщение"
        } else {
            "Удалить у себя?"
        });
        if let Some(chat) = m.dialog(change.peer) {
            let title = crate::model::short_line(&chat.title, 60);
            ui.label(format!("Аккаунт №{} · {title}", change.scope.account.0));
        }
        // Keep warnings, confirmation and actions outside both scroll areas.
        // A character limit alone cannot bound the height of a multiline preview.
        let body_height = (screen.height() - 268.).clamp(96., 320.);
        let preview_height = match change.operation {
            Operation::Delete => body_height,
            Operation::Replace => body_height * 0.32,
            Operation::Edit => 0.,
        };
        if change.operation != Operation::Edit {
            egui::ScrollArea::vertical()
                .id_salt("original")
                .min_scrolled_height(28.)
                .max_height(preview_height)
                .show(ui, |ui| {
                    let preview = crate::model::text_prefix(&change.expected, 128);
                    ui.add(egui::Label::new(preview).selectable(false));
                });
        }
        if change.operation == Operation::Replace {
            ui.label("Копирование недоступно. Введите новый текст сообщения.");
        }
        let valid = if let Some(value) = &mut change.replacement {
            let edit = egui::ScrollArea::vertical()
                .id_salt("replacement")
                .min_scrolled_height(42.)
                .max_height((body_height - preview_height).min(200.))
                .show(ui, |ui| {
                    TextEdit::multiline(value)
                        .desired_width(f32::INFINITY)
                        .desired_rows(3)
                        .char_limit(indicators::TEXT_LIMIT)
                        .id(editor)
                        .show(ui)
                })
                .inner;
            let mut state = edit.state;
            let was_sensitive = change.sensitive;
            if edit.response.changed() {
                change.confirmed = false;
                change.sensitive = value != &change.expected
                    && !value.is_empty()
                    && (change.sensitive || crate::paste_guard::sensitive_edit(ctx, value));
            }
            if was_sensitive || change.sensitive {
                state.clear_undoer();
            }
            if change.sensitive && m.guard.enabled {
                ui.label("Сообщение может содержать пароль или ключ. Все участники чата увидят изменения.");
                ui.checkbox(&mut change.confirmed, "Я проверил чат и хочу сохранить изменения");
            }
            let excess = indicators::excess(value);
            if let Some((label, color)) = indicators::count_label(ui, editor, value, excess, p) {
                ui.colored_label(color, label);
            }
            value != &change.expected
                && !value.trim().is_empty()
                && excess == 0
                && (!m.guard.enabled || !change.sensitive || change.confirmed)
        } else {
            ui.label("Это сообщение исчезнет из вашей истории на всех устройствах. У собеседника оно останется. Отменить удаление нельзя.");
            true
        };
        ui.horizontal_wrapped(|ui| {
            cancel = ui.button("Отмена").clicked();
            let action = if editing {
                "Сохранить изменения"
            } else {
                "Удалить у меня"
            };
            ok = ui.add_enabled(valid, Button::new(action)).clicked();
        });
    });
    if ok || cancel || result.should_close() {
        forget();
        if ok && let Some(command) = change.command(m) {
            m.commands.push(command);
        }
    } else {
        m.change = Some(change);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oblique_telegram::{AccountId, Event, GroupDetails, GroupInfo, GroupKind};

    #[test]
    fn long_multiline_content_keeps_actions_and_warnings_visible_in_small_window() {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(420., 480.));
        for operation in [Operation::Delete, Operation::Replace, Operation::Edit] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut m = Model::new(Scope {
                account: AccountId(1),
                generation: 1,
            });
            crate::model::fixture::load(&mut m, 1, 2);
            let title = "Ш".repeat(46);
            m.dialogs[0].title = format!("Студия{}{}", "\n".repeat(7), title);
            let row = &mut m.timelines.get_mut(&PeerId(1)).unwrap().rows[1];
            row.text = format!("А{}Б", "\n".repeat(120));
            let original = row.text.clone();
            m.change = Change::new(m.scope, row, operation);
            let editing = operation != Operation::Delete;
            if editing {
                let change = m.change.as_mut().unwrap();
                change.replacement = Some(format!("{}{}", "\n".repeat(90), "👋".repeat(2049)));
                change.sensitive = true;
            }
            let p = crate::theme::Theme::default().palette(false);
            let mut render = || {
                ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        focused: true,
                        ..Default::default()
                    },
                    |ui| {
                        p.apply(ui);
                        confirm(&ctx, &mut m, p);
                    },
                )
            };
            for _ in 0..3 {
                render().drop_without_applying_deltas();
            }
            let out = render();
            let visible = |label: &str| {
                let (rect, clip) = out
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == label => {
                            Some((t.visual_bounding_rect(), s.clip_rect))
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("Missing label {label}"));
                assert!(
                    screen.intersect(clip).contains_rect(rect),
                    "{label} at {rect:?}"
                );
                rect
            };
            // A text label can be fully visible while the bottom of its
            // button lies outside the viewport. Also inspect the widget bounds.
            let button = |label: &str, disabled: bool| {
                let text = visible(label);
                let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
                let node = &nodes
                    .iter()
                    .find(|(_, node)| {
                        node.role() == egui::Role::Button && node.label() == Some(label)
                    })
                    .unwrap()
                    .1;
                assert_eq!(node.is_disabled(), disabled);
                let bounds = node.bounds().unwrap();
                let rect = egui::Rect::from_min_max(
                    egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
                    egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
                );
                assert!(
                    screen.contains_rect(rect) && rect.contains(text.center()),
                    "{label} at {rect:?}"
                );
                rect
            };
            visible(&format!("Аккаунт №1 · Студия {title}"));
            let cancel = button("Отмена", false);
            let action = if editing {
                visible(
                    "Сообщение может содержать пароль или ключ. Все участники чата увидят изменения.",
                );
                visible("Я проверил чат и хочу сохранить изменения");
                assert!(visible("−92").bottom() < cancel.top());
                button("Сохранить изменения", true)
            } else {
                button("Удалить у меня", false)
            };
            assert!(!cancel.intersects(action));
            out.drop_without_applying_deltas();
            assert_eq!(m.change.as_ref().unwrap().expected, original);
            assert!(m.commands.is_empty());
        }
    }

    #[test]
    fn edit_counter_respects_preference_but_keeps_overflow_warning() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        crate::model::fixture::load(&mut m, 1, 2);
        let peer = PeerId(1);
        let row = m.timelines[&peer].rows[1].clone();
        let editor = egui::Id::unique(("change", m.scope, peer, row.id)).with("edit");
        m.change = Change::new(m.scope, &row, Operation::Edit);
        let mut p = crate::theme::Theme::default().palette(false);
        ctx.run_ui(Default::default(), |_| confirm(&ctx, &mut m, p))
            .drop_without_applying_deltas();
        for (value, enabled, expected) in [
            ("👋a".into(), true, Some("Количество символов — 2")),
            ("👋a".into(), false, None),
            (String::new(), true, None),
            (
                "👋".repeat(2049),
                false,
                Some("Превышение лимита в единицах UTF-16 — 2"),
            ),
        ] {
            m.change.as_mut().unwrap().replacement = Some(value);
            p.chars_counter = enabled;
            let out = ctx.run_ui(Default::default(), |_| confirm(&ctx, &mut m, p));
            let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
            let node = &nodes
                .iter()
                .find(|(key, _)| *key == editor.accesskit_id())
                .unwrap()
                .1;
            assert_eq!(node.description(), expected);
            out.drop_without_applying_deltas();
        }
        assert!(
            m.change
                .as_mut()
                .unwrap()
                .replacement
                .as_ref()
                .is_some_and(|v| indicators::excess(v) == 2)
        );
        assert!(m.change.take().unwrap().command(&m).is_none());
        assert!(m.commands.is_empty());
    }

    #[test]
    fn protection_revokes_the_prefilled_editor_and_replacement_starts_empty() {
        let mut m = Model::new(Scope {
            account: AccountId(3),
            generation: 1,
        });
        crate::model::fixture::load(&mut m, 1, 2);
        let peer = PeerId(-73);
        let mut row = m.timelines[&PeerId(1)].rows[1].clone();
        row.peer = peer;
        let mut info = GroupDetails {
            kind: GroupKind::Group,
            members: None,
            role: None,
            protected: false,
            admin: Box::default(),
            personal: None,
            defaults: None,
        };
        m.dialogs[0].peer = peer;
        m.dialogs[0].group = Some(GroupInfo::Active(info.clone()).into());
        m.indices.clear();
        m.indices.insert(peer, 0);
        m.open(peer);
        m.ingest(
            m.scope,
            Event::History {
                peer,
                messages: vec![row.clone()],
            },
        );
        m.commands.clear();
        let ctx = egui::Context::default();
        let editor = egui::Id::unique(("change", m.scope, peer, row.id)).with("edit");
        let frame = |m: &mut Model, events| {
            let output = ctx.run_ui(
                egui::RawInput {
                    focused: true,
                    events,
                    ..Default::default()
                },
                |_| confirm(&ctx, m, crate::theme::Theme::default().palette(false)),
            );
            assert!(!output.platform_output.commands.iter().any(|cmd| matches!(
                cmd,
                egui::OutputCommand::CopyText(s) | egui::OutputCommand::TextSelectionSettled(s)
                    if !s.is_empty() && row.text.contains(s)
            )));
            output.drop_without_applying_deltas();
        };
        m.change = Change::new(m.scope, &row, Operation::Edit);
        frame(&mut m, vec![]);
        assert_eq!(
            m.change.as_ref().unwrap().replacement.as_ref(),
            Some(&row.text)
        );
        let mut state = TextEdit::load_state(&ctx, editor).unwrap();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(row.text.chars().count()),
            )));
        state.store(&ctx, editor);
        ctx.memory_mut(|mem| mem.request_focus(editor));
        info.protected = true;
        m.ingest(
            m.scope,
            Event::Groups(vec![(peer, GroupInfo::Active(info).into())]),
        );
        frame(&mut m, vec![egui::Event::Copy]);
        assert!(m.change.is_none() && TextEdit::load_state(&ctx, editor).is_none());
        assert!(m.commands.is_empty());
        let mut stale = Change::new(m.scope, &row, Operation::Edit).unwrap();
        stale.replacement = Some("changed".into());
        assert!(stale.command(&m).is_none());
        m.change = Change::new(m.scope, &row, Operation::Replace);
        frame(&mut m, vec![]);
        assert_eq!(m.change.as_ref().unwrap().replacement.as_deref(), Some(""));
        let mut update = m.change.take().unwrap();
        assert!(update.command(&m).is_none());
        update.replacement = Some("replacement".into());
        assert!(
            matches!(update.command(&m).as_ref(), Some(Command::Edit {text, expected, ..}) if text == "replacement" && expected == &row.text)
        );
        assert!(m.drafts.is_empty() && !m.guard.transient(peer));
    }

    #[test]
    fn a_caption_or_rich_revision_invalidates_a_pending_mutation_even_for_identical_text() {
        let mut model = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        crate::model::fixture::load(&mut model, 4, 20);
        let mut row = model.timelines[&PeerId(1)].rows[1].clone();
        for kind in [TextKind::Plain, TextKind::Acknowledged] {
            row.text_kind = kind;
            model.ingest(model.scope, Event::Message(row.clone()));
            let mut changes = [Operation::Edit, Operation::Replace, Operation::Delete]
                .map(|op| Change::new(model.scope, &row, op).unwrap());
            for change in &mut changes {
                if let Some(text) = &mut change.replacement {
                    *text = "new text".into();
                }
                assert!(change.command(&model).is_some());
            }
            row.text_kind = TextKind::Other;
            model.ingest(model.scope, Event::Message(row.clone()));
            for change in &mut changes {
                assert!(Change::new(model.scope, &row, change.operation).is_none());
                assert!(!change.current(&model));
                assert!(change.command(&model).is_none());
            }
        }
    }

    #[test]
    fn only_confirm_current_outgoing_revision_and_generation() {
        let mut model = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        crate::model::fixture::load(&mut model, 4, 20);
        let peer = PeerId(1);
        let row = model.timelines[&peer].rows[1].clone();
        let mut edit = Change::new(model.scope, &row, Operation::Edit).unwrap();
        assert!(edit.command(&model).is_none());
        edit.replacement = Some("one".into());
        assert!(matches!(edit.command(&model), Some(Command::Edit { .. })));
        let mut delete = Change::new(model.scope, &row, Operation::Delete).unwrap();
        assert!(matches!(
            delete.command(&model),
            Some(Command::DeleteForMe { .. })
        ));
        model.scope.generation += 1;
        assert!(delete.command(&model).is_none());
        model.scope.generation -= 1;
        let mut changed = row.clone();
        changed.text = "different".into();
        model
            .timelines
            .get_mut(&peer)
            .unwrap()
            .results
            .push(row.clone());
        model.ingest(model.scope, Event::Message(changed));
        assert!(model.timelines[&peer].results.is_empty());
        assert!(delete.command(&model).is_none());
        assert!(edit.command(&model).is_none());
        let mut incoming = row.clone();
        incoming.outgoing = false;
        assert!(Change::new(model.scope, &incoming, Operation::Edit).is_none());
        let mut channel = row;
        channel.peer = PeerId(-1_000_000_000_003);
        assert!(Change::new(model.scope, &channel, Operation::Delete).is_none());
    }
}
