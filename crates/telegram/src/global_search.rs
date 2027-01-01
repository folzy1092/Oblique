// SPDX-License-Identifier: GPL-3.0-or-later
//! One page of the search over all chats (`messages.searchGlobal`, layer 233).
//! As in the search of one chat, the rows are made of the answer itself. Each
//! page is asked for by a person, and the window sends back where the last one
//! ended, so nothing about a search is kept here.
use crate::{
    Failure, FoundMessage, GlobalSearchCursor, GlobalSearchEnd, Kind, MessageId, PeerId,
    SearchRedactions,
    authors::Names,
    chats::{self, PrivateRestrictions},
    wire::Wire,
};
use grammers_client::tl::{enums as e, functions as f};
use zeroize::Zeroize;

/// As many as MawGram asks for.
const PAGE: usize = 50;

pub(crate) struct Page {
    pub rows: Vec<FoundMessage>,
    pub redactions: SearchRedactions,
    pub end: GlobalSearchEnd,
    /// Telegram has found more than these rows.
    pub hidden: bool,
    pub count: Option<usize>,
    pub chats: Vec<e::Chat>,
}

impl Page {
    /// Terminal partial page without a new positional boundary.
    pub(crate) fn cut() -> Self {
        Self {
            rows: Vec::new(),
            redactions: SearchRedactions::default(),
            end: GlobalSearchEnd::Partial,
            hidden: false,
            count: None,
            chats: Vec::new(),
        }
    }
    pub(crate) fn revoked(peer: PeerId) -> Self {
        let mut page = Self::cut();
        page.redactions.peers.push(peer);
        page.hidden = true;
        page
    }
}

/// The archive is only a part of all chats, and `archive` asks for that part.
/// MawGram, Dialogs::Widget::requestMessages.
pub(crate) async fn page(
    wire: &Wire,
    names: &mut Names,
    known: &PrivateRestrictions,
    query: String,
    after: Option<GlobalSearchCursor>,
    archive: bool,
) -> Result<Page, Failure> {
    let owner = wire.session.owner()?.ok_or(Failure::Identity)?;
    let peer = match after {
        None => e::InputPeer::Empty,
        Some(after) => match chats::resolve(wire, after.peer).await {
            Ok(peer) => peer.into(),
            Err(Failure::UnknownPeer | Failure::Denied | Failure::Changed) => {
                return Ok(Page::revoked(after.peer));
            }
            Err(error) => return Err(error),
        },
    };
    let mut request = f::messages::SearchGlobal {
        broadcasts_only: false,
        groups_only: false,
        users_only: false,
        community: None,
        folder_id: archive.then_some(1),
        q: query,
        filter: e::MessagesFilter::InputMessagesFilterEmpty,
        min_date: 0,
        max_date: 0,
        offset_rate: after.map_or(0, |after| after.rate),
        offset_peer: peer,
        offset_id: after.map_or(0, |after| after.id.0),
        limit: PAGE as i32,
    };
    let answer = wire.invoke_apart(&request).await;
    request.q.zeroize();
    let (messages, users, chats, rate, count) = match answer {
        Ok(e::messages::Messages::Messages(m)) => (m.messages, m.users, m.chats, None, None),
        Ok(e::messages::Messages::Slice(m)) => {
            let count = usize::try_from(m.count).ok().filter(|_| !m.inexact);
            (m.messages, m.users, m.chats, m.next_rate, count)
        }
        Ok(_) => return Err(Failure::Unsupported),
        // Telegram sees no words in the query. MawGram shows nothing found too.
        Err(Failure::Input) => {
            let end = GlobalSearchEnd::Complete;
            return Ok(Page { end, ..Page::cut() });
        }
        // The words were good for the page before, so this is about its end.
        Err(Failure::Denied) => {
            return after.map_or(Err(Failure::Denied), |after| Ok(Page::revoked(after.peer)));
        }
        Err(error) => return Err(error),
    };
    if messages.len() > PAGE {
        return Err(Failure::Unsupported);
    }
    // Validate identities before projection drops MessageEmpty. If a row
    // cannot be addressed, even a previously shown result may be stale.
    let mut redactions = SearchRedactions::default();
    for raw in &messages {
        let (peer, id) = chats::row_key(raw);
        let Some(peer) = peer
            .and_then(|peer| chats::peer_id(peer).ok())
            .filter(|_| id > 0)
        else {
            return Ok(Page {
                end: GlobalSearchEnd::Invalidated,
                hidden: true,
                ..Page::cut()
            });
        };
        if matches!(raw, e::Message::Empty(_)) {
            redactions.messages.push((peer, MessageId(id)));
        }
    }
    chats::cache(wire, &users, &chats).await.map_err(apart)?;
    wire.keep_statuses(&users);
    names.learn(&users, &chats);
    let end = end(&messages, rate, after);
    let all = messages.len();
    let titles = chats::names(users, chats.clone());
    let rows = chats::rows(messages, names, known, owner).map_err(apart)?;
    let mut found = Vec::with_capacity(rows.len());
    for message in rows {
        let key = (message.peer, message.id);
        let chat = titles.get(&message.peer);
        if chat.is_some_and(|chat| chat.group.as_deref().is_some_and(|g| g.lost(message.peer))) {
            if !redactions.peers.contains(&message.peer) {
                redactions.peers.push(message.peer);
            }
        } else if let Some(chat) = chat
            && !matches!(message.extra.kind, Kind::Once { .. } | Kind::Unavailable)
        {
            found.push(FoundMessage {
                title: chat.title.clone(),
                message,
            });
        } else {
            redactions.messages.push(key);
        }
    }
    // A later restrictive copy wins regardless of order, before any text is emitted.
    found.retain(|row| {
        !redactions
            .messages
            .contains(&(row.message.peer, row.message.id))
            && !redactions.peers.contains(&row.message.peer)
    });
    Ok(Page {
        hidden: found.len() < all,
        rows: found,
        redactions,
        end,
        count,
        chats,
    })
}

/// The next page begins behind the last message, also behind one which is not
/// shown. A server which names the same place again has no next page.
fn end(
    messages: &[e::Message],
    rate: Option<i32>,
    after: Option<GlobalSearchCursor>,
) -> GlobalSearchEnd {
    let Some(rate) = rate else {
        return GlobalSearchEnd::Complete;
    };
    let last = messages.iter().rev().find_map(|raw| {
        let (peer, id) = chats::row_key(raw);
        let peer = chats::peer_id(peer?).ok()?;
        let id = MessageId(id);
        (id.0 > 0).then_some(GlobalSearchCursor { rate, peer, id })
    });
    match last {
        Some(next) if after != Some(next) => GlobalSearchEnd::More(next),
        _ => GlobalSearchEnd::Partial,
    }
}

/// An answer which makes no sense says nothing about the connection.
fn apart(error: Failure) -> Failure {
    match error {
        Failure::Protocol => Failure::Unsupported,
        error => error,
    }
}
