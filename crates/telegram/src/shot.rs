//! A displayed text row alone is insufficient proof of permission to export.
//! Request only the exact selected IDs and reject mismatched or partial replies.
use crate::{Failure, Message, actions, documents, entities, wire::Wire};
use grammers_client::tl::{enums as e, functions as f, types as t};
use std::{sync::Weak, time::Duration};

pub(super) fn valid(rows: &[Message]) -> bool {
    (1..=8).contains(&rows.len())
        && rows[0].peer.0 > 0
        && rows.windows(2).all(|pair| pair[0].id.0 < pair[1].id.0)
        && rows.iter().all(|row| {
            row.peer == rows[0].peer
                && row.id.0 > 0
                && row.date > 0
                && row.document.is_none()
                && row.text_kind.ordinary()
                && row.text.len() <= 4096
                && crate::valid_text(&row.text)
        })
}

fn matches_row(raw: &t::Message, expected: &Message, owner: i64) -> bool {
    let sender = if raw.out { owner } else { expected.peer.0 };
    actions::text_kind(raw) == expected.text_kind
        && matches!(&raw.peer_id, e::Peer::User(u) if u.user_id == expected.peer.0)
        && raw
            .from_id
            .as_ref()
            .is_none_or(|peer| matches!(peer, e::Peer::User(u) if u.user_id == sender))
        && !raw.from_scheduled
        && !raw.offline
        && !raw.media_unread
        && raw.report_delivery_until_date.is_none()
        && raw.id == expected.id.0
        && raw.date == expected.date
        && raw.out == expected.outgoing
        && (raw.edit_date.is_some() && !raw.edit_hide) == expected.edited
        && raw.message == expected.text
        && entities::marks(&raw.message, raw.entities.as_ref()) == expected.extra.marks
}

pub(super) struct CheckedRows {
    /// A snapshot renders only the selected plain body. A server-side
    /// forward could also carry a quote the user did not review.
    pub(super) has_reply: bool,
}

pub(super) async fn check(
    wire: &Wire,
    rows: &[Message],
    ticket: &Weak<()>,
) -> Result<CheckedRows, Failure> {
    let active = || {
        if ticket.strong_count() == 0 {
            Err(Failure::Stale)
        } else {
            Ok(())
        }
    };
    active()?;
    let owner = wire.session.owner()?.ok_or(Failure::Identity)?;
    wire.within(Duration::from_secs(12), async {
        documents::check_direct(wire, rows[0].peer, owner).await?;
        active()?;
        let response = wire
            .checked(&f::messages::GetMessages {
                id: rows
                    .iter()
                    .map(|r| t::InputMessageId { id: r.id.0 }.into())
                    .collect(),
            })
            .await?;
        active()?;
        let e::messages::Messages::Messages(batch) = response else {
            return Err(Failure::Changed);
        };
        if batch.messages.len() != rows.len()
            || !rows.iter().all(|expected| {
                batch.messages.iter().any(
                    |m| matches!(m, e::Message::Message(raw) if matches_row(raw, expected, owner)),
                )
            })
        {
            return Err(Failure::Changed);
        }
        Ok(CheckedRows {
            has_reply: batch
                .messages
                .iter()
                .any(|m| matches!(m, e::Message::Message(raw) if raw.reply_to.is_some())),
        })
    })
    .await
}
