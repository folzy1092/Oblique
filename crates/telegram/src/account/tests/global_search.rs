// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic answers for the search over all chats. An unexpected RPC panics,
//! so none of these searches marks anything as read.
use super::*;
use crate::{GlobalSearchCursor as Cursor, GlobalSearchEnd as End};
use tokio::sync::oneshot;

const SEARCH: u32 = f::messages::SearchGlobal::CONSTRUCTOR_ID;

fn at(peer: impl Into<e::Peer>, id: i32, change: impl FnOnce(&mut t::Message)) -> e::Message {
    let mut item = text(id);
    item.peer_id = peer.into();
    change(&mut item);
    item.into()
}

fn private(user_id: i64, id: i32) -> e::Message {
    at(t::PeerUser { user_id }, id, |_| ())
}

fn posted(channel_id: i64, id: i32) -> e::Message {
    at(t::PeerChannel { channel_id }, id, |_| ())
}

fn grouped(chat_id: i64, id: i32) -> e::Message {
    at(t::PeerChat { chat_id }, id, |_| ())
}

fn channel(id: i64, change: impl FnOnce(&mut t::Channel)) -> e::Chat {
    let mut bare = vec![0; 8];
    bare.extend_from_slice(&id.to_le_bytes());
    bare.extend_from_slice(&format!("Канал {id}").to_bytes());
    bare.extend_from_slice(&e::ChatPhoto::Empty.to_bytes());
    bare.extend_from_slice(&1_i32.to_le_bytes());
    let mut chat = t::Channel::from_bytes(&bare).unwrap();
    chat.access_hash = Some(17);
    chat.megagroup = true;
    change(&mut chat);
    chat.into()
}

fn number(channel: i64) -> PeerId {
    PeerId(-1_000_000_000_000 - channel)
}

fn page(rows: Vec<e::Message>, next_rate: Option<i32>, chats: Vec<e::Chat>) -> Vec<u8> {
    let people = (7..10).map(|id| user(id, false));
    e::messages::Messages::Slice(t::messages::MessagesSlice {
        inexact: false,
        count: 1000,
        next_rate,
        offset_id_offset: None,
        search_flood: None,
        messages: rows,
        topics: vec![],
        chats,
        users: people.chain([user(5, true), user(6, false)]).collect(),
    })
    .to_bytes()
}

/// An answer which takes this person for the owner of the account.
fn owned_by(id: i64) -> Vec<u8> {
    let answer = page(vec![private(5, 10)], None, vec![]);
    let mut answer = e::messages::Messages::from_bytes(&answer).unwrap();
    if let e::messages::Messages::Slice(page) = &mut answer {
        page.users.push(user(id, true));
    }
    answer.to_bytes()
}

fn ask(request: u64, after: Option<Cursor>, lease: &Arc<()>) -> Command {
    Command::GlobalSearch {
        request,
        query: "слово".into(),
        after,
        archive: false,
        ticket: Arc::downgrade(lease),
    }
}

fn found(event: Event) -> (u64, Vec<crate::FoundMessage>, End) {
    match event {
        Event::GlobalSearch {
            request, rows, end, ..
        } => (request, rows, end),
        _ => panic!("no answer of the search"),
    }
}

/// The numbers of the shown messages, and whether there were others.
fn shown(events: &mut mpsc::Receiver<Event>) -> (Vec<i32>, bool) {
    let mut told = std::iter::from_fn(|| events.try_recv().ok());
    let answer = told.find_map(|event| match event {
        Event::GlobalSearch { rows, hidden, .. } => Some((ids(&rows), hidden)),
        _ => None,
    });
    answer.expect("an answer of the search")
}

fn ids(rows: &[crate::FoundMessage]) -> Vec<i32> {
    rows.iter().map(|row| row.message.id.0).collect()
}

/// None of the chats has been loaded or opened.
#[tokio::test]
async fn every_found_chat_gives_its_row_with_title_and_author() {
    let mut people: Vec<_> = (7..10).map(|id| user(id, false)).collect();
    for (person, name) in people.iter_mut().zip(["Анна", "Борис", "Робот"]) {
        let e::User::User(person) = person else {
            unreachable!()
        };
        person.first_name = Some(name.into());
        person.bot = name == "Робот";
        person.bot_info_version = person.bot.then_some(1);
    }
    let chats = vec![
        channel(71, |_| ()),
        channel(72, |c| (c.megagroup, c.broadcast) = (false, true)),
        channel(73, |c| c.forum = true),
        channel(74, |c| c.noforwards = true),
    ];
    let author = |m: &mut t::Message| m.from_id = Some(t::PeerUser { user_id: 7 }.into());
    let rows = vec![
        private(7, 107),
        private(8, 108),
        private(9, 109),
        at(t::PeerChannel { channel_id: 71 }, 171, author),
        posted(72, 172),
        posted(73, 173),
        posted(74, 174),
    ];
    let answer = e::messages::Messages::Messages(t::messages::Messages {
        messages: rows,
        topics: vec![],
        chats,
        users: people,
    });
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![(SEARCH, Ok(answer.to_bytes()))])).await;
    c.command(ask(1, None, &Arc::new(()))).await.unwrap();
    let mut answer = events.try_recv().unwrap();
    while !matches!(answer, Event::GlobalSearch { .. }) {
        answer = events.try_recv().unwrap();
    }
    let (request, rows, end) = found(answer);
    assert_eq!((request, end), (1, End::Complete));
    let titles: Vec<_> = rows.iter().map(|row| &*row.title).collect();
    let expected = [
        "Анна",
        "Борис",
        "Робот",
        "Канал 71",
        "Канал 72",
        "Канал 73",
        "Канал 74",
    ];
    assert_eq!(titles, expected);
    assert_eq!(ids(&rows), [107, 108, 109, 171, 172, 173, 174]);
    assert!(rows.iter().all(|row| row.message.text == "test"));
    assert!(rows.iter().all(|row| row.message.date == 123));
    let speaker = rows[3].message.byline.speaker.as_ref().unwrap();
    assert_eq!(&*speaker.name, "Анна");
}

/// The server can send the account of the administrator all the same, also with
/// a post which was forwarded from elsewhere.
#[tokio::test]
async fn a_found_post_of_a_channel_which_hides_its_authors_never_names_them() {
    let post = |id, forwarded: bool| {
        at(t::PeerChannel { channel_id: 72 }, id, |m| {
            m.post = true;
            m.from_id = Some(t::PeerUser { user_id: 7 }.into());
            let mut header = crate::authors::tests::header();
            header.from_id = Some(t::PeerChannel { channel_id: 71 }.into());
            m.fwd_from = forwarded.then(|| header.into());
        })
    };
    let in_group = at(t::PeerChannel { channel_id: 71 }, 7, |m| {
        m.from_id = Some(t::PeerUser { user_id: 7 }.into());
    });
    let hides = channel(72, |c| {
        (c.megagroup, c.broadcast, c.signatures) = (false, true, true);
    });
    let rows = vec![post(9, false), post(8, true), in_group];
    let answer = page(rows, None, vec![channel(71, |_| ()), hides]);
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![(SEARCH, Ok(answer))])).await;
    c.command(ask(1, None, &Arc::new(()))).await.unwrap();
    let mut told = std::iter::from_fn(|| events.try_recv().ok());
    let answer = told.find(|event| matches!(event, Event::GlobalSearch { .. }));
    let (_, rows, _) = found(answer.unwrap());
    let named = |row: &crate::FoundMessage| {
        let byline = &row.message.byline;
        let mut names = byline.author.iter().chain(&byline.speaker);
        names.any(|author| &*author.name == "Local fixture")
    };
    let heads = rows
        .iter()
        .map(|row| row.message.head().who != crate::Who::Nobody);
    assert_eq!(heads.collect::<Vec<_>>(), [false, false, true]);
    assert_eq!(
        rows.iter().map(named).collect::<Vec<_>>(),
        [false, false, true]
    );
}

/// The rows of the first page still name her, so the window has to know.
#[tokio::test]
async fn a_page_which_says_that_a_channel_hides_its_authors_is_told_before_its_rows() {
    let author = |m: &mut t::Message| {
        m.post = true;
        m.from_id = Some(t::PeerUser { user_id: 7 }.into());
    };
    let answer = |id, shows, next| {
        let channel = channel(72, |c| {
            (c.megagroup, c.broadcast) = (false, true);
            (c.signatures, c.signature_profiles) = (shows, shows);
        });
        let row = at(t::PeerChannel { channel_id: 72 }, id, author);
        (SEARCH, Ok(page(vec![row], next, vec![channel])))
    };
    let answers = vec![answer(9, true, Some(7)), answer(8, false, None)];
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(answers)).await;
    let mut after = None;
    let mut told = vec![];
    for request in [1, 2] {
        c.command(ask(request, after, &Arc::new(()))).await.unwrap();
        while let Ok(event) = events.try_recv() {
            match event {
                Event::Unsigned(news) => told.push(news[0].0),
                Event::GlobalSearch { rows, end, .. } => {
                    let named = rows[0].message.head().who != crate::Who::Nobody;
                    assert_eq!((named, told.len()), (request == 1, request as usize - 1));
                    after = match end {
                        End::More(next) => Some(next),
                        _ => None,
                    };
                }
                _ => (),
            }
        }
    }
    assert_eq!(told, [number(72)]);
}

#[tokio::test]
async fn rows_keep_their_marks_and_those_which_nobody_may_find_are_left_out() {
    let me = || t::PeerUser { user_id: 5 };
    let spoiler = t::MessageEntitySpoiler {
        offset: 0,
        length: 4,
    };
    let once = t::MessageMediaPhoto {
        spoiler: false,
        live_photo: false,
        photo: None,
        ttl_seconds: Some(5),
        video: None,
    };
    let rows = vec![
        at(me(), 20, |m| m.noforwards = true),
        at(me(), 19, |m| m.ttl_period = Some(60)),
        at(me(), 18, |m| m.entities = Some(vec![spoiler.into()])),
        at(me(), 17, |m| m.media = Some(once.into())),
        at(me(), 16, |m| (m.out, m.from_scheduled) = (true, true)),
        t::MessageEmpty {
            id: 15,
            peer_id: Some(me().into()),
        }
        .into(),
        // The account has left this group, and nobody describes that person.
        posted(71, 14),
        private(777, 13),
        // A milder copy does not open a protected message.
        at(me(), 20, |_| ()),
    ];
    let answer = page(rows, None, vec![channel(71, |c| c.left = true)]);
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![(SEARCH, Ok(answer))])).await;
    c.command(ask(1, None, &Arc::new(()))).await.unwrap();
    let answer = events.try_recv().unwrap();
    assert!(matches!(answer, Event::GlobalSearch { hidden: true, .. }));
    let (_, rows, _) = found(answer);
    // An own message which left at a chosen time is one like the others.
    assert_eq!(ids(&rows), [20, 19, 18, 16, 20]);
    assert!(rows[0].message.extra.protected && rows[4].message.extra.protected);
    assert_eq!(rows[1].message.extra.expires, Some(183));
    assert!(!rows[2].message.uncovered().contains("test"));
}

/// The last chat is in no loaded list. Its access hash comes with the answer.
#[tokio::test]
async fn the_next_page_begins_behind_the_last_message_of_an_unlisted_chat() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let requests = seen.clone();
    let answers = RefCell::new(VecDeque::from([
        page(
            vec![private(5, 10), posted(77, 9)],
            Some(7),
            vec![channel(77, |_| ())],
        ),
        page(vec![private(5, 8)], None, vec![]),
        page(vec![], None, vec![]),
    ]));
    let script: Script = Box::new(move |bytes| {
        let request = f::messages::SearchGlobal::from_boxed_bytes(&bytes).unwrap();
        requests.borrow_mut().push(request);
        Ok(answers.borrow_mut().pop_front().unwrap())
    });
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, script).await;
    let lease = Arc::new(());
    c.command(ask(1, None, &lease)).await.unwrap();
    let (_, rows, end) = found(events.try_recv().unwrap());
    assert_eq!(ids(&rows), [10, 9]);
    let End::More(next) = end else {
        panic!("another page follows")
    };
    let (peer, id) = (number(77), MessageId(9));
    assert_eq!(next, Cursor { rate: 7, peer, id });
    c.command(ask(2, Some(next), &lease)).await.unwrap();
    let (request, rows, end) = found(events.try_recv().unwrap());
    assert_eq!((request, ids(&rows), end), (2, vec![8], End::Complete));
    let mut archived = ask(3, None, &lease);
    if let Command::GlobalSearch { archive, .. } = &mut archived {
        *archive = true;
    }
    c.command(archived).await.unwrap();

    let seen = seen.borrow();
    let words = seen.iter().all(|r| r.q == "слово" && r.limit == 50);
    assert!(words && seen.iter().all(|r| (r.min_date, r.max_date) == (0, 0)));
    assert_eq!(seen[0].folder_id, None, "the archive belongs to all chats");
    assert_eq!((seen[0].offset_rate, seen[0].offset_id), (0, 0));
    assert!(matches!(seen[0].offset_peer, e::InputPeer::Empty));
    assert_eq!((seen[1].offset_rate, seen[1].offset_id), (7, 9));
    assert!(matches!(&seen[1].offset_peer, e::InputPeer::Channel(c)
        if (c.channel_id, c.access_hash) == (77, 17)));
    assert_eq!(seen[2].folder_id, Some(1));
}

/// The whole account loop, for pages which once took the account offline.
#[tokio::test]
async fn global_pagination_failures_do_not_disconnect_the_account() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let own = |id, rate| page(vec![private(5, id)], rate, vec![]);
    let nameless = t::MessageEmpty {
        id: 40,
        peer_id: None,
    };
    let nameless_group = vec![t::ChatEmpty { id: 44 }.into()];
    let gone_channel = t::ChannelForbidden {
        broadcast: true,
        megagroup: false,
        monoforum: false,
        id: 78,
        access_hash: 17,
        title: "Канал 78".into(),
        until_date: None,
    };
    let gone_channel = vec![gone_channel.into()];
    let once = t::MessageMediaPhoto {
        spoiler: false,
        live_photo: false,
        photo: None,
        ttl_seconds: Some(5),
        video: None,
    };
    let channels = || vec![channel(71, |_| ()), channel(72, |_| ())];
    let strict =
        |id, change: fn(&mut t::Message)| at(t::PeerChannel { channel_id: 71 }, id, change);
    let pages = vec![
        // Nobody describes the last chat, so nothing can address it.
        Ok(page(vec![private(5, 10), private(777, 9)], Some(7), vec![])),
        // The same page twice.
        Ok(own(20, Some(8))),
        Ok(own(20, Some(8))),
        // An empty page with a mark for another one.
        Ok(own(30, Some(9))),
        Ok(page(vec![], Some(10), vec![])),
        Ok(own(40, Some(11))),
        Ok(page(vec![nameless.into()], None, vec![])),
        Ok(own(50, Some(12))),
        // An answer which cannot be read is no error of the transport.
        Ok(vec![1, 2, 3]),
        Ok(own(60, Some(13))),
        // Telegram does not take the place where the last page has ended.
        Err(Failure::Denied),
        Ok(own(70, Some(14))),
        // An answer which does not come would end the connection as well.
        Err(Failure::Timeout),
        Ok(own(80, Some(15))),
        // Somebody else as the owner of this account.
        Ok(owned_by(9)),
        // The last group has not even a name, but its number is enough.
        Ok(page(
            vec![private(5, 90), grouped(44, 9)],
            Some(16),
            nameless_group,
        )),
        Ok(own(91, None)),
        // The last channel is gone.
        Ok(page(
            vec![private(5, 100), posted(78, 9)],
            Some(17),
            gone_channel,
        )),
        // No subsequent search RPC for that forbidden boundary.
        Ok(own(101, Some(18))),
        // A message of a chat which cannot be.
        Ok(page(vec![posted(i64::MIN, 9)], None, vec![])),
        Err(Failure::Denied),
        // There are no words in the query.
        Err(Failure::Input),
        Ok(own(110, None)),
        Ok(page(
            vec![posted(71, 7), posted(72, 7), posted(71, 8), posted(71, 9)],
            Some(21),
            channels(),
        )),
        Ok(page(
            vec![
                posted(71, 7),
                at(t::PeerChannel { channel_id: 71 }, 7, |m| {
                    m.media = Some(once.into())
                }),
                strict(8, |m| m.restriction_reason = Some(Vec::new())),
                t::MessageEmpty {
                    id: 9,
                    peer_id: Some(t::PeerChannel { channel_id: 71 }.into()),
                }
                .into(),
                posted(71, 8),
                posted(71, 9),
                posted(72, 7),
            ],
            None,
            channels(),
        )),
    ];
    let (tx, commands) = mpsc::channel(8);
    let run = a.run_with_transport(commands, move |session, _, _| {
        let answers = RefCell::new(VecDeque::from(pages.clone()));
        Wire::fixture_active(
            session,
            Box::new(move |bytes| {
                let constructor = u32::from_le_bytes(bytes[..4].try_into().unwrap());
                match constructor {
                    f::users::GetUsers::CONSTRUCTOR_ID => Ok(vec![user(5, true)].to_bytes()),
                    f::updates::GetDifference::CONSTRUCTOR_ID => {
                        Ok(e::updates::Difference::Empty(t::updates::DifferenceEmpty {
                            date: 6,
                            seq: 3,
                        })
                        .to_bytes())
                    }
                    SEARCH => {
                        let answer = answers.borrow_mut().pop_front();
                        answer.expect("one search more").map_err(RpcFailure::Other)
                    }
                    _ => panic!("unexpected RPC"),
                }
            }),
        )
    });
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        for auth in [Auth::Offline, Auth::Authorized] {
            assert!(matches!(events.recv().await, Some(Event::Auth(actual)) if actual == auth));
        }
        let mut request = 0;
        let mut answer = async |after, check_strict: bool| {
            request += 1;
            let lease = Arc::new(());
            let dispatch = Dispatch {
                observed: 1,
                history_seen: 0,
                command: ask(request, after, &lease),
            };
            tx.send(dispatch).await.unwrap();
            loop {
                match events.recv().await.expect("the worker runs") {
                    Event::Auth(_) => panic!("a page has ended the connection"),
                    Event::GlobalSearch {
                        rows,
                        end,
                        redactions,
                        ..
                    } => {
                        if check_strict {
                            let mut removed = redactions
                                .messages
                                .into_iter()
                                .map(|(p, id)| (p.0, id.0))
                                .collect::<Vec<_>>();
                            removed.sort_unstable();
                            removed.dedup();
                            assert_eq!(removed, [7, 8, 9].map(|id| (number(71).0, id)));
                            assert!(redactions.peers.is_empty());
                            assert_eq!(rows.len(), 1);
                            assert_eq!(rows[0].message.peer, number(72));
                        }
                        break Ok((ids(&rows), end));
                    }
                    Event::GlobalSearchFailed { error, .. } => break Err(error),
                    _ => (),
                }
            }
        };
        for (first, second) in [
            (10, Ok((vec![], End::Partial))),
            (20, Ok((vec![20], End::Partial))),
            (30, Ok((vec![], End::Partial))),
            (40, Ok((vec![], End::Invalidated))),
            (50, Err(Failure::Unsupported)),
            (60, Ok((vec![], End::Partial))),
            (70, Err(Failure::Slow)),
            (80, Err(Failure::Unsupported)),
            (90, Ok((vec![91], End::Complete))),
            (100, Ok((vec![], End::Partial))),
            (101, Ok((vec![], End::Invalidated))),
        ] {
            let Ok((rows, End::More(next))) = answer(None, false).await else {
                panic!("another page follows")
            };
            assert_eq!(rows, [first]);
            assert_eq!(answer(Some(next), false).await, second);
        }
        assert_eq!(answer(None, false).await, Err(Failure::Denied));
        assert_eq!(answer(None, false).await, Ok((vec![], End::Complete)));
        assert_eq!(answer(None, false).await, Ok((vec![110], End::Complete)));
        let Ok((rows, End::More(next))) = answer(None, false).await else {
            panic!("no first page")
        };
        assert_eq!(rows, [7, 7, 8, 9]);
        assert_eq!(answer(Some(next), true).await, Ok((vec![7], End::Complete)));
    };
    tokio::select! {
        biased;
        () = ui => (),
        result = run => panic!("worker ended early: {result:?}"),
    }
}

fn gone(channel_id: i64) -> UpdatesLike {
    now(channel_id, |c| c.left = true)
}

fn now(channel_id: i64, change: impl FnOnce(&mut t::Channel)) -> UpdatesLike {
    UpdatesLike::Updates(e::Updates::Updates(t::Updates {
        updates: vec![t::UpdateChannel { channel_id }.into()],
        users: vec![],
        chats: vec![channel(channel_id, change)],
        date: 6,
        seq: 0,
    }))
}

fn lost(events: &mut mpsc::Receiver<Event>) -> bool {
    let mut told = std::iter::from_fn(|| events.try_recv().ok());
    told.any(|event| {
        matches!(event, Event::Groups(groups)
            if matches!(&groups[..], [(peer, info)] if *peer == number(71) && info.lost(*peer)))
    })
}

/// Telegram does not show this channel any more.
fn closed() -> e::Chat {
    channel(71, |c| {
        (c.restricted, c.restriction_reason) = (true, Some(vec![]));
    })
}

/// The direct messages of a channel are no ordinary group, and a reduced record
/// says little. Only the search has brought these chats.
#[tokio::test]
async fn the_loss_of_a_found_chat_is_told_whatever_its_record_was() {
    let records = || {
        [
            channel(71, |c| c.monoforum = true),
            channel(71, |c| c.min = true),
        ]
    };
    let one = |chat| (SEARCH, Ok(page(vec![posted(71, 9)], None, vec![chat])));
    for record in records() {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, scripted(vec![one(record)])).await;
        c.command(ask(1, None, &Arc::new(()))).await.unwrap();
        assert_eq!(shown(&mut events), (vec![9], false));
        c.process(Input::Update(Box::new(gone(71)))).await.unwrap();
        assert!(lost(&mut events), "by an update");
    }
    for record in records() {
        // A later page can be the first to say it.
        let script = scripted(vec![one(record), one(closed())]);
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, script).await;
        c.command(ask(1, None, &Arc::new(()))).await.unwrap();
        assert!(!lost(&mut events));
        c.command(ask(2, None, &Arc::new(()))).await.unwrap();
        assert!(lost(&mut events), "by another answer");
    }
}

/// Its reduced record in the answer does not say that it is closed.
#[tokio::test]
async fn a_chat_which_is_known_as_closed_gives_no_rows() {
    let reduced = channel(71, |c| c.min = true);
    let peer = || t::PeerChannel { channel_id: 71 }.into();
    let script = scripted(vec![
        list(peer(), closed()),
        (SEARCH, Ok(page(vec![posted(71, 9)], None, vec![reduced]))),
    ]);
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, script).await;
    let archived = false;
    c.command(Command::Dialogs { archived }).await.unwrap();
    c.command(ask(1, None, &Arc::new(()))).await.unwrap();
    assert_eq!(shown(&mut events), (vec![], true));

    // Left on another device, while Telegram still finds its messages.
    let one = |chat| (SEARCH, Ok(page(vec![posted(71, 9)], None, vec![chat])));
    let (full, reduced) = (|| channel(71, |_| ()), || channel(71, |c| c.min = true));
    for (known, joined) in (0..3).flat_map(|known| [(known, false), (known, true)]) {
        let before = match known {
            0 => list(peer(), full()),
            1 => one(full()),
            _ => one(reduced()),
        };
        // Only an update or a full record says that it is open again.
        let after = if joined { reduced() } else { full() };
        let script = scripted(vec![before, one(reduced()), one(after)]);
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, script).await;
        let lease = Arc::new(());
        let first = match known {
            0 => Command::Dialogs { archived },
            _ => ask(1, None, &lease),
        };
        c.command(first).await.unwrap();
        c.process(Input::Update(Box::new(gone(71)))).await.unwrap();
        assert!(lost(&mut events));
        c.command(ask(2, None, &lease)).await.unwrap();
        assert_eq!(shown(&mut events), (vec![], true));
        if joined {
            let news = Input::Update(Box::new(now(71, |_| ())));
            c.process(news).await.unwrap();
        }
        c.command(ask(3, None, &lease)).await.unwrap();
        assert_eq!(shown(&mut events), (vec![9], false));
    }
}

/// From the search on nothing answers any more. It can be repeated, and the
/// account finds out meanwhile that it needs another connection.
#[tokio::test(start_paused = true)]
async fn a_search_without_an_answer_lets_the_account_check_the_connection() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    drop(authorized_fixture(&a, scripted(vec![])).await);
    let count = || std::rc::Rc::new(std::cell::Cell::new(0));
    let (started, current) = (count(), count());
    let (tx, commands) = mpsc::channel(8);
    let (starts, checks) = (started.clone(), current.clone());
    let run = a.run_with_transport(commands, move |session, _, _| {
        starts.set(starts.get() + 1);
        let (silent, checks) = (std::cell::Cell::new(false), checks.clone());
        Wire::fixture_slow(
            session,
            Box::new(move |bytes| {
                let constructor = u32::from_le_bytes(bytes[..4].try_into().unwrap());
                if constructor == SEARCH {
                    silent.set(true);
                }
                if silent.get() {
                    // As long as a request on a real connection waits.
                    return Box::pin(async {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        Err(RpcFailure::Other(Failure::Timeout))
                    });
                }
                let answer = match constructor {
                    f::users::GetUsers::CONSTRUCTOR_ID => vec![user(5, true)].to_bytes(),
                    f::updates::GetDifference::CONSTRUCTOR_ID => {
                        checks.set(checks.get() + 1);
                        let (date, seq) = (6, 3);
                        let nothing = t::updates::DifferenceEmpty { date, seq };
                        e::updates::Difference::Empty(nothing).to_bytes()
                    }
                    _ => panic!("unexpected RPC"),
                };
                Box::pin(std::future::ready(Ok(answer)))
            }),
        )
    });
    let ui = async move {
        tx.send(disconnected(Command::Connect)).await.unwrap();
        while !matches!(events.recv().await, Some(Event::Auth(Auth::Authorized))) {}
        // What the login itself asks for has been answered.
        while current.get() == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let lease = Arc::new(());
        let command = ask(1, None, &lease);
        let (observed, history_seen) = (1, 0);
        let dispatch = Dispatch {
            observed,
            history_seen,
            command,
        };
        tx.send(dispatch).await.unwrap();
        let mut refused = None;
        let breaks = async {
            loop {
                match events.recv().await.expect("the worker runs") {
                    Event::GlobalSearchFailed { error, .. } => refused = Some(error),
                    Event::Repairing => break,
                    _ => (),
                }
            }
        };
        let minute = Duration::from_secs(60);
        let checked = tokio::time::timeout(minute, breaks).await;
        assert!(checked.is_ok(), "nobody has asked for missed updates");
        assert_eq!(refused, Some(Failure::Slow));
        while !matches!(events.recv().await, Some(Event::Auth(Auth::Authorized))) {}
        assert_eq!(started.get(), 2);
    };
    tokio::select! {
        biased;
        () = ui => (),
        result = run => panic!("worker ended early: {result:?}"),
    }
}

/// The list describes the group fully, and then its settings can be changed.
#[tokio::test]
async fn a_reduced_record_of_a_found_chat_does_not_hold_back_the_list() {
    let peer = t::PeerChannel { channel_id: 71 };
    let reduced = channel(71, |c| (c.min, c.noforwards) = (true, true));
    let script = scripted(vec![
        (SEARCH, Ok(page(vec![posted(71, 9)], None, vec![reduced]))),
        list(peer.into(), channel(71, |_| ())),
    ]);
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, script).await;
    c.command(ask(1, None, &Arc::new(()))).await.unwrap();
    let archived = false;
    c.command(Command::Dialogs { archived }).await.unwrap();
    assert!(c.groups.can_mute(number(71)));
}

#[tokio::test]
async fn the_answer_says_how_many_messages_there_are_if_telegram_knows() {
    let counted = |inexact| {
        let answer = page(vec![private(5, 10)], Some(7), vec![]);
        let mut answer = e::messages::Messages::from_bytes(&answer).unwrap();
        if let e::messages::Messages::Slice(page) = &mut answer {
            (page.count, page.inexact) = (312, inexact);
        }
        (SEARCH, Ok(answer.to_bytes()))
    };
    let script = scripted(vec![counted(false), counted(true)]);
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, script).await;
    for (request, expected) in [(1, Some(312)), (2, None)] {
        c.command(ask(request, None, &Arc::new(()))).await.unwrap();
        let answer = events.try_recv().unwrap();
        assert!(matches!(answer, Event::GlobalSearch { count, .. } if count == expected));
    }
}

/// A malformed result is not a cache admission path for unrelated peers.
#[tokio::test]
async fn a_nameless_result_teaches_no_access_hash() {
    let bad = t::MessageEmpty {
        id: 40,
        peer_id: None,
    }
    .into();
    let answer = page(vec![bad, posted(77, 9)], None, vec![channel(77, |_| ())]);
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![(SEARCH, Ok(answer))])).await;
    c.command(ask(1, None, &Arc::new(()))).await.unwrap();
    let (_, rows, end) = found(events.try_recv().unwrap());
    assert!(rows.is_empty() && end == End::Invalidated);
    assert!(matches!(
        chats::resolve(&c.wire, number(77)).await,
        Err(Failure::UnknownPeer)
    ));
}

/// The rows can outlive the connection, and so has the way to their chats.
#[tokio::test]
async fn a_found_chat_can_be_addressed_by_the_next_connection() {
    let answer = page(vec![posted(77, 9)], None, vec![channel(77, |_| ())]);
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![(SEARCH, Ok(answer))])).await;
    c.command(ask(1, None, &Arc::new(()))).await.unwrap();
    // What the next tick of the account does.
    c.flush().await.unwrap();
    drop(c);
    let c = fixture(&a, scripted(vec![]));
    assert!(chats::resolve(&c.wire, number(77)).await.is_ok());
}

/// Only the search has brought this channel, and still the window hears that the
/// account has left it. The page which did not come cannot be repeated then.
#[tokio::test]
async fn revoked_retry_boundary_is_terminal_partial_without_rpc() {
    let first = page(
        vec![private(5, 10), posted(71, 9)],
        Some(7),
        vec![channel(71, |_| ())],
    );
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let slow = Err(RpcFailure::Other(Failure::Timeout));
    let script = scripted(vec![(SEARCH, Ok(first)), (SEARCH, slow)]);
    let mut c = authorized_fixture(&a, script).await;
    let lease = Arc::new(());
    c.command(ask(1, None, &lease)).await.unwrap();
    let (_, _, End::More(next)) = found(events.try_recv().unwrap()) else {
        panic!("another page follows")
    };
    let asked = c.command(ask(2, Some(next), &lease)).await;
    assert_eq!(asked, Err(Failure::Slow), "it can be asked for again");
    let news = Input::Update(Box::new(gone(71)));
    c.process(news).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Groups(groups))
        if matches!(&groups[..], [(peer, info)] if *peer == number(71) && info.lost(*peer))));
    c.command(ask(3, Some(next), &lease)).await.unwrap();
    let (_, rows, end) = found(events.try_recv().unwrap());
    assert!(rows.is_empty() && end == End::Partial);
}

/// A full search result and fresh membership update may describe a forum
/// without granting access to the separately dialog-scoped directory.
#[tokio::test]
async fn search_only_forum_is_not_a_directory_grant_until_its_dialog_is_observed() {
    let chat = || channel(71, |c| c.forum = true);
    let known = number(71);
    let first = page(vec![posted(71, 9)], None, vec![chat()]);
    let script = scripted(vec![
        (SEARCH, Ok(first)),
        list(t::PeerChannel { channel_id: 71 }.into(), chat()),
    ]);
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, script).await;
    c.command(ask(1, None, &Arc::new(()))).await.unwrap();
    assert!(c.groups.get(known).is_some());
    assert!(c.groups.eligible_forum(known).is_none());
    c.process(Input::Update(Box::new(now(71, |c| c.forum = true))))
        .await
        .unwrap();
    assert!(c.groups.eligible_forum(known).is_none());
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    assert!(c.groups.eligible_forum(known).is_some());
}

/// A search may return an authoritative ordinary supergroup for a former
/// forum. Only that directory grant and its pending forum reads are stale.
#[tokio::test]
async fn full_search_record_demoting_a_forum_only_revokes_its_directory() {
    let peer = |id| t::PeerChannel { channel_id: id }.into();
    let script = scripted(vec![
        list(peer(71), channel(71, |g| g.forum = true)),
        list(peer(72), channel(72, |g| g.forum = true)),
        (
            SEARCH,
            Ok(page(
                vec![posted(71, 11), private(5, 10)],
                None,
                vec![channel(71, |_| ()), channel(72, |g| g.min = true)],
            )),
        ),
    ]);
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, script).await;
    for archived in [false, true] {
        c.command(Command::Dialogs { archived }).await.unwrap();
    }
    for id in [71, 72] {
        assert!(c.groups.eligible_forum(number(id)).is_some());
    }
    let previous = c.reads.issued;
    while events.try_recv().is_ok() {}
    c.command(ask(1, None, &Arc::new(()))).await.unwrap();
    assert!(
        c.groups.eligible_forum(number(71)).is_none(),
        "full non-forum record vetoes the old directory grant"
    );
    assert!(c.groups.eligible_forum(number(72)).is_some());
    assert_eq!(c.reads.issued, previous + 1);
    assert_eq!(
        c.reads.forum_channels.get(&number(71)),
        Some(&c.reads.issued)
    );
    assert!(!c.reads.forum_channels.contains_key(&number(72)));
    assert_eq!((c.reads.forum_all, c.reads.all), (0, 0));
    assert!(
        c.reads.channels.is_empty(),
        "ordinary and shared history are still valid"
    );
    let mut notices = Vec::new();
    let mut readable = None;
    while let Ok(event) = events.try_recv() {
        match event {
            Event::ForumUnavailable(peer) => notices.push(peer),
            Event::GlobalSearch {
                rows,
                redactions,
                end: End::Complete,
                ..
            } => {
                assert!(redactions.peers.is_empty() && redactions.messages.is_empty());
                readable = Some(ids(&rows));
            }
            Event::HistoryReset { .. } | Event::Auth(_) => panic!("unrelated scope invalidated"),
            _ => (),
        }
    }
    assert_eq!(notices, [number(71)]);
    assert_eq!(readable.as_deref(), Some([11, 10].as_slice()));
}

/// Search-only peers have no full dialog record. Neither a forbidden record
/// nor a later membership loss may spend a second RPC on their boundary.
#[tokio::test]
async fn lost_search_only_channel_boundary_sends_no_rpc() {
    for forbidden in [false, true] {
        let chat = if forbidden {
            t::ChannelForbidden {
                broadcast: true,
                megagroup: false,
                monoforum: false,
                id: 71,
                access_hash: 17,
                title: "Канал".into(),
                until_date: None,
            }
            .into()
        } else {
            channel(71, |c| c.min = true)
        };
        let first = page(vec![private(5, 10), posted(71, 9)], Some(7), vec![chat]);
        let (a, mut events) = account(Arc::new(TestVault::default()));
        // The script panics on any non-scripted RPC.
        let mut c = authorized_fixture(&a, scripted(vec![(SEARCH, Ok(first))])).await;
        let lease = Arc::new(());
        c.command(ask(1, None, &lease)).await.unwrap();
        let (_, _, End::More(next)) = found(events.try_recv().unwrap()) else {
            panic!("expected channel boundary")
        };
        if !forbidden {
            c.process(Input::Update(Box::new(gone(71)))).await.unwrap();
            assert!(lost(&mut events));
        }
        assert!(c.groups.get(number(71)).is_none());
        c.command(ask(2, Some(next), &lease)).await.unwrap();
        assert!(matches!(events.try_recv(), Ok(Event::GlobalSearch {
            request: 2, rows, end: End::Partial, redactions, hidden: true, ..
        }) if rows.is_empty() && redactions.peers == [number(71)]));
        assert_eq!(c.auth, Auth::Authorized);
    }
}

#[tokio::test]
async fn raw_transport_protocol_remains_an_account_failure() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let refused = Err(RpcFailure::Other(Failure::Protocol));
    let mut c = authorized_fixture(&a, scripted(vec![(SEARCH, refused)])).await;
    let result = c.command(ask(1, None, &Arc::new(()))).await;
    assert_eq!(result, Err(Failure::Protocol));
}

/// An ordinary group, which has no access hash.
fn group(id: i64, change: impl FnOnce(&mut t::Chat)) -> e::Chat {
    let mut chat = t::Chat {
        creator: false,
        left: false,
        deactivated: false,
        call_active: false,
        call_not_empty: false,
        noforwards: false,
        id,
        title: "Поход".into(),
        photo: e::ChatPhoto::Empty,
        participants_count: 12,
        date: 1,
        version: 1,
        migrated_to: None,
        admin_rights: None,
        default_banned_rights: None,
    };
    change(&mut chat);
    chat.into()
}

/// The list with this chat alone.
fn list(peer: e::Peer, chat: e::Chat) -> (u32, Result<Vec<u8>, RpcFailure>) {
    let mut page = paging::slice(1..=1);
    let e::Dialog::Dialog(dialog) = &mut page.dialogs[0] else {
        unreachable!()
    };
    (dialog.peer, dialog.top_message) = (peer.clone(), 9);
    page.messages = vec![at(peer, 9, |_| ())];
    page.chats = vec![chat];
    let page = e::messages::Dialogs::Slice(page).to_bytes();
    (f::messages::GetDialogs::CONSTRUCTOR_ID, Ok(page))
}

/// Such a group stays in the list, where it can be opened, so its messages are
/// found as well. Nothing is shown of one which has removed the account, but
/// it can be named as the end of the page all the same.
#[tokio::test]
async fn the_search_goes_on_behind_a_group_which_the_account_is_not_in() {
    let peer = || e::Peer::from(t::PeerChat { chat_id: 44 });
    let left = group(44, |c| c.left = true);
    let removed = t::ChatForbidden {
        id: 44,
        title: "Поход".into(),
    };
    for (chat, first) in [
        (left, (vec![10, 9], false)),
        (removed.into(), (vec![10], true)),
    ] {
        let rows = vec![private(5, 10), grouped(44, 9)];
        let script = scripted(vec![
            list(peer(), chat.clone()),
            (SEARCH, Ok(page(rows, Some(7), vec![chat]))),
            (SEARCH, Ok(page(vec![private(5, 8)], None, vec![]))),
        ]);
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(&a, script).await;
        let archived = false;
        c.command(Command::Dialogs { archived }).await.unwrap();
        assert!(c.groups.get(PeerId(-44)).is_some());
        let lease = Arc::new(());
        c.command(ask(1, None, &lease)).await.unwrap();
        assert_eq!(shown(&mut events), first);
        let next = Cursor {
            rate: 7,
            peer: PeerId(-44),
            id: MessageId(9),
        };
        c.command(ask(2, Some(next), &lease)).await.unwrap();
        assert_eq!(shown(&mut events), (vec![8], false));
    }
}

/// Another person's message is deleted while its page is on the way. The window
/// gets the page first, so the deletion finds the row.
#[tokio::test]
async fn an_update_during_the_request_follows_the_answer() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let (socket, updates) = mpsc::channel(8);
    c.wire = Wire::fixture_with(
        c.wire.session.clone(),
        Box::new(move |_| {
            let deletion = t::UpdateDeleteMessages {
                messages: vec![10],
                pts: state().pts + 1,
                pts_count: 1,
            };
            let deletion = e::Updates::UpdateShort(t::UpdateShort {
                update: deletion.into(),
                date: 6,
            });
            socket.try_send(UpdatesLike::Updates(deletion)).unwrap();
            Ok(page(vec![private(5, 10), private(5, 9)], None, vec![]))
        }),
        updates,
    );
    c.command(ask(1, None, &Arc::new(()))).await.unwrap();
    let (_, rows, _) = found(events.try_recv().unwrap());
    assert_eq!(ids(&rows), [10, 9]);
    let update = c.wire.next().await.unwrap();
    c.process(Input::Update(Box::new(update))).await.unwrap();
    assert!(
        matches!(events.try_recv(), Ok(Event::Deleted { peer: None, ids })
        if ids == [MessageId(10)])
    );
}

#[tokio::test(start_paused = true)]
async fn closing_a_slow_search_frees_the_account_at_once() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let (started, waiting) = oneshot::channel();
    c.wire = Wire::fixture_pending(c.wire.session.clone(), started);
    // A search which is closed before its turn asks nothing.
    let command = ask(1, None, &Arc::new(()));
    assert_eq!(c.command(command).await, Err(Failure::Stale));
    let lease = Arc::new(());
    let work = c.command(ask(2, None, &lease));
    tokio::pin!(work);
    tokio::select! {
        _ = &mut work => panic!("answered without an answer"),
        _ = waiting => (),
    }
    let long = tokio::time::timeout(Duration::from_secs(5), &mut work).await;
    assert!(long.is_err(), "an open search does wait");
    drop(lease);
    let freed = tokio::time::timeout(Duration::from_millis(100), work).await;
    assert_eq!(freed, Ok(Err(Failure::Stale)));
    assert!(events.try_recv().is_err());
}

/// The person goes on in a chat beside the results, whose history waits too.
#[tokio::test(start_paused = true)]
async fn a_slow_search_which_stays_open_holds_the_account_only_for_a_while() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let (started, _waiting) = oneshot::channel();
    c.wire = Wire::fixture_pending(c.wire.session.clone(), started);
    let lease = Arc::new(());
    let work = c.command(ask(1, None, &lease));
    let answer = tokio::time::timeout(Duration::from_secs(10), work).await;
    assert_eq!(answer, Ok(Err(Failure::Slow)));
}

/// The packet which arrives together with the refusal must not hide it.
#[tokio::test]
async fn a_demanded_wait_is_told_and_kept() {
    let vault = Arc::new(TestVault::default());
    let (a, _events) = account(vault.clone());
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let (socket, updates) = mpsc::channel(1);
    c.wire = Wire::fixture_with(
        c.wire.session.clone(),
        Box::new(move |_| {
            socket.try_send(gone(900)).unwrap();
            Err(RpcFailure::Other(Failure::FloodWait(300)))
        }),
        updates,
    );
    let lease = Arc::new(());
    let result = c.command(ask(1, None, &lease)).await;
    assert_eq!(result, Err(Failure::FloodWait(300)));
    let kept = Outbox::open(vault, a.id).unwrap();
    assert!(kept.limits().ready_at(SEARCH).is_some());
    // Until then nothing is sent. The socket has no room for a second packet.
    let again = c.command(ask(2, None, &lease)).await;
    assert!(matches!(again, Err(Failure::FloodWait(1..=300))));
}

/// The server refuses the difference of one channel, which is tried again
/// later, and the common updates have a gap as well.
#[tokio::test]
async fn neither_a_channel_in_trouble_nor_a_gap_stops_a_search() {
    let refused = RpcFailure::Other(Failure::Server);
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let script = vec![
        (
            f::updates::GetChannelDifference::CONSTRUCTOR_ID,
            Err(refused),
        ),
        (SEARCH, Ok(page(vec![private(5, 10)], None, vec![]))),
    ];
    let mut c = authorized_fixture(&a, scripted(script)).await;
    let chat = PeerInfo::from(channel(42, |_| ()));
    c.wire.session.cache_peer(chat).await.unwrap();
    c.boxes.try_set_channel_state(42, 500);
    let short = |update| {
        let packet = t::UpdateShort { update, date: 6 };
        Input::Update(Box::new(UpdatesLike::Updates(packet.into())))
    };
    let behind = t::UpdateChannelTooLong {
        channel_id: 42,
        pts: None,
    };
    c.process(short(behind.into())).await.unwrap();
    c.sync().await.unwrap();
    let after_a_gap = t::UpdateDeleteMessages {
        messages: vec![1],
        pts: state().pts + 5,
        pts_count: 1,
    };
    c.process(short(after_a_gap.into())).await.unwrap();
    while events.try_recv().is_ok() {}
    c.command(ask(1, None, &Arc::new(()))).await.unwrap();
    let (_, rows, _) = found(events.try_recv().unwrap());
    assert_eq!(ids(&rows), [10]);
}
