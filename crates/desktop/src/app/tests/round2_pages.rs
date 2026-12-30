// SPDX-License-Identifier: GPL-3.0-or-later
//! Second-pass probe for PR #21: an auth event replaces the page in use.
use super::*;

#[test]
fn w1_a_background_auth_event_keeps_the_page_in_use() {
    let dir = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&dir).unwrap().join("jump");
    let mut lab = slot_lab(&root, true);
    let store = lab.app.local.as_ref().unwrap().store.clone();
    // An idle offline worker. No transport is constructed. Its first event is
    // Auth(Offline), the only one available without a network.
    lab.app.client = Some(
        Telegram::with_profile(
            lab.app.model.scope,
            store,
            tg::Credentials::new(1, "0".repeat(32)).unwrap(),
            Network::default(),
            Arc::new(|| {}),
        )
        .unwrap(),
    );
    lab.app.startup.lab = false;
    lab.app.model.auth = Auth::Offline;
    lab.app.go(Page::Settings);
    for _ in 0..100 {
        lab.app.poll(&lab.ctx);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let page = lab.app.page;
    println!("page after a background auth event: {page:?}");
    lab.app.client.take().unwrap().shutdown().unwrap();
    lab.app.local.take().unwrap().finish();
    assert_eq!(page, Page::Settings);
}
