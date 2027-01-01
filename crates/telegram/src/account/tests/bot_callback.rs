// SPDX-License-Identifier: GPL-3.0-or-later
//! The registered native account worker against the actual pinned TL types,
//! intercepted scripted requests only. No account login, external bot or data.
use super::*;
use crate::bot_callback::{Intent, Key, Kind, Seal};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
const OWNER: i64 = 5;
const BOT: i64 = 6;
const PEER: PeerId = PeerId(BOT);
const SCOPE: crate::Scope = crate::Scope {
    account: AccountId(2),
    generation: 3,
};
const USER: u32 = f::users::GetFullUser::CONSTRUCTOR_ID;
const MESSAGE: u32 = f::messages::GetMessages::CONSTRUCTOR_ID;
const PRESS: u32 = f::messages::GetBotCallbackAnswer::CONSTRUCTOR_ID;
const DATA: &[u8] = b"\0\xffopaque";
fn scoped() -> (Account, mpsc::Receiver<Event>) {
    let (mut a, events) = account(Arc::new(TestVault::default()));
    a.generation = Some(SCOPE.generation);
    a.shown.send_replace([Some(PEER), None]);
    (a, events)
}
fn bot() -> e::User {
    let e::User::User(mut b) = user(BOT, false) else {
        panic!()
    };
    b.bot = true;
    b.bot_info_version = Some(1);
    b.into()
}
async fn active(a: &Account, script: Script) -> Connected<'_> {
    let mut c = fixture(a, scripted(vec![]));
    synthetic_dc(&c).await;
    c.wire
        .session
        .cache_peers(vec![
            PeerInfo::from(user(OWNER, true)),
            PeerInfo::from(bot()),
        ])
        .await
        .unwrap();
    c.outbox.bind(Some(OWNER)).unwrap();
    c.boxes.set_state(state());
    c.wire
        .session
        .set_update_state(UpdateState::All(c.boxes.session_state()))
        .await
        .unwrap();
    c.wire.session.publish(a.vault.as_ref(), OWNER).unwrap();
    c.auth = Auth::Authorized;
    c.wire = Wire::fixture_active(c.wire.session.clone(), script);
    c
}
fn button(label: &str, data: &[u8], password: bool) -> t::KeyboardInlineButton {
    t::KeyboardInlineButton {
        style: None,
        text: label.into(),
        r#type: e::InlineButtonType::Callback(t::InlineButtonTypeCallback {
            requires_password: password,
            data: data.to_vec(),
        }),
    }
}
fn marked(label: &str, data: &[u8], password: bool) -> t::Message {
    let mut row = text(24);
    row.reply_markup = Some(
        t::ReplyInlineMarkup {
            force_reply: false,
            rows: vec![
                t::KeyboardInlineButtonRow { buttons: vec![] }.into(),
                t::KeyboardInlineButtonRow {
                    buttons: vec![button(label, data, password).into()],
                }
                .into(),
            ],
        }
        .into(),
    );
    row
}
fn key(row: &t::Message) -> Key {
    Key {
        scope: SCOPE,
        owner: OWNER,
        peer: PEER,
        message: MessageId(row.id),
        secondary: false,
        mark: crate::content::extra(row).0.mark,
    }
}
fn intent(row: &t::Message) -> Intent {
    let Some(e::ReplyMarkup::ReplyInlineMarkup(markup)) = &row.reply_markup else {
        panic!()
    };
    let e::KeyboardInlineButtonRow::Row(row_buttons) = &markup.rows[1];
    let e::KeyboardInlineButton::Button(raw) = &row_buttons.buttons[0];
    Intent::new(
        key(row),
        &Seal::new(PEER, MessageId(row.id), 1, 0, raw).unwrap(),
    )
    .unwrap()
}
fn cmd(serial: u64, row: &t::Message, lease: &Arc<()>) -> Command {
    Command::PressBotCallback {
        request: serial,
        intent: intent(row),
        ticket: Arc::downgrade(lease),
    }
}
fn rights(mode: u8) -> Vec<u8> {
    let e::users::UserFull::Full(mut full) =
        e::users::UserFull::from_bytes(&documents::full(false)).unwrap();
    full.users = vec![if mode == 1 { user(BOT, false) } else { bot() }];
    let e::UserFull::Full(info) = &mut full.full_user;
    match mode {
        2 => info.blocked = true,
        3 => info.ttl_period = Some(5),
        4 => info.noforwards_peer_enabled = true,
        _ => (),
    }
    e::users::UserFull::Full(full).to_bytes()
}
fn rows(row: t::Message) -> Vec<u8> {
    e::messages::Messages::Messages(t::messages::Messages {
        messages: vec![row.into()],
        chats: vec![],
        topics: vec![],
        users: vec![bot()],
    })
    .to_bytes()
}
fn answer(link: bool) -> Vec<u8> {
    e::messages::BotCallbackAnswer::Answer(t::messages::BotCallbackAnswer {
        alert: true,
        has_url: link,
        native_ui: false,
        message: Some("Done".into()),
        url: link.then(|| "https://example.test/hidden".into()),
        cache_time: 20,
    })
    .to_bytes()
}
fn assert_typed(bytes: &[u8]) {
    assert_eq!(u32::from_le_bytes(bytes[..4].try_into().unwrap()), PRESS);
    let request = f::messages::GetBotCallbackAnswer::from_bytes(&bytes[4..]).unwrap();
    assert!(!request.game && request.password.is_none());
    assert!(matches!(request.peer,e::InputPeer::User(peer) if peer.user_id==BOT));
    assert_eq!(request.msg_id, 24);
    assert_eq!(request.data.as_deref(), Some(DATA));
}
fn full_script(row: t::Message, link: bool, count: Rc<Cell<usize>>) -> Script {
    let reads = scripted(vec![
        (USER, Ok(rights(0))),
        (MESSAGE, Ok(rows(row))),
        (USER, Ok(rights(0))),
    ]);
    Box::new(move |bytes| {
        if u32::from_le_bytes(bytes[..4].try_into().unwrap()) == PRESS {
            assert_typed(&bytes);
            assert_eq!(count.get(), 0);
            count.set(1);
            Ok(answer(link))
        } else {
            reads(bytes)
        }
    })
}
#[tokio::test]
async fn actual_callback_one_typed_binary_request_and_scoped_answer_never_replay() {
    for link in [false, true] {
        let (a, mut events) = scoped();
        let row = marked("Next", DATA, false);
        let lease = Arc::new(());
        let count = Rc::new(Cell::new(0));
        let mut c = active(&a, full_script(row.clone(), link, count.clone())).await;
        c.command(cmd(1, &row, &lease)).await.unwrap();
        assert_eq!(count.get(), 1);
        let Event::BotCallbackAnswered {
            request,
            key: asked,
            result: Ok(reply),
        } = events.try_recv().unwrap()
        else {
            panic!("missing exact callback receipt")
        };
        assert_eq!((request, asked), (1, key(&row)));
        assert_eq!(
            reply.kind(),
            if link {
                Kind::OmittedAction
            } else {
                Kind::Alert
            }
        );
        assert_eq!(reply.text(), if link { "" } else { "Done" });
        assert_eq!(c.command(cmd(1, &row, &lease)).await, Err(Failure::Stale));
        assert_eq!(count.get(), 1);
        assert!(events.try_recv().is_err() && c.outbox.pending().is_empty());
    }
}
#[tokio::test]
async fn same_mark_changed_callback_bytes_label_or_raw_index_never_dispatch() {
    let original = marked("Next", DATA, false);
    for mode in 0..5 {
        let (a, mut events) = scoped();
        let lease = Arc::new(());
        let mut changed = match mode {
            0 => marked("Next", b"other", false),
            1 => marked("New", DATA, false),
            2 => marked("Next", DATA, true),
            _ => original.clone(),
        };
        if mode == 3 {
            let Some(e::ReplyMarkup::ReplyInlineMarkup(markup)) = &mut changed.reply_markup else {
                panic!()
            };
            markup.rows.remove(0);
        }
        if mode == 4 {
            let Some(e::ReplyMarkup::ReplyInlineMarkup(markup)) = &mut changed.reply_markup else {
                panic!()
            };
            markup.force_reply = true;
        }
        assert_eq!(key(&changed).mark, key(&original).mark, "case {mode}");
        let mut c = active(
            &a,
            scripted(vec![(USER, Ok(rights(0))), (MESSAGE, Ok(rows(changed)))]),
        )
        .await;
        assert!(
            matches!(
                c.command(cmd(1, &original, &lease)).await,
                Err(Failure::Changed | Failure::Denied)
            ),
            "case {mode}"
        );
        assert!(events.try_recv().is_err() && c.outbox.pending().is_empty());
    }
}
#[tokio::test]
async fn bot_protection_or_wrong_actual_owner_rejected_before_private_message_read() {
    let row = marked("Next", DATA, false);
    for mode in 1..=4 {
        let (a, mut events) = scoped();
        let lease = Arc::new(());
        let mut c = active(&a, scripted(vec![(USER, Ok(rights(mode)))])).await;
        assert_eq!(c.command(cmd(1, &row, &lease)).await, Err(Failure::Denied));
        assert!(events.try_recv().is_err());
    }
    let (a, mut events) = scoped();
    let lease = Arc::new(());
    let mut c = active(&a, scripted(vec![])).await;
    c.wire.session.replace_owner(17);
    assert_eq!(c.command(cmd(1, &row, &lease)).await, Err(Failure::Stale));
    assert!(events.try_recv().is_err());
}
#[tokio::test]
async fn visible_pane_and_pending_raw_or_dead_lease_precede_any_rpc() {
    let row = marked("Next", DATA, false);
    for mode in 0..3 {
        let (a, mut events) = scoped();
        let lease = Arc::new(());
        let command = cmd(1, &row, &lease);
        let mut c = active(&a, scripted(vec![])).await;
        let (raw, rx) = mpsc::channel(2);
        c.wire = Wire::fixture_with(c.wire.session.clone(), scripted(vec![]), rx);
        match mode {
            0 => {
                a.shown.send_replace([None, Some(PEER)]);
            }
            1 => {
                raw.try_send(UpdatesLike::ConnectionClosed).unwrap();
            }
            _ => drop(lease),
        }
        assert_eq!(c.command(command).await, Err(Failure::Stale));
        assert!(events.try_recv().is_err());
    }
}
#[tokio::test]
async fn actual_callback_receipt_backpressure_rechecks_owner_order_and_lease() {
    for mode in 0..3 {
        let (mut a, _) = scoped();
        let (tx, mut events) = mpsc::channel(1);
        a.events = tx;
        let row = marked("Next", DATA, false);
        let mut lease = Some(Arc::new(()));
        let command = cmd(1, &row, lease.as_ref().unwrap());
        let mut c = active(&a, scripted(vec![])).await;
        let session = c.wire.session.clone();
        let (raw, rx) = mpsc::channel(2);
        let (done, seen) = tokio::sync::oneshot::channel();
        let done = RefCell::new(Some(done));
        let count = Rc::new(Cell::new(0));
        let script = full_script(row.clone(), false, count.clone());
        c.wire = Wire::fixture_with(
            session.clone(),
            Box::new(move |bytes| {
                let method = u32::from_le_bytes(bytes[..4].try_into().unwrap());
                let reply = script(bytes);
                if method == PRESS {
                    done.borrow_mut().take().unwrap().send(()).unwrap();
                }
                reply
            }),
            rx,
        );
        a.events.try_send(Event::Auth(Auth::Authorized)).unwrap();
        let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            tokio::join!(c.command(command), async {
                seen.await.unwrap();
                tokio::task::yield_now().await;
                match mode {
                    0 => session.replace_owner(17),
                    1 => drop(lease.take()),
                    _ => raw.try_send(UpdatesLike::ConnectionClosed).unwrap(),
                }
                assert!(matches!(events.try_recv(), Ok(Event::Auth(_))));
            })
        })
        .await
        .unwrap();
        result.unwrap();
        assert_eq!(count.get(), 1);
        assert!(
            matches!(events.try_recv(),Ok(Event::BotCallbackAnswered{request:1,key:asked,result:Err(Failure::Unconfirmed)}) if asked==key(&row))
        );
        assert!(events.try_recv().is_err() && c.outbox.pending().is_empty());
    }
}

#[tokio::test]
async fn fresh_foreign_protected_ephemeral_payment_or_nonordinary_message_never_dispatches() {
    let original = marked("Next", DATA, false);
    for mode in 0..9 {
        let (a, mut events) = scoped();
        let lease = Arc::new(());
        let mut changed = original.clone();
        match mode {
            0 => changed.peer_id = t::PeerUser { user_id: 7 }.into(),
            1 => changed.out = true,
            2 => changed.noforwards = true,
            3 => changed.ttl_period = Some(5),
            4 => changed.via_bot_id = Some(7),
            5 => changed.paid_message_stars = Some(10),
            6 => changed.from_scheduled = true,
            7 => changed.from_id = Some(t::PeerUser { user_id: 7 }.into()),
            _ => changed.grouped_id = Some(9001),
        }
        let mut c = active(
            &a,
            scripted(vec![(USER, Ok(rights(0))), (MESSAGE, Ok(rows(changed)))]),
        )
        .await;
        assert_eq!(
            c.command(cmd(1, &original, &lease)).await,
            Err(Failure::Denied),
            "mode {mode}"
        );
        assert!(events.try_recv().is_err() && c.outbox.pending().is_empty());
    }
}

#[tokio::test]
async fn queued_recovery_after_final_rights_prevents_mutation() {
    let (a, mut events) = scoped();
    let row = marked("Next", DATA, false);
    let lease = Arc::new(());
    let mut c = active(&a, scripted(vec![])).await;
    let (raw, rx) = mpsc::channel(2);
    let count = Rc::new(Cell::new(0));
    let observed = count.clone();
    let reads = scripted(vec![
        (USER, Ok(rights(0))),
        (MESSAGE, Ok(rows(row.clone()))),
        (USER, Ok(rights(0))),
    ]);
    c.wire = Wire::fixture_with(
        c.wire.session.clone(),
        Box::new(move |bytes| {
            let result = reads(bytes);
            observed.set(observed.get() + 1);
            if observed.get() == 3 {
                raw.try_send(UpdatesLike::ConnectionClosed).unwrap();
            }
            result
        }),
        rx,
    );
    assert_eq!(c.command(cmd(1, &row, &lease)).await, Err(Failure::Stale));
    assert_eq!(count.get(), 3);
    assert!(events.try_recv().is_err() && c.outbox.pending().is_empty());
}

#[tokio::test]
async fn genuine_transport_failure_after_one_callback_is_not_replayed_or_falsely_confirmed() {
    for failure in [Failure::Timeout, Failure::Revoked] {
        let (a, mut events) = scoped();
        let row = marked("Next", DATA, false);
        let lease = Arc::new(());
        let count = Rc::new(Cell::new(0));
        let observed = count.clone();
        let reads = scripted(vec![
            (USER, Ok(rights(0))),
            (MESSAGE, Ok(rows(row.clone()))),
            (USER, Ok(rights(0))),
        ]);
        let mut c = active(
            &a,
            Box::new(move |bytes| {
                if u32::from_le_bytes(bytes[..4].try_into().unwrap()) == PRESS {
                    assert_typed(&bytes);
                    assert_eq!(observed.get(), 0);
                    observed.set(1);
                    Err(RpcFailure::Other(failure))
                } else {
                    reads(bytes)
                }
            }),
        )
        .await;
        assert_eq!(c.command(cmd(1, &row, &lease)).await, Err(failure));
        assert_eq!(c.command(cmd(1, &row, &lease)).await, Err(Failure::Stale));
        assert_eq!(count.get(), 1);
        assert!(events.try_recv().is_err() && c.outbox.pending().is_empty());
    }
}
