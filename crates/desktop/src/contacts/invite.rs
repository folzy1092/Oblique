// SPDX-License-Identifier: GPL-3.0-or-later
//! Steps for adding contacts to an existing group: people, confirmation, the
//! progress and the result. After MawGram 0.7.0 add_participants_box.cpp.
use super::{
    Album, Choice,
    new_group::{Press, Window, members, notices, people, pressed, primary, settled},
};
use crate::model::{
    Model,
    invite::{Fate, Step, explain, fate},
};
use crate::theme::Palette;
use eframe::egui::{self, Ui};
use oblique_telegram::{Invited, PeerId, SHOWN_MESSAGES};

/// The open step in place of the contact list.
pub(super) fn show(ui: &mut Ui, m: &mut Model, p: Palette) -> Option<Choice> {
    let top = ui.cursor().top();
    ui.heading("Добавить участников");
    let portion = m.invite_target();
    let settled = settled(ui.ctx(), "invite-step", (m.scope, m.invite.turn()));
    let choice = match (m.invite.step(), portion) {
        (Step::Closed | Step::Done, _) => Some(Choice::Back),
        (Step::Running, _) => running(ui, m, p, top, settled),
        (_, None) => {
            ui.colored_label(p.danger, "В эту группу сейчас нельзя добавлять людей.");
            let back = p.action(ui, "К чатам", true);
            (pressed(&back) && settled).then(|| {
                // The choice waits, in case the rights come back.
                m.invite.leave();
                Choice::Back
            })
        }
        (Step::People, _) => choose(ui, m, p, top, settled),
        (Step::Confirm, Some(portion)) => {
            confirm(ui, m, p, top, settled, portion == 1);
            None
        }
    };
    m.invite.pick.seen();
    choice
}

/// The name of a group as it may be shown now.
fn name<'a>(m: &Model, group: PeerId, title: &'a str, p: Palette) -> &'a str {
    let info = m.dialog(group).and_then(|dialog| dialog.group.as_deref());
    p.streamer.elsewhere(group, info).name(title)
}

fn heading(ui: &mut Ui, m: &Model, p: Palette) {
    if let Some(group) = m.invite.group() {
        ui.strong(name(m, group, &m.invite.title, p));
    }
}

fn choose(ui: &mut Ui, m: &mut Model, p: Palette, top: f32, settled: bool) -> Option<Choice> {
    heading(ui, m, p);
    ui.weak(
        "Oblique не показывает, кто уже состоит в группе. Для таких людей ничего не изменится.",
    );
    if m.invite.unsure() {
        unsure(ui, p);
    }
    let press = people(
        ui,
        m.scope,
        &mut m.contacts,
        &mut m.invite.pick,
        &mut Album::new(&m.faces, &mut m.loads, &mut m.previews, p),
        top,
        settled,
    );
    match press? {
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

fn unsure(ui: &mut Ui, p: Palette) {
    ui.colored_label(
        p.danger,
        "Прошлое добавление в эту группу не подтверждено. Люди со знаком «?» уже могут быть в ней.",
    );
}

fn confirm(ui: &mut Ui, m: &mut Model, p: Palette, top: f32, settled: bool, ordinary: bool) {
    ui.label("Добавить этих людей в группу?");
    heading(ui, m, p);
    let mut chosen = m.invite.pick.chosen().iter();
    if chosen.any(|person| m.invite.pick.in_doubt(person.peer)) {
        unsure(ui, p);
    }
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
        if pressed(&back) && settled {
            m.invite_back();
        }
        let cancel = ui.button("Отмена");
        let ready = !m.invite.pick.chosen().is_empty();
        let add = primary(ui, p, ready, "Добавить");
        if pressed(&cancel) && settled {
            m.cancel_invite();
        } else if pressed(&add) && settled {
            m.send_invites();
        }
    });
    let album = &mut Album::new(&m.faces, &mut m.loads, &mut m.previews, p);
    members(ui, m.scope, &m.invite.pick, album, top);
}

fn running(ui: &mut Ui, m: &mut Model, p: Palette, top: f32, settled: bool) -> Option<Choice> {
    let mut choice = None;
    let moved = m.invite.take_moved();
    let series = m.invite.running()?;
    let stopping = series.stop.is_some();
    ui.strong(name(m, series.group(), &series.title, p));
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
        if pressed(&stop) && settled {
            m.invite.stop();
        }
        let chats = ui.button("К чатам");
        if pressed(&chats) && settled {
            choice = Some(Choice::Back);
        }
    });
    ui.weak(if stopping {
        "Новых запросов не будет. Ждём ответ на последний."
    } else {
        "Можно вернуться к чатам: добавление продолжится. Остановить его можно и потом, в сведениях группы."
    });
    let album = &mut Album::new(&m.faces, &mut m.loads, &mut m.previews, p);
    members(ui, m.scope, &m.invite.pick, album, top);
    choice
}

/// Over the chats: who was added, who was not, and what is still unknown.
pub fn report(ctx: &egui::Context, m: &mut Model, p: Palette) {
    let Some(report) = m.invite.report().filter(|_| m.new_group.report().is_none()) else {
        return;
    };
    let added = report.added();
    let mut intro = format!(
        "Группа «{}». Добавлено: {added} из {}.",
        name(m, report.group(), &report.title, p),
        report.rows.len()
    );
    if let Some(stop) = report.stop {
        intro = format!("{intro} {}", explain(stop));
    }
    // First those who are missing, or may be.
    let mut rows: Vec<_> = report.rows.iter().collect();
    rows.sort_by_key(|row| row.fate == Fate::Told(Invited::Added));
    let people = rows
        .iter()
        .map(|row| (row.peer, row.name.as_str(), fate(row.fate)));
    let mut end = String::from("Приглашения и ссылки никому не отправлены.");
    if report.untouched() > 0 {
        end.push_str(" Те, для кого запрос не выполнен, остались отмеченными. Их можно добавить ещё раз из сведений группы.");
    }
    let window = Window {
        heading: match added {
            _ if !report.confirmed() => "Добавление не подтверждено",
            0 => "Никто не добавлен",
            _ => "Добавлены не все",
        },
        intro: &intro,
        people: people.collect(),
        end: &end,
    };
    let id = egui::Id::unique(("invite-report", m.scope));
    if window.show(ctx, id, m.invite.turn(), p) {
        m.close_invite_report();
        ctx.request_repaint();
    }
}
