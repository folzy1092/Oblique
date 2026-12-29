//! A message mutation targets one visible revision. The connection performs
//! a second check against Telegram before attempting the write.
use crate::model::Model;
use eframe::egui::{self, Button, TextEdit};
use oblique_telegram::{Auth, Command, Message, MessageId, PeerId, Scope};
use zeroize::Zeroize;

pub struct Change {
    scope: Scope,
    pub peer: PeerId,
    pub id: MessageId,
    expected: String,
    replacement: Option<String>,
    sensitive: bool,
    confirmed: bool,
}

impl Change {
    pub fn new(scope: Scope, row: &Message, delete: bool) -> Option<Self> {
        if !row.outgoing || row.id.0 <= 0 || (delete && row.peer.0 <= -1_000_000_000_000) {
            return None;
        }
        Some(Self {
            scope,
            peer: row.peer,
            id: row.id,
            expected: row.text.clone(),
            replacement: (!delete).then(|| row.text.clone()),
            sensitive: false,
            confirmed: false,
        })
    }

    fn current(&self, model: &Model) -> bool {
        if self.scope != model.scope
            || model.auth != Auth::Authorized
            || !(model.primary == Some(self.peer) || model.secondary == Some(self.peer))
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
                row.outgoing && row.peer == self.peer && row.text == self.expected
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
                    && text.encode_utf16().count() <= 4096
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

pub fn confirm(ctx: &egui::Context, m: &mut Model) {
    let Some(mut change) = m.change.take() else {
        return;
    };
    if !change.current(m) {
        return;
    }
    let dialog = egui::Id::unique(("change", change.scope, change.peer, change.id));
    let mut ok = false;
    let mut cancel = false;
    let result=egui::Modal::new(dialog).show(ctx,|ui|{
        ui.set_width((ctx.content_rect().width()-64.).clamp(210.,396.));
        let editing=change.replacement.is_some();
        ui.heading(if editing {"Изменить сообщение"}else{"Удалить у себя?"});
        if let Some(chat)=m.dialog(change.peer) {
            ui.label(format!("Аккаунт №{} · {}",change.scope.account.0,chat.title.chars().take(60).collect::<String>()));
        }
        let valid=if let Some(value)=&mut change.replacement {
            let edit = egui::ScrollArea::vertical().max_height(200.).show(ui,|ui|{
                TextEdit::multiline(value).desired_width(f32::INFINITY)
                    .desired_rows(3).char_limit(4096).id(dialog.with("edit")).show(ui)
            }).inner;
            let mut state = edit.state;
            let was_sensitive = change.sensitive;
            if edit.response.changed() {
                change.confirmed = false;
                change.sensitive = value != &change.expected && !value.is_empty()
                    && (change.sensitive || crate::paste_guard::sensitive_edit(ctx, value));
            }
            if was_sensitive || change.sensitive {
                state.clear_undoer();
            }
            if change.sensitive && m.guard.enabled {
                ui.label("Сообщение может содержать пароль или ключ. Все участники чата увидят изменения.");
                ui.checkbox(&mut change.confirmed, "Я проверил чат и хочу сохранить изменения");
            }
            let n=value.encode_utf16().count();
            ui.weak(format!("{n} / 4096"));
            value!=&change.expected && !value.trim().is_empty() && n<=4096
                && (!m.guard.enabled || !change.sensitive || change.confirmed)
        }else{
            ui.label(change.expected.chars().take(128).collect::<String>());
            ui.label("Это сообщение исчезнет из вашей истории на всех устройствах. У собеседника оно останется. Отменить удаление нельзя.");
            true
        };
        ui.horizontal_wrapped(|ui|{
            cancel=ui.button("Отмена").clicked();
            ok=ui.add_enabled(valid,Button::new(if editing{"Сохранить изменения"}else{"Удалить у меня"})).clicked();
        });
    });
    if ok || cancel || result.should_close() {
        ctx.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(dialog.with("edit")));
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
    use oblique_telegram::{AccountId, Event};

    #[test]
    fn only_confirm_current_outgoing_revision_and_generation() {
        let mut model = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        crate::model::fixture::load(&mut model, 4, 20);
        let peer = PeerId(1);
        let row = model.timelines[&peer].rows[1].clone();
        let mut edit = Change::new(model.scope, &row, false).unwrap();
        assert!(edit.command(&model).is_none());
        edit.replacement = Some("one".into());
        assert!(matches!(edit.command(&model), Some(Command::Edit { .. })));
        let mut delete = Change::new(model.scope, &row, true).unwrap();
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
        assert!(Change::new(model.scope, &incoming, false).is_none());
        let mut channel = row;
        channel.peer = PeerId(-1_000_000_000_003);
        assert!(Change::new(model.scope, &channel, true).is_none());
    }
}
