// SPDX-License-Identifier: GPL-3.0-or-later
use super::super::*;
use crate::model::fixture;
use oblique_telegram::AccountId;
use oblique_telegram::folder_projection::{Rules, TabId, lab_folders};

mod freeze;
mod list;

const A: PeerId = PeerId(1);
const B: PeerId = PeerId(2);

fn setup() -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 1,
    });
    fixture::load(&mut m, 6, 20);
    m.open(A);
    m.split_pick = true;
    m.open(B);
    fixture::populate(&mut m, B, 20);
    m.commands.clear();
    m
}

fn tell(m: &mut Model, event: Event) {
    m.ingest(m.scope, event);
}

/// A draft with a reply and options in one chat, and a place in its history.
fn composed(held: bool) -> Model {
    let mut m = setup();
    m.update_composer(&Default::default(), A, "Ещё не отправлено".into());
    m.replies.insert(A, MessageId(3));
    let silent = SendOptions {
        silent: true,
        ..Default::default()
    };
    m.set_send_options(A, silent);
    m.timelines.get_mut(&A).unwrap().anchor = Some((MessageId(7), 4.));
    m.capture_view();
    if held {
        m.hold();
    }
    m
}

#[test]
fn clearing_held_chats_keeps_drafts_replies_and_places_like_a_clear_from_the_live_state() {
    for end in [Auth::Offline, Auth::RestoreRejected] {
        let after = |held| {
            let mut m = composed(held);
            let dialogs = m.dialogs.clone();
            tell(&mut m, Event::Auth(end));
            assert_eq!(m.auth, end);
            assert!(m.held.is_none() && m.dialogs.is_empty() && m.timelines.is_empty());
            assert!(m.drafts.is_empty() && m.replies.is_empty() && m.primary.is_none());
            tell(&mut m, Event::Auth(Auth::Authorized));
            tell(
                &mut m,
                Event::Dialogs {
                    archived: false,
                    dialogs,
                    more: false,
                },
            );
            let t = &m.timelines[&A];
            (
                m.composer(A).to_owned(),
                (m.primary, m.secondary, t.anchor),
                (m.replies.get(&A).copied(), m.send_options(A)),
            )
        };
        let live = after(false);
        assert_eq!(live.0, "Ещё не отправлено");
        assert_eq!(live.1, (Some(A), Some(B), Some((MessageId(7), 4.))));
        assert_eq!(live.2.0.is_some(), end == Auth::Offline);
        assert_eq!(after(true), live);
    }
}

#[test]
fn every_other_state_of_the_account_lets_the_chats_go() {
    for auth in [
        Auth::Offline,
        Auth::RestoreRejected,
        Auth::Login,
        Auth::Code,
        Auth::Password,
    ] {
        let mut m = setup();
        m.hold();
        assert!(m.shows_chats() && !m.online());
        tell(&mut m, Event::Auth(auth));
        assert!(!m.shows_chats() && m.dialogs.is_empty(), "{auth:?}");
    }
}

#[test]
fn prefetching_a_folder_asks_nothing_while_chats_are_held() {
    let mut m = setup();
    m.folders.book.activate(m.scope);
    let ticket = m.folders.book.begin(m.scope).unwrap();
    let people = Rules {
        contacts: true,
        ..Default::default()
    };
    let folders = lab_folders(&[("Работа", &[A], people)]);
    tell(
        &mut m,
        Event::Folders {
            ticket,
            result: Ok(folders),
            metadata: Vec::new(),
        },
    );
    let tab = m.folders.book.tabs(m.scope).last().unwrap().id();
    assert!(matches!(tab, TabId::Folder(_)));
    m.pages = [DialogPage::More; 2];
    m.commands.clear();
    let asks = |m: &mut Model| {
        m.prefetch_dialogs(0..20);
        !std::mem::take(&mut m.commands).is_empty()
    };
    m.hold();
    // The folder is known, so it opens without Telegram.
    m.folder_action(crate::folder_view::Action::Choose(m.scope, tab));
    assert_eq!(m.folders.book.selected(m.scope), Some(tab));
    assert_eq!(m.filtered.len(), 1);
    assert!(!asks(&mut m));
    m.set_auth(Auth::Authorized);
    assert!(asks(&mut m));
}

#[test]
fn nothing_asks_telegram_while_chats_are_held() {
    let mut m = setup();
    m.update_composer(&Default::default(), A, "Привет".into());
    m.hold();
    m.request_send(A);
    m.request_history(A);
    m.request_dialogs();
    m.request_folders();
    m.request_notify_defaults();
    m.request_read(A, MessageId(20), true);
    m.find(A, Find::First);
    m.open(PeerId(4));
    m.select_folder(true);
    m.select_folder(false);
    assert!(m.commands.is_empty());
    assert_eq!(m.composer(A), "Привет");
    // None of them has left a trace which would stop it later either.
    assert!(m.send_requested.is_empty() && m.reads.is_empty());
    assert!(m.timelines.values().all(|t| !t.loading && !t.finding));
}

#[test]
fn a_refused_change_of_a_chat_leaves_nothing_on_its_way() {
    let mut m = setup();
    m.change_mute(A, oblique_telegram::MuteChange::Forever);
    m.mark_unread(B);
    let [
        Command::Mute { request: mute, .. },
        Command::MarkUnread { request: mark, .. },
    ] = m.commands[..]
    else {
        panic!("two changes");
    };
    m.hold();
    let error = Failure::Offline;
    tell(
        &mut m,
        Event::Muted {
            request: mute,
            peer: A,
            result: Err(error),
        },
    );
    tell(
        &mut m,
        Event::UnreadMarked {
            request: mark,
            peer: B,
            result: Err(error),
        },
    );
    assert!(m.muting.is_empty() && m.marking.is_empty());
}

#[test]
fn protected_chats_stay_protected_without_a_connection() {
    use crate::chats::may_copy;
    let mut m = setup();
    assert_eq!([A, B].map(|peer| may_copy(&m, peer)), [true; 2]);
    m.hold();
    // Copying what is on the screen needs no connection.
    assert_eq!([A, B].map(|peer| may_copy(&m, peer)), [true; 2]);
    m.closed_sharing.insert(A);
    m.dialogs[1].group = Some(std::sync::Arc::new(oblique_telegram::GroupInfo::Partial));
    assert_eq!([A, B].map(|peer| may_copy(&m, peer)), [false; 2]);
}
