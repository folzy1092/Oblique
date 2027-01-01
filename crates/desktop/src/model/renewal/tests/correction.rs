// SPDX-License-Identifier: GPL-3.0-or-later
//! A correction which was begun before the break goes on after it, or the
//! person is told what has become of it.
use super::*;
use crate::actions::{Change, GONE, Operation, confirm};
use oblique_telegram::{GroupDetails, GroupInfo, GroupKind, GroupRole};

const TYPED: &str = "ДОПИСАНО";
const SAVE: &str = "Сохранить изменения";

fn draw(s: &mut Stand, events: Vec<Event>) {
    s.time += 1. / 60.;
    let input = egui::RawInput {
        focused: true,
        time: Some(s.time),
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000., 700.))),
        events,
        ..Default::default()
    };
    let m = &mut s.m;
    let mut out = s.ctx.run_ui(input, |ui| {
        let palette = Settings::default().theme.palette(false);
        confirm(ui.ctx(), m, palette);
    });
    out.textures_delta.clear();
    s.shapes = std::mem::take(&mut out.shapes);
}

/// Opens the correction of this message and types something into it.
fn correct(s: &mut Stand, id: i32) {
    let row = s.t().rows.iter().find(|row| row.id.0 == id).cloned();
    s.m.change = Change::new(s.m.scope, &row.unwrap(), Operation::Edit);
    draw(s, vec![]);
    let window = egui::Id::unique(("change", s.m.scope, PEER, MessageId(id)));
    let editor = window.with("edit");
    s.ctx.memory_mut(|mem| mem.request_focus(editor));
    draw(s, vec![Event::Text(format!("{TYPED} "))]);
    draw(s, vec![]);
    assert!(s.find(TYPED).is_some());
}

/// A chat with so many rows that the first page after the return leaves the
/// message with the number 300 behind.
fn long() -> Stand {
    let mut s = stand(300);
    for id in 301..=360 {
        s.server.insert(id, message(id));
        s.m.ingest(s.m.scope, Reply::Message(message(id)));
    }
    let read = Reply::Inbox {
        peer: PEER,
        through: MessageId(360),
        unread: 0,
    };
    s.m.ingest(s.m.scope, read);
    for _ in 0..60 {
        s.wheel(-300.);
    }
    s.rest();
    assert!(s.t().at_bottom);
    s
}

fn save(s: &mut Stand) -> Option<(MessageId, String)> {
    let at = s.find(SAVE).expect(SAVE);
    for pressed in [true, false] {
        draw(
            s,
            vec![
                Event::PointerMoved(at),
                Event::PointerButton {
                    pos: at,
                    pressed,
                    button: egui::PointerButton::Primary,
                    modifiers: Default::default(),
                },
            ],
        );
    }
    s.m.commands.drain(..).find_map(|c| match &c {
        Command::Edit { id, text, .. } => Some((*id, text.clone())),
        _ => None,
    })
}

#[test]
fn a_correction_goes_on_after_the_return_wherever_its_message_stands() {
    for id in [355, 300] {
        let mut s = long();
        correct(&mut s, id);
        s.cut();
        draw(&mut s, vec![]);
        assert!(s.find(TYPED).is_some() && save(&mut s).is_none());
        s.back(1);
        s.serve_all();
        assert_eq!(s.ids().contains(&id), id == 355);
        draw(&mut s, vec![]);
        assert!(s.find(TYPED).is_some() && s.m.notice.is_none(), "{id}");
        let (asked, text) = save(&mut s).expect("the correction goes out");
        assert!(asked.0 == id && text.contains(TYPED));
        // Telegram answers with the message as it is now.
        let mut row = message(id);
        (row.text, row.edited) = (text, true);
        s.m.ingest(s.m.scope, Reply::Message(row));
        assert!(s.m.change.is_none() && s.m.notice.is_none());
    }
}

#[test]
fn a_correction_of_a_message_which_has_changed_ends_with_a_word() {
    for id in [355, 300] {
        for deleted in [true, false] {
            let mut s = long();
            correct(&mut s, id);
            s.cut();
            let mut row = message(id);
            (row.text, row.edited) = ("другое".into(), true);
            if deleted {
                s.server.remove(&id);
            } else {
                s.server.insert(id, row.clone());
            }
            s.back(1);
            s.serve_all();
            draw(&mut s, vec![]);
            if id == 300 {
                // No page has named it. The update or the worker does.
                assert!(s.m.change.is_some());
                let ids = vec![MessageId(id)];
                let peer = None;
                let news = match deleted {
                    true => Reply::Deleted { peer, ids },
                    false => Reply::Message(row),
                };
                s.m.ingest(s.m.scope, news);
            }
            assert!(s.m.change.is_none(), "{id} {deleted}");
            assert_eq!(s.m.notice.as_deref(), Some(GONE), "{id} {deleted}");
        }
    }
}

#[test]
fn a_correction_in_a_group_waits_until_the_group_is_described_again() {
    let group = |protected| {
        let details = GroupDetails {
            kind: GroupKind::Group,
            members: None,
            role: Some(GroupRole::Member),
            protected,
            admin: Box::new([]),
            personal: None,
            defaults: None,
            community: false,
        };
        Some(GroupInfo::Active(details).into())
    };
    const CHAT: PeerId = PeerId(-34);
    for protected in [false, true] {
        let mut s = stand(300);
        s.m.dialogs[2].peer = CHAT;
        s.m.dialogs[2].group = group(false);
        s.m.indices.insert(CHAT, 2);
        s.m.open(CHAT);
        let mut row = message(300);
        row.peer = CHAT;
        let t = s.m.timelines.get_mut(&CHAT).unwrap();
        t.page(CHAT, vec![row.clone()]);
        (t.end, t.loading) = (true, false);
        s.m.change = Change::new(s.m.scope, &row, Operation::Edit);
        draw(&mut s, vec![]);
        let window = egui::Id::unique(("change", s.m.scope, CHAT, MessageId(300)));
        s.ctx
            .memory_mut(|mem| mem.request_focus(window.with("edit")));
        draw(&mut s, vec![Event::Text(format!("{TYPED} "))]);
        s.m.hold();
        draw(&mut s, vec![]);
        assert!(s.find(TYPED).is_some());
        s.m.ingest(s.m.scope, Reply::Auth(Auth::Authorized));
        // Nothing may be copied from it now, and nothing is lost.
        for _ in 0..3 {
            draw(&mut s, vec![]);
        }
        assert!(s.find(TYPED).is_none() && s.find("Обновляем чат…").is_some());
        assert!(s.m.change.is_some() && s.m.notice.is_none());
        // Neither by a click which egui gives to the place where the pointer
        // has gone since.
        let head = s.find("Изменить сообщение").unwrap();
        for end in [s.find("Отмена").unwrap(), egui::pos2(6., 6.)] {
            let part = |pressed| Event::PointerButton {
                pos: head,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: Default::default(),
            };
            let goes = Event::PointerMoved;
            draw(&mut s, vec![goes(head), part(true), part(false), goes(end)]);
            assert!(s.m.change.is_some() && s.m.notice.is_none());
        }
        let mut told = s.m.dialog(CHAT).unwrap().clone();
        told.group = group(protected);
        let page = Reply::Dialogs {
            archived: false,
            dialogs: vec![told],
            more: true,
        };
        s.m.ingest(s.m.scope, page);
        draw(&mut s, vec![]);
        draw(&mut s, vec![]);
        assert_eq!(s.find(TYPED).is_some(), !protected);
        assert_eq!(s.m.notice.as_deref(), protected.then_some(GONE));
    }
}
