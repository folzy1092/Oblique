//! Scripted TL replies are generated locally. The mock Endpoint cannot fall
//! through to a SenderPool, even on an unexpected RPC or a failed assertion.
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use grammers_client::tl::{Deserializable, Identifiable, Serializable, types as t};
use grammers_session::types::PeerInfo;

use super::*;
use crate::wire::Script;
use crate::{Scope, SendOptions, Telegram, VaultError};

type TestRecords = HashMap<(AccountId, Record), Vec<u8>>;

fn disconnected(command: Command) -> Dispatch {
    Dispatch {
        observed: 0,
        history_seen: 0,
        command,
    }
}

#[derive(Default)]
struct TestVault {
    records: Mutex<TestRecords>,
    reject: AtomicBool,
    /// It cannot be erased.
    stuck: Mutex<Option<Record>>,
    commits: AtomicUsize,
}

fn check_binding(
    records: &TestRecords,
    id: AccountId,
    expected: Option<i64>,
) -> Result<bool, VaultError> {
    let decode = |bytes: &[u8]| {
        let raw = bytes.try_into().ok()?;
        let id = i64::from_le_bytes(raw);
        Id::user(id).map(|_| id)
    };
    let saved = records
        .get(&(id, Record::Owner))
        .map(|v| decode(v).ok_or(VaultError::Corrupt))
        .transpose()?;
    if saved.is_none() && records.contains_key(&(id, Record::Session)) {
        return Err(VaultError::Corrupt);
    }
    if expected.is_some() && saved.is_some() && saved != expected {
        return Ok(false);
    }
    for (&(other, record), bytes) in records {
        if other != id && record == Record::Owner {
            match decode(bytes) {
                None if saved.is_none() => return Err(VaultError::Corrupt),
                Some(found) if Some(found) == expected.or(saved) => return Ok(false),
                _ => {}
            }
        }
    }
    Ok(true)
}

impl Vault for TestVault {
    fn verify_owner(&self, id: AccountId, owner: Option<i64>) -> Result<bool, VaultError> {
        let records = self.records.lock().unwrap();
        if records.contains_key(&(id, Record::Session)) != owner.is_some() {
            return Err(VaultError::Corrupt);
        }
        check_binding(&records, id, owner)
    }

    fn publish_session(
        &self,
        id: AccountId,
        owner: i64,
        session: &[u8],
    ) -> Result<bool, VaultError> {
        if self.reject.load(Ordering::Relaxed) {
            return Err(VaultError::Unavailable);
        }
        if Id::user(owner).is_none() || session.is_empty() {
            return Err(VaultError::Corrupt);
        }
        let mut records = self.records.lock().unwrap();
        if !check_binding(&records, id, Some(owner))? {
            return Ok(false);
        }
        records
            .entry((id, Record::Owner))
            .or_insert_with(|| owner.to_le_bytes().to_vec());
        records.insert((id, Record::Session), session.to_vec());
        Ok(true)
    }

    fn load(
        &self,
        id: AccountId,
        record: Record,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError> {
        Ok(self
            .records
            .lock()
            .unwrap()
            .get(&(id, record))
            .cloned()
            .map(Zeroizing::new))
    }
    fn commit(&self, id: AccountId, record: Record, bytes: &[u8]) -> Result<(), VaultError> {
        if self.reject.load(Ordering::Relaxed) {
            return Err(VaultError::Unavailable);
        }
        self.commits.fetch_add(1, Ordering::Relaxed);
        self.records
            .lock()
            .unwrap()
            .insert((id, record), bytes.to_vec());
        Ok(())
    }
    fn erase(&self, id: AccountId, record: Record) -> Result<(), VaultError> {
        if *self.stuck.lock().unwrap() == Some(record) {
            return Err(VaultError::Unavailable);
        }
        self.records.lock().unwrap().remove(&(id, record));
        Ok(())
    }
}

fn credentials() -> Credentials {
    Credentials::new(1, "0".repeat(32)).unwrap()
}

fn account(vault: Arc<TestVault>) -> (Account, mpsc::Receiver<Event>) {
    let (tx, rx) = mpsc::channel(64);
    (
        Account::new(AccountId(2), vault, credentials(), Network::default(), tx),
        rx,
    )
}

fn scripted(script: Vec<(u32, Result<Vec<u8>, RpcFailure>)>) -> Script {
    let queue = RefCell::new(VecDeque::from(script));
    Box::new(move |bytes| {
        let (constructor, response) = queue.borrow_mut().pop_front().expect("unexpected RPC");
        assert_eq!(
            u32::from_le_bytes(bytes[0..4].try_into().unwrap()),
            constructor
        );
        response
    })
}

fn fixture(account: &Account, script: Script) -> Connected<'_> {
    let session = Arc::new(AccountSession::open(account.vault.as_ref(), account.id, 1).unwrap());
    let wire = Wire::fixture(session, script);
    let outbox = Outbox::open(account.vault.clone(), account.id).unwrap();
    Connected::new(account, wire, outbox)
}

fn user(id: i64, me: bool) -> e::User {
    // Bare user with no optional fields. Populate only fixture data.
    let mut bare = vec![0; 8];
    bare.extend_from_slice(&id.to_le_bytes());
    let mut user = t::User::from_bytes(&bare).unwrap();
    user.is_self = me;
    user.access_hash = Some(0);
    user.first_name = Some("Local fixture".to_owned());
    user.into()
}

fn peer() -> e::Peer {
    t::PeerUser { user_id: 6 }.into()
}

fn text(id: i32) -> t::Message {
    let mut bare = vec![0; 8];
    bare.extend_from_slice(&id.to_le_bytes());
    bare.extend_from_slice(&peer().to_bytes());
    bare.extend_from_slice(&123i32.to_le_bytes());
    bare.extend_from_slice(&"test".to_owned().to_bytes());
    t::Message::from_bytes(&bare).unwrap()
}

fn state() -> t::updates::State {
    t::updates::State {
        pts: 10,
        date: 5,
        seq: 3,
        qts: 0,
        unread_count: 1,
    }
}

fn sent_code() -> e::auth::SentCode {
    t::auth::SentCode {
        r#type: t::auth::SentCodeTypeApp { length: 4 }.into(),
        phone_code_hash: "fixture".to_owned(),
        next_type: None,
        timeout: None,
    }
    .into()
}

async fn synthetic_dc(connection: &Connected<'_>) {
    let session = &connection.wire.session;
    let mut option = session
        .dc_option(session.home_dc_id().unwrap())
        .unwrap()
        .unwrap();
    option.auth_key = Some([0; 256]);
    session.set_dc_option(&option).await.unwrap();
}

async fn prepared_fixture(account: &Account, owner: i64, script: Script) -> Connected<'_> {
    let mut c = fixture(account, script);
    synthetic_dc(&c).await;
    c.wire
        .session
        .cache_peers(vec![
            PeerInfo::from(user(owner, true)),
            PeerInfo::from(user(6, false)),
        ])
        .await
        .unwrap();
    c.outbox.bind(Some(owner)).unwrap();
    c.boxes.set_state(state());
    c.wire
        .session
        .set_update_state(UpdateState::All(c.boxes.session_state()))
        .await
        .unwrap();
    c
}

async fn authorized_fixture(account: &Account, script: Script) -> Connected<'_> {
    let mut c = prepared_fixture(account, 5, script).await;
    c.wire.session.publish(account.vault.as_ref(), 5).unwrap();
    c.auth = Auth::Authorized;
    c
}

// Opt-in only: these scoped read tests model a live update subscription.
// Other tests intentionally exercise a receiver whose producer is gone.
async fn active_read_fixture(account: &Account, rpc: Script) -> Connected<'_> {
    let mut c = authorized_fixture(account, scripted(vec![])).await;
    c.wire = Wire::fixture_active(c.wire.session.clone(), rpc);
    c
}

#[tokio::test]
async fn phone_wrong_code_password_and_cancel_are_separate_steps() {
    let (account, _) = account(Arc::new(TestVault::default()));
    let (tx, mut events) = mpsc::channel(32);
    let account = Account {
        events: tx,
        ..account
    };
    let mut c = fixture(
        &account,
        scripted(vec![
            (
                f::auth::SendCode::CONSTRUCTOR_ID,
                Ok(sent_code().to_bytes()),
            ),
            (
                f::auth::SignIn::CONSTRUCTOR_ID,
                Err(RpcFailure::Other(Failure::InvalidCode)),
            ),
            (f::auth::SignIn::CONSTRUCTOR_ID, Err(RpcFailure::Password)),
        ]),
    );
    account.login.begin();
    c.transition(Auth::Login).await.unwrap();
    assert_eq!(
        c.command(Command::SubmitCode("0".into())).await,
        Err(Failure::State)
    );
    c.command(Command::RequestCode("00000".into()))
        .await
        .unwrap();
    assert_eq!(
        c.command(Command::SubmitCode("1".into())).await,
        Err(Failure::InvalidCode)
    );
    assert_eq!(c.auth, Auth::Code);
    c.command(Command::SubmitCode("2".into())).await.unwrap();
    assert!(c.challenge.is_none());
    assert_eq!(c.auth, Auth::Password);
    assert_eq!(
        c.command(Command::Dialogs { archived: false }).await,
        Err(Failure::State)
    );
    let (_tx, mut commands) = mpsc::channel(1);
    account.login.cancel().unwrap();
    account
        .cancel_login(c, &mut commands, false, None)
        .await
        .unwrap();
    let mut c = account
        .connect(|session, _, _| {
            Wire::fixture(
                session,
                scripted(vec![
                    (
                        f::auth::SendCode::CONSTRUCTOR_ID,
                        Ok(sent_code().to_bytes()),
                    ),
                    (f::auth::CancelCode::CONSTRUCTOR_ID, Ok(true.to_bytes())),
                ]),
            )
        })
        .await
        .unwrap();
    c.command(Command::RequestCode("00000".into()))
        .await
        .unwrap();
    account.login.cancel().unwrap();
    account
        .cancel_login(c, &mut commands, false, None)
        .await
        .unwrap();
    for expected in [
        Auth::Login,
        Auth::Code,
        Auth::Password,
        Auth::Offline,
        Auth::Login,
        Auth::Code,
        Auth::Offline,
    ] {
        assert!(matches!(events.try_recv(),Ok(Event::Auth(actual)) if actual==expected));
    }
    assert!(
        account
            .vault
            .load(account.id, Record::Session)
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn qr_authorization_to_dialog_history_and_restart() {
    let vault = Arc::new(TestVault::default());
    let (account, mut events) = account(vault.clone());
    let auth = e::auth::LoginToken::Success(t::auth::LoginTokenSuccess {
        authorization: t::auth::Authorization {
            setup_password_required: false,
            otherwise_relogin_days: None,
            tmp_sessions: None,
            future_auth_token: None,
            user: user(5, true),
        }
        .into(),
    });
    let dialogs = e::messages::Dialogs::Dialogs(t::messages::Dialogs {
        dialogs: vec![
            t::Dialog {
                peer: peer(),
                top_message: 43,
                pinned: false,
                unread_mark: false,
                view_forum_as_messages: false,
                read_inbox_max_id: 42,
                read_outbox_max_id: 0,
                unread_count: 1,
                unread_mentions_count: 0,
                unread_reactions_count: 0,
                unread_poll_votes_count: 0,
                notify_settings: t::PeerNotifySettings::from_bytes(&[0; 4]).unwrap().into(),
                pts: None,
                draft: None,
                folder_id: Some(1),
                ttl_period: None,
            }
            .into(),
        ],
        messages: vec![text(43).into()],
        users: vec![user(6, false)],
        chats: Vec::new(),
    });
    let mut protected = text(40);
    protected.noforwards = true;
    let mut ttl = text(41);
    ttl.ttl_period = Some(60);
    let messages = e::messages::Messages::Messages(t::messages::Messages {
        messages: vec![
            text(43).into(),
            text(42).into(),
            text(42).into(),
            ttl.into(),
            protected.into(),
        ],
        users: vec![],
        chats: vec![],
        topics: vec![],
    });
    let mut c = fixture(
        &account,
        scripted(vec![
            (
                f::auth::ExportLoginToken::CONSTRUCTOR_ID,
                Ok(auth.to_bytes()),
            ),
            (
                f::users::GetUsers::CONSTRUCTOR_ID,
                Ok(vec![user(5, true)].to_bytes()),
            ),
            (
                f::updates::GetState::CONSTRUCTOR_ID,
                Ok(e::updates::State::State(state()).to_bytes()),
            ),
            (
                f::messages::GetDialogs::CONSTRUCTOR_ID,
                Ok(dialogs.to_bytes()),
            ),
            (
                f::messages::GetHistory::CONSTRUCTOR_ID,
                Ok(messages.to_bytes()),
            ),
        ]),
    );
    synthetic_dc(&c).await;
    c.auth = Auth::Login;
    c.command(Command::LoginQr).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Auth(Auth::Authorized))
    ));
    c.command(Command::Dialogs { archived: true })
        .await
        .unwrap();
    let Event::Dialogs {
        archived: true,
        dialogs: list,
        more: false,
    } = events.try_recv().unwrap()
    else {
        panic!()
    };
    assert_eq!(list.len(), 1);
    assert!(list[0].archived);
    assert_eq!(list[0].peer, PeerId(6));
    assert_eq!(list[0].unread, 1);
    assert_eq!(list[0].top_message, MessageId(43));
    assert_eq!(list[0].read_inbox_max_id, MessageId(42));
    account.shown.send_replace([Some(list[0].peer), None]);
    c.command(Command::History {
        request: 1,
        peer: list[0].peer,
        before: None,
    })
    .await
    .unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Presence(_))));
    let Event::History { messages, .. } = events.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(
        messages.iter().map(|m| m.id.0).collect::<Vec<_>>(),
        [40, 41, 42, 43]
    );
    drop(c);
    let mut restored = fixture(
        &account,
        scripted(vec![
            (
                f::users::GetUsers::CONSTRUCTOR_ID,
                Ok(vec![user(5, true)].to_bytes()),
            ),
            (
                f::updates::GetDifference::CONSTRUCTOR_ID,
                Ok(
                    e::updates::Difference::Empty(t::updates::DifferenceEmpty { date: 6, seq: 4 })
                        .to_bytes(),
                ),
            ),
        ]),
    );
    restored.authorize(Proof::Restore).await.unwrap();
    assert_eq!(restored.wire.session.owner().unwrap(), Some(5));
    restored.sync().await.unwrap();
    restored.flush().await.unwrap();
    assert_eq!(restored.wire.session.updates_state().await.unwrap().seq, 4);
    let mut wrong = fixture(
        &account,
        scripted(vec![(
            f::users::GetUsers::CONSTRUCTOR_ID,
            Ok(vec![user(7, true)].to_bytes()),
        )]),
    );
    assert_eq!(
        wrong.authorize(Proof::Restore).await,
        Err(Failure::Identity)
    );
    assert!(AccountSession::open(vault.as_ref(), account.id, 2).is_err());
    let stored = vault.load(account.id, Record::Session).unwrap().unwrap();
    vault
        .commit(AccountId(4), Record::Session, &stored)
        .unwrap();
    assert!(AccountSession::open(vault.as_ref(), AccountId(4), 1).is_err());
    vault
        .commit(account.id, Record::Session, &stored[..5])
        .unwrap();
    assert!(AccountSession::open(vault.as_ref(), account.id, 1).is_err());
}

#[test]
fn legacy_outbox_defaults_only_when_options_are_absent() {
    let account = AccountId(2);
    let vault = Arc::new(TestVault::default());
    let mut data = serde_json::json!({
        "version": 1, "account": 2, "owner": 5, "retry_until": 0,
        "pending": [{"peer": 6, "random_id": 42, "text": "old", "reply_to": null}]
    });
    let open = |data: &serde_json::Value| {
        vault
            .commit(account, Record::Outbox, &serde_json::to_vec(data).unwrap())
            .unwrap();
        Outbox::open(vault.clone(), account)
    };
    let mut outbox = open(&data).unwrap();
    let options = SendOptions {
        silent: true,
        no_webpage: false,
        schedule_date: None,
    };
    let id = outbox
        .stage(PeerId(6), "new".into(), None, options, None)
        .unwrap();
    let restored = Outbox::open(vault.clone(), account).unwrap();
    assert_eq!(restored.lookup(42).unwrap().options, SendOptions::default());
    assert_eq!(restored.lookup(id).unwrap().options, options);
    let encoded = vault.load(account, Record::Outbox).unwrap().unwrap();
    let journal: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(journal["pending"][0], data["pending"][0]);

    for invalid in [
        serde_json::json!(null),
        serde_json::json!({"silent": true}),
        serde_json::json!({"silent": true, "no_webpage": false, "unknown": true}),
        serde_json::json!({"silent": true, "no_webpage": false, "schedule_date": null}),
        serde_json::json!({"silent": true, "no_webpage": false, "schedule_date": 0}),
    ] {
        data["pending"][0]["options"] = invalid;
        assert!(matches!(
            open(&data),
            Err(Failure::Vault(VaultError::Corrupt))
        ));
    }
}

#[tokio::test]
async fn failed_send_restart_and_retry_reuse_the_durable_intent() {
    for silent in [false, true] {
        for no_webpage in [false, true] {
            check_retry(SendOptions {
                silent,
                no_webpage,
                schedule_date: None,
            })
            .await;
        }
    }
}

#[tokio::test]
async fn scheduled_send_retries_the_exact_date_and_never_acks_a_live_message() {
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    check_retry(SendOptions {
        silent: true,
        no_webpage: true,
        schedule_date: Some(i32::try_from(now + 600).unwrap()),
    })
    .await;
}

#[tokio::test]
async fn expired_schedule_never_reaches_wire_and_remains_abortable() {
    let vault = Arc::new(TestVault::default());
    let (a, mut events) = account(vault.clone());
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let now = i32::try_from(
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap();
    for date in [now - 1, now + 30, now + 31 * 86400, i32::MAX] {
        assert_eq!(
            c.command(Command::Send {
                request: 1,
                peer: PeerId(6),
                text: "late".to_owned(),
                reply_to: None,
                options: SendOptions {
                    schedule_date: Some(date),
                    ..Default::default()
                },
                draft: None,
            })
            .await,
            Err(Failure::Schedule)
        );
    }
    assert!(events.try_recv().is_err());
    assert!(vault.load(a.id, Record::Outbox).unwrap().is_none());
    drop(c);
    // Simulate reopening after the original time. Never retry as an instant message.
    let journal = serde_json::json!({
        "version": 1, "account": 2, "owner": 5, "retry_until": 0,
        "pending": [{"peer": 6, "random_id": 42, "text": "old", "reply_to": null,
            "options": {"silent":false,"no_webpage":true,"schedule_date":now - 1}}]
    });
    vault
        .commit(a.id, Record::Outbox, &serde_json::to_vec(&journal).unwrap())
        .unwrap();
    let mut c = fixture(&a, scripted(vec![]));
    c.outbox.bind(Some(5)).unwrap();
    c.auth = Auth::Authorized;
    assert_eq!(c.command(Command::Retry(42)).await, Err(Failure::Schedule));
    assert!(
        Outbox::open(vault.clone(), a.id)
            .unwrap()
            .lookup(42)
            .is_some()
    );
    c.command(Command::Abort(42)).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Aborted(42))));
    assert!(Outbox::open(vault, a.id).unwrap().pending().is_empty());
}

async fn check_retry(options: SendOptions) {
    let vault = Arc::new(TestVault::default());
    let (account, mut events) = account(vault.clone());
    let trace = Rc::new(RefCell::new(Vec::new()));
    let transport = |fail| {
        let trace = trace.clone();
        let vault = vault.clone();
        Box::new(move |bytes: Vec<u8>| {
            let sent = f::messages::SendMessage::from_boxed_bytes(&bytes).unwrap();
            let outbox = Outbox::open(vault.clone(), AccountId(2)).unwrap();
            let intent = outbox
                .lookup(sent.random_id)
                .expect("durability before RPC");
            assert_eq!(intent.peer, PeerId(6));
            assert_eq!(intent.options, options);
            assert_eq!(sent.silent, options.silent);
            assert_eq!(sent.no_webpage, options.no_webpage);
            assert_eq!(sent.schedule_date, options.schedule_date);
            assert!(sent.schedule_repeat_period.is_none());
            assert_eq!(sent.message, "https://example.invalid/fixture");
            assert!(sent.allow_paid_stars.is_none() && !sent.allow_paid_floodskip);
            assert!(sent.reply_to.is_some());
            trace.borrow_mut().push(sent.random_id);
            if fail {
                return Err(RpcFailure::Other(Failure::Timeout));
            }
            Ok(
                e::Updates::UpdateShortSentMessage(t::UpdateShortSentMessage {
                    out: true,
                    id: 72,
                    pts: 11,
                    pts_count: 1,
                    date: 42,
                    media: None,
                    entities: None,
                    ttl_period: None,
                })
                .to_bytes(),
            )
        }) as Script
    };
    let mut c = authorized_fixture(&account, transport(true)).await;
    let send = || Command::Send {
        request: 1,
        peer: PeerId(6),
        text: "https://example.invalid/fixture".into(),
        reply_to: Some(MessageId(1)),
        options,
        draft: None,
    };
    vault.reject.store(true, Ordering::Relaxed);
    assert_eq!(
        c.command(send()).await,
        Err(Failure::Vault(VaultError::Unavailable))
    );
    assert!(trace.borrow().is_empty());
    assert!(c.outbox.pending().is_empty());
    vault.reject.store(false, Ordering::Relaxed);
    assert_eq!(c.command(send()).await, Err(Failure::Timeout));
    let Event::Pending {
        random_id,
        request: Some(1),
        options: pending_options,
        ..
    } = events.try_recv().unwrap()
    else {
        panic!()
    };
    assert_eq!(pending_options, options);
    drop(c);
    let mut c = fixture(&account, transport(false));
    assert_eq!(trace.borrow().len(), 1);
    assert_eq!(c.outbox.bind(Some(7)), Err(Failure::Identity));
    c.outbox.bind(Some(5)).unwrap();
    c.auth = Auth::Authorized;
    c.command(Command::Retry(random_id)).await.unwrap();
    c.ack(random_id, MessageId(72)).await.unwrap();
    assert_eq!(
        c.command(Command::Retry(random_id)).await,
        Err(Failure::State)
    );
    assert_eq!(&*trace.borrow(), &[random_id, random_id]);
    if let Some(expected) = options.schedule_date {
        assert!(matches!(events.try_recv(), Ok(Event::ScheduleAccepted {
            peer: PeerId(6), random_id: ack, schedule_date,
        }) if ack == random_id && schedule_date == expected));
    } else {
        assert!(matches!(
            events.try_recv(),
            Ok(Event::Sent {
                id: MessageId(72),
                ..
            })
        ));
        assert!(matches!(
            events.try_recv(),
            Ok(Event::SentAt {
                peer: PeerId(6),
                id: MessageId(72),
                date: 42,
                ..
            })
        ));
    }
    assert!(events.try_recv().is_err());
    assert!(
        Outbox::open(vault, account.id)
            .unwrap()
            .pending()
            .is_empty()
    );
}

#[tokio::test]
async fn flood_wait_survives_restart_and_abort_is_local() {
    let vault = Arc::new(TestVault::default());
    let (account, mut events) = account(vault.clone());
    let mut c = authorized_fixture(&account, scripted(vec![])).await;
    let id = c
        .outbox
        .stage(
            PeerId(6),
            "fixture".into(),
            None,
            SendOptions::default(),
            None,
        )
        .unwrap();
    c.outbox.defer(3600).unwrap();
    assert!(matches!(
        c.command(Command::Retry(id)).await,
        Err(Failure::FloodWait(_))
    ));
    c.command(Command::Abort(id)).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Aborted(found)) if found == id));
    let restored = Outbox::open(vault, account.id).unwrap();
    assert!(restored.pending().is_empty());
    assert!(matches!(restored.check_wait(), Err(Failure::FloodWait(_))));
}

#[tokio::test]
async fn duplicates_out_of_order_updates_and_gaps_follow_telegram_state() {
    let (account, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&account, scripted(vec![])).await;
    let incoming = |pts| {
        Input::Update(Box::new(UpdatesLike::Updates(e::Updates::UpdateShort(
            t::UpdateShort {
                update: t::UpdateDeleteMessages {
                    messages: vec![pts],
                    pts,
                    pts_count: 1,
                }
                .into(),
                date: 77,
            },
        ))))
    };
    c.process(incoming(12)).await.unwrap();
    assert!(events.try_recv().is_err());
    c.process(incoming(11)).await.unwrap();
    c.process(incoming(11)).await.unwrap();
    c.process(incoming(12)).await.unwrap();
    for expected in [11, 12] {
        assert!(
            matches!(events.try_recv(),Ok(Event::Deleted {peer:None,ids}) if ids==[MessageId(expected)])
        );
    }
    assert!(events.try_recv().is_err());
    c.process(Input::Update(Box::new(UpdatesLike::Updates(
        e::Updates::TooLong,
    ))))
    .await
    .unwrap();
    assert_eq!(c.boxes.get_difference().unwrap().pts, 12);
}

#[test]
fn offline_worker_rejects_stale_dispatch_and_cancels_with_backpressure() {
    let scope = Scope {
        account: AccountId(2),
        generation: 7,
    };
    let vault = Arc::new(TestVault::default());
    let mut worker = Telegram::new(scope, vault.clone(), credentials()).unwrap();
    assert!(matches!(
        worker.poll_scoped(Scope {
            generation: 8,
            ..scope
        }),
        Err(Failure::Stale)
    ));
    assert_eq!(
        worker.submit(
            Scope {
                generation: 8,
                ..scope
            },
            Command::Connect
        ),
        Err(Failure::Stale)
    );
    assert_eq!(
        worker.submit(
            Scope {
                account: AccountId(3),
                ..scope
            },
            Command::Logout
        ),
        Err(Failure::Stale)
    );
    assert_eq!(
        worker.submit(scope, Command::RequestCode("invalid".into())),
        Err(Failure::Input)
    );
    assert_eq!(
        worker.submit(
            scope,
            Command::Read {
                request: 2,
                peer: PeerId(6),
                through: MessageId(0)
            }
        ),
        Err(Failure::Input)
    );
    assert_eq!(
        worker.submit(
            scope,
            Command::Send {
                request: 1,
                peer: PeerId(6),
                text: "🙂".repeat(2049),
                reply_to: None,
                options: SendOptions::default(),
                draft: None,
            }
        ),
        Err(Failure::Input)
    );
    for _ in 0..1000 {
        if worker.submit(scope, Command::Dialogs { archived: false }) == Err(Failure::Busy) {
            break;
        }
    }
    worker.shutdown().unwrap();
    assert!(vault.records.lock().unwrap().is_empty());
}

#[tokio::test]
async fn restore_cannot_reset_flood_wait() {
    let vault = Arc::new(TestVault::default());
    let (account, _events) = account(vault.clone());
    drop(authorized_fixture(&account, scripted(vec![])).await);
    let mut c = fixture(
        &account,
        scripted(vec![(
            f::users::GetUsers::CONSTRUCTOR_ID,
            Err(RpcFailure::Other(Failure::FloodWait(90))),
        )]),
    );
    assert_eq!(c.restore().await, Err(Failure::FloodWait(90)));
    drop(c);
    assert!(matches!(
        Outbox::open(vault, account.id).unwrap().check_wait(),
        Err(Failure::FloodWait(1..=90))
    ));
}

#[tokio::test]
async fn qr_refresh_and_dc_redirect_are_bounded() {
    let (account, mut events) = account(Arc::new(TestVault::default()));
    let migration = e::auth::LoginToken::MigrateTo(t::auth::LoginTokenMigrateTo {
        dc_id: 1,
        token: vec![0; 32],
    });
    let expires = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i32
        + 45;
    let token = e::auth::LoginToken::Token(t::auth::LoginToken {
        expires,
        token: vec![0; 32],
    });
    let mut c = fixture(
        &account,
        scripted(vec![
            (
                f::auth::ExportLoginToken::CONSTRUCTOR_ID,
                Ok(token.to_bytes()),
            ),
            (
                f::auth::ExportLoginToken::CONSTRUCTOR_ID,
                Ok(token.to_bytes()),
            ),
            (
                f::auth::ExportLoginToken::CONSTRUCTOR_ID,
                Ok(migration.to_bytes()),
            ),
            (
                f::auth::ImportLoginToken::CONSTRUCTOR_ID,
                Err(RpcFailure::Password),
            ),
        ]),
    );
    c.auth = Auth::Login;
    c.wire.session.set_home_dc_id(2).await.unwrap();
    c.command(Command::LoginQr).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Auth(Auth::Qr))));
    assert!(matches!(events.try_recv(), Ok(Event::Qr(_))));
    c.command(Command::LoginQr).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Auth(Auth::Qr))));
    assert!(matches!(events.try_recv(), Ok(Event::Qr(_))));
    c.process(Input::Update(Box::new(UpdatesLike::Updates(
        e::Updates::UpdateShort(t::UpdateShort {
            update: e::Update::LoginToken,
            date: 123,
        }),
    ))))
    .await
    .unwrap();
    assert_eq!(c.auth, Auth::Password);
    assert!(c.refresh.is_none());
    assert_eq!(c.wire.session.home_dc_id().unwrap(), 1);
    assert_eq!(c.wire.migrate(0).await, Err(Failure::Protocol));
    assert_eq!(c.wire.migrate(1).await, Err(Failure::Protocol));
}

#[tokio::test]
async fn redraw_only_follows_successful_event_publication() {
    let (mut worker, mut rx) = account(Arc::new(TestVault::default()));
    let wake = Arc::new(AtomicBool::new(false));
    let observed = wake.clone();
    worker.wake = Some(Arc::new(move || observed.store(true, Ordering::Release)));
    assert!(!wake.load(Ordering::Acquire));
    worker.emit(Event::Auth(Auth::Offline)).await.unwrap();
    assert!(wake.swap(false, Ordering::AcqRel));
    assert!(matches!(rx.try_recv(), Ok(Event::Auth(Auth::Offline))));
    drop(rx);
    assert_eq!(
        worker.emit(Event::Auth(Auth::Offline)).await,
        Err(Failure::Stopped)
    );
    assert!(!wake.load(Ordering::Acquire));
}

#[tokio::test]
async fn slot_cannot_show_drafts_to_a_different_owner_after_logout() {
    let vault = Arc::new(TestVault::default());
    let (client, _) = account(vault.clone());
    let initial = prepared_fixture(&client, 4, scripted(vec![])).await;
    let publish = |owner| initial.wire.session.publish(vault.as_ref(), owner);
    assert_eq!(publish(0), Err(Failure::Identity));
    assert_eq!(publish(9), Err(Failure::Identity));
    vault.reject.store(true, Ordering::Relaxed);
    assert_eq!(publish(4), Err(Failure::Vault(VaultError::Unavailable)));
    assert!(vault.records.lock().unwrap().is_empty());
    vault.reject.store(false, Ordering::Relaxed);
    publish(4).unwrap();
    drop(initial);
    vault.erase(client.id, Record::Session).unwrap();
    vault.erase(client.id, Record::Outbox).unwrap();
    let (new_client, _) = account(vault.clone());
    let wrong = prepared_fixture(&new_client, 9, scripted(vec![])).await;
    assert_eq!(
        wrong.wire.session.publish(vault.as_ref(), 9),
        Err(Failure::Identity)
    );
    assert!(vault.load(client.id, Record::Session).unwrap().is_none());
    let same = prepared_fixture(&new_client, 4, scripted(vec![])).await;
    same.wire.session.publish(vault.as_ref(), 4).unwrap();
}

mod answered;
mod bot_callback;
mod calls;
mod cancel;
mod channel_create;
mod channel_recovery;
mod channel_updates;
mod chat_removal;
mod cloud_drafts;
mod common_updates;
mod confirmation;
mod contacts;
mod documents;
mod empty_channel;
mod encrypted;
mod every_message;
mod folders;
mod forum_history;
mod forum_topics;
mod forward;
mod global_search;
mod group_create;
mod group_invite;
mod history_cursor;
mod link;
mod marks;
mod message_delete;
mod message_link;
mod moderation;
mod mutations;
mod mute;
mod mute_change;
mod notify_defaults;
mod paging;
mod peer_cache;
mod peer_dialog;
mod people;
mod pictures;
mod pins;
mod polls;
mod preflight;
mod profile;
mod qr_time;
mod quote_reply;
mod reaction_counts;
mod reaction_send;
mod receipts;
mod recovery_backoff;
mod recovery_isolation;
mod self_profile_edit;
mod sent_author;
mod shared_history;
mod shot;
mod strangers;
mod sync_recovery;
mod typing;
mod unread_mark;
