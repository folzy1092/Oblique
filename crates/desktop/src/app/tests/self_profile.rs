// SPDX-License-Identifier: GPL-3.0-or-later
//! Native Settings routing with an idle synthetic worker, never Connect.
use super::*;

#[test]
fn actual_own_profile_button_opens_modal_and_worker_refusal_is_scoped() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = slot_lab(&crate::lab_dir(&temp).unwrap().join("self-profile"), true);
    // Real encrypted test vault, but no connection or OS keyring lookup.
    lab.app.startup.lab = true;
    network::attach_idle_worker(&mut lab);
    lab.app.model.auth = Auth::Authorized;
    lab.app.model.held = None;
    lab.app.model.sync_delayed = false;
    lab.app.model.commands.clear();
    lab.app.model.dialogs.clear(); // Empty account is a supported case.
    lab.app
        .receive(&lab.ctx.clone(), tg::Event::Owner(tg::PeerId(88)));
    lab.app.go(Page::Settings);
    lab.click("Мой профиль");
    assert!(lab.app.self_profile.blocking());
    lab.wait_for_labels("Мой профиль", &[]);
    lab.wait_for_labels("Не удалось получить ваш профиль.", &[("Закрыть", 1)]);
    assert_eq!(lab.app.client.as_ref().unwrap().shown(), [None; 2]);
    lab.draw(vec![Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    }]);
    lab.draw(vec![]);
    assert!(!lab.app.self_profile.blocking());
    lab.app.go(Page::Chats);
    let _ = lab.app.client.take().unwrap().shutdown();
    lab.app.local.take().unwrap().finish();
}
