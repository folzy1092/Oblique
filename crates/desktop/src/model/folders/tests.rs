// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic chats and folders only.
use super::*;
use oblique_telegram::AccountId;
#[cfg(feature = "lab")]
use oblique_telegram::folder_projection::Kind;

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
    let ticket = asked(&mut m, now).unwrap();
    // A change on another device, however many updates tell about it.
    for _ in 0..50 {
        m.ingest(SCOPE, Event::FoldersInvalidated);
        assert!(asked(&mut m, now).is_none(), "one is on its way");
    }
    // Its answer may be from before the change.
    answer(&mut m, ticket, Err(Failure::Protocol));
}

#[test]
fn a_refusal_of_the_folders_does_not_hold_up_the_chats_nor_the_other_way_round() {
    let mut m = model();
    let start = Instant::now();
    let ticket = asked(&mut m, start).unwrap();
    m.folders.order.outdated.insert(PeerId(2));
    assert!(asked(&mut m, start).is_none());
    answer(&mut m, ticket, Err(Failure::Server));
    let chats = |m: &mut Model, second| {
        m.commands.clear();
        m.request_folders_at(start + Duration::from_secs(second));
        match m.commands[..] {
            [Command::FolderChats { ticket, .. }] => Some(ticket),
            [] => None,
            _ => panic!("the folders are not due yet"),
        }
    };
    assert!(chats(&mut m, 0).is_none());
    let ticket = chats(&mut m, 5).unwrap();
    let result = Err(Failure::FloodWait(900));
    m.ingest(SCOPE, Event::FolderChats { ticket, result });
    assert!((6..60).all(|second| chats(&mut m, second).is_none()));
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
    let old = Scope {
        generation: 0,
        ..SCOPE
    };
    m.folder_action(Action::Refresh(old));
    assert!(asked(&mut m, now).is_none());
    m.folder_action(Action::Refresh(SCOPE));
    assert!(asked(&mut m, now).is_some());
}

#[test]
fn a_session_ended_by_the_folders_says_why() {
    for (error, told) in [(Failure::Revoked, true), (Failure::Offline, false)] {
        for chats in [false, true] {
            let mut m = model();
            let ticket = asked(&mut m, Instant::now()).unwrap();
            m.ingest(SCOPE, Event::Auth(Auth::Offline));
            if chats {
                let result = Err(error);
                m.ingest(SCOPE, Event::FolderChats { ticket, result });
            } else {
                answer(&mut m, ticket, Err(error));
            }
            let expected = told.then(|| crate::errors::network(error));
            assert_eq!(m.notice, expected);
        }
    }
}

#[cfg(feature = "lab")]
mod open {
    use super::*;
    use crate::folder_view::ScrollSalt;
    use oblique_telegram::dialog_mute::{DialogMute, MuteSetting};
    use oblique_telegram::folder_projection::{
        MAX_DIALOGS, Rules, lab_all_at, lab_folders, lab_moved_to_front, lab_ordered_folder,
    };
    use oblique_telegram::{GroupDetails, GroupInfo, GroupKind, NotifyDefaults};

    mod random;
    mod reading;
    mod tabs;

    const PEOPLE: Rules = Rules {
        contacts: true,
        non_contacts: false,
        bots: false,
        groups: false,
        channels: false,
        exclude_archived: false,
        exclude_muted: false,
        exclude_read: false,
    };

    fn fact(peer: PeerId, date: i32) -> DialogMetadata {
        DialogMetadata {
            peer,
            kind: Kind::Contact,
            has_unread_mention: Some(false),
            activity: Some((20, date)),
        }
    }

    /// Contacts of whom everything is known. The first one wrote last.
    fn people(chats: usize) -> Model {
        let mut m = Model::new(SCOPE);
        fixture::load(&mut m, chats, 20);
        m.ingest(SCOPE, Event::Auth(Auth::Authorized));
        m.pages = [DialogPage::End, DialogPage::End];
        for d in &mut m.dialogs {
            (d.pinned, d.archived, d.unread) = (false, false, 0);
            d.unread_mark = Some(false);
            d.mute = DialogMute::Explicit(MuteSetting::Audible);
        }
        m.clock.set(1_000, Instant::now());
        let facts = m
            .dialogs
            .iter()
            .map(|d| fact(d.peer, 900_000 - d.peer.0 as i32));
        let facts = facts.collect();
        m.ingest(SCOPE, Event::FolderMetadata(facts));
        m.commands.clear();
        m
    }

    /// Another person, but not whether it is a contact.
    fn unsure(m: &mut Model, peer: i64) {
        let peer = PeerId(peer);
        let unknown = DialogMetadata {
            kind: Kind::Unknown,
            ..fact(peer, 1)
        };
        m.insert_found(vec![row(peer, false)]);
        m.ingest(SCOPE, Event::FolderMetadata(vec![unknown]));
    }

    fn folder(rules: Rules) -> FolderSet {
        lab_folders(&[("Папка", &[], rules)])
    }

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

    fn numbers(m: &mut Model) -> Vec<i64> {
        m.apply_dialog_order();
        m.prepare_folder_frame();
        shown(m).iter().map(|peer| peer.0).collect()
    }

    /// The chats which are read by themselves at this time.
    fn asked_chats(m: &mut Model, now: Instant) -> Option<(Ticket, Vec<PeerId>)> {
        m.commands.clear();
        m.request_folders_at(now);
        match &m.commands[..] {
            [] => None,
            [Command::FolderChats { ticket, peers }] => Some((*ticket, peers.clone())),
            _ => panic!("expected only a request for chats"),
        }
    }

    type Rows = (Vec<Dialog>, Vec<DialogMetadata>);

    fn answer_chats(m: &mut Model, ticket: Ticket, result: Result<Rows, Failure>) {
        m.ingest(SCOPE, Event::FolderChats { ticket, result });
        m.prepare_folder_frame();
    }

    /// The last message of the chat is deleted.
    fn lost(peer: i64) -> Event {
        Event::FolderMetadata(vec![DialogMetadata {
            activity: None,
            ..fact(PeerId(peer), 0)
        }])
    }

    /// The first chat becomes another one, for example a group.
    fn replace_first(m: &mut Model, peer: PeerId, group: GroupInfo) {
        let index = m.indices.remove(&m.dialogs[0].peer).unwrap();
        m.dialogs[index].peer = peer;
        m.dialogs[index].group = Some(group.into());
        m.indices.insert(peer, index);
    }

    /// The words of the chat list, and when it wants the next frame.
    fn draw(m: &mut Model) -> (Vec<String>, Duration) {
        use eframe::egui::{Context, Pos2, RawInput, Rect, Shape, ViewportId, vec2};
        let ctx = Context::default();
        let mut s = crate::profile::Settings::default();
        let mut result = Default::default();
        for second in 0..6 {
            let input = RawInput {
                time: Some(f64::from(second)),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200., 800.))),
                focused: true,
                ..Default::default()
            };
            let mut frame = ctx.run_ui(input, |ui| {
                let p = s.theme.palette(false);
                p.apply(ui);
                crate::chats::render(ui, m, &mut s, p, &mut Default::default());
            });
            frame.textures_delta.clear();
            let words = frame.shapes.iter().filter_map(|shape| match &shape.shape {
                Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            });
            let delay = frame.viewport_output[&ViewportId::ROOT].repaint_delay;
            result = (words.collect(), delay);
        }
        result
    }

    fn says(m: &mut Model, text: &str) -> bool {
        draw(m).0.iter().any(|word| word == text)
    }

    const UNCERTAIN: &str = "Некоторые чаты пока не удалось отнести к папке";
    const LIMITED: &str = "Слишком много чатов, показаны не все";
    const EMPTY: &str = "В этой папке нет чатов";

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
            ..PEOPLE
        };
        for exclude_archived in [false, true] {
            let mut m = people(1);
            m.pages = [DialogPage::More, DialogPage::Initial];
            let folders = lab_folders(&[("Папка", &[PeerId(1)], rules(exclude_archived))]);
            open(&mut m, folders, 2);
            let mut last = 100;
            let mut next = |m: &mut Model, more| {
                m.commands.clear();
                m.prefetch_dialogs(0..1);
                m.prefetch_dialogs(0..1);
                let [Command::FolderPage { archived }] = m.commands[..] else {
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
            // None of them is known to belong to the folder.
            assert_eq!(numbers(&mut m), [1]);
        }
    }

    #[test]
    fn a_refused_page_waits_for_the_button_and_a_search_reads_nothing() {
        let mut m = model();
        m.pages = [DialogPage::More, DialogPage::End];
        open(&mut m, folder(PEOPLE), 2);
        m.filter = "Студия".into();
        m.edit_filter();
        m.prefetch_dialogs(0..1);
        assert!(m.commands.is_empty());
        m.filter.clear();
        m.edit_filter();
        m.pages[0] = DialogPage::Retry;
        m.prefetch_dialogs(0..1);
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
        // Nothing says yet that these are contacts.
        open(&mut m, folder(PEOPLE), 2);
        assert_eq!(m.folders.unknown, 4);
        let start = Instant::now();
        let mut times = vec![];
        for second in 0..1200 {
            let now = start + Duration::from_secs(second);
            if let Some((ticket, peers)) = asked_chats(&mut m, now) {
                times.push(second);
                assert_eq!(peers.len(), 4);
                answer_chats(&mut m, ticket, Ok(Default::default()));
            }
        }
        assert_eq!(times, [5, 15, 35, 75, 155, 315, 615, 915]);
        let known = m.dialogs.iter().map(|d| fact(d.peer, 1)).collect();
        m.ingest(SCOPE, Event::FolderMetadata(known));
        m.prepare_folder_frame();
        assert_eq!((m.folders.unknown, m.filtered.len()), (0, 4));
        assert!(asked_chats(&mut m, start + Duration::from_secs(9000)).is_none());
    }

    #[test]
    fn many_uncertain_chats_take_turns_and_a_common_setting_is_no_reason_to_ask() {
        let mut m = people(3);
        for peer in 1_001..=1_150 {
            unsure(&mut m, peer);
        }
        let index = m.indices[&PeerId(3)];
        m.dialogs[index].mute = DialogMute::Explicit(MuteSetting::Forever);
        // That of the account does not come with the chat itself.
        let index = m.indices[&PeerId(1)];
        m.dialogs[index].mute = DialogMute::Inherit;
        let audible = Rules {
            exclude_muted: true,
            ..PEOPLE
        };
        open(&mut m, folder(audible), 2);
        assert_eq!(m.folders.unknown, 151);
        // The other lists depend on the last messages too, but can wait.
        m.ingest(SCOPE, lost(3));
        let start = Instant::now();
        let mut read = vec![];
        for second in 0..16 {
            let now = start + Duration::from_secs(second);
            if let Some((ticket, peers)) = asked_chats(&mut m, now) {
                read.extend(peers.into_iter().map(|peer| peer.0));
                answer_chats(&mut m, ticket, Ok(Default::default()));
            }
        }
        read.sort_unstable();
        let all: Vec<_> = std::iter::once(3).chain(1_001..=1_150).collect();
        assert_eq!(read, all, "each of them once");
    }

    /// The order of the common list needs the date of every last message.
    #[test]
    fn a_lost_last_message_is_read_again_but_not_for_ever() {
        let mut m = people(4);
        let start = Instant::now();
        let ticket = asked(&mut m, start).unwrap();
        answer(&mut m, ticket, Ok(lab_folders(&[])));
        assert_eq!(m.folders_due(), None);
        let mut times = vec![];
        let mut watch = |m: &mut Model, seconds: std::ops::Range<u64>, emptied| {
            times.clear();
            for second in seconds {
                let now = start + Duration::from_secs(second);
                if let Some((ticket, peers)) = asked_chats(m, now) {
                    assert_eq!(peers, [PeerId(2)]);
                    times.push(second);
                    let nothing = DialogMetadata {
                        activity: None,
                        ..fact(PeerId(2), 0)
                    };
                    let facts = if emptied { vec![nothing] } else { vec![] };
                    answer_chats(m, ticket, Ok((vec![], facts)));
                }
            }
            times.clone()
        };
        assert!(watch(&mut m, 0..100, true).is_empty());
        // The chat has been emptied, or Telegram leaves it out.
        for (start, emptied) in [(100, true), (10_000, false)] {
            m.ingest(SCOPE, lost(2));
            assert_eq!(watch(&mut m, start..start + 9_000, emptied), [start + 5]);
            assert_eq!(numbers(&mut m), [1, 2, 3, 4]);
        }
        // The next loss is a new one, and an idle window wakes up for it.
        m.ingest(SCOPE, lost(2));
        assert_eq!(watch(&mut m, 20_000..20_010, true), [20_005]);
        m.ingest(SCOPE, lost(2));
        assert!(asked_chats(&mut m, Instant::now()).is_none());
        assert!(m.folders_due().unwrap() <= REVISIT);
    }

    #[test]
    fn a_new_doubt_does_not_wait_as_long_as_the_old_ones() {
        for gap in [false, true] {
            let mut m = people(3);
            unsure(&mut m, 4);
            open(&mut m, folder(PEOPLE), 2);
            assert_eq!(m.folders.unknown, 1);
            let start = Instant::now();
            let mut times = vec![];
            for second in 0..60 {
                if second == 40 {
                    let peer = Some(PeerId(2));
                    let event = if gap {
                        Event::HistoryReset { peer }
                    } else {
                        lost(2)
                    };
                    m.ingest(SCOPE, event);
                    m.prepare_folder_frame();
                }
                let now = start + Duration::from_secs(second);
                if let Some((ticket, _)) = asked_chats(&mut m, now) {
                    times.push(second);
                    answer_chats(&mut m, ticket, Ok(Default::default()));
                }
            }
            assert_eq!(times, [5, 15, 35, 45, 55]);
        }
    }

    #[test]
    fn a_person_who_may_have_changed_stays_until_telegram_tells() {
        let mut m = people(2);
        open(&mut m, folder(PEOPLE), 2);
        let peer = PeerId(1);
        let unsure = DialogMetadata {
            kind: Kind::Unknown,
            ..fact(peer, 899_999)
        };
        m.ingest(SCOPE, Event::FolderMetadata(vec![unsure]));
        assert_eq!(numbers(&mut m), [1, 2]);
        let now = Instant::now();
        assert!(asked_chats(&mut m, now).is_none());
        let (ticket, peers) = asked_chats(&mut m, now + REVISIT).unwrap();
        assert_eq!(peers, [peer]);
        let stranger = DialogMetadata {
            kind: Kind::NonContact,
            ..unsure
        };
        answer_chats(&mut m, ticket, Ok((vec![], vec![stranger])));
        assert_eq!(numbers(&mut m), [2]);
    }

    #[test]
    fn a_quiet_window_wakes_up_for_the_next_attempt() {
        let mut m = people(1);
        m.pages = [DialogPage::More, DialogPage::Initial];
        let ticket = asked(&mut m, Instant::now()).unwrap();
        answer(&mut m, ticket, Err(Failure::Server));
        let minute = Duration::from_secs(60);
        assert!(m.folders_due().is_some_and(|wait| wait <= minute));
        m.folder_action(Action::Refresh(SCOPE));
        open(&mut m, folder(PEOPLE), 2);
        assert_eq!(m.folders_due(), None);
        m.prefetch_dialogs(0..1);
        let (archived, error) = (false, Failure::Server);
        m.ingest(SCOPE, Event::DialogsFailed { archived, error });
        assert!(m.folders_due().is_some_and(|wait| wait <= minute));
    }

    #[test]
    fn a_message_without_a_row_lifts_the_chat_and_a_deleted_one_is_asked_about() {
        let mut m = people(4);
        open(&mut m, folder(PEOPLE), 2);
        assert!(asked_chats(&mut m, Instant::now()).is_none());
        // A photo without a caption: the worker sends its date and no row.
        let photo = DialogMetadata {
            activity: Some((50, 960_000)),
            ..fact(PeerId(2), 0)
        };
        m.ingest(SCOPE, Event::FolderMetadata(vec![photo]));
        assert_eq!(numbers(&mut m), [2, 1, 3, 4]);
        // The last message of the first chat is deleted.
        m.ingest(SCOPE, lost(1));
        let ids = vec![MessageId(20)];
        m.ingest(SCOPE, Event::Deleted { peer: None, ids });
        assert_eq!(numbers(&mut m), [2, 1, 3, 4], "it keeps its place");
        let now = Instant::now();
        assert!(asked_chats(&mut m, now).is_none());
        let (ticket, peers) = asked_chats(&mut m, now + REVISIT).unwrap();
        assert_eq!(peers, [PeerId(1)]);
        // The message before it is older than those of the third chat.
        let before = DialogMetadata {
            activity: Some((19, 899_997 - 1)),
            ..fact(PeerId(1), 0)
        };
        answer_chats(&mut m, ticket, Ok((vec![], vec![before])));
        assert_eq!(numbers(&mut m), [2, 3, 1, 4]);
        assert!(asked_chats(&mut m, now + REVISIT * 1000).is_none());
    }

    #[test]
    fn a_common_gap_keeps_the_order_until_every_chat_is_read_again() {
        let mut m = people(250);
        // Only some chats belong to the folder, and they were loaded last.
        for d in &mut m.dialogs {
            d.unread = u32::from(d.peer.0 > 200);
        }
        let folders = || {
            folder(Rules {
                exclude_read: true,
                ..PEOPLE
            })
        };
        open(&mut m, folders(), 2);
        let order: Vec<_> = (201..=250).collect();
        assert_eq!(numbers(&mut m), order);
        m.ingest(SCOPE, Event::HistoryReset { peer: None });
        assert_eq!(numbers(&mut m), order);
        let now = Instant::now();
        let ticket = asked(&mut m, now).unwrap();
        answer(&mut m, ticket, Ok(folders()));
        // Meanwhile the chats with the greatest numbers have been active.
        let mut read = vec![];
        for second in 0..60 {
            let now = now + Duration::from_secs(second);
            let Some((ticket, peers)) = asked_chats(&mut m, now) else {
                continue;
            };
            assert!(peers.len() <= FOLDER_CHATS);
            let facts = peers.iter().map(|p| fact(*p, 950_000 + p.0 as i32));
            let facts = facts.collect();
            read.extend(peers.into_iter().map(|p| p.0));
            answer_chats(&mut m, ticket, Ok((vec![], facts)));
        }
        assert!(
            read[..50].iter().all(|peer| *peer > 200),
            "the folder first"
        );
        read.sort_unstable();
        assert_eq!(read, (1..=250).collect::<Vec<_>>(), "each of them once");
        assert_eq!(numbers(&mut m), order.into_iter().rev().collect::<Vec<_>>());
    }

    #[test]
    fn an_own_mute_and_one_from_another_device_change_the_open_folder() {
        let audible = Rules {
            exclude_muted: true,
            ..PEOPLE
        };
        let mut m = people(4);
        open(&mut m, folder(audible), 2);
        for (peer, result) in [
            (2, Ok(DialogMute::Explicit(MuteSetting::Forever))),
            (3, Err(Failure::Unconfirmed)),
        ] {
            let (request, peer) = (7, PeerId(peer));
            m.muting.insert(peer, request);
            m.ingest(
                SCOPE,
                Event::Muted {
                    request,
                    peer,
                    result,
                },
            );
            assert!(!numbers(&mut m).contains(&peer.0));
        }
        let until = MuteSetting::from_protocol(1_030).unwrap();
        for (setting, expected) in [(MuteSetting::Audible, &[1, 2, 4][..]), (until, &[1, 4])] {
            let (peer, mute) = (PeerId(2), DialogMute::Explicit(setting));
            m.ingest(SCOPE, Event::DialogMute { peer, mute });
            assert_eq!(numbers(&mut m), expected);
        }
        // The chat is not on the screen, so nothing else ends its silence. The
        // cursor in an open chat would draw frames too.
        m.primary = None;
        let (_, delay) = draw(&mut m);
        let near = Duration::from_secs(5)..=Duration::from_secs(30);
        assert!(near.contains(&delay), "{delay:?}");
        m.clock.set(1_030, Instant::now());
        assert_eq!(numbers(&mut m), [1, 2, 4]);
    }

    #[test]
    fn a_closed_group_keeps_its_type_and_is_not_uncertain() {
        let strict = Rules {
            exclude_muted: true,
            exclude_read: true,
            ..PEOPLE
        };
        let groups = Rules {
            contacts: false,
            groups: true,
            ..strict
        };
        let channels = Rules {
            contacts: false,
            channels: true,
            ..strict
        };
        let defaults = NotifyDefaults {
            groups: Some(MuteSetting::Audible),
            channels: Some(MuteSetting::Audible),
            ..Default::default()
        };
        const CHANNEL: i64 = -1_000_000_000_003;
        for closed in [
            || GroupInfo::Left,
            || GroupInfo::Unavailable,
            || GroupInfo::Inactive,
            || GroupInfo::Migrated,
            || GroupInfo::Partial,
        ] {
            for (peer, kind, rules, shown) in [
                (-3, Kind::Unknown, strict, false),
                (-3, Kind::Unknown, groups, true),
                (CHANNEL, Kind::Channel, groups, false),
                (CHANNEL, Kind::Channel, channels, true),
                (CHANNEL, Kind::Group, groups, true),
                // Nobody will ever tell what it was.
                (CHANNEL, Kind::Unknown, channels, false),
            ] {
                let mut m = people(3);
                replace_first(&mut m, PeerId(peer), closed());
                m.dialogs[0].unread = 1;
                m.ingest(SCOPE, Event::NotifyDefaults(defaults));
                let row = &mut m.dialogs[0];
                row.mute = DialogMute::Inherit;
                if matches!(closed(), GroupInfo::Unavailable) {
                    // The model forgets these with the access.
                    (row.mute, row.unread_mark) = (DialogMute::Unknown, None);
                }
                let known = DialogMetadata {
                    kind,
                    ..fact(PeerId(peer), 1)
                };
                m.ingest(SCOPE, Event::FolderMetadata(vec![known]));
                open(&mut m, folder(rules), 2);
                // The supergroup stands there instead of its old part.
                let shown = shown && !matches!(closed(), GroupInfo::Migrated);
                assert_eq!(numbers(&mut m).contains(&peer), shown);
                m.dialogs[0].unread = 0;
                let peer = PeerId(peer);
                m.ingest(SCOPE, Event::HistoryReset { peer: Some(peer) });
                m.prepare_folder_frame();
                if !matches!(closed(), GroupInfo::Partial) {
                    assert_eq!(m.folders.unknown, 0);
                    let now = Instant::now();
                    for wait in [0, 5, 15, 35, 75].map(Duration::from_secs) {
                        assert!(asked_chats(&mut m, now + wait).is_none());
                    }
                }
            }
        }
    }

    #[test]
    fn a_community_is_not_a_group() {
        let mut m = people(2);
        let community = GroupInfo::Active(GroupDetails {
            kind: GroupKind::Community,
            members: None,
            role: None,
            protected: false,
            admin: Box::new([]),
            personal: None,
            defaults: None,
            community: false,
        });
        replace_first(&mut m, PeerId(-1_000_000_000_003), community);
        let all = Rules {
            groups: true,
            channels: true,
            ..PEOPLE
        };
        open(&mut m, folder(all), 2);
        assert_eq!(numbers(&mut m), [2]);
    }

    fn row(peer: PeerId, archived: bool) -> Dialog {
        Dialog {
            peer,
            archived,
            ..fixture::contact_dialog(PeerId(900_001))
        }
    }

    #[test]
    fn chats_which_the_folder_names_are_read_without_any_page() {
        let mut m = people(3);
        m.pages = [DialogPage::More, DialogPage::Initial];
        // The first is in the archive, the second on a later page, and the
        // third is one which Telegram does not show any more.
        let named = [901, 902, 903].map(PeerId);
        let folders = || lab_ordered_folder(&[named[0], PeerId(2), named[1], named[2]]);
        open(&mut m, folders(), 2);
        assert_eq!(numbers(&mut m), [2]);
        assert!(m.folder_incomplete());
        let now = Instant::now();
        let (ticket, peers) = asked_chats(&mut m, now).unwrap();
        assert_eq!(peers, named);
        assert_eq!(m.folder_page(), DialogPage::Loading);
        assert!(asked_chats(&mut m, now).is_none());
        let rows = vec![row(named[0], true), row(named[1], false)];
        answer_chats(&mut m, ticket, Ok((rows, vec![])));
        assert_eq!(numbers(&mut m), [901, 2, 902]);
        // Neither they nor the missing one are worth a page.
        m.prefetch_dialogs(0..3);
        assert!(m.commands.is_empty());
        assert!(asked_chats(&mut m, now).is_none());
        assert!(!m.folder_incomplete() && m.folder_page() == DialogPage::End);
        m.folder_action(Action::Choose(SCOPE, TabId::All));
        assert!(!shown(&m).contains(&named[0]), "it stays in the archive");
        m.folder_action(Action::Choose(SCOPE, TabId::Folder(2)));
        assert!(asked_chats(&mut m, now + REVISIT * 1000).is_none());
        // Other definitions do not open the missing one.
        m.ingest(SCOPE, Event::FoldersInvalidated);
        let ticket = asked(&mut m, now).unwrap();
        let none = Rules::default();
        let folders = lab_folders(&[
            ("Одна", &[named[2]], none),
            ("Другая", &[PeerId(904)], none),
        ]);
        answer(&mut m, ticket, Ok(folders));
        assert!(asked_chats(&mut m, now).is_none() && !m.folder_incomplete());
        // Every folder has its own.
        m.folder_action(Action::Choose(SCOPE, TabId::Folder(3)));
        let (ticket, peers) = asked_chats(&mut m, now).unwrap();
        assert_eq!(peers, [PeerId(904)]);
        let lost = Dialog {
            group: Some(GroupInfo::Unavailable.into()),
            ..row(peers[0], false)
        };
        answer_chats(&mut m, ticket, Ok((vec![lost], vec![])));
        let lost = m.dialog(peers[0]).unwrap();
        assert!(lost.unread_mark.is_none() && lost.mute == DialogMute::Unknown);
    }

    #[test]
    fn a_left_or_deleted_chat_does_not_come_back_through_a_folder() {
        let mut m = people(4);
        let folders = || lab_ordered_folder(&[PeerId(1), PeerId(3)]);
        open(&mut m, folders(), 2);
        assert_eq!(numbers(&mut m), [1, 3]);
        // Its last message is being read again when the chat ends.
        m.ingest(SCOPE, lost(1));
        let start = Instant::now();
        assert!(asked_chats(&mut m, start).is_none());
        let (ticket, peers) = asked_chats(&mut m, start + REVISIT * 2).unwrap();
        assert_eq!(peers, [PeerId(1)]);
        m.open(PeerId(1));
        m.forget_chat(PeerId(1));
        assert_eq!(numbers(&mut m), [3]);
        let late = vec![row(PeerId(1), false)];
        answer_chats(&mut m, ticket, Ok((late, vec![fact(PeerId(1), 900_000)])));
        assert_eq!(numbers(&mut m), [3]);
        assert!(m.dialog(PeerId(1)).is_none() && m.folders.date(PeerId(1)).is_none());
        // The folder still names it, but nobody asks again.
        let later = start + REVISIT * 1_000;
        for id in [TabId::All, TabId::Folder(2)] {
            m.folder_action(Action::Choose(SCOPE, id));
            assert!(asked_chats(&mut m, later).is_none());
        }
        assert!(!m.folder_incomplete());
        // Neither do new definitions bring it back, but a message does.
        m.ingest(SCOPE, Event::FoldersInvalidated);
        let ticket = asked(&mut m, later).unwrap();
        answer(&mut m, ticket, Ok(folders()));
        assert!(asked_chats(&mut m, later).is_none());
        m.ingest(SCOPE, Event::Unlisted(vec![PeerId(1)]));
        let (ticket, peers) = asked_chats(&mut m, later).unwrap();
        assert_eq!(peers, [PeerId(1)]);
        let back = vec![row(PeerId(1), false)];
        answer_chats(&mut m, ticket, Ok((back, vec![])));
        assert_eq!(numbers(&mut m), [1, 3]);
    }

    /// As in MawGram, a folder may name chats which are in no list any more.
    #[test]
    fn a_named_chat_is_listed_only_if_the_account_still_has_it() {
        const CHANNEL: PeerId = PeerId(-1_000_000_000_050);
        const GROUP: PeerId = PeerId(-50);
        const PERSON: PeerId = PeerId(50);
        for (peer, group, last, pinned, listed) in [
            (PERSON, None, 5, false, true),
            (PERSON, None, 0, false, false),
            (PERSON, None, 0, true, true),
            (CHANNEL, Some(GroupInfo::Left), 5, false, false),
            (CHANNEL, Some(GroupInfo::Left), 5, true, true),
            (CHANNEL, Some(GroupInfo::Unavailable), 5, false, false),
            (CHANNEL, Some(GroupInfo::Partial), 5, false, true),
            (GROUP, Some(GroupInfo::Left), 5, false, true),
            (GROUP, Some(GroupInfo::Left), 0, false, false),
            (GROUP, Some(GroupInfo::Left), 0, true, true),
            (GROUP, Some(GroupInfo::Migrated), 5, false, false),
            (GROUP, Some(GroupInfo::Migrated), 5, true, false),
        ] {
            let mut m = people(2);
            open(&mut m, lab_ordered_folder(&[peer, PeerId(2)]), 2);
            let now = Instant::now();
            let (ticket, _) = asked_chats(&mut m, now).unwrap();
            let named = Dialog {
                group: group.map(Into::into),
                top_message: MessageId(last),
                pinned,
                ..row(peer, false)
            };
            answer_chats(&mut m, ticket, Ok((vec![named], vec![fact(peer, 5)])));
            let expected = if listed { vec![peer.0, 2] } else { vec![2] };
            assert_eq!(numbers(&mut m), expected, "{peer:?} {last} {pinned}");
            assert_eq!(m.folders.date(peer).is_some(), listed);
            assert!(asked_chats(&mut m, now).is_none() && !m.folder_incomplete());
        }
    }

    #[test]
    fn a_mark_changes_a_folder_without_read_chats() {
        let mut m = people(3);
        let unread = Rules {
            exclude_read: true,
            ..PEOPLE
        };
        open(&mut m, folder(unread), 2);
        assert!(numbers(&mut m).is_empty());
        let peer = PeerId(2);
        for (marked, expected) in [(Some(true), &[2][..]), (Some(false), &[])] {
            m.ingest(SCOPE, Event::DialogUnreadMark { peer, marked });
            assert_eq!(numbers(&mut m), expected);
        }
    }

    #[test]
    fn a_created_group_goes_by_its_date_in_every_list() {
        const GROUP: PeerId = PeerId(-77);
        let mut m = people(3);
        let groups = Rules {
            groups: true,
            ..PEOPLE
        };
        open(&mut m, folder(groups), 2);
        let facts = DialogMetadata {
            kind: Kind::Group,
            ..fact(GROUP, 950_000)
        };
        m.ingest(SCOPE, Event::FolderMetadata(vec![facts]));
        let details = GroupDetails {
            kind: GroupKind::Group,
            members: Some(2),
            role: None,
            protected: false,
            admin: Box::new([]),
            personal: None,
            defaults: None,
            community: false,
        };
        assert!(m.insert_group(Dialog {
            group: Some(GroupInfo::Active(details).into()),
            unread_mark: Some(false),
            mute: DialogMute::Explicit(MuteSetting::Audible),
            ..row(GROUP, false)
        }));
        assert_eq!(numbers(&mut m), [-77, 1, 2, 3]);
        let news = DialogMetadata {
            activity: Some((21, 960_000)),
            ..fact(PeerId(3), 0)
        };
        m.ingest(SCOPE, Event::FolderMetadata(vec![news]));
        assert_eq!(numbers(&mut m), [3, -77, 1, 2]);
        m.folder_action(Action::Choose(SCOPE, TabId::All));
        assert_eq!(numbers(&mut m), [3, -77, 1, 2]);
    }

    #[test]
    fn many_named_chats_come_in_batches_and_a_closed_one_does_not_hide_the_others() {
        let mut m = people(1);
        let named: Vec<_> = (1_001..1_231).map(PeerId).collect();
        open(&mut m, lab_ordered_folder(&named), 2);
        let now = Instant::now();
        let closed = PeerId(1_150);
        let (mut largest, mut requests) = (0, 0);
        while let Some((ticket, peers)) = asked_chats(&mut m, now) {
            requests += 1;
            largest = largest.max(peers.len());
            let result = if peers.contains(&closed) {
                Err(Failure::Denied)
            } else {
                Ok((peers.iter().map(|p| row(*p, false)).collect(), vec![]))
            };
            answer_chats(&mut m, ticket, result);
        }
        assert_eq!(largest, FOLDER_CHATS);
        assert!(requests <= 12, "{requests}");
        assert_eq!(shown(&m).len(), named.len() - 1);
        assert!(!m.folder_incomplete() && !m.folders.plan.refused());
    }

    #[test]
    fn refused_chats_follow_the_rules_of_the_folders_and_the_tabs_offer_another_try() {
        for uncertain in [false, true] {
            let mut m = people(3);
            if uncertain {
                unsure(&mut m, 4);
                open(&mut m, folder(PEOPLE), 2);
                assert_eq!(m.folders.unknown, 1);
            } else {
                open(&mut m, lab_ordered_folder(&[PeerId(1), PeerId(901)]), 2);
            }
            let start = Instant::now();
            let mut times = vec![];
            for second in 0..7200 {
                let now = start + Duration::from_secs(second);
                if let Some((ticket, _)) = asked_chats(&mut m, now) {
                    times.push(second);
                    assert!(!m.folders.plan.refused());
                    // The clock of the plan does not follow this one.
                    let before = Instant::now();
                    answer_chats(&mut m, ticket, Err(Failure::FloodWait(1800)));
                    if let Some(at) = &mut m.folders.plan.chats.0 {
                        *at += now - before;
                    }
                }
            }
            assert_eq!(times.len(), 3, "{times:?}");
            assert!(times[1] - times[0] >= 1800 && times[2] - times[1] >= 1800);
            assert!(m.notice.is_none());
            assert!(says(&mut m, "Все чаты") && says(&mut m, "Повторить"));
            m.folder_action(Action::Refresh(SCOPE));
            let ticket = asked(&mut m, start).unwrap();
            assert!(!says(&mut m, "Повторить"));
            answer(&mut m, ticket, Ok(folder(PEOPLE)));
            assert_eq!(m.folders.book.tabs(SCOPE).len(), 2);
        }
    }

    #[test]
    fn a_folder_never_goes_blank_in_a_long_list() {
        let mut m = people(MAX_DIALOGS - 50);
        m.pages = [DialogPage::More, DialogPage::Initial];
        let audible = Rules {
            exclude_muted: true,
            ..PEOPLE
        };
        for d in &mut m.dialogs[1..] {
            d.mute = DialogMute::Explicit(MuteSetting::Forever);
        }
        open(&mut m, folder(audible), 2);
        // Another page would not fit.
        m.prefetch_dialogs(0..1);
        assert!(m.commands.is_empty());
        assert_eq!(m.folder_page(), DialogPage::End);
        assert!(says(&mut m, LIMITED) && !says(&mut m, EMPTY));
        // The ordinary list has no such limit.
        let page = (0..100).map(|i| row(PeerId(20_000 + i), false)).collect();
        m.append_dialogs(false, page, true);
        // It is seen before the time is known, and then there is no need for it.
        m.clock = Default::default();
        m.dialogs[1].mute = DialogMute::Explicit(MuteSetting::from_protocol(200).unwrap());
        assert_eq!(numbers(&mut m), [1]);
        m.clock.set(100, Instant::now());
        let before = m.folders.rebuilds;
        for _ in 0..100 {
            m.prepare_folder_frame();
        }
        assert!(m.folders.rebuilds - before <= 1);
        m.dialogs[0].mute = DialogMute::Explicit(MuteSetting::Forever);
        m.folders.dirty = true;
        assert!(says(&mut m, LIMITED) && !says(&mut m, EMPTY));
        assert!(shown(&m).is_empty());
    }

    #[test]
    fn the_first_tab_loads_the_list_after_the_archive() {
        let mut m = people(2);
        m.pages = Default::default();
        m.dialogs[1].archived = true;
        m.select_folder(true);
        m.pages[1] = DialogPage::End;
        let ticket = asked(&mut m, Instant::now()).unwrap();
        answer(&mut m, ticket, Ok(folder(PEOPLE)));
        m.commands.clear();
        m.folder_action(Action::Choose(SCOPE, TabId::All));
        m.prefetch_dialogs(0..1);
        assert!(matches!(
            m.commands[..],
            [Command::Dialogs { archived: false }]
        ));
        assert_eq!((m.archived, numbers(&mut m)), (false, vec![1]));
        m.select_folder(true);
        m.folder_action(Action::Choose(SCOPE, TabId::Folder(2)));
        assert_eq!((m.archived, numbers(&mut m)), (false, vec![1, 2]));
    }

    #[test]
    fn an_open_chat_stays_among_the_unread_ones_until_another_is_opened() {
        let unread = Rules {
            exclude_read: true,
            ..PEOPLE
        };
        let mut m = people(5);
        for d in &mut m.dialogs[..4] {
            d.unread = 1;
        }
        open(&mut m, folder(unread), 2);
        assert_eq!(numbers(&mut m), [1, 2, 3, 4]);
        let read = |m: &mut Model, peer| {
            let (peer, through) = (PeerId(peer), MessageId(20));
            let unread = 0;
            m.ingest(
                SCOPE,
                Event::Inbox {
                    peer,
                    through,
                    unread,
                },
            );
        };
        m.open(PeerId(3));
        read(&mut m, 3);
        assert_eq!(numbers(&mut m), [1, 2, 3, 4]);
        // Beside another chat it is still open.
        m.split_pick = true;
        m.open(PeerId(2));
        read(&mut m, 2);
        assert_eq!(numbers(&mut m), [1, 2, 3, 4]);
        m.secondary = None;
        assert_eq!(numbers(&mut m), [1, 3, 4]);
        // A chat which did not belong here does not come by being opened.
        m.open(PeerId(5));
        assert_eq!(numbers(&mut m), [1, 4]);
        // Neither does a read one after a look at another tab.
        m.open(PeerId(4));
        read(&mut m, 4);
        m.folder_action(Action::Choose(SCOPE, TabId::Folder(2)));
        assert_eq!(numbers(&mut m), [1, 4]);
        m.folder_action(Action::Choose(SCOPE, TabId::All));
        m.folder_action(Action::Choose(SCOPE, TabId::Folder(2)));
        assert_eq!(numbers(&mut m), [1]);
    }

    fn page(m: &mut Model, first: i64, more: bool) {
        let dialogs = (first..first + 50).map(|id| row(PeerId(id), false));
        let dialogs = dialogs.collect();
        m.ingest(
            SCOPE,
            Event::Dialogs {
                archived: false,
                dialogs,
                more,
            },
        );
    }

    #[test]
    fn a_failed_page_for_a_folder_is_quiet_and_repeated_after_a_growing_pause() {
        let mut m = people(1);
        m.pages = [DialogPage::More, DialogPage::Initial];
        open(&mut m, folder(PEOPLE), 2);
        m.warn("Ошибка действия");
        let warning = m.notice.clone();
        let failed = |error| Event::DialogsFailed {
            archived: false,
            error,
        };
        let mut pause = Duration::from_secs(60);
        for error in [Failure::Timeout, Failure::Server, Failure::FloodWait(900)] {
            m.commands.clear();
            m.prefetch_dialogs(0..1);
            assert!(matches!(
                m.commands[..],
                [Command::FolderPage { archived: false }]
            ));
            let before = Instant::now();
            m.ingest(SCOPE, failed(error));
            assert_eq!(m.notice, warning);
            let (at, _) = m.folders.plan.page.unwrap();
            let wait = if error == Failure::FloodWait(900) {
                Duration::from_secs(901)
            } else {
                pause
            };
            assert!(at >= before + wait && at <= Instant::now() + wait);
            m.commands.clear();
            m.prefetch_dialogs(0..1);
            assert!(m.commands.is_empty());
            // The time has come.
            m.folders.plan.page.as_mut().unwrap().0 = Instant::now();
            pause *= 2;
        }
        // The user does not have to wait, and hears about it.
        m.folders.plan.page.as_mut().unwrap().0 += pause;
        assert_eq!(m.folder_page(), DialogPage::Retry);
        m.request_folder_page();
        assert!(matches!(
            m.commands[..],
            [Command::Dialogs { archived: false }]
        ));
        m.ingest(SCOPE, failed(Failure::Server));
        assert_ne!(m.notice, warning);
        m.request_folder_page();
        page(&mut m, 1_000, true);
        assert!(m.folders.plan.page.is_some());
        m.request_folder_page();
        page(&mut m, 2_000, false);
        assert!(m.folders.plan.page.is_none(), "the list is complete");
    }

    #[test]
    fn a_lost_connection_does_not_start_the_reading_over_by_itself() {
        let mut m = people(1);
        m.pages = [DialogPage::More, DialogPage::Initial];
        open(&mut m, folder(PEOPLE), 2);
        let mut pages = 0;
        for connection in 0..5 {
            for step in 1..=10 {
                m.commands.clear();
                m.prefetch_dialogs(0..1);
                let read = m.commands.len();
                pages += read;
                if read == 0 || step == 10 {
                    break;
                }
                page(&mut m, 10_000 * (connection + 1) + 50 * step, true);
                m.prepare_folder_frame();
            }
            m.ingest(SCOPE, Event::Auth(Auth::Offline));
            m.ingest(SCOPE, Event::Auth(Auth::Authorized));
            page(&mut m, 1_000, true);
            let ticket = asked(&mut m, Instant::now()).unwrap();
            answer(&mut m, ticket, Ok(folder(PEOPLE)));
            assert!(m.folders.custom(SCOPE), "the folder opens again by itself");
        }
        assert_eq!(pages, 10);
        assert!(m.folders.plan.page.is_some());
        // The next person starts anew.
        m.ingest(SCOPE, Event::Auth(Auth::Login));
        assert!(m.folders.plan.page.is_none());
    }

    #[test]
    fn the_facts_of_one_session_do_not_reach_the_next_one() {
        let mut m = people(3);
        open(&mut m, folder(PEOPLE), 2);
        assert_eq!(numbers(&mut m).len(), 3);
        m.ingest(SCOPE, Event::Auth(Auth::Offline));
        m.ingest(SCOPE, Event::Auth(Auth::Authorized));
        fixture::load(&mut m, 3, 20);
        let ticket = asked(&mut m, Instant::now()).unwrap();
        answer(&mut m, ticket, Ok(folder(PEOPLE)));
        assert!(m.folders.custom(SCOPE));
        // The same numbers may be other people now.
        assert_eq!((numbers(&mut m).len(), m.folders.unknown), (0, 3));
    }

    #[test]
    fn an_uncertain_folder_says_so_and_does_not_claim_to_be_empty() {
        let mut m = people(2);
        unsure(&mut m, 3);
        let strangers = Rules {
            contacts: false,
            non_contacts: true,
            ..PEOPLE
        };
        open(&mut m, folder(strangers), 2);
        assert!(asked_chats(&mut m, Instant::now()).is_none());
        assert!(says(&mut m, UNCERTAIN) && !says(&mut m, EMPTY));
        m.ingest(SCOPE, Event::FolderMetadata(vec![fact(PeerId(3), 1)]));
        assert!(!says(&mut m, UNCERTAIN) && says(&mut m, EMPTY));
        // Neither while a chat which it names is missing.
        m.ingest(SCOPE, Event::FoldersInvalidated);
        let ticket = asked(&mut m, Instant::now()).unwrap();
        answer(&mut m, ticket, Ok(lab_ordered_folder(&[PeerId(901)])));
        assert!(!says(&mut m, EMPTY));
    }

    #[test]
    fn the_pinned_filter_and_the_scroll_position_belong_to_the_folder() {
        let mut m = people(3);
        m.dialogs[0].pinned = true;
        let folders = lab_folders(&[
            ("Одна", &[PeerId(2)], PEOPLE),
            ("Другая", &[PeerId(3)], PEOPLE),
        ]);
        open(&mut m, folders, 2);
        assert_eq!(numbers(&mut m), [2, 1, 3]);
        m.set_dialog_filter(DialogFilter::Pinned);
        assert_eq!(numbers(&mut m), [2]);
        let salt = |custom| {
            let salt = ScrollSalt {
                scope: SCOPE,
                archived: false,
                filter: DialogFilter::All,
                custom,
            };
            eframe::egui::Id::unique(salt)
        };
        let places = [None, Some(TabId::Folder(2)), Some(TabId::Folder(3))].map(salt);
        assert!(places[0] != places[1] && places[1] != places[2]);
    }

    #[test]
    fn saved_messages_are_never_muted_and_the_time_comes_from_telegram() {
        let mut m = model();
        for dialog in &mut m.dialogs {
            dialog.mute = DialogMute::Explicit(MuteSetting::from_protocol(200).unwrap());
        }
        let audible = Rules {
            exclude_muted: true,
            ..PEOPLE
        };
        let known = m.dialogs.iter().map(|d| fact(d.peer, 1)).collect();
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
