// SPDX-License-Identifier: GPL-3.0-or-later
//! How far others have read the own messages of a chat. MawGram 005e8da8,
//! History::setOutboxReadTill, HistoryItem::unread and isServerSideUnread.
use crate::{Event, Failure, MessageId, PeerId};
use std::cell::RefCell;

/// Nobody has to read the messages here, so all of them count as read.
const ALWAYS: MessageId = MessageId(i32::MAX);

/// What the latest answers say, until the account worker collects it. Such a
/// position never goes back, so the window keeps the greatest it has heard.
#[derive(Default)]
pub(crate) struct Facts(RefCell<Vec<(PeerId, MessageId)>>);

impl Facts {
    pub fn learn(&self, peer: PeerId, through: i32) -> Result<(), Failure> {
        if through < 0 {
            return Err(Failure::Protocol);
        }
        // Nobody has read anything, as in a chat about which nothing is told.
        if through > 0 {
            self.0.borrow_mut().push((peer, MessageId(through)));
        }
        Ok(())
    }

    /// Saved messages and a chat with a bot. The window knows the channels.
    pub fn always(&self, peer: PeerId) {
        self.0.borrow_mut().push((peer, ALWAYS));
    }

    pub fn answer(&self) -> Option<Event> {
        let news = self.0.take();
        (!news.is_empty()).then_some(Event::Seen(news))
    }
}
