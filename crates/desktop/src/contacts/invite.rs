// SPDX-License-Identifier: GPL-3.0-or-later
//! Steps for adding contacts to an existing group: people, confirmation, the
//! progress and the result. After MawGram 0.7.0 add_participants_box.cpp.
use super::{
    Choice,
    new_group::{Press, Window, members, notices, people, pressed, primary},
};
use crate::model::{
    Model,
    invite::{Fate, Step, explain, fate},
};
use crate::theme::Palette;
use eframe::egui::{self, Response, Ui};
use oblique_telegram::{Invited, SHOWN_MESSAGES};
use std::time::Duration;

/// The open step in place of the contact list.
pub(super) fn show(ui: &mut Ui, m: &mut Model, p: Palette) -> Option<Choice> {
    let top = ui.cursor().top();
    ui.heading("Добавить участников");
    let portion = m.invite_target();
    let meant = settled(ui.ctx(), m);
    let choice = match (m.invite.step(), portion) {
        (Step::Closed | Step::Done, _) => Some(Choice::Back),
        (Step::Running, _) => running(ui, m, p, top, meant),
        (_, None) => {
            ui.colored_label(p.danger, "В эту группу сейчас нельзя добавлять людей.");
            let back = p.action(ui, "К чатам", true);
            pressed(&back).then(|| {
                // The choice waits, in case the rights come back.
                m.invite.leave();
                Choice::Back
            })
        }
        (Step::People, _) => choose(ui, m, p, top),
        (Step::Confirm, Some(portion)) => {
            confirm(ui, m, p, top, meant, portion == 1);
            None
        }
    };
    m.invite.pick.seen();
    choice
}

/// See `Invite::settled`. Asks for a frame at which the buttons wake up.
fn settled(ctx: &egui::Context, m: &mut Model) -> bool {
    let (now, pressing, down) =
        ctx.input(|i| (i.time, i.pointer.any_pressed(), i.pointer.any_down()));
    let meant = m.invite.settled(now, pressing, down);
    if !meant {
        ctx.request_repaint_after(Duration::from_millis(100));
    }
    meant
}

/// Neither a held key nor the rest of a double click.
fn single(response: &Response) -> bool {
    pressed(response) && !response.double_clicked() && !response.triple_clicked()
}

fn choose(ui: &mut Ui, m: &mut Model, p: Palette, top: f32) -> Option<Choice> {
    ui.strong(m.invite.title.as_str());
    ui.weak(
        "Oblique не показывает, кто уже состоит в группе. Для таких людей ничего не изменится.",
    );
    unsure(ui, m, p);
    match people(ui, m.scope, &mut m.contacts, &mut m.invite.pick, p, top)? {
        Press::Next => m.invite.ask_confirm(),
        Press::Back => return Some(Choice::Back),
        Press::Cancel => {
            m.cancel_invite();
            return Some(Choice::Back);
        }
        Press::Reload => m.request_contacts(),
    }
    None
}

fn unsure(ui: &mut Ui, m: &Model, p: Palette) {
    if m.invite.unsure() {
        ui.colored_label(
            p.danger,
            "Прошлое добавление в эту группу не подтверждено. Эти люди уже могут быть в ней.",
        );
    }
}

fn confirm(ui: &mut Ui, m: &mut Model, p: Palette, top: f32, meant: bool, ordinary: bool) {
    ui.label("Добавить этих людей в группу?");
    ui.strong(m.invite.title.as_str());
    unsure(ui, m, p);
    notices(ui, &m.invite.pick, p);
    if ordinary {
        let mut shown = !m.invite.hidden;
        let label = format!("Показать им последние сообщения (до {SHOWN_MESSAGES})");
        ui.checkbox(&mut shown, label);
        m.invite.hidden = !shown;
    }
    ui.horizontal_wrapped(|ui| {
        // The harmless buttons come first. They lie where the previous step
        // had «Далее», and the keyboard starts there.
        let back = ui.button("Назад");
        if m.invite.take_moved() {
            back.request_focus();
        }
        if meant && single(&back) {
            m.invite_back();
        }
        let cancel = ui.button("Отмена");
        let ready = meant && !m.invite.pick.chosen().is_empty();
        let add = primary(ui, p, ready, "Добавить");
        if meant && single(&cancel) {
            m.cancel_invite();
        } else if ready && single(&add) {
            m.send_invites();
        }
    });
    members(ui, m.scope, &m.invite.pick, p, top);
}

fn running(ui: &mut Ui, m: &mut Model, p: Palette, top: f32, meant: bool) -> Option<Choice> {
    let mut choice = None;
    let moved = m.invite.take_moved();
    let series = m.invite.running()?;
    let stopping = series.stop.is_some();
    ui.strong(series.title.as_str());
    let progress = format!("Обработано: {} из {}", series.done(), series.rows.len());
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(progress);
    });
    ui.horizontal_wrapped(|ui| {
        let stop = ui.add_enabled(!stopping, egui::Button::new("Остановить"));
        if moved {
            stop.request_focus();
        }
        if meant && single(&stop) {
            m.invite.stop();
        }
        let chats = ui.button("К чатам");
        if meant && single(&chats) {
            choice = Some(Choice::Back);
        }
    });
    ui.weak(if stopping {
        "Новых запросов не будет. Ждём ответ на последний."
    } else {
        "Можно вернуться к чатам: добавление продолжится. Остановить его можно и потом, в сведениях группы."
    });
    members(ui, m.scope, &m.invite.pick, p, top);
    choice
}

/// Over the chats: who was added, who was not, and what is still unknown.
pub fn report(ctx: &egui::Context, m: &mut Model, p: Palette) {
    if m.new_group.report().is_some() || m.invite.report().is_none() {
        return;
    }
    let meant = settled(ctx, m);
    let Some(report) = m.invite.report() else {
        return;
    };
    let added = report.added();
    let mut intro = format!(
        "Группа «{}». Добавлено: {added} из {}.",
        report.title.as_str(),
        report.rows.len()
    );
    if let Some(stop) = report.stop {
        intro = format!("{intro} {}", explain(stop));
    }
    // First those who are missing, or may be.
    let mut rows: Vec<_> = report.rows.iter().collect();
    rows.sort_by_key(|row| row.fate == Fate::Told(Invited::Added));
    let people = rows.iter().map(|row| (row.name.as_str(), fate(row.fate)));
    let mut end = String::from("Приглашения и ссылки никому не отправлены.");
    if report.untouched() > 0 {
        end.push_str(" Те, для кого запрос не выполнен, остались отмеченными. Их можно добавить ещё раз из сведений группы.");
    }
    let window = Window {
        heading: match added {
            _ if report.unknown() => "Добавление не подтверждено",
            0 => "Никто не добавлен",
            _ => "Добавлены не все",
        },
        intro: &intro,
        people: people.collect(),
        end: &end,
    };
    let id = egui::Id::unique(("invite-report", m.scope));
    if window.show(ctx, id, p, meant) {
        m.close_invite_report();
        ctx.request_repaint();
    }
}
