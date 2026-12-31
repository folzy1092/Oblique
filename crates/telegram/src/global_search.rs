// SPDX-License-Identifier: GPL-3.0-or-later
//! One page of the search over all chats (`messages.searchGlobal`, layer 233).
//! As in the search of one chat, the rows are made of the answer itself. Each
//! page is asked for by a person, and the window sends back where the last one
//! ended, so nothing about a search is kept here.
use crate::{
    Failure, FoundMessage, GlobalSearchCursor, GlobalSearchEnd, Kind, MessageId,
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
    pub end: GlobalSearchEnd,
    /// Telegram has found more than these rows.
    pub hidden: bool,
    pub count: Option<usize>,
    pub chats: Vec<e::Chat>,
}

impl Page {
    /// Nothing can address the last chat any more. The rows before it are good,
    /// only the way to the next ones is lost.
    pub(crate) fn cut() -> Self {
        Self {
            rows: Vec::new(),
            end: GlobalSearchEnd::Partial,
            hidden: false,
            count: None,
            chats: Vec::new(),
        }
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
                return Ok(Page::cut());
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
        Err(Failure::Denied) if after.is_some() => return Ok(Page::cut()),
        Err(error) => return Err(error),
    };
    if messages.len() > PAGE {
        return Err(Failure::Unsupported);
    }
    chats::cache(wire, &users, &chats).await.map_err(apart)?;
    wire.keep_statuses(&users);
    names.learn(&users, &chats);
    let end = end(&messages, rate, after);
    let all = messages.len();
    let titles = chats::names(users, chats.clone());
    let rows = chats::rows(messages, names, known, owner).map_err(apart)?;
    let rows = rows.into_iter().filter_map(|message| {
        let chat = titles.get(&message.peer)?;
        let group = chat.group.as_deref();
        let lost = group.is_some_and(|group| group.lost(message.peer));
        let once = matches!(message.extra.kind, Kind::Once { .. });
        (!lost && !once).then(|| FoundMessage {
            title: chat.title.clone(),
            message,
        })
    });
    let rows: Vec<_> = rows.collect();
    Ok(Page {
        hidden: rows.len() < all,
        rows,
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
