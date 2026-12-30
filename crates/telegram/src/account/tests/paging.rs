//! Verify the actual encoded requests against a synthetic account.
use super::*;
use std::cell::Cell;

fn user_id(row: i32) -> i64 {
    i64::from(row) + 100_000
}

fn slice(range: impl Iterator<Item = i32>) -> t::messages::DialogsSlice {
    let mut page = t::messages::DialogsSlice {
        count: 10_000,
        dialogs: vec![],
        messages: vec![],
        users: vec![],
        chats: vec![],
    };
    for id in range {
        let mut message = text(id);
        message.peer_id = t::PeerUser {
            user_id: user_id(id),
        }
        .into();
        message.date = 50_000 - id;
        page.dialogs.push(
            t::Dialog {
                peer: message.peer_id.clone(),
                top_message: id,
                pinned: false,
                unread_mark: false,
                view_forum_as_messages: false,
                read_inbox_max_id: 0,
                read_outbox_max_id: 0,
                unread_count: 2,
                unread_mentions_count: 0,
                unread_reactions_count: 0,
                unread_poll_votes_count: 0,
                notify_settings: t::PeerNotifySettings::from_bytes(&[0; 4]).unwrap().into(),
                pts: None,
                draft: None,
                folder_id: None,
                ttl_period: None,
            }
            .into(),
        );
        page.messages.push(message.into());
        page.users.push(user(user_id(id), false));
    }
    page
}

fn request(bytes: &[u8], folder: i32, exclude_pinned: bool, offset: i32) {
    let q = f::messages::GetDialogs::from_boxed_bytes(bytes).unwrap();
    assert_eq!(q.limit, 50);
    assert_eq!(q.hash, 0);
    assert_eq!(q.folder_id, Some(folder));
    assert_eq!(q.exclude_pinned, exclude_pinned);
    assert_eq!(q.offset_id, offset);
    if offset == 0 {
        assert_eq!(q.offset_date, 0);
        assert!(matches!(q.offset_peer, e::InputPeer::Empty));
    } else {
        assert_eq!(q.offset_date, 50_000 - offset);
        assert!(matches!(q.offset_peer, e::InputPeer::User(p) if p.user_id == user_id(offset)));
    }
}

#[tokio::test]
async fn offline_worker_reports_the_requested_folder_on_failure() {
    let (account, mut events) = account(Arc::new(TestVault::default()));
    let (tx, commands) = mpsc::channel(1);
    tx.try_send(disconnected(Command::Dialogs { archived: true }))
        .unwrap();
    drop(tx);
    account.run(commands).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Auth(Auth::Offline))));
    assert!(matches!(
        events.try_recv(),
        Ok(Event::DialogsFailed {
            archived: true,
            error: Failure::Offline
        })
    ));
}

#[tokio::test]
async fn interleaved_folders_pins_and_retries_keep_their_own_offsets() {
    let (account, mut events) = account(Arc::new(TestVault::default()));
    let calls = Rc::new(Cell::new(0));
    let count = calls.clone();
    let script = Box::new(move |bytes: Vec<u8>| {
        let n = count.get();
        count.set(n + 1);
        let page = match n {
            0 => {
                request(&bytes, 0, false, 0);
                let mut page = slice(1..=1);
                let e::Dialog::Dialog(pin) = &mut page.dialogs[0] else {
                    unreachable!()
                };
                pin.pinned = true;
                page
            }
            1 => {
                request(&bytes, 1, false, 0);
                let mut page = slice(21..=23);
                // Folder omitted for the first rows. A row explicitly in the other
                // folder cannot contribute a preview or cursor to this list.
                let e::Dialog::Dialog(other) = &mut page.dialogs[2] else {
                    unreachable!()
                };
                other.folder_id = Some(0);
                let e::Message::Message(protected) = &mut page.messages[1] else {
                    unreachable!()
                };
                protected.noforwards = true;
                page
            }
            2 | 5 => {
                request(&bytes, 0, true, if n == 2 { 0 } else { 3 });
                let mut page = slice(2..=4);
                page.messages.pop(); // No date for row 4. Use row 3's complete triple.
                page.messages.reverse();
                page
            }
            3 => {
                request(&bytes, 1, true, 22);
                slice(std::iter::empty())
            }
            4 => {
                request(&bytes, 0, true, 3);
                return Err(RpcFailure::Other(Failure::Denied));
            }
            6 => {
                request(&bytes, 0, false, 0);
                slice(1..=2)
            }
            _ => panic!("request after end of list"),
        };
        Ok(e::messages::Dialogs::Slice(page).to_bytes())
    });
    let mut c = authorized_fixture(&account, script).await;
    for (archived, more, len) in [
        (false, true, 1),
        (true, true, 2),
        (false, true, 3),
        (true, false, 0),
        (false, false, 3), // Same offset on retry terminates pagination.
        (false, false, 0),
        (true, false, 0),
    ] {
        if calls.get() == 4 {
            assert_eq!(
                c.command(Command::Dialogs { archived }).await,
                Err(Failure::Denied)
            );
            assert!(events.try_recv().is_err());
        }
        c.command(Command::Dialogs { archived }).await.unwrap();
        let Event::Dialogs {
            archived: folder,
            dialogs,
            more: next,
        } = events.try_recv().unwrap()
        else {
            panic!()
        };
        assert_eq!((folder, next, dialogs.len()), (archived, more, len));
        assert!(dialogs.iter().all(|d| d.archived == folder));
        if len == 1 {
            assert!(dialogs[0].pinned);
        } else if archived && more {
            assert!(dialogs[1].preview.is_empty());
        }
    }
    assert_eq!(calls.get(), 6);
    c.transition(Auth::Login).await.unwrap();
    c.transition(Auth::Authorized).await.unwrap();
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    assert_eq!(calls.get(), 7);
}

#[tokio::test]
async fn ten_thousand_dialogs_advance_one_bounded_request_at_a_time() {
    let (account, _events) = account(Arc::new(TestVault::default()));
    let calls = Rc::new(Cell::new(0));
    let count = calls.clone();
    let script = Box::new(move |bytes: Vec<u8>| {
        let start = count.get() * 50;
        assert!(start < 10_000);
        request(&bytes, 0, start > 0, start);
        count.set(count.get() + 1);
        let page = slice(start + 1..=start + 50);
        let reply = if start == 9950 {
            e::messages::Dialogs::Dialogs(t::messages::Dialogs {
                dialogs: page.dialogs,
                messages: page.messages,
                chats: page.chats,
                users: page.users,
            })
        } else {
            e::messages::Dialogs::Slice(page)
        };
        Ok(reply.to_bytes())
    });
    let mut c = authorized_fixture(&account, script).await;
    let mut cursor = Cursor::Start;
    let mut seen = 0;
    for page in 1..=200 {
        let (rows, next) = chats::dialogs(&c.wire, false, cursor, &mut c.boxes)
            .await
            .unwrap();
        assert_eq!(calls.get(), page);
        assert_eq!(rows.len(), 50);
        for row in rows {
            seen += 1;
            assert_eq!(row.peer, PeerId(user_id(seen)));
        }
        cursor = next;
        assert_eq!(cursor == Cursor::End, seen == 10_000);
    }
    assert_eq!(seen, 10_000);
}

mod groups;
