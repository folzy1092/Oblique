// SPDX-License-Identifier: GPL-3.0-or-later
//! The press itself is tested with the composer. This is about the program
//! around it.
use super::*;
use tg::PeerId;

const CHAT: PeerId = PeerId(1);

/// One message is being prepared, and the key for the next has been pressed.
fn stand(root: &std::path::Path) -> (Lab, u64) {
    let mut lab = slot_lab(root, true);
    crate::model::fixture::load(&mut lab.app.model, 4, 3);
    lab.app.go(Page::Chats);
    lab.draw(vec![]);
    let ctx = lab.ctx.clone();
    let m = &mut lab.app.model;
    m.primary = Some(CHAT);
    m.commands.clear();
    m.update_composer(&ctx, CHAT, "раз".into());
    m.request_send(CHAT);
    let Some(Command::Send { request, .. }) = m.commands.pop() else {
        panic!("nothing is being sent");
    };
    m.update_composer(&ctx, CHAT, "два".into());
    m.request_send(CHAT);
    assert!(m.sends_next(CHAT) && m.commands.is_empty());
    (lab, request)
}

fn staged(lab: &mut Lab, request: u64) {
    let m = &mut lab.app.model;
    let event = tg::Event::Pending {
        reply_to: None,
        options: Default::default(),
        request: Some(request),
        peer: CHAT,
        random_id: 77,
        text: "раз".into(),
    };
    m.ingest(m.scope, event);
    assert!(m.send_requested.is_empty());
}

fn finish(mut lab: Lab) {
    lab.app.model.draft_changed = false;
    lab.app.local.take().unwrap().finish();
}

#[test]
fn the_next_message_leaves_a_minimised_window() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, request) = stand(&crate::lab_dir(&temp).unwrap().join("small"));
    staged(&mut lab, request);
    idle_lock::minimised(&mut lab);
    // Without a connection it comes back at once, and that is told.
    let m = &lab.app.model;
    let left = m.commands.iter().any(|c| matches!(c, Command::Send { .. }));
    assert!(!left && !m.sends_next(CHAT) && m.send_requested.is_empty());
    assert_eq!(m.notice, Some(crate::errors::network(tg::Failure::Offline)));
    assert_eq!(m.composer(CHAT), "два");
    finish(lab);
}

#[test]
fn nothing_new_leaves_while_the_profile_is_being_closed() {
    type Close = fn(&mut App);
    let closing: [(&str, Close); 5] = [
        ("lock", |app| app.protection = Some(AfterSave::Lock)),
        ("switch", |app| app.pending = Some(AfterSave::Switch(4))),
        ("disk", |app| app.shield = Some(AfterSave::Lock)),
        ("exit", |app| app.joining = true),
        ("save", |app| app.save_error = true),
    ];
    for (what, close) in closing {
        let temp = tempfile::tempdir().unwrap();
        let (mut lab, request) = stand(&crate::lab_dir(&temp).unwrap().join("closing"));
        close(&mut lab.app);
        let ctx = lab.ctx.clone();
        lab.app.work_unseen(&ctx);
        staged(&mut lab, request);
        let app = &mut lab.app;
        (app.protection, app.pending, app.shield) = (None, None, None);
        (app.joining, app.save_error) = (false, false);
        app.work_unseen(&ctx);
        let m = &app.model;
        assert!(m.send_requested.is_empty() && m.notice.is_none(), "{what}");
        assert_eq!(m.composer(CHAT), "два", "{what}");
        finish(lab);
    }
}
