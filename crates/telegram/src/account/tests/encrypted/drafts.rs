// SPDX-License-Identifier: GPL-3.0-or-later
//! Exercise the commit boundary with a synthetic, two-peer draft codec.
use super::*;
use oblique_store::{DraftVersion, Error, PruneDrafts};

const ORIGINAL: &[u8] = br#"{"6":"fixture","7":"other"}"#;
const REMAINING: &[u8] = br#"{"7":"other"}"#;
const REPLACEMENT: &[u8] = br#"{"6":"new","7":"other"}"#;

fn profile(dir: &tempfile::TempDir) -> std::path::PathBuf {
    #[cfg(unix)]
    let base = dir.path().canonicalize().unwrap();
    #[cfg(not(unix))]
    let base = dir.path().to_path_buf();
    base.join("oblique")
}

fn prune(slot: u64, peers: &[i64], bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
    if slot != 2 || peers != [6] || bytes != ORIGINAL {
        return Err(Error::Corrupt);
    }
    Ok(Zeroizing::new(REMAINING.to_vec()))
}

fn send(version: &DraftVersion, codec: PruneDrafts) -> Command {
    Command::Send {
        request: 41,
        peer: PeerId(6),
        text: "fixture".into(),
        reply_to: Some(MessageId(8)),
        options: SendOptions {
            silent: true,
            no_webpage: true,
            schedule_date: None,
        },
        draft: Some((version.at(41), codec)),
    }
}

#[tokio::test]
async fn unsupported_vault_never_falls_back_to_a_separate_outbox_write() {
    let (actor, mut events) = account(Arc::new(TestVault::default()));
    let mut live = authorized_fixture(&actor, scripted(vec![])).await;
    let version = DraftVersion::new(2, 6);
    assert_eq!(
        live.command(send(&version, prune)).await,
        Err(Failure::Vault(VaultError::Unavailable))
    );
    assert!(!version.consumed(41));
    assert!(live.outbox.pending().is_empty());
    assert!(
        actor
            .vault
            .load(actor.id, Record::Outbox)
            .unwrap()
            .is_none()
    );
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn failed_pruning_blocks_the_rpc_and_abort_preserves_later_edits() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::create(&profile(&dir), PASS, PREFS).unwrap());
    let (actor, mut events) = client(&store, 2);
    let version = DraftVersion::new(2, 6);
    let rpc = {
        let store = store.clone();
        let version = version.clone();
        let vault = actor.vault.clone();
        Box::new(move |bytes: Vec<u8>| {
            let sent = f::messages::SendMessage::from_boxed_bytes(&bytes).unwrap();
            assert!(version.consumed(41));
            assert!(!sent.clear_draft);
            assert!(sent.silent && sent.no_webpage);
            assert!(store.read(Data::Drafts(2)).unwrap().unwrap().as_slice() == REMAINING);
            let journal = Outbox::open(vault.clone(), AccountId(2)).unwrap();
            assert!(journal.lookup(sent.random_id).is_some());
            Err(RpcFailure::Other(Failure::Timeout))
        })
    };
    let mut live = authorized_fixture(&actor, rpc).await;
    store.write(Data::Drafts(2), ORIGINAL).unwrap();
    // Neither a mismatched authenticated owner nor a failed draft decoder
    // may commit a journal entry, release a Pending event or reach the wire.
    live.outbox.bind(Some(9)).unwrap();
    assert_eq!(
        live.command(send(&version, prune)).await,
        Err(Failure::Vault(VaultError::Corrupt))
    );
    live.outbox.bind(Some(5)).unwrap();
    assert_eq!(
        live.command(send(&version, |_, _, _| Err(Error::Unavailable)))
            .await,
        Err(Failure::Vault(VaultError::Unavailable))
    );
    assert!(!version.consumed(41));
    assert!(live.outbox.pending().is_empty());
    assert!(store.read(Data::Outbox(2)).unwrap().is_none());
    assert!(store.read(Data::Drafts(2)).unwrap().unwrap().as_slice() == ORIGINAL);
    assert!(events.try_recv().is_err());

    assert_eq!(
        live.command(send(&version, prune)).await,
        Err(Failure::Timeout)
    );
    let Event::Pending {
        request: Some(41),
        random_id,
        ..
    } = events.try_recv().unwrap()
    else {
        panic!("missing staged send")
    };
    store.write(Data::Drafts(2), REPLACEMENT).unwrap();
    live.command(Command::Abort(random_id)).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Aborted(id)) if id == random_id));
    assert!(store.read(Data::Drafts(2)).unwrap().unwrap().as_slice() == REPLACEMENT);
}

#[tokio::test]
async fn shutdown_before_pending_restores_only_the_staged_send_and_other_peer() {
    let dir = tempfile::tempdir().unwrap();
    let root = profile(&dir);
    let id = {
        let store = Arc::new(Store::create(&root, PASS, PREFS).unwrap());
        let (actor, _events) = client(&store, 2);
        let mut live = authorized_fixture(&actor, scripted(vec![])).await;
        let version = DraftVersion::new(2, 6);
        store.write(Data::Drafts(2), ORIGINAL).unwrap();
        // Backpressure prevents Pending delivery. Drop the running command
        // as shutdown would, immediately after the durable commit.
        while actor.events.try_send(Event::Auth(Auth::Authorized)).is_ok() {}
        tokio::select! {
            _ = live.command(send(&version, prune)) => panic!("unexpected completion"),
            _ = async { while !version.consumed(41) { tokio::task::yield_now().await; } } => {}
            _ = tokio::time::sleep(Duration::from_secs(3)) => panic!("send never staged"),
        }
        assert_eq!(live.outbox.pending().len(), 1);
        live.outbox.pending()[0].random_id
    };

    let store = Arc::new(Store::open(&root, PASS, false).unwrap());
    assert!(store.read(Data::Drafts(2)).unwrap().unwrap().as_slice() == REMAINING);
    let (actor, mut events) = client(&store, 2);
    let mut live = actor
        .connect(|session, _, _| {
            Wire::fixture(
                session,
                scripted(vec![
                    (
                        f::users::GetUsers::CONSTRUCTOR_ID,
                        Ok(vec![user(5, true)].to_bytes()),
                    ),
                    (
                        f::messages::SendMessage::CONSTRUCTOR_ID,
                        Ok(e::Updates::UpdateShort(t::UpdateShort {
                            update: t::UpdateMessageId {
                                random_id: id,
                                id: 72,
                            }
                            .into(),
                            date: 1,
                        })
                        .to_bytes()),
                    ),
                ]),
            )
        })
        .await
        .unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::Auth(Auth::Authorized))
    ));
    assert!(matches!(events.try_recv(), Ok(Event::Pending {
        peer: PeerId(6), request: None, random_id, text, reply_to: Some(MessageId(8)),
        options: SendOptions { silent: true, no_webpage: true, schedule_date: None },
    }) if random_id == id && text == "fixture"));
    assert!(events.try_recv().is_err());
    assert_eq!(live.outbox.lookup(id).unwrap().reply_to, Some(MessageId(8)));
    store.write(Data::Drafts(2), REPLACEMENT).unwrap();
    live.command(Command::Retry(id)).await.unwrap();
    assert!(matches!(events.try_recv(), Ok(Event::Sent {random_id, ..}) if random_id == id));
    assert!(
        Outbox::open(actor.vault.clone(), actor.id)
            .unwrap()
            .pending()
            .is_empty()
    );
    assert!(store.read(Data::Drafts(2)).unwrap().unwrap().as_slice() == REPLACEMENT);
}
