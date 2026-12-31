// SPDX-License-Identifier: GPL-3.0-or-later
//! A forward in the outbox (OB-FORWARD-01). It names the messages and their
//! copies. No text, name or file of them is stored.
use std::collections::HashSet;

use grammers_session::types::PeerId as Id;
use serde::{Deserialize, Serialize};

use super::{Intent, Outbox};
use crate::{Failure, Hide, MessageId, PeerId, SendOptions, forward};

/// One message whose copy Telegram has not confirmed yet.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Copied {
    pub(crate) id: MessageId,
    pub(crate) random_id: i64,
    /// A retry after a restart notices by it that the message has changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) edited: Option<i32>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Forwarding {
    pub(crate) source: PeerId,
    pub(crate) hide: Hide,
    pub(crate) rows: Vec<Copied>,
}

impl Forwarding {
    pub(super) fn valid(&self, known: &mut HashSet<i64>) -> bool {
        Id::from_bot_api_dialog_id(self.source.0).is_some()
            && forward::valid(self.rows.iter().map(|row| row.id))
            && self
                .rows
                .iter()
                .all(|row| row.random_id != 0 && known.insert(row.random_id))
    }
}

impl Outbox {
    pub(crate) fn check_room(&self) -> Result<(), Failure> {
        if self.data.pending.len() >= super::LIMIT {
            return Err(Failure::Busy);
        }
        Ok(())
    }

    /// Every chat which a retry has to address.
    pub(crate) fn peers(&self) -> impl Iterator<Item = PeerId> {
        let source = |item: &Intent| item.forward.as_ref().map(|forward| forward.source);
        self.pending()
            .iter()
            .flat_map(move |item| [Some(item.peer), source(item)])
            .flatten()
    }

    pub(super) fn copies(&self, random_id: i64) -> bool {
        let mut rows = self.data.pending.iter().filter_map(|i| i.forward.as_ref());
        rows.any(|forward| forward.rows.iter().any(|row| row.random_id == random_id))
    }

    /// Store the whole forward before its only write.
    pub(crate) fn stage_forward(
        &mut self,
        peer: PeerId,
        options: SendOptions,
        source: PeerId,
        hide: Hide,
        rows: impl ExactSizeIterator<Item = (MessageId, Option<i32>)>,
    ) -> Result<i64, Failure> {
        self.data.owner.ok_or(Failure::State)?;
        self.check_room()?;
        // The line itself has a number too. It never goes to Telegram.
        let mut fresh = self.fresh_ids(rows.len() + 1)?;
        let line = fresh.pop().ok_or(Failure::State)?;
        let rows = rows
            .zip(fresh)
            .map(|((id, edited), random_id)| Copied {
                id,
                random_id,
                edited,
            })
            .collect();
        self.data.pending.push(Intent {
            peer,
            random_id: line,
            text: String::new(),
            reply_to: None,
            options,
            forward: Some(Forwarding { source, hide, rows }),
        });
        if let Err(error) = self.persist() {
            self.data.pending.pop();
            return Err(error);
        }
        Ok(line)
    }

    /// Take out what Telegram has confirmed, and a forward with its last
    /// message. One commit for all receipts, because each writes the whole
    /// record. The answer is what is left of every line which has changed.
    /// Receipts of other requests are harmless.
    pub(crate) fn receive(
        &mut self,
        receipts: &HashSet<i64>,
    ) -> Result<Vec<(i64, usize)>, Failure> {
        let (mut left, mut before, mut done) = (vec![], vec![], vec![]);
        for (index, item) in self.data.pending.iter_mut().enumerate() {
            let Some(forward) = &mut item.forward else {
                continue;
            };
            let mut rest = forward.rows.clone();
            rest.retain(|row| !receipts.contains(&row.random_id));
            if rest.len() < forward.rows.len() {
                left.push((item.random_id, rest.len()));
                before.push((index, std::mem::replace(&mut forward.rows, rest)));
            }
        }
        if before.is_empty() {
            return Ok(left);
        }
        for ((index, _), (_, left)) in before.iter().zip(&left).rev() {
            if *left == 0 {
                done.push((*index, self.data.pending.remove(*index)));
            }
        }
        if let Err(error) = self.persist() {
            for (index, item) in done.into_iter().rev() {
                self.data.pending.insert(index, item);
            }
            for (index, rows) in before {
                if let Some(forward) = &mut self.data.pending[index].forward {
                    forward.rows = rows;
                }
            }
            return Err(error);
        }
        Ok(left)
    }
}
