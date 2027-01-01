//! Real typed Wire calls on a synthetic, isolated authorized fixture only.
use super::*;
use crate::shared_history::{Admission, Current, Key, Kind, Pager};

const USER: u32 = f::users::GetFullUser::CONSTRUCTOR_ID;
const SEARCH: u32 = f::messages::Search::CONSTRUCTOR_ID;
const HISTORY: u32 = f::messages::GetHistory::CONSTRUCTOR_ID;

fn current() -> Current {
    Current {
        key: Key {
            slot: 2,
            generation: 1,
            peer: 6,
            revision: 1,
        },
        admission: Admission::Allowed,
    }
}
fn page(rows: Vec<t::Message>) -> Vec<u8> {
    e::messages::Messages::Messages(t::messages::Messages {
        messages: rows.into_iter().map(Into::into).collect(),
        chats: vec![],
        topics: vec![],
        users: vec![],
    })
    .to_bytes()
}
fn link(id: i32, host: &str) -> t::Message {
    let mut row = text(id);
    row.message = format!("https://{host}/private?query=fixture");
    row
}
fn file(id: i32, dc: i32) -> t::Message {
    let mut row = text(id);
    row.message.clear();
    let file = t::Document {
        id: 42,
        access_hash: 81,
        file_reference: vec![2],
        date: 120,
        mime_type: "text/plain".into(),
        size: 5,
        thumbs: None,
        video_thumbs: None,
        dc_id: dc,
        attributes: vec![
            t::DocumentAttributeFilename {
                file_name: "note.txt".into(),
            }
            .into(),
        ],
    };
    let mut media = t::MessageMediaDocument::from_bytes(&[0; 4]).unwrap();
    media.document = Some(file.into());
    row.media = Some(media.into());
    row
}

#[tokio::test]
async fn shared_file_and_link_use_exact_filter_and_fresh_permissions() {
    for kind in [Kind::File, Kind::Link] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let dc = grammers_session::SessionData::default().home_dc;
        let ordinary = if kind == Kind::File {
            file(11, dc)
        } else {
            link(11, "example.test")
        };
        let mut protected = ordinary.clone();
        protected.id = 12;
        protected.noforwards = true;
        let script = scripted(vec![
            (USER, Ok(documents::full(false))),
            (SEARCH, Ok(page(vec![protected, ordinary]))),
            (USER, Ok(documents::full(false))),
        ]);
        let rpc: Script = Box::new(move |raw| {
            if u32::from_le_bytes(raw[..4].try_into().unwrap()) == SEARCH {
                let get = f::messages::Search::from_boxed_bytes(&raw).unwrap();
                assert!(matches!(get.peer,e::InputPeer::User(u) if u.user_id==6));
                assert!(
                    get.q.is_empty()
                        && get.offset_id == 0
                        && get.limit == 20
                        && get.add_offset == 0
                        && get.hash == 0
                );
                assert!(
                    get.from_id.is_none()
                        && get.top_msg_id.is_none()
                        && get.saved_peer_id.is_none()
                );
                assert!(match kind {
                    Kind::File =>
                        matches!(get.filter, e::MessagesFilter::InputMessagesFilterDocument),
                    Kind::Link => matches!(get.filter, e::MessagesFilter::InputMessagesFilterUrl),
                });
            }
            script(raw)
        });
        let mut c = active_read_fixture(&a, rpc).await;
        let mut pager = Pager::new(current(), kind).unwrap();
        let request = pager.request(current()).unwrap().unwrap();
        let consent = Arc::new(());
        c.command(Command::SharedHistory {
            id: 1,
            request: request.clone(),
            ticket: Arc::downgrade(&consent),
        })
        .await
        .unwrap();
        let Event::SharedHistory {
            id: 1,
            result: Ok(result),
        } = events.try_recv().unwrap()
        else {
            panic!("missing scoped event")
        };
        pager.accept(&request, current(), result).unwrap();
        let hits = pager.view(current()).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id(), 11);
        assert_eq!(
            hits[0].label(),
            if kind == Kind::File {
                "note.txt"
            } else {
                "example.test"
            }
        );
        assert!(events.try_recv().is_err());
        // Temporary observations cannot authorize a download in account Targets.
        if kind == Kind::File {
            assert!(c.targets.documents.get(&file(11, dc).into(), dc).is_none());
        }
    }
}

#[tokio::test]
async fn shared_revocation_during_preflight_prevents_search() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let consent = Rc::new(RefCell::new(Some(Arc::new(()))));
    let ticket = Arc::downgrade(consent.borrow().as_ref().unwrap());
    let revoke = Rc::clone(&consent);
    let rpc: Script = Box::new(move |raw| {
        assert_eq!(u32::from_le_bytes(raw[..4].try_into().unwrap()), USER);
        revoke.borrow_mut().take();
        Ok(documents::full(false))
    });
    let mut c = active_read_fixture(&a, rpc).await;
    let mut pager = Pager::new(current(), Kind::Link).unwrap();
    let request = pager.request(current()).unwrap().unwrap();
    assert_eq!(
        c.command(Command::SharedHistory {
            id: 1,
            request,
            ticket
        })
        .await,
        Err(Failure::Stale)
    );
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn shared_wrong_slot_and_postcheck_denial_release_nothing() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let consent = Arc::new(());
    let wrong = Current {
        key: Key {
            slot: 3,
            ..current().key
        },
        ..current()
    };
    let request = Pager::new(wrong, Kind::Link)
        .unwrap()
        .request(wrong)
        .unwrap()
        .unwrap();
    let mut c = active_read_fixture(&a, scripted(vec![])).await;
    assert_eq!(
        c.command(Command::SharedHistory {
            id: 1,
            request,
            ticket: Arc::downgrade(&consent)
        })
        .await,
        Err(Failure::Stale)
    );
    assert!(events.try_recv().is_err());
    drop(c);
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = active_read_fixture(
        &a,
        scripted(vec![
            (USER, Ok(documents::full(false))),
            (SEARCH, Ok(page(vec![link(10, "example.test")]))),
            (USER, Ok(documents::full(true))),
        ]),
    )
    .await;
    let request = Pager::new(current(), Kind::Link)
        .unwrap()
        .request(current())
        .unwrap()
        .unwrap();
    assert_eq!(
        c.command(Command::SharedHistory {
            id: 1,
            request,
            ticket: Arc::downgrade(&consent)
        })
        .await,
        Err(Failure::Denied)
    );
    assert!(
        matches!(events.try_recv().unwrap(), Event::Sharing(rows) if rows == vec![(PeerId(6), true)])
    );
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn shared_open_is_bounded_passive_context_and_revalidates_exact_label() {
    for changed in [false, true] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut pager = Pager::new(current(), Kind::Link).unwrap();
        let request = pager.request(current()).unwrap().unwrap();
        let consent = Arc::new(());
        let target = link(
            11,
            if changed {
                "different.test"
            } else {
                "example.test"
            },
        );
        let mut sequence = vec![
            (USER, Ok(documents::full(false))),
            (SEARCH, Ok(page(vec![link(11, "example.test")]))),
            (USER, Ok(documents::full(false))),
            (USER, Ok(documents::full(false))),
            (HISTORY, Ok(page(vec![link(12, "neighbor.test"), target]))),
        ];
        if !changed {
            sequence.push((USER, Ok(documents::full(false))));
        }
        let script = scripted(sequence);
        let rpc: Script = Box::new(move |raw| {
            if u32::from_le_bytes(raw[..4].try_into().unwrap()) == HISTORY {
                let get = f::messages::GetHistory::from_boxed_bytes(&raw).unwrap();
                assert!(matches!(get.peer,e::InputPeer::User(u) if u.user_id==6));
                assert_eq!((get.offset_id, get.add_offset, get.limit), (11, -11, 21));
            }
            script(raw)
        });
        let mut c = active_read_fixture(&a, rpc).await;
        c.command(Command::SharedHistory {
            id: 1,
            request: request.clone(),
            ticket: Arc::downgrade(&consent),
        })
        .await
        .unwrap();
        let Event::SharedHistory {
            result: Ok(result), ..
        } = events.try_recv().unwrap()
        else {
            panic!()
        };
        pager.accept(&request, current(), result).unwrap();
        let jump = pager.jump(current(), 11).unwrap();
        let result = c
            .command(Command::SharedHistoryOpen {
                id: 2,
                jump: jump.clone(),
                ticket: Arc::downgrade(&consent),
            })
            .await;
        if changed {
            assert_eq!(result, Err(Failure::Changed));
            assert!(events.try_recv().is_err());
        } else {
            result.unwrap();
            let Event::SharedHistoryContext {
                id: 2,
                result: Ok(context),
            } = events.try_recv().unwrap()
            else {
                panic!()
            };
            assert!(context.matches_jump(&jump));
            assert_eq!(context.target(), 11);
            assert_eq!(context.hits().len(), 2);
            assert!(events.try_recv().is_err());
        }
    }
}

#[test]
fn shared_request_before_history_reset_cannot_dispatch() {
    let mut barrier = super::super::ReadBarrier::default();
    let mut pager = Pager::new(current(), Kind::Link).unwrap();
    let request = pager.request(current()).unwrap().unwrap();
    let consent = Arc::new(());
    let mut dispatch = crate::Dispatch {
        observed: 1,
        history_seen: 0,
        command: Command::SharedHistory {
            id: 1,
            request,
            ticket: Arc::downgrade(&consent),
        },
    };
    assert!(!barrier.stale(&dispatch));
    barrier.reset(Some(PeerId(-99))).unwrap();
    assert!(!barrier.stale(&dispatch));
    barrier.reset(None).unwrap();
    assert!(barrier.stale(&dispatch));
    dispatch.history_seen = 2;
    assert!(!barrier.stale(&dispatch));
    dispatch.history_seen = 3;
    assert!(barrier.stale(&dispatch));
}

#[test]
fn forum_and_shared_dispatch_barriers_keep_independent_scopes() {
    use crate::shared_history::{Extent, Label, RawPage, RawRow};
    let mut barrier = super::super::ReadBarrier::default();
    let mut pager = Pager::new(current(), Kind::Link).unwrap();
    let request = pager.request(current()).unwrap().unwrap();
    pager
        .accept(
            &request,
            current(),
            RawPage {
                rows: vec![RawRow {
                    peer: Some(current().key.peer),
                    id: 11,
                    label: Label::link("https://example.test/fixture"),
                }],
                extent: Extent::Complete,
            },
        )
        .unwrap();
    let jump = pager.jump(current(), 11).unwrap();
    let consent = Arc::new(());
    let mut shared_page = crate::Dispatch {
        observed: 1,
        history_seen: 0,
        command: Command::SharedHistory {
            id: 1,
            request,
            ticket: Arc::downgrade(&consent),
        },
    };
    let mut shared_jump = crate::Dispatch {
        observed: 1,
        history_seen: 0,
        command: Command::SharedHistoryOpen {
            id: 2,
            jump,
            ticket: Arc::downgrade(&consent),
        },
    };
    let forum_peer = PeerId(-1_000_000_000_128);
    let scope = Scope {
        account: AccountId(2),
        generation: 1,
    };
    let mut forum = crate::Dispatch {
        observed: 1,
        history_seen: 0,
        command: Command::ForumHistory {
            key: crate::forum_history::PageKey {
                target: crate::forum_history::Target {
                    scope,
                    peer: forum_peer,
                    topic: 7,
                },
                serial: 1,
                before: 0,
            },
            ticket: Arc::downgrade(&consent),
        },
    };
    assert!(!barrier.stale(&shared_page) && !barrier.stale(&shared_jump) && !barrier.stale(&forum));
    barrier.invalidate_forum(forum_peer).unwrap();
    assert!(barrier.stale(&forum));
    assert!(!barrier.stale(&shared_page) && !barrier.stale(&shared_jump));
    forum.history_seen = 1;
    barrier.reset(Some(PeerId(current().key.peer))).unwrap();
    assert!(barrier.stale(&shared_page) && barrier.stale(&shared_jump));
    assert!(!barrier.stale(&forum));
    shared_page.history_seen = 2;
    shared_jump.history_seen = 2;
    barrier.reset(None).unwrap();
    assert!(barrier.stale(&shared_page) && barrier.stale(&shared_jump) && barrier.stale(&forum));
    shared_page.history_seen = 3;
    shared_jump.history_seen = 3;
    forum.history_seen = 3;
    assert!(!barrier.stale(&shared_page) && !barrier.stale(&shared_jump) && !barrier.stale(&forum));
}

#[tokio::test]
async fn shared_malformed_payload_is_scoped_but_raw_transport_is_not() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let consent = Arc::new(());
    let mut c = active_read_fixture(
        &a,
        scripted(vec![
            (USER, Ok(documents::full(false))),
            (SEARCH, Ok(vec![1, 2, 3])),
            (USER, Ok(documents::full(false))),
            (SEARCH, Ok(page(vec![link(10, "example.test")]))),
            (USER, Ok(documents::full(false))),
            (USER, Ok(documents::full(false))),
            (SEARCH, Err(RpcFailure::Other(Failure::Protocol))),
        ]),
    )
    .await;
    let request = || {
        Pager::new(current(), Kind::Link)
            .unwrap()
            .request(current())
            .unwrap()
            .unwrap()
    };
    c.command(Command::SharedHistory {
        id: 1,
        request: request(),
        ticket: Arc::downgrade(&consent),
    })
    .await
    .unwrap();
    assert!(matches!(
        events.try_recv().unwrap(),
        Event::SharedHistory {
            id: 1,
            result: Err(Failure::Protocol)
        }
    ));
    c.command(Command::SharedHistory {
        id: 2,
        request: request(),
        ticket: Arc::downgrade(&consent),
    })
    .await
    .unwrap();
    assert!(matches!(
        events.try_recv().unwrap(),
        Event::SharedHistory {
            id: 2,
            result: Ok(_)
        }
    ));
    assert_eq!(
        c.command(Command::SharedHistory {
            id: 3,
            request: request(),
            ticket: Arc::downgrade(&consent)
        })
        .await,
        Err(Failure::Protocol)
    );
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn shared_malformed_rights_payload_is_scoped() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let consent = Arc::new(());
    let mut c = active_read_fixture(&a, scripted(vec![(USER, Ok(vec![1, 2, 3]))])).await;
    let request = Pager::new(current(), Kind::Link)
        .unwrap()
        .request(current())
        .unwrap()
        .unwrap();
    c.command(Command::SharedHistory {
        id: 1,
        request,
        ticket: Arc::downgrade(&consent),
    })
    .await
    .unwrap();
    assert!(matches!(
        events.try_recv().unwrap(),
        Event::SharedHistory {
            id: 1,
            result: Err(Failure::Protocol)
        }
    ));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn shared_ticket_revoked_while_ui_queue_is_full_never_emits_positive_page() {
    let (a, _) = account(Arc::new(TestVault::default()));
    let (tx, mut events) = mpsc::channel(1);
    let a = Account { events: tx, ..a };
    a.events.try_send(Event::Auth(Auth::Authorized)).unwrap();
    let seen = Rc::new(RefCell::new(0));
    let observed = Rc::clone(&seen);
    let script = scripted(vec![
        (USER, Ok(documents::full(false))),
        (SEARCH, Ok(page(vec![link(10, "example.test")]))),
        (USER, Ok(documents::full(false))),
    ]);
    let rpc: Script = Box::new(move |raw| {
        *observed.borrow_mut() += 1;
        script(raw)
    });
    let mut c = active_read_fixture(&a, rpc).await;
    let consent = Arc::new(());
    let ticket = Arc::downgrade(&consent);
    let request = Pager::new(current(), Kind::Link)
        .unwrap()
        .request(current())
        .unwrap()
        .unwrap();
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        tokio::join!(
            c.command(Command::SharedHistory {
                id: 1,
                request,
                ticket
            }),
            async {
                while *seen.borrow() < 3 {
                    tokio::task::yield_now().await;
                }
                // Let the preflight complete and the worker block reserving output.
                tokio::task::yield_now().await;
                drop(consent);
                assert!(matches!(
                    events.recv().await.unwrap(),
                    Event::Auth(Auth::Authorized)
                ));
            }
        )
    })
    .await
    .expect("three rights/search calls and output revocation must finish");
    assert_eq!(*seen.borrow(), 3);
    assert!(matches!(result, Ok(()) | Err(Failure::Stale)));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn shared_contradictory_same_id_user_empty_is_scoped() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let consent = Arc::new(());
    let encoded = documents::full(false);
    let mut full = t::users::UserFull::from_bytes(&encoded[4..]).unwrap();
    full.users.push(t::UserEmpty { id: 6 }.into());
    let mut c = active_read_fixture(
        &a,
        scripted(vec![(USER, Ok(e::users::UserFull::Full(full).to_bytes()))]),
    )
    .await;
    let request = Pager::new(current(), Kind::Link)
        .unwrap()
        .request(current())
        .unwrap()
        .unwrap();
    c.command(Command::SharedHistory {
        id: 1,
        request,
        ticket: Arc::downgrade(&consent),
    })
    .await
    .unwrap();
    assert!(matches!(
        events.try_recv().unwrap(),
        Event::SharedHistory {
            id: 1,
            result: Err(Failure::Protocol)
        }
    ));
    assert!(events.try_recv().is_err());
}
