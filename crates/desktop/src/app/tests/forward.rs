// SPDX-License-Identifier: GPL-3.0-or-later
//! A confirmed forward inside the whole program (OB-FORWARD-01).
use super::chat_removal::{notice, poll, unlock};
use super::*;
use crate::chats::forward::{UNCERTAIN, confirmed};
use tg::{ForwardOutcome, PeerId};

/// A real profile with the chats of the stand.
fn open(temp: &tempfile::TempDir) -> Lab {
    let root = crate::lab_dir(temp).unwrap().join("forward");
    let mut lab = slot_lab(&root, true);
    let store = &lab.app.local.as_ref().unwrap().store;
    let owner = oblique_store::Record::Owner(1);
    store.write(owner, &900i64.to_le_bytes()).unwrap();
    let m = &mut lab.app.model;
    crate::model::fixture::load(m, 6, 10);
    m.offline_fixture = false;
    let defaults = tg::NotifyDefaults {
        owner: Some(PeerId(900)),
        ..Default::default()
    };
    m.ingest(m.scope, tg::Event::NotifyDefaults(defaults));
    m.commands.clear();
    lab
}

#[test]
fn another_page_the_lock_and_another_account_withdraw_a_confirmed_forward() {
    for case in 0..3 {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = open(&temp);
        lab.app.go(Page::Chats);
        let (_, ticket) = confirmed(&mut lab.app.model, 3, PeerId(2));
        assert_eq!(ticket.strong_count(), 1);
        match case {
            0 => lab.app.go(Page::Settings),
            1 => lab.app.request_protection(&lab.ctx, AfterSave::Lock),
            _ => lab.app.defer(AfterSave::Switch(2)),
        }
        assert_eq!(ticket.strong_count(), 0, "{case}");
        assert!(lab.app.model.forward.is_none() && notice(&lab) == UNCERTAIN);
    }
}

/// The lock waits for another answer and hears this one as well.
#[test]
fn a_doubt_which_ends_during_the_lock_does_not_come_back() {
    for answered in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = open(&temp);
        let m = &mut lab.app.model;
        let (removal, _ticket) = crate::chats::removal::confirmed(m, PeerId(4));
        let (request, _) = confirmed(m, 3, PeerId(2));
        network::attach_idle_worker(&mut lab);
        lab.app.lock(&lab.ctx.clone());
        poll(&mut lab);
        assert_eq!(notice(&lab), UNCERTAIN);
        let m = &mut lab.app.model;
        if answered {
            let outcome = ForwardOutcome::Sent;
            m.ingest(m.scope, tg::Event::Forwarded { request, outcome });
        }
        let removed = tg::Event::ChatRemoved {
            request: removal,
            peer: PeerId(4),
            result: Ok(true),
        };
        m.ingest(m.scope, removed);
        wait_for_slot(&mut lab);
        unlock(&mut lab);
        assert_eq!(notice(&lab), if answered { "" } else { UNCERTAIN });
        lab.app.local.take().unwrap().finish();
    }
}
