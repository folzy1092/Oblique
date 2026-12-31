// SPDX-License-Identifier: GPL-3.0-or-later
//! The small photographs of people, groups and channels. They come with every
//! description of a peer, so the window hears only of the changes. MawGram
//! 005e8da8, PeerData::updateUserpic, Data::Session::processUser and processChat.
use crate::{Event, PeerId, Picture, chats::peer_id};
use grammers_client::tl::{enums as e, types as t};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    sync::Arc,
};

/// The chats of the list and the contacts. Matches the session's own bound on
/// known peers.
const LISTED: usize = 40_000;
/// Large groups bring many others. Those who have not been described for the
/// longest time go first, and the window hears of them again later.
const STRANGERS: usize = 8192;

/// None for a peer without a photograph.
type Face = Option<Arc<Picture>>;

struct Seen {
    peer: PeerId,
    face: Face,
    /// A reduced record of a person.
    min: bool,
    /// Whether a reduced record may show another photograph. Only a whole one
    /// says so.
    applies: bool,
}

/// What the latest answers say, until the account worker collects it.
#[derive(Default)]
pub(crate) struct Facts {
    seen: RefCell<Vec<Seen>>,
    listed: RefCell<Vec<PeerId>>,
}

impl Facts {
    pub(crate) fn learn(&self, users: &[e::User], chats: &[e::Chat]) {
        let seen = users.iter().filter_map(person);
        self.seen
            .borrow_mut()
            .extend(seen.chain(chats.iter().filter_map(chat)));
    }

    /// These stand in a list, so their photographs stay known.
    pub(crate) fn list(&self, peers: impl IntoIterator<Item = PeerId>) {
        self.listed.borrow_mut().extend(peers);
    }
}

fn person(user: &e::User) -> Option<Seen> {
    let of = |user_id| peer_id(&t::PeerUser { user_id }.into()).ok();
    let user = match user {
        e::User::User(user) => user,
        // Nobody is left there.
        e::User::Empty(user) => {
            return Some(Seen {
                peer: of(user.id)?,
                face: None,
                min: false,
                applies: true,
            });
        }
    };
    let peer = of(user.id)?;
    let face = match &user.photo {
        Some(e::UserProfilePhoto::Photo(photo)) if !user.deleted => {
            let preview = photo.stripped_thumb.as_deref();
            let owner = (peer, user.access_hash);
            Picture::face(owner, photo.photo_id, photo.dc_id, preview)
        }
        _ => None,
    };
    Some(Seen {
        peer,
        face,
        // Also a reduced record can say that the account has been deleted.
        min: user.min && !user.deleted,
        applies: user.apply_min_photo,
    })
}

fn chat(chat: &e::Chat) -> Option<Seen> {
    let channel = |channel_id| t::PeerChannel { channel_id }.into();
    let (peer, hash, photo) = match chat {
        e::Chat::Chat(c) => (t::PeerChat { chat_id: c.id }.into(), None, Some(&c.photo)),
        e::Chat::Channel(c) => (channel(c.id), c.access_hash, Some(&c.photo)),
        e::Chat::Community(c) => (channel(c.id), c.access_hash, Some(&c.photo)),
        e::Chat::Forbidden(c) => (t::PeerChat { chat_id: c.id }.into(), None, None),
        e::Chat::ChannelForbidden(c) => (channel(c.id), None, None),
        e::Chat::CommunityForbidden(c) => (channel(c.id), None, None),
        e::Chat::Empty(_) => return None,
    };
    let peer = peer_id(&peer).ok()?;
    let face = match photo {
        Some(e::ChatPhoto::Photo(photo)) => {
            let preview = photo.stripped_thumb.as_deref();
            Picture::face((peer, hash), photo.photo_id, photo.dc_id, preview)
        }
        _ => None,
    };
    Some(Seen {
        peer,
        face,
        min: false,
        applies: true,
    })
}

struct Known {
    photo: Option<crate::PhotoId>,
    applies: bool,
    /// The number of the last answer which described this peer.
    seen: u64,
}

/// For one owner, across connections, like the copy which the window has. The
/// window forgets nothing by itself, so both always agree.
#[derive(Default)]
pub(crate) struct Loaded(RefCell<Memory>);

#[derive(Default)]
struct Memory {
    known: HashMap<PeerId, Known>,
    listed: HashSet<PeerId>,
    /// How many of the known ones are in no list.
    strangers: usize,
    answers: u64,
}

impl Loaded {
    pub(crate) fn answer(&self, facts: &Facts) -> Option<Event> {
        let memory = &mut *self.0.borrow_mut();
        memory.answers += 1;
        for peer in facts.listed.take() {
            if memory.listed.len() < LISTED
                && memory.listed.insert(peer)
                && memory.known.contains_key(&peer)
            {
                memory.strangers -= 1;
            }
        }
        let mut news = Vec::new();
        for Seen {
            peer,
            face,
            min,
            applies,
        } in facts.seen.take()
        {
            let photo = face.as_ref().map(|face| face.id());
            let seen = memory.answers;
            match memory.known.get_mut(&peer) {
                Some(old) => {
                    old.seen = seen;
                    if min && !old.applies {
                        continue;
                    }
                    if !min {
                        old.applies = applies;
                    }
                    if old.photo == photo {
                        continue;
                    }
                    old.photo = photo;
                }
                None => {
                    let applies = min || applies;
                    let new = Known {
                        photo,
                        applies,
                        seen,
                    };
                    memory.known.insert(peer, new);
                    memory.strangers += usize::from(!memory.listed.contains(&peer));
                    if photo.is_none() {
                        continue;
                    }
                }
            }
            news.push((peer, face));
        }
        memory.forget(&mut news);
        (!news.is_empty()).then_some(Event::Faces(news))
    }

    /// Nobody is signed in any more. The window drops all of them.
    pub(crate) fn sign_out(&self) -> Option<Event> {
        let known = self.0.take().known;
        let shown = known.into_iter().filter(|(_, known)| known.photo.is_some());
        let news: Vec<_> = shown.map(|(peer, _)| (peer, None)).collect();
        (!news.is_empty()).then_some(Event::Faces(news))
    }

    pub(crate) fn clear(&self) {
        self.0.take();
    }
}

impl Memory {
    fn forget(&mut self, news: &mut Vec<(PeerId, Face)>) {
        if self.strangers <= STRANGERS {
            return;
        }
        let strangers = self.known.iter();
        let strangers = strangers.filter(|(peer, _)| !self.listed.contains(peer));
        let mut strangers: Vec<_> = strangers.map(|(peer, known)| (known.seen, *peer)).collect();
        // Not one after another with each new answer.
        let gone = strangers.len() - STRANGERS / 4 * 3;
        strangers.select_nth_unstable_by_key(gone, |(seen, _)| *seen);
        strangers.truncate(gone);
        for (_, peer) in strangers {
            let known = self.known.remove(&peer);
            if known.is_some_and(|known| known.photo.is_some()) {
                news.push((peer, None));
            }
        }
        self.strangers = STRANGERS / 4 * 3;
    }
}

#[cfg(test)]
mod tests;
