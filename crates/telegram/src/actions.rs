//! Explicit native actions. A displayed row is only a candidate. Telegram's
//! non-channel message lookup and deletion take account-global IDs without a
//! peer, so every destructive request needs a fresh binding to this dialog.
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, RandomState};

use grammers_client::tl::{enums as e, functions as f, types as t};
use grammers_session::Session;
use grammers_session::types::{ChannelKind, PeerInfo, PeerKind, PeerRef};
use zeroize::Zeroize;

use crate::chats::{peer_id, resolve, row_key, visible};
use crate::entities::{self, Style};
use crate::wire::Wire;
use crate::{Event, Failure, Message, MessageId, PeerId, TextKind, valid_text};

type Key = (PeerId, MessageId);

#[derive(PartialEq, Eq)]
enum Intent {
    CheckEdit,
    Edit,
    Delete,
}

// Two generations of metadata only. Re-opening a conversation refreshes old
// targets. A local hash rejects stale UI submissions before network access.
// It is never persisted and never authorizes a change on its own.
const WINDOW: usize = 2048;
#[derive(Default)]
pub(crate) struct Targets {
    pub(crate) documents: crate::documents::Selections,
    pub(crate) names: crate::authors::Names,
    current: HashMap<Key, u64>,
    previous: HashMap<Key, u64>,
    // At most one modal can ask to refresh a consumed revision. This hash
    // can authorize a read only, never another edit or deletion.
    consumed_edit: Option<(Key, u64)>,
    hasher: RandomState,
}

fn own_message(m: &t::Message, owner: i64) -> bool {
    let author = match &m.from_id {
        Some(e::Peer::User(user)) => user.user_id == owner,
        None => matches!(m.peer_id, e::Peer::User(_)),
        _ => false,
    };
    author && m.out && !m.post
}

fn own_text(m: &t::Message, owner: i64) -> bool {
    own_message(m, owner) && text_kind(m) != TextKind::Other
}

/// A visible string may be a caption or a rich/paid post. Do not infer
/// eligibility for local shortcuts from the rendered text alone. Mutations
/// additionally require the verified author and a fresh server-side lookup.
pub(crate) fn text_kind(m: &t::Message) -> TextKind {
    let card = Card::of(m);
    if !ordinary_text(m) || card == Card::Unseen {
        TextKind::Other
    } else if card == Card::Chosen || entities::formatted(m.entities.as_ref()) {
        TextKind::Formatted
    } else {
        TextKind::Plain
    }
}

/// Whether the message brings a page which no link in it names.
pub(crate) fn hides_page(m: &t::Message) -> bool {
    Card::of(m) == Card::Unseen
}

/// The view of a page below a text. The window does not show it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Card {
    None,
    /// Telegram has added it for a link in the text.
    Found,
    /// The author has decided about its page or size. An edit would lose that.
    Chosen,
    /// Of a site which no link in the text names. A copy of the text would lose
    /// it without a word, and a forward carries it unseen (`Extra::more`).
    Unseen,
}

impl Card {
    fn of(m: &t::Message) -> Self {
        let Some(e::MessageMedia::WebPage(card)) = &m.media else {
            return Self::None;
        };
        let address = match &card.webpage {
            e::WebPage::Page(page) => Some(page.url.as_str()),
            e::WebPage::Pending(page) => page.url.as_deref(),
            // There is nothing behind the link.
            e::WebPage::Empty(_) => return Self::None,
            e::WebPage::NotModified(_) => None,
        };
        if card.manual {
            let marks = entities::marks(&m.message, m.entities.as_ref());
            let named = address.is_some_and(|address| {
                let mut links = marks.iter().filter_map(|mark| match &mark.style {
                    Style::Address => m.message.get(mark.range()),
                    Style::Hidden(address) => Some(&**address),
                    _ => None,
                });
                links.any(|link| site(link) == site(address))
            });
            if !named {
                return Self::Unseen;
            }
        }
        if card.manual || card.force_large_media || card.force_small_media {
            Self::Chosen
        } else {
            Self::Found
        }
    }
}

fn site(address: &str) -> String {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.to_lowercase();
    host.strip_prefix("www.").unwrap_or(&host).to_owned()
}

fn ordinary_text(m: &t::Message) -> bool {
    !m.post
        && !m.legacy
        && !m.pinned
        && !m.paid_suggested_post_stars
        && !m.paid_suggested_post_ton
        // Telegram adds a view of the page behind a link by itself.
        && matches!(m.media, None | Some(e::MessageMedia::WebPage(_)))
        && m.grouped_id.is_none()
        && m.fwd_from.is_none()
        && m.via_bot_id.is_none()
        && m.via_business_bot_id.is_none()
        && m.guestchat_via_from.is_none()
        && m.post_author.is_none()
        && m.reply_markup.is_none()
        && m.rich_message.is_none()
        && m.saved_peer_id.is_none()
        && m.quick_reply_shortcut_id.is_none()
        && m.paid_message_stars.is_none()
        && m.suggested_post.is_none()
        && m.schedule_repeat_period.is_none()
        && m.id > 0
        && m.date >= 0
        && visible(m)
        && valid_text(&m.message)
}

impl Targets {
    pub(crate) fn edit_permissions(&mut self, event: &Event) {
        if let Some(((peer, _), _)) = self.consumed_edit
            && let Event::Groups(groups) = event
            && groups
                .iter()
                .any(|(id, info)| *id == peer && !info.may_copy())
        {
            self.consumed_edit = None;
        }
    }

    fn forget(&mut self, key: Key) {
        self.current.remove(&key);
        self.previous.remove(&key);
        if self.consumed_edit.is_some_and(|(k, _)| k == key) {
            self.consumed_edit = None;
        }
    }

    pub(crate) fn reset_history(&mut self, peer: Option<PeerId>) {
        if let Some(channel) = peer {
            self.current.retain(|(id, _), _| *id != channel);
            self.previous.retain(|(id, _), _| *id != channel);
            if self.consumed_edit.is_some_and(|((id, _), _)| id == channel) {
                self.consumed_edit = None;
            }
            // Document selections are only created for private users.
        } else {
            *self = Self::default();
        }
    }

    pub(crate) fn deleted(&mut self, peer: Option<PeerId>, ids: &[i32]) {
        self.documents.deleted(peer, ids);
        if let Some(peer) = peer {
            for &id in ids {
                self.forget((peer, MessageId(id)));
            }
            return;
        }
        let ids: HashSet<_> = ids.iter().copied().collect();
        let keep = |&(candidate, id): &Key, _: &mut u64| {
            candidate.0 < -1_000_000_000_000 || !ids.contains(&id.0)
        };
        self.current.retain(keep);
        self.previous.retain(keep);
        if self
            .consumed_edit
            .is_some_and(|((peer, id), _)| peer.0 > -1_000_000_000_000 && ids.contains(&id.0))
        {
            self.consumed_edit = None;
        }
    }

    fn revision(&self, text: &str, kind: TextKind) -> u64 {
        let formatted = kind == TextKind::Formatted;
        self.hasher.hash_one((text, formatted))
    }

    pub(crate) fn remember(&mut self, key: Key, text: &str, kind: TextKind) {
        self.forget(key);
        if self.current.len() >= WINDOW {
            self.previous = std::mem::take(&mut self.current);
        }
        self.current.insert(key, self.revision(text, kind));
    }

    pub(crate) fn observe(&mut self, raw: &e::Message, owner: i64) -> Result<(), Failure> {
        self.documents.observe(raw, owner);
        match raw {
            e::Message::Message(m) if own_text(m, owner) => {
                let key = (peer_id(&m.peer_id)?, MessageId(m.id));
                self.remember(key, &m.message, text_kind(m));
            }
            raw => {
                if let (Some(peer), id) = row_key(raw) {
                    self.forget((peer_id(peer)?, MessageId(id)));
                }
            }
        }
        Ok(())
    }

    // Consume the observed revision before awaiting. An ambiguous RPC failure
    // requires a refresh. Neither queued duplicates nor reconnect replay it.
    async fn preflight(
        &mut self,
        wire: &Wire,
        key: Key,
        expected: &str,
        intent: Intent,
    ) -> Result<(PeerRef, i64, t::Message), Failure> {
        let (peer, id) = key;
        let owner = wire.session.owner()?.ok_or(Failure::Identity)?;
        let reference = resolve(wire, peer).await?;
        let channel = reference.id.kind() == PeerKind::Channel;
        if intent == Intent::Delete && (channel || peer.0 == owner) {
            return Err(Failure::Unsupported);
        }
        if channel
            && !matches!(
                wire.session.peer(reference.id).await?,
                Some(PeerInfo::Channel {
                    kind: Some(ChannelKind::Megagroup | ChannelKind::Gigagroup),
                    ..
                })
            )
        {
            return Err(Failure::Unsupported);
        }
        let revision = self
            .current
            .get(&key)
            .or_else(|| self.previous.get(&key))
            .copied()
            .or_else(|| {
                self.consumed_edit
                    .filter(|(candidate, _)| intent == Intent::CheckEdit && *candidate == key)
                    .map(|(_, hash)| hash)
            })
            .filter(|hash| {
                *hash == self.revision(expected, TextKind::Plain)
                    || intent == Intent::Delete
                        && *hash == self.revision(expected, TextKind::Formatted)
            })
            .ok_or(Failure::Changed)?;
        self.forget(key);
        if intent != Intent::Delete {
            self.consumed_edit = Some((key, revision));
        }
        let ids = vec![t::InputMessageId { id: id.0 }.into()];
        let response = if channel {
            wire.invoke(&f::channels::GetMessages {
                channel: reference.into(),
                id: ids,
            })
            .await?
        } else {
            wire.invoke(&f::messages::GetMessages { id: ids }).await?
        };
        // After a reply that contradicts or cannot confirm the original,
        // only a new observation can make this revision eligible again.
        if intent != Intent::Delete {
            self.consumed_edit = None;
        }
        let mut rows = match response {
            e::messages::Messages::Messages(batch) => batch.messages,
            e::messages::Messages::Slice(batch) => batch.messages,
            e::messages::Messages::ChannelMessages(batch) if channel => batch.messages,
            _ => return Err(Failure::Changed),
        };
        if rows.len() != 1 {
            return Err(Failure::Changed);
        }
        let Some(e::Message::Message(row)) = rows.pop() else {
            return Err(Failure::Changed);
        };
        if row.id != id.0
            || peer_id(&row.peer_id)? != peer
            || !own_text(&row, owner)
            || row.message != expected
            // The new text would come without the look of the old one.
            || intent != Intent::Delete && text_kind(&row) != TextKind::Plain
        {
            return Err(Failure::Changed);
        }
        if intent == Intent::Edit {
            self.consumed_edit = Some((key, revision));
        }
        // Permit biased worker shutdown and check cancellation after the read.
        tokio::task::yield_now().await;
        Ok((reference, owner, row))
    }

    pub(crate) async fn check_edit(
        &mut self,
        wire: &Wire,
        peer: PeerId,
        id: MessageId,
        expected: &str,
        ticket: &std::sync::Weak<()>,
    ) -> Result<(), Failure> {
        if ticket.strong_count() == 0 {
            return Err(Failure::Stale);
        }
        let (_, _, verified) = self
            .preflight(wire, (peer, id), expected, Intent::CheckEdit)
            .await?;
        if ticket.strong_count() == 0 {
            return Err(Failure::Stale);
        }
        self.remember((peer, id), &verified.message, TextKind::Plain);
        Ok(())
    }

    pub(crate) async fn edit(
        &mut self,
        wire: &Wire,
        peer: PeerId,
        id: MessageId,
        expected: &str,
        text: &str,
    ) -> Result<Message, Failure> {
        // Telegram drops the outer space, and then it is not what was sent.
        let text = text.trim();
        let (reference, owner, row) = self
            .preflight(wire, (peer, id), expected, Intent::Edit)
            .await?;
        let request = EditRequest(f::messages::EditMessage {
            // A card stays. None appears for a link which had none before.
            no_webpage: Card::of(&row) == Card::None && entities::links(row.entities.as_ref()),
            invert_media: row.invert_media,
            peer: reference.into(),
            id: id.0,
            message: Some(text.to_owned()),
            media: None,
            reply_markup: None,
            entities: None,
            schedule_date: None,
            schedule_repeat_period: None,
            quick_reply_shortcut_id: None,
            rich_message: None,
        });
        let response = wire.invoke(&request.0).await?;
        let channel = reference.id.kind() == PeerKind::Channel;
        let mut confirmed = None;
        for update in updates(response)? {
            let raw = match update {
                e::Update::EditMessage(u) if !channel => u.message,
                e::Update::EditChannelMessage(u) if channel => u.message,
                _ => continue,
            };
            let e::Message::Message(m) = &raw else {
                continue;
            };
            if m.id != id.0 || peer_id(&m.peer_id)? != peer {
                continue;
            }
            if confirmed.is_some() || !own_message(m, owner) || m.message != text {
                return Err(Failure::Unconfirmed);
            }
            confirmed = Some(raw);
        }
        let raw = confirmed.ok_or(Failure::Unconfirmed)?;
        self.observe(&raw, owner)?;
        // A text that has become protected or expiring confirms nothing.
        if !matches!(&raw, e::Message::Message(m) if visible(m)) {
            return Err(Failure::Unconfirmed);
        }
        crate::content::row(raw, None, &self.names, owner)?.ok_or(Failure::Unconfirmed)
    }

    pub(crate) async fn delete_for_me(
        &mut self,
        wire: &Wire,
        peer: PeerId,
        id: MessageId,
        expected: &str,
    ) -> Result<(), Failure> {
        self.preflight(wire, (peer, id), expected, Intent::Delete)
            .await?;
        let e::messages::AffectedMessages::Messages(ack) = wire
            .invoke(&f::messages::DeleteMessages {
                revoke: false,
                id: vec![id.0],
            })
            .await?;
        if ack.pts <= 0 || ack.pts_count != 1 {
            return Err(Failure::Unconfirmed);
        }
        Ok(())
    }
}

struct EditRequest(f::messages::EditMessage);

impl Drop for EditRequest {
    fn drop(&mut self) {
        self.0.message.zeroize();
    }
}

fn updates(response: e::Updates) -> Result<Vec<e::Update>, Failure> {
    let updates = match response {
        e::Updates::UpdateShort(short) => vec![short.update],
        e::Updates::Updates(batch) => batch.updates,
        e::Updates::Combined(batch) => batch.updates,
        _ => return Err(Failure::Unconfirmed),
    };
    if updates.len() > 1000 {
        return Err(Failure::Protocol);
    }
    Ok(updates)
}

pub(crate) async fn pin(wire: &Wire, peer: PeerId, pinned: bool) -> Result<Event, Failure> {
    let reference = resolve(wire, peer).await?;
    if matches!(
        wire.session.peer(reference.id).await?,
        Some(PeerInfo::Channel {
            kind: Some(ChannelKind::Community),
            ..
        })
    ) {
        return Err(Failure::Unsupported);
    }
    if !wire
        .invoke(&f::messages::ToggleDialogPin {
            pinned,
            peer: t::InputDialogPeer {
                peer: reference.into(),
            }
            .into(),
        })
        .await?
    {
        return Err(Failure::Denied);
    }
    Ok(Event::DialogPinned { peer, pinned })
}

pub(crate) fn folder_changes(change: t::UpdateFolderPeers) -> Result<Vec<(PeerId, bool)>, Failure> {
    if change.folder_peers.len() > 1000 {
        return Err(Failure::Protocol);
    }
    change
        .folder_peers
        .into_iter()
        .map(|e::FolderPeer::Peer(p)| match p.folder_id {
            0 | 1 => Ok((peer_id(&p.peer)?, p.folder_id == 1)),
            _ => Err(Failure::Protocol),
        })
        .collect()
}

/// The pins of one list in their new order. None if the update does not name it.
pub(crate) fn pinned_order(change: t::UpdatePinnedDialogs) -> Result<Option<Event>, Failure> {
    let archived = match change.folder_id {
        None | Some(0) => false,
        Some(1) => true,
        Some(_) => return Err(Failure::Protocol),
    };
    let Some(order) = change.order else {
        return Ok(None);
    };
    if order.len() > 1000 {
        return Err(Failure::Protocol);
    }
    // The archive and the communities have no rows of their own.
    let peers = order.iter().filter_map(|pin| match pin {
        e::DialogPeer::Peer(pin) => Some(peer_id(&pin.peer)),
        _ => None,
    });
    let peers = peers.collect::<Result<_, _>>()?;
    Ok(Some(Event::PinnedOrder { archived, peers }))
}

pub(crate) async fn archive(wire: &Wire, peer: PeerId, archived: bool) -> Result<Event, Failure> {
    let reference = resolve(wire, peer).await?;
    let response = wire
        .invoke(&f::folders::EditPeerFolders {
            folder_peers: vec![
                t::InputFolderPeer {
                    peer: reference.into(),
                    folder_id: i32::from(archived),
                }
                .into(),
            ],
        })
        .await?;
    let mut confirmed = false;
    for update in updates(response)? {
        if let e::Update::FolderPeers(change) = update {
            for (id, state) in folder_changes(change)? {
                if id == peer {
                    if confirmed || state != archived {
                        return Err(Failure::Unconfirmed);
                    }
                    confirmed = true;
                }
            }
        }
    }
    if confirmed {
        Ok(Event::Archived { peer, archived })
    } else {
        Err(Failure::Unconfirmed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_revokes_only_affected_edit_rechecks() {
        let channel = PeerId(-1_000_000_000_042);
        let other = PeerId(-1_000_000_000_043);
        let consumed = Some(((channel, MessageId(5)), 17));
        let mut targets = Targets {
            consumed_edit: consumed,
            ..Default::default()
        };
        targets.reset_history(Some(other));
        assert_eq!(targets.consumed_edit, consumed);
        targets.reset_history(Some(channel));
        assert_eq!(targets.consumed_edit, None);
        targets.consumed_edit = consumed;
        targets.reset_history(None);
        assert_eq!(targets.consumed_edit, None);
    }

    #[test]
    fn a_group_that_becomes_protected_ends_the_recheck_of_an_edit() {
        let peer = PeerId(-1_000_000_000_042);
        for protected in [false, true] {
            let info = crate::GroupInfo::Active(crate::GroupDetails {
                kind: crate::GroupKind::Supergroup,
                members: None,
                role: None,
                protected,
                admin: Box::new([]),
                personal: None,
                defaults: None,
                community: false,
            });
            let consumed = Some(((peer, MessageId(5)), 17));
            let mut targets = Targets {
                consumed_edit: consumed,
                ..Default::default()
            };
            targets.edit_permissions(&Event::Groups(vec![(peer, info.into())]));
            assert_eq!(targets.consumed_edit, consumed.filter(|_| !protected));
        }
    }

    #[test]
    fn reset_retires_both_generations_for_affected_peers() {
        let mut targets = Targets::default();
        let channel = PeerId(-1_000_000_000_042);
        let direct = PeerId(6);
        for id in 1..=WINDOW as i32 + 3 {
            targets.remember(
                (if id % 2 == 0 { channel } else { direct }, MessageId(id)),
                "fixture",
                TextKind::Plain,
            );
        }
        targets.reset_history(Some(channel));
        for map in [&targets.current, &targets.previous] {
            assert!(!map.is_empty());
            assert!(map.keys().all(|(p, _)| *p == direct));
        }
        targets.reset_history(None);
        assert!(targets.previous.is_empty() && targets.current.is_empty());
    }

    #[test]
    fn target_metadata_has_a_fixed_bound_and_purges_old_rows() {
        let mut targets = Targets::default();
        for id in 1..=(WINDOW * 3 + 1) as i32 {
            targets.remember((PeerId(6), MessageId(id)), "test", TextKind::Plain);
            assert!(targets.current.len() + targets.previous.len() <= 2 * WINDOW);
        }
        assert!(!targets.current.contains_key(&(PeerId(6), MessageId(1))));
        assert!(!targets.previous.contains_key(&(PeerId(6), MessageId(1))));
        assert_eq!(targets.current.len(), 1);
        assert_eq!(targets.previous.len(), WINDOW);
    }
}
