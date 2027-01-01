// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use oblique_telegram::AccountId;
use serde_json::{Value, json};

const SLOT: u64 = 4;
const A: PeerId = PeerId(11);
const B: PeerId = PeerId(-25);

fn context() -> Context {
    Context {
        scope: Scope {
            account: AccountId(SLOT),
            generation: 1,
        },
        peer: A,
        owner: 504,
        revision: 3,
        mark_request: 9,
        ordinary: true,
    }
}
fn loaded(source: &str) -> Option<Zeroizing<Vec<u8>>> {
    Some(Zeroizing::new(source.as_bytes().to_vec()))
}
fn data(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap()
}
fn choose(old: &str, new: &str, source: Option<Zeroizing<Vec<u8>>>) -> RecordChange {
    prepare(context(), context(), old, old, new, source)
        .unwrap()
        .take(context(), old)
        .unwrap()
}

const V2: &str = r#"{"version":2,"slot":4,"drafts":{"11":"old","-25":"first🌕","9":"same"},"view":{"primary":{"peer":11,"anchor":[7,0.5]},"secondary":{"peer":-25,"anchor":[8,1.25]},"cursors":{"11":2,"-25":2,"9":1},"pairs":{"-25":{"text":"later 🌕","cursor":3}}}}"#;

#[test]
fn target_and_its_cursor_only_change_and_raw_witness_is_byte_exact() {
    let source = format!(" \n{V2}\n ");
    let result = choose("old", "new 😀", loaded(&source));
    assert_eq!(result.context(), context());
    assert_eq!(result.expected().unwrap(), source.as_bytes());
    let mut want = data(source.as_bytes());
    want["drafts"]["11"] = "new 😀".into();
    want["view"]["cursors"]["11"] = 5.into();
    assert_eq!(data(result.replacement()), want);
    let (decoded, view) = super::super::decode_drafts(SLOT, result.replacement()).unwrap();
    assert_eq!(decoded[&A.0], "new 😀");
    assert_eq!(view.second(B), Some("later 🌕"));
    assert_eq!(view.cursor(B), Some(3));
}

#[test]
fn explicit_clear_drops_only_target_and_its_cursor() {
    let result = choose("old", "", loaded(V2));
    let mut want = data(V2.as_bytes());
    want["drafts"].as_object_mut().unwrap().remove("11");
    want["view"]["cursors"]
        .as_object_mut()
        .unwrap()
        .remove("11");
    assert_eq!(data(result.replacement()), want);
    assert!(!result.replacement().is_empty());
}

#[test]
fn absent_record_and_legacy_map_produce_canonical_native_envelopes() {
    let result = choose("", "текст 🌕", None);
    assert!(result.expected().is_none());
    let (rows, view) = super::super::decode_drafts(SLOT, result.replacement()).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[&A.0], "текст 🌕");
    assert_eq!(view.cursor(A), Some(7));
    assert_eq!(view.draft_version(), 1);
    let legacy = r#"{"11":"old","17":"elsewhere","-25":"other"}"#;
    let result = choose("old", "", loaded(legacy));
    assert_eq!(result.expected().unwrap(), legacy.as_bytes());
    assert_eq!(
        data(result.replacement())["drafts"],
        json!({"17":"elsewhere","-25":"other"})
    );
    let (_, view) = super::super::decode_drafts(SLOT, result.replacement()).unwrap();
    assert_eq!(view.draft_version(), 1);
    assert_eq!(view.cursor(A), None);
}

#[test]
fn local_body_mismatch_or_a_paired_target_never_produces_a_replacement() {
    for old in ["newer", ""] {
        assert!(matches!(
            prepare(context(), context(), old, old, "cloud", loaded(V2)),
            Err(Error::Changed)
        ));
    }
    let mut paired = data(V2.as_bytes());
    paired["view"]["pairs"]["11"] = json!({"text":"shadow","cursor":2});
    assert!(matches!(
        prepare(
            context(),
            context(),
            "old",
            "old",
            "cloud",
            loaded(&paired.to_string())
        ),
        Err(Error::Stale)
    ));
    assert!(matches!(
        prepare(context(), context(), "old", "modified", "cloud", loaded(V2)),
        Err(Error::Stale)
    ));
}

#[test]
fn context_is_exact_at_preparation_and_consumption_even_if_bytes_match() {
    let current = context();
    for changed in [
        Context {
            scope: Scope {
                account: AccountId(5),
                ..current.scope
            },
            ..current
        },
        Context {
            scope: Scope {
                generation: 2,
                ..current.scope
            },
            ..current
        },
        Context {
            peer: PeerId(12),
            ..current
        },
        Context {
            owner: 505,
            ..current
        },
        Context {
            peer: PeerId(current.owner),
            ..current
        },
        Context { peer: B, ..current },
        Context {
            revision: 4,
            ..current
        },
        Context {
            mark_request: 10,
            ..current
        },
        Context {
            ordinary: false,
            ..current
        },
        Context {
            revision: 0,
            ..current
        },
        Context {
            mark_request: 0,
            ..current
        },
    ] {
        assert!(matches!(
            prepare(current, changed, "old", "old", "cloud", loaded(V2)),
            Err(Error::Stale)
        ));
        let prepared = prepare(current, current, "old", "old", "cloud", loaded(V2)).unwrap();
        assert!(matches!(prepared.take(changed, "old"), Err(Error::Stale)));
    }
    let prepared = prepare(current, current, "old", "old", "cloud", loaded(V2)).unwrap();
    assert!(matches!(
        prepared.take(current, "new local"),
        Err(Error::Stale)
    ));
}

#[test]
fn duplicates_and_malformed_records_are_never_canonicalized_into_an_overwrite() {
    for malformed in [
        String::new(),
        "null".into(),
        r#"{"11":"old","11":"old"}"#.into(),
        r#"{"11":"old","011":"old"}"#.into(),
        r#"{"11":"old","0":"bad"}"#.into(),
        V2.replace(r#""11":"old""#, r#""11":"old","11":"old""#),
        V2.replace(r#""11":2"#, r#""11":2,"11":2"#),
        V2.replace(r#""11":2"#, r#""11":2,"011":2"#),
        V2.replace(r#""slot":4"#, r#""slot":5"#),
        V2.replace(r#""version":2"#, r#""version":1"#),
        V2.replace(r#""cursor":3"#, r#""cursor":999"#),
        format!("{V2}x"),
    ] {
        assert!(
            matches!(
                prepare(
                    context(),
                    context(),
                    "old",
                    "old",
                    "cloud",
                    loaded(&malformed)
                ),
                Err(Error::Storage(oblique_store::Error::Corrupt))
            ),
            "{malformed}"
        );
    }
    let too_large = Zeroizing::new(vec![b' '; MAX_DRAFT_RECORD + 1]);
    assert!(matches!(
        prepare(context(), context(), "old", "old", "cloud", Some(too_large)),
        Err(Error::Storage(oblique_store::Error::Corrupt))
    ));
}

#[test]
fn exact_unicode_bounds_and_paste_guard_are_not_weakened_by_cloud_import() {
    let large = "😀".repeat(2048);
    assert!(ordinary_body(&large));
    let change = choose("", &large, None);
    let (rows, view) = super::super::decode_drafts(SLOT, change.replacement()).unwrap();
    assert_eq!(rows[&A.0], large);
    assert_eq!(view.cursor(A), Some(2048));
    for rejected in [
        "😀".repeat(2049),
        "already\0broken".into(),
        "direction\u{202e}override".into(),
        format!("example sk-{}", "a".repeat(16)),
        "old".into(),
    ] {
        assert!(matches!(
            prepare(context(), context(), "old", "old", &rejected, loaded(V2)),
            Err(Error::Invalid)
        ));
    }
}

#[test]
fn canonical_v1_keeps_the_other_pane_cursor_and_anchor() {
    let source = r#"{"version":1,"slot":4,"drafts":{"-25":"other"},"view":{"primary":{"peer":11,"anchor":[7,0.5]},"secondary":{"peer":-25,"anchor":[8,1.25]},"cursors":{"-25":2}}}"#;
    let result = choose("", "x😀", loaded(source));
    let mut want = data(source.as_bytes());
    want["drafts"]["11"] = "x😀".into();
    want["view"]["cursors"]["11"] = 2.into();
    assert_eq!(data(result.replacement()), want);
}

#[test]
fn a_new_peer_cannot_erase_an_existing_peer_at_the_draft_budget() {
    let many: std::collections::BTreeMap<_, _> = (1_000..1_000 + MAX_DRAFT_PEERS)
        .map(|n| (n.to_string(), "other text"))
        .collect();
    let source = serde_json::to_string(&many).unwrap();
    assert!(matches!(
        prepare(context(), context(), "", "", "cloud", loaded(&source)),
        Err(Error::Storage(oblique_store::Error::Invalid))
    ));
}

#[test]
fn unrelated_legacy_empty_keys_are_not_silently_removed() {
    assert!(matches!(
        prepare(
            context(),
            context(),
            "old",
            "old",
            "cloud",
            loaded(r#"{"11":"old","17":""}"#)
        ),
        Err(Error::Invalid)
    ));
}
