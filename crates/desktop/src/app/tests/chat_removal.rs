// SPDX-License-Identifier: GPL-3.0-or-later
//! The question about the end of a chat inside the whole program.
use super::*;

const PEER: tg::PeerId = tg::PeerId(2);

/// The lab with the question about one private chat, ready for an answer.
fn asking() -> (tempfile::TempDir, Lab) {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&temp).unwrap().join("removal"), false);
    crate::model::fixture::load(&mut lab.app.model, 3, 5);
    lab.app.go(Page::Chats);
    lab.draw(vec![]);
    ask(&mut lab);
    (temp, lab)
}

fn ask(lab: &mut Lab) {
    let row = crate::chat_keys::row_id(lab.app.model.scope, PEER);
    let pos = lab.ctx.read_response(row).unwrap().rect.center();
    for pressed in [true, false] {
        lab.draw(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                pressed,
                button: PointerButton::Secondary,
                modifiers: Default::default(),
            },
        ]);
    }
    lab.click("Удалить чат…");
    assert!(lab.app.model.removal.is_some());
    // The question first has to be on the screen for a while.
    let later = lab.ctx.input(|i| i.time) + 0.6;
    lab.draw_input(RawInput {
        time: Some(later),
        ..Default::default()
    });
}

fn shown(lab: &mut Lab, label: &str) -> bool {
    let out = lab.draw(vec![]);
    let mut shapes = out.shapes.iter();
    shapes.any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == label))
}

#[test]
fn the_stand_removes_a_chat_only_after_the_answer() {
    let (_temp, mut lab) = asking();
    assert!(shown(&mut lab, "Удалить чат у себя?"));
    assert!(lab.app.model.dialog(PEER).is_some());
    lab.click("Удалить у себя");
    lab.draw(vec![]);
    assert!(lab.app.model.dialog(PEER).is_none() && lab.app.model.removal.is_none());
    assert_eq!(lab.app.model.notice.as_deref(), Some("Чат удалён у вас."));
    assert!(lab.app.client.is_none());
}

#[test]
fn escape_closes_only_the_question() {
    let (_temp, mut lab) = asking();
    let primary = lab.app.model.primary;
    assert!(primary.is_some());
    lab.draw(vec![Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    }]);
    lab.draw(vec![]);
    assert!(lab.app.model.removal.is_none());
    assert!(lab.app.page == Page::Chats && lab.app.model.primary == primary);
    assert!(lab.app.model.dialog(PEER).is_some());
}

#[test]
fn another_page_the_lock_and_another_account_withdraw_the_question() {
    for case in 0..3 {
        let (_temp, mut lab) = asking();
        match case {
            0 => lab.app.go(Page::Settings),
            1 => lab.app.request_protection(&lab.ctx, AfterSave::Lock),
            _ => lab.app.defer(AfterSave::Switch(2)),
        }
        assert!(lab.app.model.removal.is_none(), "{case}");
        assert!(lab.app.model.commands.is_empty(), "{case}");
    }
}
