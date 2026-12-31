// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether a channel shows who writes its posts. The rows of the window carry
//! the answer of the time at which they were read, so it hears when a channel
//! has stopped. MawGram 0.7.0 asks the channel in every frame
//! (Message::hasFromPhoto, HistoryItem::displayFrom).
use crate::{Author, Event, PeerId, authors};
use grammers_client::tl::enums as e;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
};

/// The last word of the latest answers, until the account worker collects it.
#[derive(Default)]
pub(crate) struct Facts(RefCell<HashMap<PeerId, (bool, Author)>>);

impl Facts {
    pub(crate) fn learn(&self, chats: &[e::Chat]) {
        let told = chats.iter().filter_map(|chat| {
            let shows = match chat {
                // data_session.cpp takes this from reduced records too.
                e::Chat::Channel(c) if c.broadcast => c.signature_profiles,
                e::Chat::ChannelForbidden(c) if c.broadcast => false,
                _ => return None,
            };
            let (channel, author) = authors::channel_author(chat)?;
            Some((channel, (shows, author)))
        });
        self.0.borrow_mut().extend(told);
    }
}

/// The channels which have shown it. The window can hold their posts longer
/// than a connection, so this outlives one.
#[derive(Default)]
pub(crate) struct Loaded(RefCell<HashSet<PeerId>>);

impl Loaded {
    pub(crate) fn answer(&self, facts: &Facts) -> Option<Event> {
        let mut signed = self.0.borrow_mut();
        let mut stopped = vec![];
        for (channel, (shows, author)) in facts.0.take() {
            if shows {
                signed.insert(channel);
            } else if signed.remove(&channel) {
                stopped.push((channel, author));
            }
        }
        (!stopped.is_empty()).then_some(Event::Unsigned(stopped))
    }

    pub(crate) fn clear(&self) {
        self.0.take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authors::tests::channel;

    #[test]
    fn a_channel_which_stops_showing_its_authors_is_told_once() {
        let loaded = Loaded::default();
        let told = |facts: &Facts, records: &[bool]| {
            for shows in records {
                facts.learn(&[channel(12, "Канал", *shows).into()]);
            }
            let Some(Event::Unsigned(news)) = loaded.answer(facts) else {
                return false;
            };
            let news: Vec<_> = news.iter().map(|(_, channel)| &*channel.name).collect();
            assert_eq!(news, ["Канал"]);
            true
        };
        let facts = Facts::default();
        // Nothing of one which has never shown them has to go.
        assert!(!told(&facts, &[false]));
        assert!(!told(&facts, &[true]));
        assert!(told(&facts, &[false]));
        assert!(!told(&facts, &[false]));
        // Only the last word counts.
        assert!(!told(&facts, &[true, false, true]));
        // The posts stay in the window while the connection is made again.
        assert!(told(&Facts::default(), &[false]));
        // The messages of a group always belong to somebody.
        let mut group = channel(12, "Группа", true);
        group.broadcast = false;
        facts.learn(&[group.into()]);
        assert!(!told(&facts, &[]) && !told(&facts, &[false]));
    }
}
