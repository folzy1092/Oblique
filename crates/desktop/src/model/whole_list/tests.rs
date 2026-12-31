// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::model::fixture;
use oblique_telegram::{AccountId, Dialog, Event, PeerId, Scope};

const SCOPE: Scope = Scope {
    account: AccountId(1),
    generation: 1,
};

fn page(from: i64, rows: i64, more: bool) -> Event {
    let dialogs = (from..from + rows).map(|id| fixture::contact_dialog(PeerId(id)));
    Event::Dialogs {
        archived: false,
        dialogs: dialogs.collect::<Vec<Dialog>>(),
        more,
    }
}

/// The first question of a connection is out.
fn connected() -> Model {
    let mut m = Model::new(SCOPE);
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    assert!(matches!(
        m.commands.as_slice(),
        [Command::Dialogs { archived: false }]
    ));
    m.commands.clear();
    m
}

fn asked(m: &mut Model) -> bool {
    m.read_list();
    let asked = matches!(
        m.commands.as_slice(),
        [Command::FolderPage { archived: false }]
    );
    assert_eq!(asked, !m.commands.is_empty());
    m.commands.clear();
    asked
}

fn wait(m: &Model) -> Duration {
    let at = m.list_due().unwrap();
    at.saturating_duration_since(Instant::now())
}

fn later(m: &mut Model) {
    m.reader.at = Some(Instant::now());
}

fn refuse(m: &mut Model, error: Failure) {
    m.ingest(
        SCOPE,
        Event::DialogsFailed {
            archived: false,
            error,
        },
    );
}

#[test]
fn the_pages_are_read_one_after_another_with_a_pause() {
    let mut m = connected();
    assert!(!asked(&mut m), "a page is on its way");
    for from in [1, 101] {
        m.ingest(SCOPE, page(from, 100, true));
        assert!(!m.list_read() && !asked(&mut m), "not at once");
        assert!(wait(&m) <= BETWEEN && wait(&m) > BETWEEN / 2);
        assert!(m.read_list().unwrap() <= BETWEEN);
        later(&mut m);
        // The person has asked for something.
        m.commands.push(Command::Contacts { request: 1 });
        assert_eq!(m.read_list(), Some(BEHIND));
        assert_eq!(m.commands.len(), 1);
        m.commands.clear();
        assert!(asked(&mut m));
        assert!(!asked(&mut m), "one at a time");
    }
    m.ingest(SCOPE, page(201, 5, false));
    assert!(m.list_read() && m.list_due().is_none());
    later(&mut m);
    assert!(!asked(&mut m));
    assert_eq!(m.dialogs.len(), 205);
}

#[test]
fn a_refused_first_page_is_asked_for_again_ever_less_often() {
    let mut m = connected();
    // The person sees why the list is empty, but only once.
    refuse(&mut m, Failure::Server);
    assert!(m.notice.take().is_some());
    let mut pause = FIRST_PAUSE;
    for _ in 0..12 {
        assert!(!asked(&mut m), "not at once");
        assert!(wait(&m) <= pause && wait(&m) > pause / 2, "{pause:?}");
        later(&mut m);
        assert!(asked(&mut m));
        refuse(&mut m, Failure::Server);
        assert!(m.notice.is_none(), "nobody has asked for it");
        pause = (pause * 2).min(LONGEST_PAUSE);
    }
    refuse(&mut m, Failure::FloodWait(50_000));
    assert!(wait(&m) > Duration::from_secs(49_990));
    later(&mut m);
    assert!(asked(&mut m));
    m.ingest(SCOPE, page(1, 100, true));
    assert!(wait(&m) <= BETWEEN, "the pauses are over");
    refuse(&mut m, Failure::Server);
    assert!(wait(&m) <= FIRST_PAUSE, "and begin anew");
}

#[test]
fn a_page_without_new_chats_does_not_start_a_loop() {
    let mut m = connected();
    m.ingest(SCOPE, page(1, 100, true));
    later(&mut m);
    assert!(asked(&mut m));
    m.ingest(SCOPE, page(1, 100, true));
    assert!(wait(&m) > BETWEEN);
}

#[test]
fn the_list_of_a_very_large_account_stays_within_the_limit() {
    let mut m = connected();
    let limit = MAX_DIALOGS as i64 - 50;
    m.ingest(SCOPE, page(1, limit, true));
    later(&mut m);
    assert!(!asked(&mut m));
    assert!(m.list_read() && m.list_due().is_none());
}

#[test]
fn an_open_archive_does_not_keep_the_list_away() {
    let mut m = connected();
    m.ingest(SCOPE, page(1, 1, false));
    m.archived = true;
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    assert!(!asked(&mut m) && !m.list_read());
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    m.commands.clear();
    assert!(asked(&mut m));
    // A page of the archive is no answer to that.
    let archive = Event::Dialogs {
        archived: true,
        dialogs: vec![],
        more: false,
    };
    m.ingest(SCOPE, archive);
    m.notice = None;
    refuse(&mut m, Failure::Server);
    assert!(m.notice.is_none() && wait(&m) > BETWEEN);
}
