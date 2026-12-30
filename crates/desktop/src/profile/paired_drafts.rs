// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic snapshots only. No account or profile needs to be opened.
use super::*;
use tg::PeerId;

const SLOT: u64 = 4;
const CHAT: PeerId = PeerId(-555);
const V1: &str = r#"{"version":1,"slot":4,"drafts":{"-555":"Я🌕","9":"ещё"},"view":{"primary":{"peer":-555,"anchor":[9,0.75]},"secondary":{"peer":9,"anchor":[3,1.25]},"cursors":{"-555":2,"9":1}}}"#;

fn json(bytes: &[u8]) -> serde_json::Value {
    serde_json::from_slice(bytes).unwrap()
}

#[test]
fn legacy_and_single_drafts_stay_at_v1_until_a_pair_is_written() {
    let legacy = r#"{"-555":"Я🌕"}"#.as_bytes();
    let (drafts, view) = decode_drafts(SLOT, legacy).unwrap();
    assert_eq!(view.second(CHAT), None);
    let encoded = encode_drafts(SLOT, &drafts, &view).unwrap();
    assert_eq!(json(&encoded)["version"], 1);
    assert!(json(&encoded)["view"].get("pairs").is_none());
    assert_eq!(
        prune_drafts(SLOT, &[42], legacy).unwrap().as_slice(),
        legacy
    );

    let (drafts, mut view) = decode_drafts(SLOT, V1.as_bytes()).unwrap();
    assert_eq!(
        json(&encode_drafts(SLOT, &drafts, &view).unwrap()),
        json(V1.as_bytes())
    );
    view.set_second(CHAT, "новый🌕".into());
    assert_eq!(view.cursor(CHAT), None);
    assert!(view.set_cursor(CHAT, Some(6)));
    assert!(!view.set_cursor(CHAT, Some(6)));
    let bytes = encode_drafts(SLOT, &drafts, &view).unwrap();
    assert_eq!(json(&bytes)["version"], 2);
    let (drafts, mut view) = decode_drafts(SLOT, &bytes).unwrap();
    assert_eq!(drafts[&CHAT.0], "Я🌕");
    assert_eq!(view.second(CHAT), Some("новый🌕"));
    assert_eq!(view.cursor(CHAT), Some(6));
    view.set_second(CHAT, "🌕".into());
    assert_eq!(view.cursor(CHAT), Some(1));
    view.set_second(CHAT, String::new());
    assert_eq!(view.cursor(CHAT), Some(2));
    assert_eq!(
        json(&encode_drafts(SLOT, &drafts, &view).unwrap()),
        json(V1.as_bytes())
    );
}

#[test]
fn prune_promotes_only_the_consumed_peers_once_and_keeps_both_panes() {
    let (mut drafts, mut view) = decode_drafts(SLOT, V1.as_bytes()).unwrap();
    // Equal text is still a new revision. No cursor means no cursor,
    // even if the submitted revision used to have one.
    view.set_second(CHAT, drafts[&CHAT.0].clone());
    view.set_second(PeerId(9), "следующий".into());
    view.set_cursor(PeerId(9), Some(8));
    drafts.insert(25, "отправлено".into());
    view.set_cursor(PeerId(25), Some(1));
    let source = encode_drafts(SLOT, &drafts, &view).unwrap();
    assert_eq!(prune_drafts(SLOT, &[100], &source).unwrap(), source);
    let partial = prune_drafts(SLOT, &[CHAT.0, 25, CHAT.0], &source).unwrap();
    let (drafts, view) = decode_drafts(SLOT, &partial).unwrap();
    assert_eq!(json(&partial)["version"], 2);
    assert_eq!(drafts[&CHAT.0], "Я🌕");
    assert_eq!(view.second(CHAT), None);
    assert_eq!(view.cursor(CHAT), None);
    assert!(!drafts.contains_key(&25));
    assert_eq!(view.cursor(PeerId(25)), None);
    assert_eq!(drafts[&9], "ещё");
    assert_eq!(view.second(PeerId(9)), Some("следующий"));
    assert_eq!(view.cursor(PeerId(9)), Some(8));

    let full = prune_drafts(SLOT, &[9, 25, CHAT.0], &source).unwrap();
    assert_eq!(
        json(&full),
        json(&prune_drafts(SLOT, &[9], &partial).unwrap())
    );
    let mut expected = json(V1.as_bytes());
    expected["drafts"]["9"] = "следующий".into();
    expected["view"]["cursors"] = serde_json::json!({"9":8});
    assert_eq!(json(&full), expected);
}

#[test]
fn invalid_pairs_cannot_be_read_or_pruned_into_a_different_record() {
    let valid = r#"{"version":2,"slot":4,"drafts":{"-555":"Я🌕"},"view":{"cursors":{"-555":2},"pairs":{"-555":{"text":"B","cursor":1}}}}"#;
    assert!(decode_drafts(SLOT, valid.as_bytes()).is_ok());
    for wrong in [0, 3, 101] {
        assert!(matches!(
            prune_drafts(wrong, &[CHAT.0], valid.as_bytes()),
            Err(Error::Corrupt)
        ));
    }
    let pair = r#""-555":{"text":"B","cursor":1}"#;
    for broken in [
        valid.replace("version\":2", "version\":1"),
        valid.replace("version\":2", "version\":3"),
        valid.replace("Я🌕", ""),
        valid.replace(r#""B""#, r#""""#),
        valid.replace("Я🌕", &"x".repeat(MAX_DRAFT_BYTES + 1)),
        valid.replace('B', &"x".repeat(MAX_DRAFT_BYTES + 1)),
        valid.replace("-555", "0"),
        valid.replace("-555\":2", "-555\":3"),
        valid.replace("cursor\":1", "cursor\":2"),
        valid.replace("cursor\":1", "cursor\":-1"),
        valid.replace("cursor\":1", "cursor\":1,\"extra\":true"),
        valid.replace(pair, ""),
        valid.replace(pair, &pair.replace("-555", "27")),
        valid.replace(pair, &format!("{pair},{pair}")),
        valid.replace(&format!(",\"pairs\":{{{pair}}}"), ""),
        valid.replace(&format!("{{{pair}}}"), "null"),
    ] {
        assert!(matches!(
            decode_drafts(SLOT, broken.as_bytes()),
            Err(Error::Corrupt)
        ));
        assert!(matches!(
            prune_drafts(SLOT, &[CHAT.0], broken.as_bytes()),
            Err(Error::Corrupt)
        ));
    }
}

#[test]
fn limits_apply_to_each_text_the_peer_count_and_the_complete_record() {
    let mut view = View::default();
    let mut drafts = Drafts::new();
    let max = "🌕".repeat(MAX_DRAFT_BYTES / 4);
    view.set_second(CHAT, max.clone());
    assert!(matches!(
        encode_drafts(SLOT, &drafts, &view),
        Err(Error::Invalid)
    ));
    drafts.insert(CHAT.0, max.clone());
    view.set_cursor(CHAT, Some(max.chars().count()));
    let pair = encode_drafts(SLOT, &drafts, &view).unwrap();
    assert!(decode_drafts(SLOT, &pair).is_ok());
    view.set_second(CHAT, format!("{max}x"));
    assert!(matches!(
        encode_drafts(SLOT, &drafts, &view),
        Err(Error::Invalid)
    ));
    view.drop_second(CHAT);
    drafts.clear();
    for peer in 1..=MAX_DRAFT_PEERS as i64 {
        drafts.insert(peer, "A".into());
        view.set_second(PeerId(peer), "B".into());
    }
    let full = encode_drafts(SLOT, &drafts, &view).unwrap();
    assert!(decode_drafts(SLOT, &full).is_ok());
    drafts.insert(CHAT.0, "C".into());
    assert!(matches!(
        encode_drafts(SLOT, &drafts, &view),
        Err(Error::Invalid)
    ));
    drafts.remove(&CHAT.0);
    for peer in 1..=i64::try_from(MAX_DRAFT_RECORD / (2 * MAX_DRAFT_BYTES)).unwrap() {
        drafts.insert(peer, max.clone());
        view.set_second(PeerId(peer), max.clone());
    }
    assert!(matches!(
        encode_drafts(SLOT, &drafts, &view),
        Err(Error::Invalid)
    ));
    let mut oversized = pair;
    oversized.resize(MAX_DRAFT_RECORD + 1, b' ');
    assert!(matches!(
        decode_drafts(SLOT, &oversized),
        Err(Error::Corrupt)
    ));
}
