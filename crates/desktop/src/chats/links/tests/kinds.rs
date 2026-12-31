// SPDX-License-Identifier: GPL-3.0-or-later
//! What can be done with a message whose text has a look.
use super::*;
use crate::actions::{Change, Operation};

fn own(id: i32) -> Message {
    let mut row = message(id, &[("Важно", Some(Style::Bold)), (" сегодня", None)]);
    row.outgoing = true;
    row
}

#[test]
fn a_formatted_message_is_deleted_and_forwarded_but_not_edited() {
    let mut s = Stand::new(vec![own(1)]);
    let at = s.part(1, "сегодня");
    s.press(at, PointerButton::Secondary);
    for label in ["Ответить", "Переслать…", "Удалить у меня…"] {
        assert!(s.text(label).is_some(), "{label}");
    }
    // Both would lose the look of the text.
    for label in ["Изменить…", "Снимок сообщения…"] {
        assert!(s.text(label).is_none(), "{label}");
    }
    let row = s.m.timelines[&PEER].rows[0].clone();
    for operation in [Operation::Edit, Operation::Replace] {
        assert!(Change::new(s.m.scope, &row, operation).is_none());
    }
    s.button("Удалить у меня…");
    assert!(s.m.change.is_some());
}

#[test]
fn a_double_click_answers_a_formatted_message_and_never_edits_it() {
    for (action, answers) in [(DoubleClick::Reply, true), (DoubleClick::Edit, false)] {
        let mut s = Stand::new(vec![own(1)]);
        s.s.theme.double_click_outgoing = action;
        s.rest();
        let at = s.part(1, "сегодня");
        s.click(at);
        s.click(at);
        s.rest();
        assert_eq!(s.m.replies.contains_key(&PEER), answers);
        assert!(s.m.change.is_none());
    }
}
