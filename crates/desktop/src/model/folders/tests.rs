// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic chats and folders only.
use super::*;
use oblique_telegram::AccountId;
#[cfg(feature = "lab")]
use oblique_telegram::folder_projection::{Kind, TabId};

const SCOPE: Scope = Scope {
    account: AccountId(1),
    generation: 1,
};

fn model() -> Model {
    let mut m = Model::new(SCOPE);
    fixture::load(&mut m, 4, 20);
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    m.commands.clear();
    m
}

fn asked(m: &mut Model, now: Instant) -> Option<Ticket> {
    m.commands.clear();
    m.request_folders_at(now);
    match &m.commands[..] {
        [] => None,
        [Command::Folders { ticket }] => Some(*ticket),
        _ => panic!("expected only a request for the folders"),
    }
}

fn answer(m: &mut Model, ticket: Ticket, result: Result<FolderSet, Failure>) {
    m.ingest(
        SCOPE,
        Event::Folders {
            ticket,
            result,
            metadata: vec![],
        },
    );
}

#[test]
fn the_folders_are_read_once_after_the_first_chats_of_a_connection() {
    let now = Instant::now();
    let mut empty = Model::new(SCOPE);
    empty.ingest(SCOPE, Event::Auth(Auth::Authorized));
    assert!(asked(&mut empty, now).is_none(), "the list comes first");
    let mut m = model();
    assert!(asked(&mut m, now).is_some());
    assert!(asked(&mut m, now).is_none());
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    assert!(asked(&mut m, now).is_none());
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    fixture::load(&mut m, 4, 20);
    assert!(asked(&mut m, now).is_some());
    // A change on another device, however many updates tell about it.
    for _ in 0..3 {
        m.ingest(SCOPE, Event::FoldersInvalidated);
    }
    assert!(asked(&mut m, now).is_some());
    assert!(asked(&mut m, now).is_none());
}

/// The order of the common list needs the date of every last message.
#[cfg(feature = "lab")]
#[test]
fn a_lost_last_message_is_read_again_but_not_for_ever() {
    let mut m = model();
    let start = Instant::now();
    let empty = || Ok(oblique_telegram::folder_projection::lab_folders(&[]));
    let ticket = asked(&mut m, start).unwrap();
    answer(&mut m, ticket, empty());
    assert_eq!(m.folders_due(), None);
    let fact = |activity| {
        Event::FolderMetadata(vec![DialogMetadata {
            peer: PeerId(2),
            kind: Kind::Contact,
            has_unread_mention: Some(false),
            activity,
        }])
    };
    let mut times = vec![];
    let mut watch = |m: &mut Model, seconds: std::ops::Range<u64>| {
        times.clear();
        for second in seconds {
            if let Some(ticket) = asked(m, start + Duration::from_secs(second)) {
                times.push(second);
                answer(m, ticket, empty());
            }
        }
        times.clone()
    };
    m.ingest(SCOPE, fact(Some((20, 100))));
    assert!(watch(&mut m, 0..100).is_empty());
    m.ingest(SCOPE, fact(None));
    // The chat has been emptied, so there is nothing to find out.
    assert_eq!(watch(&mut m, 100..9000), [105, 115, 135, 175, 255, 415]);
    m.ingest(SCOPE, fact(Some((19, 90))));
    assert!(watch(&mut m, 9000..9100).is_empty());
    // The next loss is a new one, and an idle window wakes up for it.
    m.ingest(SCOPE, fact(None));
    assert_eq!(watch(&mut m, 9100..9110), [9105]);
    assert!(m.folders_due().is_some());
}

#[test]
fn a_refusal_also_delays_the_reading_of_lost_dates() {
    let mut m = model();
    let start = Instant::now();
    let ticket = asked(&mut m, start).unwrap();
    m.folders.order.outdated.insert(PeerId(2));
    assert!(asked(&mut m, start).is_none());
    answer(&mut m, ticket, Err(Failure::Server));
    for second in 0..60 {
        assert!(asked(&mut m, start + Duration::from_secs(second)).is_none());
    }
    assert!(asked(&mut m, start + Duration::from_secs(70)).is_some());
}

#[test]
fn a_refused_reading_is_repeated_later_and_only_twice() {
    let mut m = model();
    let minute = Duration::from_secs(60);
    let mut now = Instant::now();
    for (refusal, wait) in [
        (Failure::Server, minute),
        (Failure::FloodWait(900), minute * 15),
    ] {
        let ticket = asked(&mut m, now).unwrap();
        let before = Instant::now();
        answer(&mut m, ticket, Err(refusal));
        assert!(m.notice.is_none(), "nobody asked for it");
        now = m.folders.plan.retry.0.unwrap();
        assert!(now >= before + wait && now <= Instant::now() + wait + minute);
        assert!(asked(&mut m, now - Duration::from_secs(1)).is_none());
    }
    let ticket = asked(&mut m, now).unwrap();
    answer(&mut m, ticket, Err(Failure::Server));
    assert!(asked(&mut m, now + minute * 60).is_none());
    // The button next to the failure.
    m.folder_action(Action::Refresh(SCOPE));
    assert_eq!(m.commands.len(), 1);
}

#[test]
fn a_session_ended_by_the_folders_says_why() {
    for (error, told) in [(Failure::Revoked, true), (Failure::Offline, false)] {
        let mut m = model();
        let ticket = asked(&mut m, Instant::now()).unwrap();
        m.ingest(SCOPE, Event::Auth(Auth::Offline));
        answer(&mut m, ticket, Err(error));
        let expected = told.then(|| crate::errors::network(error));
        assert_eq!(m.notice, expected);
    }
}

#[cfg(feature = "lab")]
mod open {
    use super::*;
    use oblique_telegram::folder_projection::{Rules, lab_folders, lab_ordered_folder};
    use oblique_telegram::{NotifyDefaults, dialog_mute::DialogMute, dialog_mute::MuteSetting};

    fn open(m: &mut Model, folders: FolderSet, id: i32) {
        let ticket = asked(m, Instant::now()).unwrap();
        answer(m, ticket, Ok(folders));
        m.folder_action(Action::Choose(SCOPE, TabId::Folder(id)));
        assert!(m.folders.custom(SCOPE));
        m.commands.clear();
    }

    fn shown(m: &Model) -> Vec<PeerId> {
        m.filtered.iter().map(|&i| m.dialogs[i].peer).collect()
    }

    #[test]
    fn a_change_elsewhere_keeps_the_open_folder_and_its_place_until_the_answer() {
        let mut m = model();
        let [a, b] = [PeerId(1), PeerId(3)];
        open(&mut m, lab_ordered_folder(&[a, b]), 2);
        m.capture_dialog_anchor(70., 68.);
        m.ingest(SCOPE, Event::FoldersInvalidated);
        m.prepare_folder_frame();
        assert_eq!(shown(&m), [a, b]);
        let ticket = asked(&mut m, Instant::now()).unwrap();
        answer(&mut m, ticket, Ok(lab_ordered_folder(&[b, a])));
        m.prepare_folder_frame();
        assert_eq!(shown(&m), [b, a]);
        assert!(m.dialog_anchor.is_some());
        // Without that folder only the whole list is left.
        m.ingest(SCOPE, Event::FoldersInvalidated);
        let ticket = asked(&mut m, Instant::now()).unwrap();
        answer(&mut m, ticket, Ok(lab_folders(&[])));
        assert!(!m.folders.custom(SCOPE) && m.dialog_anchor.is_none());
        assert_eq!(shown(&m).len(), 4);
    }

    #[test]
    fn a_folder_reads_the_whole_list_and_the_archive_only_if_it_needs_it() {
        let rules = |exclude_archived| Rules {
            exclude_archived,
            ..Rules::default()
        };
        for exclude_archived in [false, true] {
            let mut m = model();
            m.pages = [DialogPage::More, DialogPage::Initial];
            let folders = lab_folders(&[("Папка", &[PeerId(1)], rules(exclude_archived))]);
            open(&mut m, folders, 2);
            let mut last = 100;
            let mut next = |m: &mut Model, more| {
                m.commands.clear();
                m.prefetch_dialogs(1);
                m.prefetch_dialogs(1);
                let [Command::Dialogs { archived }] = m.commands[..] else {
                    assert!(m.commands.is_empty());
                    return None;
                };
                assert_eq!(m.folder_page(), DialogPage::Loading);
                last += 1;
                let mut row = m.dialogs[0].clone();
                (row.peer, row.archived) = (PeerId(last), archived);
                m.ingest(
                    SCOPE,
                    Event::Dialogs {
                        archived,
                        dialogs: vec![row],
                        more,
                    },
                );
                Some(archived)
            };
            assert_eq!(next(&mut m, true), Some(false));
            assert_eq!(next(&mut m, false), Some(false));
            if !exclude_archived {
                assert_eq!(next(&mut m, true), Some(true));
                assert_eq!(next(&mut m, false), Some(true));
            }
            assert_eq!(next(&mut m, false), None);
            assert_eq!(m.folder_page(), DialogPage::End);
            // None of them belongs to the folder.
            m.prepare_folder_frame();
            assert_eq!(shown(&m), [PeerId(1)]);
        }
    }

    #[test]
    fn a_refused_page_waits_for_the_button_and_a_search_reads_nothing() {
        let mut m = model();
        m.pages = [DialogPage::More, DialogPage::End];
        open(&mut m, lab_ordered_folder(&[PeerId(1)]), 2);
        m.filter = "Студия".into();
        m.edit_filter();
        m.prefetch_dialogs(1);
        assert!(m.commands.is_empty());
        m.filter.clear();
        m.edit_filter();
        m.pages[0] = DialogPage::Retry;
        m.prefetch_dialogs(1);
        assert!(m.commands.is_empty());
        m.request_folder_page();
        assert!(matches!(
            m.commands[..],
            [Command::Dialogs { archived: false }]
        ));
        assert_eq!(m.folder_page(), DialogPage::Loading);
    }

    #[test]
    fn uncertain_facts_are_read_again_less_and_less_often() {
        let mut m = model();
        let people = Rules {
            contacts: true,
            ..Rules::default()
        };
        // Nothing says yet that these are contacts.
        open(&mut m, lab_folders(&[("Папка", &[], people)]), 2);
        assert_eq!(m.folders.unknown, 4);
        let start = Instant::now();
        let mut times = vec![];
        for second in 0..1200 {
            let now = start + Duration::from_secs(second);
            if let Some(ticket) = asked(&mut m, now) {
                times.push(second);
                answer(&mut m, ticket, Ok(lab_folders(&[("Папка", &[], people)])));
                m.prepare_folder_frame();
            }
        }
        assert_eq!(times, [5, 15, 35, 75, 155, 315, 615, 915]);
        let known = m.dialogs.iter().map(|d| DialogMetadata {
            peer: d.peer,
            kind: Kind::Contact,
            has_unread_mention: Some(false),
            activity: None,
        });
        let known = known.collect();
        m.ingest(SCOPE, Event::FolderMetadata(known));
        m.prepare_folder_frame();
        assert_eq!((m.folders.unknown, m.filtered.len()), (0, 4));
        assert!(asked(&mut m, start + Duration::from_secs(9000)).is_none());
    }

    #[test]
    fn saved_messages_are_never_muted_and_the_time_comes_from_telegram() {
        let mut m = model();
        for dialog in &mut m.dialogs {
            dialog.mute = DialogMute::Explicit(MuteSetting::from_protocol(200).unwrap());
        }
        let audible = Rules {
            contacts: true,
            exclude_muted: true,
            ..Rules::default()
        };
        let known = m.dialogs.iter().map(|d| DialogMetadata {
            peer: d.peer,
            kind: Kind::Contact,
            has_unread_mention: Some(false),
            activity: None,
        });
        let known = known.collect();
        m.ingest(SCOPE, Event::FolderMetadata(known));
        open(&mut m, lab_folders(&[("Папка", &[], audible)]), 2);
        assert!(shown(&m).is_empty() && m.folders.unknown == 4);
        m.ingest(SCOPE, Event::Owner(PeerId(2)));
        m.prepare_folder_frame();
        assert_eq!(shown(&m), [PeerId(2)]);
        // The computer's own clock says something else.
        m.clock.set(199, Instant::now());
        m.prepare_folder_frame();
        assert_eq!((shown(&m).len(), m.folders.unknown), (1, 0));
        m.clock.set(200, Instant::now());
        m.prepare_folder_frame();
        assert_eq!(shown(&m).len(), 4);
        assert_eq!(
            m.notify_defaults,
            NotifyDefaults {
                owner: Some(PeerId(2)),
                ..NotifyDefaults::default()
            }
        );
    }
}
