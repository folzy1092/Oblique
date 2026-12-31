// SPDX-License-Identifier: GPL-3.0-or-later
//! Settings migration while a suspended split view is waiting for its second
//! dialog. Only the model receives scripted events. No transport is created.
use super::*;
use crate::model::fixture;
use std::{path::Path, process};
use tg::{MessageId, PeerId};

const ORDER: [u64; 7] = [1, 4, 2, 7, 6, 5, 3];
const PANES: [PeerId; 2] = [PeerId(1), PeerId(2)];
const PRESET: &[u8] = br#"{"format":"mawgram-preset-v1","settings":{"maw_glass_radius":11,"remove_message_tail":true}}"#;
const EDIT: &str = "🌕 updated before the second dialog arrived";

fn draft(slot: u64, peer: PeerId) -> String {
    format!("🌕 synthetic draft for slot {slot}, pane {}", peer.0)
}

fn anchor(slot: u64, peer: PeerId) -> (MessageId, f32) {
    (
        MessageId(2 * slot as i32 + peer.0 as i32),
        slot as f32 + 0.5,
    )
}

fn hidden(lab: &Lab) {
    let m = &lab.app.model;
    assert!(m.drafts_ready && m.drafts.is_empty());
    assert!(m.dialogs.is_empty() && m.timelines.is_empty());
    assert!(m.primary.is_none() && m.secondary.is_none());
    assert!(m.commands.is_empty() && m.pending.is_empty() && lab.app.client.is_none());
    assert!(PANES.iter().all(|&peer| m.composer(peer).is_empty()));
}

fn select(lab: &mut Lab, slot: u64) {
    let old = lab.app.model.scope;
    if old.account != AccountId(slot) {
        lab.app.switch(&lab.ctx, slot);
        wait_for_slot(lab);
        assert_eq!(lab.app.model.scope.generation, old.generation + 1);
    }
    let prefs = saved_slot(lab);
    assert_eq!(prefs.slots, ORDER);
    assert_eq!(prefs.active, slot);
    assert_eq!(lab.app.settings.active, slot);
    assert_eq!(lab.app.model.scope.account, AccountId(slot));
    assert_eq!(lab.app.model.auth, Auth::Offline);
    assert!(!lab.app.read_error && !lab.app.save_error);
    hidden(lab);
}

fn load_existing_slots(root: &Path) {
    let mut lab = slot_lab(root, true);
    lab.viewport.y = 2200.;
    for slot in ORDER {
        select(&mut lab, slot);
        let store = &lab.app.local.as_ref().unwrap().store;
        assert!(
            store
                .lease(slot)
                .unwrap()
                .bind_owner(1000 + slot as i64)
                .unwrap()
        );
        // Reuse both peer IDs in every account so a swapped view or draft
        // cannot accidentally pass by finding a different conversation.
        let m = &mut lab.app.model;
        m.ingest(m.scope, tg::Event::Auth(Auth::Authorized));
        fixture::load(m, 2, 32);
        m.split_pick = true;
        m.open(PANES[1]);
        fixture::populate(m, PANES[1], 32);
        m.commands.clear();
        for peer in PANES {
            m.update_composer(&lab.ctx, peer, draft(slot, peer));
            m.resume
                .view
                .set_cursor(peer, Some(slot as usize + peer.0 as usize));
            m.timelines.get_mut(&peer).unwrap().anchor = Some(anchor(slot, peer));
        }
        m.capture_view();
        assert!(m.draft_changed);
    }
    // Disconnect before entering the wizard, with the last draft still dirty.
    let m = &mut lab.app.model;
    m.ingest(m.scope, tg::Event::Auth(Auth::Offline));
    hidden(&lab);
    lab.app.go(Page::Settings);
    lab.click("Перенос настроек");
    let file = root.join("input.mawpreset");
    fs::write(&file, PRESET).unwrap();
    lab.app.wizard.stage_test_preset(&file);
    lab.click("Отменить");
    assert!(!root.join("import").exists());
    assert!(saved_slot(&lab).import_undo.is_empty());
    hidden(&lab);
    lab.app.wizard.stage_test_preset(&file);
    lab.click("Перенести настройки");
    assert_eq!(saved_slot(&lab).import_undo.len(), 1);
    hidden(&lab);
    lab.app.local.take().unwrap().finish();
}

fn page(peer: PeerId) -> tg::Event {
    tg::Event::Dialogs {
        archived: false,
        more: peer == PANES[0],
        dialogs: vec![tg::Dialog {
            head: Default::default(),
            unread_mark: None,
            mute: oblique_telegram::dialog_mute::DialogMute::Unknown,
            group: None,
            peer,
            title: format!("Synthetic chat {}", peer.0),
            preview: String::new(),
            top_message: MessageId(32),
            read_inbox_max_id: MessageId(0),
            unread: 5,
            pinned: false,
            archived: false,
        }],
    }
}

fn restore(lab: &mut Lab, edited: bool, interrupt: bool) {
    let m = &mut lab.app.model;
    let slot = m.scope.account.0;
    m.ingest(m.scope, tg::Event::Auth(Auth::Authorized));
    assert!(matches!(
        m.commands.as_slice(),
        [Command::Dialogs { archived: false }]
    ));
    m.commands.clear();
    assert!(m.primary.is_none() && m.secondary.is_none());
    for peer in PANES {
        let expected = if edited && peer == PANES[0] {
            EDIT.to_owned()
        } else {
            draft(slot, peer)
        };
        assert_eq!(m.composer(peer), expected);
        m.ingest(m.scope, page(peer));
        assert!(
            matches!(m.commands.as_slice(), [Command::History { peer:p, before:None, .. }] if *p == peer)
        );
        m.commands.clear();
        fixture::populate(m, peer, 32);
        let t = &m.timelines[&peer];
        assert!(t.passive);
        assert_eq!(t.anchor, Some(anchor(slot, peer)));
        assert_eq!(t.restore_cursor, Some(slot as usize + peer.0 as usize));
        assert_eq!(m.primary, Some(PANES[0]));
        if interrupt {
            assert!(m.secondary.is_none());
            m.update_composer(&lab.ctx, peer, EDIT.into());
            m.ingest(m.scope, tg::Event::Auth(Auth::Offline));
            m.ingest(m.scope, tg::Event::Auth(Auth::RestoreRejected));
            m.ingest(m.scope, page(PANES[1]));
            assert_eq!(m.auth, Auth::RestoreRejected);
            hidden(lab);
            return;
        }
    }
    assert_eq!(m.secondary, Some(PANES[1]));
    assert!(m.commands.is_empty());
}

fn after_import(root: &Path) {
    let mut lab = slot_lab(root, false);
    lab.viewport.y = 2200.;
    assert_eq!(saved_slot(&lab).active, 3);
    let selected = mig::reopen(&root.join("import")).unwrap().unwrap();
    assert!(selected.slots().is_empty() && selected.active().is_none());
    let mut rejected = None;
    for slot in [3, 1, 4, 2, 7, 6, 5] {
        select(&mut lab, slot);
        assert_eq!(lab.app.settings.theme.radius, 11);
        assert!(lab.app.settings.theme.remove_message_tail);
        restore(&mut lab, false, slot == 7);
        if slot == 7 {
            rejected = Some(lab.app.model.scope);
        }
    }
    // A previous generation of this very same slot cannot release its drafts.
    select(&mut lab, 7);
    let stale = rejected.unwrap();
    lab.app
        .model
        .ingest(stale, tg::Event::Auth(Auth::Authorized));
    lab.app.model.ingest(stale, page(PANES[1]));
    hidden(&lab);
    restore(&mut lab, true, false);
    let m = &mut lab.app.model;
    m.ingest(m.scope, tg::Event::Auth(Auth::Offline));
    lab.app.go(Page::Settings);
    lab.click("Перенос настроек");
    lab.click("Откатить перенос");
    lab.click("Оставить как есть");
    assert_eq!(
        mig::reopen(&root.join("import")).unwrap().as_ref(),
        Some(&selected)
    );
    assert_eq!(saved_slot(&lab).import_undo.len(), 1);
    hidden(&lab);
    lab.click("Откатить перенос");
    lab.click("Подтвердить откат");
    assert!(saved_slot(&lab).import_undo.is_empty());
    hidden(&lab);
    lab.app.local.take().unwrap().finish();
}

fn after_undo(root: &Path) {
    let mut lab = slot_lab(root, false);
    assert!(mig::reopen(&root.join("import")).unwrap().is_none());
    assert_eq!(saved_slot(&lab).active, 7);
    assert!(!lab.app.settings.appearance_differs(&Settings::default()));
    for slot in [7, 6, 5, 3, 1, 4, 2] {
        select(&mut lab, slot);
        restore(&mut lab, slot == 7, false);
    }
    lab.app.local.take().unwrap().finish();
}

#[test]
fn seven_split_views_survive_rejected_restore_between_import_and_undo() {
    const STAGE: &str = "OBLIQUE_TEST_SPLIT_SLOTS";
    if let Ok(stage) = std::env::var(STAGE) {
        let root = std::env::current_dir().unwrap();
        assert_eq!(root.file_name().unwrap(), "synthetic-split-slots");
        assert_eq!(fs::read(root.join("input.mawpreset")).unwrap(), PRESET);
        match stage.as_str() {
            "import" => after_import(&root),
            "undo" => after_undo(&root),
            _ => panic!("unknown fixture phase"),
        }
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&dir).unwrap().join("synthetic-split-slots");
    load_existing_slots(&root);
    let current = thread::current();
    for stage in ["import", "undo"] {
        let out = process::Command::new(std::env::current_exe().unwrap())
            .current_dir(&root)
            .env(STAGE, stage)
            .args(["--exact", current.name().unwrap(), "--test-threads=1"])
            .stdin(process::Stdio::null())
            .output()
            .unwrap();
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "{stage}: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(fs::read(root.join("input.mawpreset")).unwrap(), PRESET);
    }
}
