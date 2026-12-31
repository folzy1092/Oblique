// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether the notifications of a chat may sound (OB-NOTIFY-01). The person
//! can switch the sound off for one chat or for a category of them, in any
//! program of the account. MawGram 005e8da8, NotifySettings::sound. Which
//! sound it is does not matter: Windows plays its own.
use crate::{Event, PeerId, chats};
use grammers_client::tl::enums as e;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

/// Matches the session's own bound on known peers.
const LIMIT: usize = 40_000;

/// Whose sound it is. A chat without its own choice follows its category.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Whose {
    Chat(PeerId),
    People,
    Groups,
    Channels,
}

type Fact = (Whose, Option<bool>);

/// What the latest answers say, until the account worker collects it.
#[derive(Default)]
pub(crate) struct Facts(RefCell<Vec<Fact>>);

impl Facts {
    pub(crate) fn learn(&self, whose: Whose, settings: &e::PeerNotifySettings) {
        self.0.borrow_mut().push((whose, project(settings)));
    }
}

/// The settings of this kind of program. Phones have their own.
fn project(settings: &e::PeerNotifySettings) -> Option<bool> {
    let e::PeerNotifySettings::Settings(settings) = settings;
    let sound = settings.other_sound.as_ref()?;
    Some(!matches!(sound, e::NotificationSound::None))
}

/// For one owner, across connections, like the copy which the window has.
#[derive(Default)]
pub(crate) struct Loaded(RefCell<HashMap<Whose, bool>>);

impl Loaded {
    pub(crate) fn changes<'a>(
        &self,
        updates: impl Iterator<Item = &'a e::Update>,
    ) -> Option<Event> {
        self.learn(updates.filter_map(|update| {
            let e::Update::NotifySettings(update) = update else {
                return None;
            };
            let whose = match &update.peer {
                e::NotifyPeer::Peer(chat) => Whose::Chat(chats::peer_id(&chat.peer).ok()?),
                e::NotifyPeer::NotifyUsers => Whose::People,
                e::NotifyPeer::NotifyChats => Whose::Groups,
                e::NotifyPeer::NotifyBroadcasts => Whose::Channels,
                _ => return None,
            };
            Some((whose, project(&update.notify_settings)))
        }))
    }

    pub(crate) fn answer(&self, facts: &Facts) -> Option<Event> {
        self.learn(facts.0.take().into_iter())
    }

    fn learn(&self, facts: impl Iterator<Item = Fact>) -> Option<Event> {
        let mut known = self.0.borrow_mut();
        let mut changed = HashSet::new();
        for (whose, sound) in facts {
            let before = match sound {
                Some(sound) if known.len() < LIMIT || known.contains_key(&whose) => {
                    known.insert(whose, sound)
                }
                Some(_) => continue,
                None => known.remove(&whose),
            };
            if before != sound {
                changed.insert(whose);
            }
        }
        let news: Vec<_> = changed
            .into_iter()
            .map(|whose| (whose, known.get(&whose).copied()))
            .collect();
        (!news.is_empty()).then_some(Event::Sounds(news))
    }

    pub(crate) fn clear(&self) {
        self.0.borrow_mut().clear();
    }
}
