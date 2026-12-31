// SPDX-License-Identifier: GPL-3.0-or-later
//! Typed, same-chat quote reply fields. Does not submit a request.
//! A future send worker must independently prove current authorization and
//! the current reply target before calling this adapter.

use super::{Context, Error, Selection};
use crate::Message;
use grammers_client::tl::{enums as e, types as t};

/// The only supported path here is an ordinary same-chat reply. Topics,
/// cross-chat replies, paid/rich/forwarded content are not inferred.
/// Formatting entities are intentionally not synthesized from the displayed
/// text; this sends the exact selected plain quote with its true UTF-16 offset.
pub fn reply(
    selection: &Selection,
    context: Context,
    current: &Message,
) -> Result<e::InputReplyTo, Error> {
    let checked = selection.revalidate(context, current)?;
    Ok(fields(checked.id(), checked.text(), checked.offset_utf16()))
}

pub(super) fn fields(id: crate::MessageId, text: &str, offset: i32) -> e::InputReplyTo {
    t::InputReplyToMessage {
        reply_to_msg_id: id.0,
        top_msg_id: None,
        reply_to_peer_id: None,
        quote_text: Some(text.to_owned()),
        quote_entities: None,
        quote_offset: Some(offset),
        monoforum_peer_id: None,
        todo_item_id: None,
        poll_option: None,
        quote_rich: None,
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quote_reply_state::tests::{context, row};

    #[test]
    fn exact_typed_same_chat_quote_and_no_cross_peer() {
        let row = row("😀 abc");
        let s = Selection::new(context(), &row, 5..8).unwrap();
        let e::InputReplyTo::Message(wire) = reply(&s, context(), &row).unwrap() else {
            panic!("ordinary message reply expected")
        };
        assert_eq!(wire.reply_to_msg_id, 9);
        assert_eq!(wire.quote_text.as_deref(), Some("abc"));
        assert_eq!(wire.quote_offset, Some(3));
        assert!(
            wire.reply_to_peer_id.is_none()
                && wire.top_msg_id.is_none()
                && wire.quote_entities.is_none()
                && wire.quote_rich.is_none()
        );
        assert!(
            reply(
                &s,
                Context {
                    admitted: false,
                    ..context()
                },
                &row
            )
            .is_err()
        );
    }
}
