// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use grammers_session::types::PeerAuth;

fn channel(id: i64, valid: bool) -> PeerInfo {
    PeerInfo::Channel {
        id,
        auth: valid.then_some(PeerAuth::from_hash(17)),
        kind: None,
    }
}

fn channel_id(id: i64) -> Id {
    Id::channel(id).unwrap()
}

fn cardinality(cache: &Retention, peers: &HashMap<Id, PeerInfo>) {
    let slots = cache
        .ordinary
        .iter()
        .chain(&cache.visible)
        .chain(&cache.channels);
    assert_eq!(slots.clone().count(), MAX_PEERS);
    assert_eq!(
        slots.copied().collect::<HashSet<_>>(),
        peers.keys().copied().collect()
    );
    assert!(cache.unsaved.len() <= MAX_PEERS);
}

#[test]
fn saturated_channels_skip_participants_without_rescanning_or_losing_mandatory_peers() {
    let mut cache = Retention::default();
    let mut peers = HashMap::new();
    for id in 1..=MAX_PEERS as i64 {
        cache
            .cache(&mut peers, None, channel_id(id), channel(id, true))
            .unwrap();
    }
    for id in 1..=40_000 {
        cache
            .cache(
                &mut peers,
                None,
                Id::chat(id).unwrap(),
                PeerInfo::Chat { id },
            )
            .unwrap();
    }
    assert!(cache.ordinary.is_empty() && cache.visible.is_empty());
    assert_eq!(cache.channels.len(), MAX_PEERS);
    assert_eq!(cache.revision, MAX_PEERS as u64);

    cache.pending.insert(channel_id(1));
    cache.open.push_back(channel_id(2));
    let owner = Id::user(5).unwrap();
    cache
        .cache(
            &mut peers,
            Some(owner),
            owner,
            PeerInfo::User {
                id: 5,
                auth: Some(PeerAuth::default()),
                is_self: Some(true),
                bot: Some(false),
            },
        )
        .unwrap();
    assert!(peers.contains_key(&owner));
    assert!(peers.contains_key(&channel_id(1)));
    assert!(peers.contains_key(&channel_id(2)));
    assert!(!peers.contains_key(&channel_id(3)));
    cardinality(&cache, &peers);
}

#[test]
fn incomplete_visible_and_overflow_channels_gain_protection_when_resolvable() {
    let mut cache = Retention::default();
    let mut peers = HashMap::new();
    for id in 1..=MAX_PEERS as i64 + 1 {
        cache.dialogs.insert(channel_id(id), None);
        cache
            .cache(&mut peers, None, channel_id(id), channel(id, false))
            .unwrap();
    }
    let overflow = channel_id(MAX_PEERS as i64 + 1);
    assert_eq!(cache.visible.len(), MAX_PEERS);
    assert!(cache.dialog(overflow).is_some());
    for id in [1, MAX_PEERS as i64 + 1] {
        cache
            .cache(&mut peers, None, channel_id(id), channel(id, true))
            .unwrap();
        cache
            .cache(&mut peers, None, channel_id(id), channel(id, false))
            .unwrap();
    }
    // The former overflow dialog displaced a min channel, not channel 1.
    assert!(recoverable(&peers[&channel_id(1)]));
    assert!(recoverable(&peers[&overflow]));
    assert!(cache.dialog(overflow).is_none());
    assert!(cache.dialog(channel_id(2)).is_some());
    cardinality(&cache, &peers);
}

#[test]
fn an_incomplete_channel_is_still_an_ordinary_eviction_candidate() {
    let mut cache = Retention::default();
    let mut peers = HashMap::new();
    for id in 1..=MAX_PEERS as i64 {
        peers.insert(channel_id(id), channel(id, id != 34));
    }
    cache.restore(peers.keys().copied());
    let incoming = Id::chat(9).unwrap();
    cache
        .cache(&mut peers, None, incoming, PeerInfo::Chat { id: 9 })
        .unwrap();
    assert!(peers.contains_key(&incoming));
    assert!(!peers.contains_key(&channel_id(34)));
    cardinality(&cache, &peers);
}
