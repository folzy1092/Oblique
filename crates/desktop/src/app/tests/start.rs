// SPDX-License-Identifier: GPL-3.0-or-later
//! Every connection here is a worker which was never asked to connect.
use super::*;
use std::sync::Mutex;
use tg::Link;

const CONNECT: &str = "Подключиться к Telegram";
const RETRY: &str = "Повторить подключение";
const STOP: &str = "Остановить подключение";
const OWNER: i64 = 7001;

/// The account, its proxy, and whether nobody had asked for the connection.
pub(super) type Dials = Arc<Mutex<Vec<(u64, Option<std::net::SocketAddr>, bool)>>>;

/// The second place has a stored session, the others have none.
pub(super) fn stand(root: &std::path::Path) -> (Lab, Dials) {
    let mut lab = slot_lab(root, true);
    lab.viewport.y = 2400.;
    let store = lab.app.local.as_ref().unwrap().store.clone();
    let lease = store.lease(4).unwrap();
    assert!(lease.publish_session(OWNER, b"synthetic").unwrap());
    drop(lease);
    let dials = Dials::default();
    let seen = dials.clone();
    lab.app.start.dial = Arc::new(move |scope, store, network, _, command| {
        let resumed = matches!(command, Command::Resume);
        assert!(resumed || matches!(command, Command::Connect));
        let mut seen = seen.lock().unwrap();
        seen.push((scope.account.0, network.socks5, resumed));
        let credentials = tg::Credentials::new(1, "0".repeat(32)).unwrap();
        let mut client =
            Telegram::with_profile(scope, store, credentials, network, Arc::new(|| {}))?;
        // Its first event would undo what a test puts into the model.
        while client.poll_scoped(scope)?.is_none() {
            thread::yield_now();
        }
        Ok(client)
    });
    (lab, dials)
}

fn settle(lab: &mut Lab) {
    let start = Instant::now();
    loop {
        lab.draw(vec![]);
        if lab.app.start.settled() && lab.app.job.is_none() && lab.app.pending.is_none() {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(3));
    }
}

pub(super) fn open(lab: &mut Lab, slot: u64) {
    lab.app.switch(&lab.ctx, slot);
    wait_for_slot(lab);
    assert_eq!(lab.app.settings.active, slot);
    settle(lab);
}

fn relock(lab: &mut Lab) {
    lab.app.lock(&lab.ctx);
    unlock(lab);
}

fn unlock(lab: &mut Lab) {
    wait_for_slot(lab);
    assert!(lab.app.page == Page::Unlock && lab.app.client.is_none());
    *lab.app.entry = "synthetic-local-pass".into();
    lab.click("Разблокировать");
    wait_for_slot(lab);
    settle(lab);
}

fn count(dials: &Dials) -> usize {
    dials.lock().unwrap().len()
}

fn finish(mut lab: Lab) {
    if let Some(client) = lab.app.client.take() {
        client.shutdown().unwrap();
    }
    lab.app.local.take().unwrap().finish();
}

#[test]
fn a_stored_session_connects_after_a_switch_and_after_unlocking() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, dials) = stand(&crate::lab_dir(&temp).unwrap().join("start"));
    // Nobody has ever signed in here, so there is nothing to connect.
    relock(&mut lab);
    lab.wait_for_labels(CONNECT, &[(STOP, 0)]);
    open(&mut lab, 2);
    assert!(count(&dials) == 0 && lab.app.client.is_none());

    open(&mut lab, 4);
    assert_eq!(*dials.lock().unwrap(), [(4, None, true)]);
    assert!(lab.app.client.is_some());
    for _ in 0..5 {
        settle(&mut lab);
    }
    assert_eq!(count(&dials), 1);
    relock(&mut lab);
    assert!(count(&dials) == 2 && lab.app.client.is_some());

    // The stand has nobody to connect to.
    lab.app.client.take().unwrap().shutdown().unwrap();
    lab.app.startup.lab = true;
    lab.app.start.opened();
    settle(&mut lab);
    assert!(count(&dials) == 2 && lab.app.client.is_none());
    finish(lab);
}

#[test]
fn whoever_went_offline_stays_offline_until_connecting_by_hand() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, dials) = stand(&crate::lab_dir(&temp).unwrap().join("offline"));
    open(&mut lab, 4);
    assert_eq!(count(&dials), 1);
    lab.app.model.auth = Auth::Authorized;
    lab.app.go(Page::Settings);
    lab.click("Отключиться от сети");
    relock(&mut lab);
    open(&mut lab, 2);
    open(&mut lab, 4);
    assert!(count(&dials) == 1 && lab.app.client.is_none());

    lab.click(CONNECT);
    wait_for_slot(&mut lab);
    assert_eq!(dials.lock().unwrap()[1], (4, None, false));
    relock(&mut lab);
    assert_eq!(count(&dials), 3);
    finish(lab);
}

#[test]
fn an_automatic_lock_ends_the_connection_until_the_profile_is_open_again() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, dials) = stand(&crate::lab_dir(&temp).unwrap().join("idle"));
    let idle = |lab: &mut Lab| {
        lab.app.settings.auto_lock = 60;
        lab.app.idle.passed = [Duration::from_secs(60); 2];
        lab.draw(vec![]);
        unlock(lab);
    };
    open(&mut lab, 4);
    idle(&mut lab);
    assert_eq!(dials.lock().unwrap()[1..], [(4, None, true)]);
    assert!(lab.app.client.is_some());

    lab.app.model.auth = Auth::Authorized;
    lab.app.go(Page::Settings);
    lab.click("Отключиться от сети");
    idle(&mut lab);
    assert!(count(&dials) == 2 && lab.app.client.is_none());
    finish(lab);
}

#[test]
fn an_open_page_holds_the_connection_back() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, dials) = stand(&crate::lab_dir(&temp).unwrap().join("page"));
    lab.app.switch(&lab.ctx, 4);
    wait_for_slot(&mut lab);
    lab.app.go(Page::Settings);
    for _ in 0..40 {
        lab.draw(vec![]);
        thread::sleep(Duration::from_millis(3));
    }
    assert!(count(&dials) == 0 && lab.app.job.is_none());
    lab.click("Готово");
    settle(&mut lab);
    assert_eq!(count(&dials), 1);
    finish(lab);
}

#[test]
fn a_profile_which_is_being_locked_does_not_connect() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, dials) = stand(&crate::lab_dir(&temp).unwrap().join("lock"));
    lab.app.switch(&lab.ctx, 4);
    wait_for_slot(&mut lab);
    assert!(!lab.app.start.settled());
    lab.app.shield = Some(AfterSave::Lock);
    for _ in 0..40 {
        lab.draw(vec![]);
        thread::sleep(Duration::from_millis(3));
    }
    assert!(count(&dials) == 0 && lab.app.job.is_none());
    lab.app.shield = None;
    settle(&mut lab);
    assert_eq!(count(&dials), 1);
    finish(lab);
}

#[test]
fn an_attempt_is_visible_and_can_be_stopped() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, dials) = stand(&crate::lab_dir(&temp).unwrap().join("stop"));
    open(&mut lab, 4);
    lab.app.start.link = Some(Link::Working);
    lab.wait_for_labels(
        "Подключаемся к Telegram…",
        &[(STOP, 1), (RETRY, 0), (CONNECT, 0)],
    );
    let at = Instant::now() + Duration::from_secs(600);
    let waiting = |left, demanded| Link::Waiting { at, left, demanded };
    lab.app.start.link = Some(waiting(Some(3), false));
    let out = lab.draw(vec![]);
    assert!(out.shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t)
        if t.galley.text() == "Нет соединения. Следующая попытка через 10 мин.")));
    let left = "Осталось попыток: 3. Потом Oblique ждёт вас.";
    lab.wait_for_labels("Подключиться сейчас", &[(STOP, 1), (RETRY, 0), (left, 1)]);
    lab.app.start.link = Some(waiting(None, false));
    lab.wait_for_labels("Подключиться сейчас", &[(STOP, 1), (left, 0)]);
    // Nobody can shorten this one, and it does not mean a broken network.
    lab.app.start.link = Some(waiting(None, true));
    let demand = "Telegram просит подождать 10 мин. Потом Oblique подключится сам.";
    lab.wait_for_labels(demand, &[(STOP, 1), ("Подключиться сейчас", 0), (RETRY, 0)]);
    lab.click(STOP);
    wait_for_slot(&mut lab);
    settle(&mut lab);
    lab.wait_for_labels(CONNECT, &[(STOP, 0), (RETRY, 0)]);
    assert!(lab.app.client.is_none());
    relock(&mut lab);
    assert_eq!(count(&dials), 1);
    // A worker which waits for the person offers the button again.
    lab.click(CONNECT);
    wait_for_slot(&mut lab);
    for link in [Link::Idle, Link::Refused] {
        lab.app.start.link = Some(link);
        lab.wait_for_labels(RETRY, &[(STOP, 0)]);
    }
    finish(lab);
}

#[test]
fn a_demanded_wait_is_told_once_and_asks_for_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, _) = stand(&crate::lab_dir(&temp).unwrap().join("demand"));
    open(&mut lab, 4);
    let wait = tg::Failure::FloodWait(600);
    let at = Instant::now() + Duration::from_secs(600);
    let link = |demanded| {
        Some(Link::Waiting {
            at,
            left: None,
            demanded,
        })
    };
    // As long as the page does not tell it, the notice stays.
    lab.app.start.link = link(false);
    lab.app
        .model
        .ingest(lab.app.model.scope, tg::Event::Failed(wait));
    lab.draw(vec![]);
    assert_eq!(lab.app.model.notice, Some(crate::errors::network(wait)));
    lab.app.start.link = link(true);
    lab.draw(vec![]);
    assert!(lab.app.model.notice.is_none() && !lab.app.model.error);
    let demand = "Telegram просит подождать 10 мин. Потом Oblique подключится сам.";
    lab.wait_for_labels(demand, &[(STOP, 1)]);
    // Other news stay beside it.
    lab.app.model.fail("Контакт не добавлен.");
    lab.draw(vec![]);
    assert!(lab.app.model.notice.is_some());
    finish(lab);
}

#[test]
fn a_refused_session_is_not_tried_again_by_itself() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, dials) = stand(&crate::lab_dir(&temp).unwrap().join("refused"));
    open(&mut lab, 4);
    lab.app.start.link = Some(Link::Refused);
    lab.draw(vec![]);
    lab.app.start.link = None;
    relock(&mut lab);
    open(&mut lab, 2);
    open(&mut lab, 4);
    assert!(count(&dials) == 1 && lab.app.client.is_none());
    lab.click(CONNECT);
    wait_for_slot(&mut lab);
    relock(&mut lab);
    assert_eq!(count(&dials), 3);
    finish(lab);
}

#[test]
fn an_import_which_does_not_match_the_profile_waits_for_the_person() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, dials) = stand(&crate::lab_dir(&temp).unwrap().join("import"));
    let step = serde_json::json!({
        "before": null,
        "after": vec![1; 32],
        "theme": crate::theme::Theme::default(),
        "wallpaper": oblique_wallpaper::Settings::default(),
        "quick": true,
    });
    let step = serde_json::from_value(step).unwrap();
    lab.app.settings.import_undo.push(step);
    lab.app.switch(&lab.ctx, 4);
    wait_for_slot(&mut lab);
    lab.wait_for_labels(CONNECT, &[(STOP, 0)]);
    for _ in 0..40 {
        lab.draw(vec![]);
        thread::sleep(Duration::from_millis(3));
    }
    assert!(lab.app.wizard.mismatch(&lab.app.settings));
    assert!(count(&dials) == 0 && lab.app.client.is_none());
    // Once it is settled, nobody has to ask for the connection.
    lab.app.settings.import_undo.clear();
    assert!(!lab.app.wizard.mismatch(&lab.app.settings));
    settle(&mut lab);
    assert_eq!(*dials.lock().unwrap(), [(4, None, true)]);
    finish(lab);
}

#[test]
fn the_way_to_the_import_closes_the_connection_and_brings_it_back() {
    const IMPORT: &str = "Перенос настроек";
    const CLOSE: &str = "Закрыть подключение и открыть перенос";
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, dials) = stand(&crate::lab_dir(&temp).unwrap().join("way"));
    lab.app.go(Page::Settings);
    lab.wait_for_labels(IMPORT, &[(CLOSE, 0)]);
    lab.app.go(Page::Login);
    open(&mut lab, 4);
    lab.app.model.auth = Auth::Authorized;
    lab.app.go(Page::Settings);
    let hint = "Перенос настроек возможен только без подключения к Telegram. Когда вы закончите, Oblique подключится сам.";
    lab.wait_for_labels(CLOSE, &[(hint, 1), (IMPORT, 0)]);
    // A message which is just leaving must not lose its answer.
    lab.app.model.dialogs.clear();
    crate::model::fixture::load(&mut lab.app.model, 3, 3);
    lab.app.model.primary = Some(tg::PeerId(1));
    let ctx = lab.ctx.clone();
    lab.app
        .model
        .update_composer(&ctx, tg::PeerId(1), "Текст".into());
    lab.app.model.request_send(tg::PeerId(1));
    assert!(!lab.app.model.send_requested.is_empty());
    lab.app.model.commands.clear();
    lab.app.defer(AfterSave::Import);
    assert!(lab.app.pending.is_none() && lab.app.client.is_some());
    let told = lab.app.model.notice.take();
    let reason = "Сначала дождитесь подтверждения отправки.";
    assert_eq!(told.as_deref(), Some(reason));
    lab.app.model.send_requested.clear();
    lab.app.model.drafts.clear();
    lab.app.model.draft_changed = false;

    lab.click(CLOSE);
    wait_for_slot(&mut lab);
    assert!(lab.app.page == Page::Wizard && lab.app.client.is_none());
    assert_eq!(lab.app.model.auth, Auth::Offline);
    for _ in 0..40 {
        lab.draw(vec![]);
        thread::sleep(Duration::from_millis(3));
    }
    assert_eq!(count(&dials), 1);
    lab.app.back();
    settle(&mut lab);
    assert_eq!(count(&dials), 2);

    // Whoever went offline before stays offline after it.
    lab.app.model.auth = Auth::Authorized;
    lab.app.go(Page::Settings);
    lab.click("Отключиться от сети");
    lab.app.go(Page::Settings);
    // The answer of the worker adds this line and moves everything below it.
    lab.wait_for_labels("Закрыть подключение и изменить", &[(CLOSE, 1)]);
    lab.click(CLOSE);
    wait_for_slot(&mut lab);
    assert_eq!(lab.app.page, Page::Wizard);
    lab.app.back();
    for _ in 0..40 {
        lab.draw(vec![]);
        thread::sleep(Duration::from_millis(3));
    }
    assert!(count(&dials) == 2 && lab.app.client.is_none());
    finish(lab);
}

#[test]
fn a_repaired_connection_takes_its_failure_off_the_screen() {
    use tg::{Failure, VaultError};
    for failure in [
        Failure::Offline,
        Failure::Protocol,
        Failure::Vault(VaultError::Unavailable),
    ] {
        let scope = tg::Scope {
            account: tg::AccountId(1),
            generation: 1,
        };
        let mut m = crate::model::Model::new(scope);
        m.ingest(scope, tg::Event::Auth(Auth::Authorized));
        m.ingest(scope, tg::Event::Auth(Auth::Offline));
        m.ingest(scope, tg::Event::Failed(failure));
        assert_eq!(m.notice, Some(crate::errors::network(failure)));
        m.ingest(scope, tg::Event::Auth(Auth::Authorized));
        assert!(m.notice.is_none() && !m.error, "{failure:?}");
        // Without a new connection behind it, a failure stays.
        m.ingest(scope, tg::Event::Failed(failure));
        m.ingest(scope, tg::Event::Auth(Auth::Authorized));
        assert!(m.notice.is_some(), "{failure:?}");
    }
}

#[test]
fn an_unsaved_proxy_holds_the_connection_back() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, dials) = stand(&crate::lab_dir(&temp).unwrap().join("proxy"));
    lab.app.proxy = "192.0.2.27:1080".into();
    lab.app.switch(&lab.ctx, 4);
    wait_for_slot(&mut lab);
    lab.app.proxy = "192.0.2.27:1080".into();
    for _ in 0..40 {
        lab.draw(vec![]);
        thread::sleep(Duration::from_millis(3));
    }
    assert!(count(&dials) == 0 && lab.app.job.is_none());
    lab.app.go(Page::Settings);
    lab.click("Сохранить");
    assert_eq!(count(&dials), 0);
    lab.click("Готово");
    settle(&mut lab);
    let socks5 = Some("192.0.2.27:1080".parse().unwrap());
    assert_eq!(*dials.lock().unwrap(), [(4, socks5, true)]);

    // An open worker keeps its route until the person closes it.
    lab.app.go(Page::Settings);
    lab.wait_for_labels("Закрыть подключение и изменить", &[("IPv6", 0)]);
    lab.click("Закрыть подключение и изменить");
    wait_for_slot(&mut lab);
    lab.wait_for_labels("IPv6", &[("Закрыть подключение и изменить", 0)]);
    lab.click("Готово");
    settle(&mut lab);
    assert!(count(&dials) == 1 && lab.app.client.is_none());
    finish(lab);
}

/// What the way to the import takes without a word.
#[test]
fn the_way_to_the_import_tells_of_a_text_which_goes() {
    const CLOSE: &str = "Закрыть подключение и открыть перенос";
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, _dials) = stand(&crate::lab_dir(&temp).unwrap().join("memory"));
    open(&mut lab, 4);
    crate::model::fixture::load(&mut lab.app.model, 3, 3);
    lab.app.go(Page::Chats);
    lab.app.model.primary = Some(tg::PeerId(1));
    lab.draw(vec![]);
    let composer = crate::chat_keys::composer_id(lab.app.model.scope, tg::PeerId(1));
    lab.ctx.memory_mut(|mem| mem.request_focus(composer));
    lab.draw(vec![]);
    let words = "ключ AKIAABCDEFGHIJKLMNOP и ещё три абзаца";
    lab.draw(vec![Event::Text(words.into())]);
    lab.app.go(Page::Settings);
    lab.app.model.commands.clear();
    lab.draw(vec![]);
    lab.app.model.notice = None;
    lab.click(CLOSE);
    wait_for_slot(&mut lab);
    lab.draw(vec![]);
    let notice = lab.app.model.notice.clone().unwrap_or_default();
    let told = notice.contains("не сохранился") && notice.contains("паролем");
    lab.app.model.draft_changed = false;
    finish(lab);
    assert!(told, "the text is gone and nothing says so");
}
