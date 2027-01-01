// SPDX-License-Identifier: GPL-3.0-or-later
//! Native roster and ordinary account switch, entirely synthetic. The
//! Telegram handle is dormant, and the existing test-only Link observer
//! models transport status without ever dialing or using real credentials.
use super::*;
use std::sync::Arc;
use tg::{Dialog, Link, PeerId};

const COUNT8: &str = "Непрочитанное в загруженных чатах (без архива): 8";
const COUNT0: &str = "Непрочитанное в загруженных чатах (без архива): 0";
const COUNT106: &str = "Непрочитанное в загруженных чатах (без архива): 106";

fn accepted(lab: &mut Lab, event: tg::Event) {
    lab.app.receive(&lab.ctx.clone(), event);
}

fn visible(lab: &mut Lab) -> Vec<String> {
    let output = lab.draw(vec![]);
    let labels = output
        .shapes
        .iter()
        .filter_map(|s| {
            let Shape::Text(t) = &s.shape else {
                return None;
            };
            s.clip_rect
                .contains(crate::text_layout_bounds(t).center())
                .then(|| t.galley.text().to_owned())
        })
        .collect();
    output.drop_without_applying_deltas();
    labels
}

fn wait_visible(lab: &mut Lab, expected: &[&str], forbidden: &[&str]) {
    let start = Instant::now();
    loop {
        let labels = visible(lab);
        if expected
            .iter()
            .all(|wanted| labels.iter().any(|label| label == wanted))
        {
            for unwanted in forbidden {
                assert!(!labels.iter().any(|label| label == unwanted), "{labels:?}");
            }
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "missing {expected:?}; {labels:?}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

fn install_dormant(lab: &mut Lab) {
    let scope = lab.app.model.scope;
    let mut client = Telegram::with_profile(
        scope,
        lab.app.local.as_ref().unwrap().store.clone(),
        tg::Credentials::new(1, "0".repeat(32)).unwrap(),
        Network::default(),
        Arc::new(|| {}),
    )
    .unwrap();
    let start = Instant::now();
    loop {
        if matches!(client.poll().unwrap(), Some(tg::Event::Auth(Auth::Offline))) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::yield_now();
    }
    lab.app.client = Some(client);
    lab.app.start.link = Some(Link::Working);
    // App's Lab answers subsequent display commands locally, never through
    // the dormant connection. In particular, no Resume can be issued.
    lab.app.startup.lab = true;
}

fn generated(scope: Scope) -> (Vec<Dialog>, Vec<Dialog>) {
    let mut source = Model::new(scope);
    crate::model::fixture::load(&mut source, 5, 6);
    for d in &mut source.dialogs {
        d.unread = 0;
        d.unread_mark = Some(false);
    }
    source.dialogs[0].archived = false;
    source.dialogs[0].unread = 7;
    source.dialogs[1].archived = false;
    source.dialogs[1].unread_mark = Some(true);
    source.dialogs[2].archived = true;
    source.dialogs[2].unread = 98;
    source.dialogs.drain(..).partition(|d| d.archived)
}

fn pages(lab: &mut Lab) {
    let (archived, main) = generated(lab.app.model.scope);
    assert!(!main.is_empty());
    accepted(
        lab,
        tg::Event::Dialogs {
            archived: false,
            dialogs: main,
            more: false,
        },
    );
    accepted(
        lab,
        tg::Event::Dialogs {
            archived: true,
            dialogs: archived,
            more: false,
        },
    );
}

fn empty_end(lab: &mut Lab) {
    accepted(
        lab,
        tg::Event::Dialogs {
            archived: false,
            dialogs: vec![],
            more: false,
        },
    );
}

#[test]
fn actual_roster_current_connection_and_count_do_not_follow_old_account_or_owner() {
    let dir = tempfile::tempdir().unwrap();
    let mut lab = slot_lab(&crate::lab_dir(&dir).unwrap().join("account-status"), true);
    install_dormant(&mut lab);
    lab.app.model.offline_fixture = true;
    accepted(&mut lab, tg::Event::Auth(Auth::Authorized));
    // The existing synthetic NotifyDefaults reply also uses this owner.
    accepted(&mut lab, tg::Event::Owner(PeerId(900_000)));
    pages(&mut lab);
    lab.app.go(Page::Accounts);
    wait_visible(
        &mut lab,
        &[
            "Текущий аккаунт №1",
            "Подключено к Telegram",
            COUNT8,
            "Другие места не подключены; их счётчики неизвестны.",
            "Место №4",
        ],
        &[COUNT0, COUNT106],
    );

    lab.app
        .settings
        .theme
        .streamer
        .set(crate::streamer::MODE, true);
    wait_visible(&mut lab, &["Непрочитанное скрыто"], &[COUNT8]);
    lab.app.settings.theme.streamer.turn_off();
    wait_visible(&mut lab, &[COUNT8], &["Непрочитанное скрыто"]);

    accepted(&mut lab, tg::Event::SyncDelayed(true));
    wait_visible(
        &mut lab,
        &[
            "Подключено · обновляем данные…",
            "Непрочитанное: неизвестно",
        ],
        &[COUNT8],
    );
    accepted(&mut lab, tg::Event::SyncDelayed(false));
    wait_visible(
        &mut lab,
        &["Подключено к Telegram", "Непрочитанное: неизвестно"],
        &[COUNT8],
    );
    // A cached end, followed even by a nonempty page, cannot resurrect
    // the same authorization's old numeric observation after a gap.
    empty_end(&mut lab);
    pages(&mut lab);
    wait_visible(&mut lab, &["Непрочитанное: неизвестно"], &[COUNT8, COUNT0]);

    // The real App auth boundary requires a new owner and a genuine new
    // main-page observation before any loaded-list number can return.
    accepted(&mut lab, tg::Event::Auth(Auth::Offline));
    accepted(&mut lab, tg::Event::Auth(Auth::Authorized));
    accepted(&mut lab, tg::Event::Owner(PeerId(900_000)));
    lab.app.go(Page::Accounts);
    empty_end(&mut lab);
    wait_visible(
        &mut lab,
        &["Подключено к Telegram", "Непрочитанное: неизвестно"],
        &[COUNT8, COUNT0],
    );
    pages(&mut lab);
    wait_visible(&mut lab, &[COUNT8], &["Непрочитанное: неизвестно"]);

    // Even a scoped reset invalidates the displayed number immediately,
    // before the following unread update or other page can arrive.
    accepted(
        &mut lab,
        tg::Event::HistoryReset {
            peer: Some(PeerId(1)),
        },
    );
    wait_visible(
        &mut lab,
        &["Подключено к Telegram", "Непрочитанное: неизвестно"],
        &[COUNT8, COUNT0],
    );
    empty_end(&mut lab);
    pages(&mut lab);
    wait_visible(&mut lab, &["Непрочитанное: неизвестно"], &[COUNT8, COUNT0]);

    // No intermediate render can hide a contradictory owner observation.
    let old = lab.app.model.scope;
    accepted(&mut lab, tg::Event::Owner(PeerId(900_001)));
    accepted(&mut lab, tg::Event::Owner(PeerId(900_000)));
    lab.app.go(Page::Chats);
    lab.app.go(Page::Accounts);
    wait_visible(
        &mut lab,
        &["Подключение не подтверждено", "Непрочитанное: неизвестно"],
        &["Подключено к Telegram", COUNT8],
    );
    assert_eq!(lab.app.model.scope, old);

    // From here the real existing durable switch path, not lab_select.
    // The dormant old worker is closed normally and the new local slot has
    // no session; it does not borrow the previous user's unread count.
    lab.app.startup.lab = false;
    lab.click("Место №4");
    wait_for_slot(&mut lab);
    assert_eq!(lab.app.settings.active, 4);
    assert_eq!(saved_slot(&lab).active, 4);
    assert_eq!(lab.app.model.scope.account, AccountId(4));
    assert_eq!(lab.app.model.scope.generation, old.generation + 1);
    assert!(lab.app.client.is_none());
    lab.app.go(Page::Accounts);
    wait_visible(
        &mut lab,
        &[
            "Текущий аккаунт №4",
            "Не подключено",
            "Непрочитанное: неизвестно",
        ],
        &["Подключено к Telegram", COUNT8, COUNT0],
    );
    lab.app.local.take().unwrap().finish();
}
