// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic exact typed bot callback tests. No account, network or bot.
use oblique_telegram::{AccountId, MessageId, PeerId, Scope};
#[path = "../src/bot_callback.rs"]
mod bot_callback;
use bot_callback::*;
use grammers_client::tl::{Deserializable, Serializable, enums as e, types as t};
use std::sync::Arc;
const KEY: Key = Key {
    scope: Scope {
        account: AccountId(1),
        generation: 4,
    },
    owner: 77,
    peer: PeerId(6),
    message: MessageId(24),
    secondary: false,
    mark: 91,
};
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
fn markup(rows: Vec<Vec<t::KeyboardInlineButton>>) -> e::ReplyMarkup {
    e::ReplyMarkup::ReplyInlineMarkup(t::ReplyInlineMarkup {
        force_reply: false,
        rows: rows
            .into_iter()
            .map(|buttons| {
                e::KeyboardInlineButtonRow::Row(t::KeyboardInlineButtonRow {
                    buttons: buttons
                        .into_iter()
                        .map(e::KeyboardInlineButton::Button)
                        .collect(),
                })
            })
            .collect(),
    })
}
#[test]
fn exact_binary_coordinates_label_and_data_are_required_even_with_same_mark() {
    let raw = button("Далее", b"\x00\xffopaque", false);
    let seal = Seal::new(KEY.peer, KEY.message, 1, 0, &raw).unwrap();
    let intent = Intent::new(KEY, &seal).unwrap();
    let fresh = markup(vec![vec![], vec![raw.clone()]]);
    assert_eq!(intent.data(&fresh).unwrap().as_slice(), b"\x00\xffopaque");
    for wrong in [
        markup(vec![vec![raw.clone()]]),
        markup(vec![
            vec![],
            vec![button("Другой", b"\x00\xffopaque", false)],
        ]),
        markup(vec![
            vec![],
            vec![button("Далее", b"\x01\xffopaque", false)],
        ]),
        markup(vec![vec![], vec![button("Далее", b"\x00\xffopaque", true)]]),
    ] {
        assert!(intent.data(&wrong).is_none());
    }
}
#[test]
fn unsafe_or_oversized_kinds_have_no_seal() {
    for raw in [
        button("x", b"", false),
        button("x", &[7; 65], false),
        button("x", b"pwd", true),
        button(" ", b"x", false),
    ] {
        assert!(Seal::new(KEY.peer, KEY.message, 0, 0, &raw).is_none());
    }
    let mut raw = button("x", b"x", false);
    assert!(
        Seal::new(KEY.peer, KEY.message, 8, 0, &raw).is_none()
            && Seal::new(KEY.peer, KEY.message, 0, 6, &raw).is_none()
    );
    for kind in [
        e::InlineButtonType::Game,
        e::InlineButtonType::Buy,
        e::InlineButtonType::Disabled,
        e::InlineButtonType::Url(t::InlineButtonTypeUrl {
            url: "https://example.test/".into(),
        }),
    ] {
        raw.r#type = kind;
        assert!(Seal::new(KEY.peer, KEY.message, 0, 0, &raw).is_none());
    }
}
#[test]
fn exact_owner_scope_serial_and_live_ticket_are_required_once() {
    let seal = Seal::new(KEY.peer, KEY.message, 0, 0, &button("x", b"opaque", false)).unwrap();
    assert!(Intent::new(Key { mark: 0, ..KEY }, &seal).is_none());
    let intent = Intent::new(KEY, &seal).unwrap();
    assert_eq!(intent.key(), KEY);
    let witness = intent.witness();
    assert!(witness.matches(&intent));
    let other = Intent::new(
        KEY,
        &Seal::new(KEY.peer, KEY.message, 0, 1, &button("x", b"opaque", false)).unwrap(),
    )
    .unwrap();
    assert!(!witness.matches(&other));
    assert!(
        Intent::new(
            Key {
                peer: PeerId(7),
                ..KEY
            },
            &seal
        )
        .is_none()
    );
    assert!(
        Intent::new(
            Key {
                message: MessageId(25),
                ..KEY
            },
            &seal
        )
        .is_none()
    );
    let lease = Arc::new(());
    let weak = Arc::downgrade(&lease);
    let mut seq = Sequence::default();
    assert!(!seq.admit(1, &intent, KEY.scope, 88, &weak));
    assert!(seq.admit(1, &intent, KEY.scope, KEY.owner, &weak));
    assert!(!seq.admit(1, &intent, KEY.scope, KEY.owner, &weak));
    assert!(!seq.admit(2, &intent, KEY.scope, 88, &weak));
    assert!(!seq.admit(2, &intent, KEY.scope, KEY.owner, &weak));
    let mut seq = Sequence::default();
    drop(lease);
    assert!(!seq.admit(2, &intent, KEY.scope, KEY.owner, &weak));
}
fn answer(
    message: Option<&str>,
    alert: bool,
    has_url: bool,
    url: Option<&str>,
    native_ui: bool,
    cache_time: i32,
) -> e::messages::BotCallbackAnswer {
    e::messages::BotCallbackAnswer::Answer(t::messages::BotCallbackAnswer {
        alert,
        has_url,
        native_ui,
        message: message.map(str::to_owned),
        url: url.map(str::to_owned),
        cache_time,
    })
}
#[test]
fn safe_plain_text_or_alert_but_no_returned_url_or_native_ui() {
    #[cfg(feature = "lab")]
    assert_eq!(
        Answer::lab_text("Synthetic", true).unwrap().kind(),
        Kind::Alert
    );
    for alert in [false, true] {
        let a = Answer::from_wire(answer(Some("Готово!"), alert, false, None, false, 10)).unwrap();
        assert_eq!(a.text(), "Готово!");
        assert_eq!(a.kind(), if alert { Kind::Alert } else { Kind::Text });
    }
    for (has, url, native) in [
        (true, None, false),
        (false, Some("https://example.test/token"), false),
        (false, None, true),
    ] {
        let a =
            Answer::from_wire(answer(Some("private payload"), false, has, url, native, 0)).unwrap();
        assert_eq!(a.kind(), Kind::OmittedAction);
        assert!(a.text().is_empty());
    }
    assert_eq!(
        Answer::from_wire(answer(None, false, false, None, false, 0))
            .unwrap()
            .kind(),
        Kind::Silent
    );
    for malformed in [
        answer(Some("abc\u{202e}"), false, false, None, false, 0),
        answer(Some("abc\0"), false, false, None, false, 0),
        answer(Some("ok"), false, false, None, false, -1),
        answer(Some(&"a".repeat(513)), false, false, None, false, 0),
    ] {
        assert!(Answer::from_wire(malformed).is_none());
    }
}

#[test]
fn ordinary_direct_projection_refuses_outgoing_forwarded_or_protected_rows() {
    let mut raw = vec![0; 8];
    raw.extend_from_slice(&KEY.message.0.to_le_bytes());
    raw.extend_from_slice(
        &e::Peer::User(t::PeerUser {
            user_id: KEY.peer.0,
        })
        .to_bytes(),
    );
    raw.extend_from_slice(&123i32.to_le_bytes());
    raw.extend_from_slice(&"ordinary".to_owned().to_bytes());
    let mut row = t::Message::from_bytes(&raw).unwrap();
    assert_eq!(direct_row(&row), Some(KEY.peer));
    row.out = true;
    assert!(direct_row(&row).is_none());
    row.out = false;
    row.noforwards = true;
    assert!(direct_row(&row).is_none());
    row.noforwards = false;
    row.via_bot_id = Some(6);
    assert!(direct_row(&row).is_none());
    row.via_bot_id = None;
    row.ttl_period = Some(1);
    assert!(direct_row(&row).is_none());
}
