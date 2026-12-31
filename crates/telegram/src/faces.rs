// SPDX-License-Identifier: GPL-3.0-or-later
//! The small photographs of people, groups and channels. They come with every
//! description of a peer, so the window hears only of the changes. MawGram
//! 005e8da8, PeerData::updateUserpic and Data::Session::processUser.
use crate::{Event, PeerId, Picture, chats::peer_id};
use grammers_client::tl::{enums as e, types as t};
use std::{cell::RefCell, collections::HashMap, sync::Arc};

/// Matches the session's own bound on known peers.
const LIMIT: usize = 40_000;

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
pub(crate) struct Facts(RefCell<Vec<Seen>>);

impl Facts {
    pub(crate) fn learn(&self, users: &[e::User], chats: &[e::Chat]) {
        let seen = users.iter().filter_map(person);
        self.0
            .borrow_mut()
            .extend(seen.chain(chats.iter().filter_map(chat)));
    }
}

fn person(user: &e::User) -> Option<Seen> {
    let e::User::User(user) = user else {
        return None;
    };
    let peer = peer_id(&t::PeerUser { user_id: user.id }.into()).ok()?;
    let face = match &user.photo {
        Some(e::UserProfilePhoto::Photo(photo)) if !user.deleted => {
            let preview = photo.stripped_thumb.as_deref();
            Picture::face(peer, photo.photo_id, photo.dc_id, preview)
        }
        _ => None,
    };
    Some(Seen {
        peer,
        face,
        min: user.min,
        applies: user.apply_min_photo,
    })
}

fn chat(chat: &e::Chat) -> Option<Seen> {
    let (peer, photo) = match chat {
        e::Chat::Chat(c) => (t::PeerChat { chat_id: c.id }.into(), Some(&c.photo)),
        e::Chat::Channel(c) => (t::PeerChannel { channel_id: c.id }.into(), Some(&c.photo)),
        e::Chat::Forbidden(c) => (t::PeerChat { chat_id: c.id }.into(), None),
        e::Chat::ChannelForbidden(c) => (t::PeerChannel { channel_id: c.id }.into(), None),
        _ => return None,
    };
    let peer = peer_id(&peer).ok()?;
    let face = match photo {
        Some(e::ChatPhoto::Photo(photo)) => {
            let preview = photo.stripped_thumb.as_deref();
            Picture::face(peer, photo.photo_id, photo.dc_id, preview)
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
}

/// For one owner, across connections, like the copy which the window has.
#[derive(Default)]
pub(crate) struct Loaded(RefCell<HashMap<PeerId, Known>>);

impl Loaded {
    pub(crate) fn answer(&self, facts: &Facts) -> Option<Event> {
        let mut known = self.0.borrow_mut();
        let mut news = Vec::new();
        for Seen {
            peer,
            face,
            min,
            applies,
        } in facts.0.take()
        {
            let photo = face.as_ref().map(|face| face.id());
            match known.get_mut(&peer) {
                Some(old) => {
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
                    // Without room for it the window hears it each time.
                    if known.len() < LIMIT {
                        let applies = min || applies;
                        known.insert(peer, Known { photo, applies });
                    }
                    if photo.is_none() {
                        continue;
                    }
                }
            }
            news.push((peer, face));
        }
        (!news.is_empty()).then_some(Event::Faces(news))
    }

    pub(crate) fn clear(&self) {
        self.0.borrow_mut().clear();
    }
}
