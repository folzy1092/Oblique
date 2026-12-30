// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

fn visible(lab: &mut Lab, text: &str) -> bool {
    lab.draw(vec![])
        .shapes
        .iter()
        .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text().contains(text)))
}

#[test]
fn pasting_multiple_numbers_never_combines_them_into_one_request() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&temp).unwrap().join("paste"), false);
    lab.app.go(Page::Login);
    lab.app.model.auth = Auth::Login;
    lab.click("Телефон с кодом страны");
    lab.draw(vec![Event::Paste("+1 202 555 0142".into())]);
    assert_eq!(lab.app.entry.as_str(), "+1 202 555 0142");
    lab.draw(vec![Event::Paste("12345\r\n12345".into())]);
    assert!(lab.app.entry.is_empty());
    assert!(visible(&mut lab, "одну строку"));
    lab.click("Получить код");
    assert!(visible(&mut lab, "Введите номер с кодом страны"));
    assert!(!lab.app.model.error && lab.app.client.is_none());
}

#[test]
fn invalid_phone_stays_editable_and_rejected_dispatch_can_be_retried() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&temp).unwrap().join("phone"), false);
    lab.app.go(Page::Login);
    lab.viewport = vec2(420., 480.);
    lab.app.model.auth = Auth::Login;
    lab.app.entry.push_str("+12");
    lab.click("Получить код");
    assert!(visible(&mut lab, "Введите номер с кодом страны"));
    assert_eq!(lab.app.entry.as_str(), "+12");
    assert!(lab.app.client.is_none() && !lab.app.model.error);
    lab.app.entry.clear();
    lab.app.entry.push_str("+1 (202) 555-0142");
    lab.click("Получить код");
    assert!(lab.app.entry.is_empty());
    assert!(lab.app.model.error && lab.app.client.is_none());
    assert!(visible(&mut lab, "Получить код"));
}

#[test]
fn qr_wait_exposes_only_cancel_and_never_uses_an_old_phone() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&temp).unwrap().join("qr"), false);
    lab.app.go(Page::Login);
    lab.app.model.auth = Auth::Login;
    lab.app.entry.push_str("+12");
    lab.click("Войти по QR-коду");
    assert!(lab.app.entry.is_empty());
    lab.app.model.auth = Auth::Qr;
    lab.app.login_form.observe(&tg::Event::Auth(Auth::Qr));
    assert!(visible(&mut lab, "Получаем QR-код"));
    assert!(!visible(&mut lab, "Получить новый QR-код"));
    lab.click("Отмена");
    assert!(lab.app.model.qr.is_none() && lab.app.client.is_none());
    assert!(visible(&mut lab, "Получить новый QR-код"));
}
