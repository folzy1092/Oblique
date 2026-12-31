// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

#[test]
fn new_profiles_send_with_enter_and_existing_ones_keep_their_way() {
    let new = serde_json::to_value(Settings::default()).unwrap();
    assert_eq!(new["enter_sends"], true);
    // A profile from before this choice has no such field.
    let mut old = new.clone();
    old.as_object_mut().unwrap().remove("enter_sends");
    let kept = serde_json::from_value::<Settings>(old.clone()).unwrap();
    assert!(!kept.enter_sends);
    // It also stays readable for the builds which do not know the field.
    assert_eq!(serde_json::to_value(kept).unwrap(), old);
}

#[test]
fn the_choice_is_made_in_settings_and_saved() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = slot_lab(&crate::lab_dir(&temp).unwrap().join("enter"), true);
    lab.ctx.set_os(egui::os::OperatingSystem::Windows);
    lab.viewport.y = 2400.;
    lab.app.go(Page::Settings);
    lab.click("Ввод и правки");
    for (label, sends) in [
        ("Отправлять по Ctrl + Enter", false),
        ("Отправлять по Enter", true),
    ] {
        lab.click(label);
        assert_eq!(lab.app.settings.enter_sends, sends);
        lab.app.lock(&lab.ctx);
        wait_for_slot(&mut lab);
        *lab.app.entry = "synthetic-local-pass".into();
        lab.click("Разблокировать");
        wait_for_slot(&mut lab);
        assert_eq!(lab.app.settings.enter_sends, sends);
        lab.app.go(Page::Settings);
        lab.wait_for_labels("Ввод и правки", &[(label, 1)]);
    }
    lab.app.local.take().unwrap().finish();
}
