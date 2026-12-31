//! TL projections for native presentation. No message bodies are written into
//! the session cache. Counts, names and peer references come from Telegram.
use std::collections::HashMap;
use std::sync::Arc;

use grammers_client::tl::{self, enums as e, functions as f, types as t};
use grammers_session::Session;
use grammers_session::types::{PeerId as Id, PeerInfo, PeerKind, PeerRef};
use grammers_session::updates::{MessageBoxes, UpdatesLike};

use crate::actions::Targets;
use crate::folder_projection::{DialogMetadata, Kind};
use crate::outbox::Intent;
use crate::session::{channel_id, chat_id};
use crate::wire::Wire;
use crate::{Dialog, Failure, GroupInfo, Message, MessageId, PeerId};

const PAGE: i32 = 50;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Cursor {
    #[default]
    Start,
    // A slice can contain only pins and the archive header. Resume from
    // the start of the unpinned list without using an arbitrary pin's date.
    Unpinned,
    After {
        peer: PeerRef,
        id: i32,
        date: i32,
    },
    End,
}

pub(crate) fn peer_id(peer: &e::Peer) -> Result<PeerId, Failure> {
    let id = match peer {
        e::Peer::User(u) => Id::user(u.user_id),
        e::Peer::Chat(c) => chat_id(c.chat_id),
        e::Peer::Channel(c) => channel_id(c.channel_id),
    };
    id.and_then(Id::bot_api_dialog_id)
        .map(PeerId)
        .ok_or(Failure::Protocol)
}

pub(crate) fn row_key(raw: &e::Message) -> (Option<&e::Peer>, i32) {
    match raw {
        e::Message::Message(m) => (Some(&m.peer_id), m.id),
        e::Message::Service(m) => (Some(&m.peer_id), m.id),
        e::Message::Empty(m) => (m.peer_id.as_ref(), m.id),
    }
}

// Grammers 0.12's message box assumes these TL variants have matching
// scopes. Validate before dispatch to its accounting code.
pub(crate) fn check_update_peers(updates: &[e::Update]) -> Result<(), Failure> {
    if updates.len() > 10_000 {
        return Err(Failure::Protocol);
    }
    for update in updates {
        let (peer, channel) = match update {
            e::Update::NewMessage(u) => (row_key(&u.message).0, false),
            e::Update::EditMessage(u) => (row_key(&u.message).0, false),
            e::Update::NewChannelMessage(u) => {
                // Grammers ignores the pts of a peerless messageEmpty. It
                // projects no row. A peerless edit could revoke unrelated
                // rows, so it still requires a channel below.
                let Some(peer) = row_key(&u.message).0 else {
                    continue;
                };
                (Some(peer), true)
            }
            e::Update::EditChannelMessage(u) => (row_key(&u.message).0, true),
            e::Update::ReadHistoryInbox(u) => (Some(&u.peer), false),
            e::Update::ReadHistoryOutbox(u) => (Some(&u.peer), false),
            e::Update::PinnedMessages(u) => (Some(&u.peer), false),
            _ => continue,
        };
        if matches!(peer, Some(e::Peer::Channel(_))) != channel {
            return Err(Failure::Protocol);
        }
        if let Some(peer) = peer {
            peer_id(peer)?;
        }
    }
    Ok(())
}

/// Only keys and sequence numbers, never message bodies. The message box may
/// hold updates across packets until an earlier missing sequence is restored.
pub(crate) type PrivateRestrictions = HashMap<(i64, i32), i32>;

pub(crate) fn check_socket_update(
    update: &UpdatesLike,
    restrictions: &mut PrivateRestrictions,
) -> Result<(), Failure> {
    let packet = match update {
        UpdatesLike::Updates(batch) => batch,
        UpdatesLike::InvitedUsers(batch) => &batch.updates,
        UpdatesLike::ChatInviteJoinResult(batch) => &batch.updates,
        _ => return Ok(()),
    };
    let updates: &[e::Update] = match packet {
        e::Updates::UpdateShort(u) => std::slice::from_ref(&u.update),
        e::Updates::Updates(batch) => &batch.updates,
        e::Updates::Combined(batch) => &batch.updates,
        _ => return Ok(()),
    };
    check_update_peers(updates)?;
    // Equal pts can cause one conflicting copy to be dropped by the message
    // box. Keep a negative policy until the common pts checkpoint catches up.
    for update in updates {
        if let Some((peer, m, pts)) = direct_message(update)
            && restricted(m)
        {
            let through = restrictions.entry((peer, m.id)).or_default();
            *through = (*through).max(pts);
            if restrictions.len() > 40_000 {
                // Never evict a pending restriction to accept fresh input.
                return Err(Failure::Protocol);
            }
        }
    }
    Ok(())
}

pub(crate) fn direct_message(update: &e::Update) -> Option<(i64, &t::Message, i32)> {
    let (raw, pts) = match update {
        e::Update::NewMessage(u) => (&u.message, u.pts),
        e::Update::EditMessage(u) => (&u.message, u.pts),
        _ => return None,
    };
    let e::Message::Message(m) = raw else {
        return None;
    };
    let e::Peer::User(user) = &m.peer_id else {
        return None;
    };
    Some((user.user_id, m, pts))
}

// Grammers clears access hashes for min records but exports bot=false as
// known. Merging that with a cached bot hash could enable private hints.
// Negative flags on an incomplete participant are not new evidence.
fn cached_user(raw: &e::User) -> PeerInfo {
    let mut info = PeerInfo::from(raw);
    if let e::User::User(user) = raw
        && user.min
        && let PeerInfo::User { bot, is_self, .. } = &mut info
    {
        *bot = user.bot.then_some(true);
        *is_self = user.is_self.then_some(true);
    }
    info
}

pub(crate) async fn resolve(wire: &Wire, peer: PeerId) -> Result<PeerRef, Failure> {
    let id = Id::from_bot_api_dialog_id(peer.0).ok_or(Failure::UnknownPeer)?;
    wire.session.peer_ref(id).await?.ok_or(Failure::UnknownPeer)
}

fn peer_infos(users: &[e::User], chats: &[e::Chat]) -> Result<Vec<PeerInfo>, Failure> {
    if users.len().saturating_add(chats.len()) > 10_000 {
        return Err(Failure::Protocol);
    }
    Ok(users
        .iter()
        .map(cached_user)
        .chain(chats.iter().map(PeerInfo::from))
        .collect())
}

pub(crate) async fn cache(
    wire: &Wire,
    users: &[e::User],
    chats: &[e::Chat],
) -> Result<(), Failure> {
    wire.session.cache_peers(peer_infos(users, chats)?).await?;
    Ok(())
}

struct Identity {
    title: String,
    group: Option<Arc<GroupInfo>>,
    kind: Kind,
}

fn names(users: Vec<e::User>, chats: Vec<e::Chat>) -> HashMap<PeerId, Identity> {
    let mut result: HashMap<PeerId, Identity> = HashMap::with_capacity(users.len() + chats.len());
    for user in users {
        if let e::User::User(user) = user {
            let mut kind = if user.min {
                Kind::Unknown
            } else {
                Kind::user(Some(user.bot), Some(user.contact))
            };
            if let Some(previous) = result.get(&PeerId(user.id))
                && previous.kind != kind
            {
                kind = Kind::Unknown;
            }
            let name = [
                user.first_name.unwrap_or_default(),
                user.last_name.unwrap_or_default(),
            ]
            .join(" ");
            // Telegram sends such an account without a name. MawGram gives it
            // the same stub in every list (data/data_session.cpp).
            let label = if user.deleted {
                "Удалённый аккаунт".to_owned()
            } else if name.trim().is_empty() {
                user.username.unwrap_or_default()
            } else {
                name.trim().to_owned()
            };
            result.insert(
                PeerId(user.id),
                Identity {
                    title: label,
                    group: None,
                    kind,
                },
            );
        }
    }
    for chat in chats {
        let Some(id) = PeerInfo::from(&chat).id().bot_api_dialog_id() else {
            continue;
        };
        let info = GroupInfo::project(&chat);
        if let Some(Identity {
            group: Some(previous),
            ..
        }) = result.get_mut(&PeerId(id))
        {
            Arc::make_mut(previous).reconcile(info);
            continue;
        }
        let group = Some(Arc::new(info));
        let label = match chat {
            e::Chat::Empty(_) => continue,
            e::Chat::Chat(c) => c.title,
            e::Chat::Forbidden(c) => c.title,
            e::Chat::Channel(c) => c.title,
            e::Chat::ChannelForbidden(c) => c.title,
            e::Chat::Community(c) => c.title,
            e::Chat::CommunityForbidden(c) => c.title,
        };
        result.insert(
            PeerId(id),
            Identity {
                title: label,
                group,
                kind: Kind::Unknown,
            },
        );
    }
    result
}

/// The text-only projection must never leak restricted, expiring or paid
/// content to a view which cannot enforce the corresponding restrictions.
pub(crate) fn visible(message: &t::Message) -> bool {
    (!message.message.is_empty() && message.message.len() <= 64 * 1024 && !restricted(message))
        || crate::polls::row_marker(message)
}

pub(crate) fn restricted(message: &t::Message) -> bool {
    message.noforwards
        || message.ttl_period.is_some()
        || message.restriction_reason.is_some()
        || match &message.media {
            Some(e::MessageMedia::Photo(photo)) => photo.ttl_seconds.is_some(),
            Some(e::MessageMedia::Document(file)) => file.ttl_seconds.is_some(),
            Some(e::MessageMedia::PaidMedia(_) | e::MessageMedia::Story(_)) => true,
            _ => false,
        }
}

pub(crate) fn project(
    raw: e::Message,
    document: Option<crate::Document>,
) -> Result<Option<Message>, Failure> {
    let e::Message::Message(message) = raw else {
        return Ok(None);
    };
    if document.is_none() && !visible(&message) {
        return Ok(None);
    }
    if message.id <= 0 || message.date < 0 {
        return Err(Failure::Protocol);
    }
    let poll = crate::polls::row_marker(&message);
    Ok(Some(Message {
        peer: peer_id(&message.peer_id)?,
        id: MessageId(message.id),
        text_kind: if poll {
            crate::TextKind::Poll
        } else if document.is_none() && crate::actions::plain_text(&message) {
            crate::TextKind::Plain
        } else {
            crate::TextKind::Other
        },
        text: if poll {
            "Опрос · Открыть".into()
        } else {
            message.message
        },
        document,
        outgoing: message.out,
        date: message.date,
        edited: message.edit_date.is_some() && !message.edit_hide,
        byline: Default::default(),
    }))
}

// Existing page-level tests retain the original two-field contract. The
// production worker consumes the same projection plus folder metadata.
#[cfg(test)]
pub(crate) async fn dialogs(
    wire: &Wire,
    archived: bool,
    cursor: Cursor,
    boxes: &mut MessageBoxes,
) -> Result<(Vec<Dialog>, Cursor), Failure> {
    let (rows, next, _) = dialogs_with_metadata(wire, archived, cursor, boxes).await?;
    Ok((rows, next))
}

pub(crate) async fn dialogs_with_metadata(
    wire: &Wire,
    archived: bool,
    cursor: Cursor,
    boxes: &mut MessageBoxes,
) -> Result<(Vec<Dialog>, Cursor, Vec<DialogMetadata>), Failure> {
    let (offset_peer, offset_id, offset_date) = match cursor {
        Cursor::Start | Cursor::Unpinned => (e::InputPeer::Empty, 0, 0),
        Cursor::After { peer, id, date } => (peer.into(), id, date),
        Cursor::End => return Ok((Vec::new(), Cursor::End, Vec::new())),
    };
    let folder = i32::from(archived);
    let reply = wire
        .invoke(&f::messages::GetDialogs {
            exclude_pinned: cursor != Cursor::Start,
            folder_id: Some(folder),
            offset_peer,
            offset_id,
            offset_date,
            limit: PAGE,
            hash: 0,
        })
        .await?;
    let (dialogs, messages, users, chats, last) = match reply {
        e::messages::Dialogs::Dialogs(d) => (d.dialogs, d.messages, d.users, d.chats, true),
        e::messages::Dialogs::Slice(d) if d.count >= 0 => {
            let empty = d.dialogs.is_empty();
            (d.dialogs, d.messages, d.users, d.chats, empty)
        }
        _ => return Err(Failure::Protocol),
    };
    let page = t::messages::Dialogs {
        dialogs,
        messages,
        chats,
        users,
    };
    let Projected {
        dialogs: result,
        anchors,
        metadata,
    } = project_dialogs(wire, archived, last, page, boxes)?;
    let mut next = if !last && cursor == Cursor::Start {
        Cursor::Unpinned
    } else {
        Cursor::End
    };
    // Keep the peer, message ID and date together even if some top messages
    // were omitted. The last resolvable row may have no displayable preview.
    for (peer, id, date) in anchors.into_iter().rev() {
        let peer = match resolve(wire, peer).await {
            Ok(peer) => peer,
            Err(Failure::UnknownPeer) => continue,
            Err(err) => return Err(err),
        };
        next = Cursor::After { peer, id, date };
        if next == cursor {
            next = Cursor::End;
        }
        break;
    }
    Ok((result, next, metadata))
}

/// The peer, last message and date a following page can continue from.
type Anchor = (PeerId, i32, i32);

pub(crate) struct Projected {
    pub(crate) dialogs: Vec<Dialog>,
    anchors: Vec<Anchor>,
    pub(crate) metadata: Vec<DialogMetadata>,
}

/// The rows of one reply in this folder. A page that is not the last also gets
/// the continuation points of its unpinned rows.
pub(crate) fn project_dialogs(
    wire: &Wire,
    archived: bool,
    last: bool,
    page: t::messages::Dialogs,
    boxes: &mut MessageBoxes,
) -> Result<Projected, Failure> {
    let folder = i32::from(archived);
    let t::messages::Dialogs {
        dialogs,
        messages,
        chats,
        users,
    } = page;
    if dialogs.len() > 1000 || messages.len() > 1000 {
        return Err(Failure::Protocol);
    }
    let peers = peer_infos(&users, &chats)?;
    wire.session.validate_peers(&peers)?;
    let mut titles = names(users, chats);
    let mut latest = HashMap::new();
    for message in messages {
        let (key, date, preview) = match message {
            e::Message::Message(m) => {
                let preview = if visible(&m) {
                    m.message.chars().take(256).collect()
                } else {
                    String::new()
                };
                ((peer_id(&m.peer_id)?, m.id), m.date, preview)
            }
            e::Message::Service(m) => ((peer_id(&m.peer_id)?, m.id), m.date, String::new()),
            _ => continue,
        };
        latest.insert(key, (date, preview));
    }
    let mut result: Vec<Dialog> = Vec::with_capacity(dialogs.len());
    let mut folder_metadata: Vec<DialogMetadata> = Vec::with_capacity(dialogs.len());
    let mut anchors = Vec::new();
    for dialog in dialogs {
        let e::Dialog::Dialog(dialog) = dialog else {
            continue;
        };
        // Telegram can omit the folder on folder-scoped replies. An explicit
        // different folder must never become this list's continuation point.
        if dialog.folder_id.is_some_and(|id| id != folder) {
            continue;
        }
        if dialog.top_message < 0 || dialog.read_inbox_max_id < 0 {
            return Err(Failure::Protocol);
        }
        let peer = peer_id(&dialog.peer)?;
        let (date, preview) = latest
            .remove(&(peer, dialog.top_message))
            .unwrap_or_default();
        if !last && !dialog.pinned && dialog.top_message > 0 && date > 0 {
            anchors.push((peer, dialog.top_message, date));
        }
        let mute = crate::mute::project(&dialog.notify_settings);
        let mention =
            (dialog.unread_mentions_count >= 0).then_some(dialog.unread_mentions_count > 0);
        let Some(Identity { title, group, kind }) = titles.remove(&peer) else {
            // Keep the first row and pagination anchors. Conflicting copies
            // invalidate only the corresponding hint in this folder's page.
            if let Some(row) = result.iter_mut().find(|row| row.peer == peer) {
                if row.mute != mute {
                    row.mute = crate::dialog_mute::DialogMute::Unknown;
                }
                if row.unread_mark != Some(dialog.unread_mark) {
                    row.unread_mark = None;
                }
                if let Some(meta) = folder_metadata.iter_mut().find(|meta| meta.peer == peer) {
                    if meta.has_unread_mention != mention {
                        meta.has_unread_mention = None;
                    }
                    if meta
                        .activity
                        .is_some_and(|(id, _)| id != dialog.top_message)
                    {
                        meta.activity = None;
                    }
                }
            }
            continue;
        };
        if let (e::Peer::Channel(c), Some(pts)) = (&dialog.peer, dialog.pts)
            && pts > 0
        {
            boxes.try_set_channel_state(c.channel_id, pts);
        }
        folder_metadata.push(DialogMetadata {
            peer,
            kind,
            has_unread_mention: mention,
            activity: (dialog.top_message > 0 && date > 0).then_some((dialog.top_message, date)),
        });
        result.push(Dialog {
            peer,
            title,
            preview: if group.as_deref().is_some_and(GroupInfo::hide_preview) {
                String::new()
            } else {
                preview
            },
            unread_mark: (!matches!(group.as_deref(), Some(GroupInfo::Unavailable)))
                .then_some(dialog.unread_mark),
            group,
            top_message: MessageId(dialog.top_message),
            read_inbox_max_id: MessageId(dialog.read_inbox_max_id),
            unread: u32::try_from(dialog.unread_count).map_err(|_| Failure::Protocol)?,
            pinned: dialog.pinned,
            mute,
            archived,
        });
    }
    // Only successfully projected rows reserve space, not every participant
    // or an unrelated dialog in a folder-scoped response.
    wire.session
        .cache_dialogs(peers, result.iter().map(|d| d.peer))?;
    Ok(Projected {
        dialogs: result,
        anchors,
        metadata: folder_metadata,
    })
}

/// Read-only recovery of folder metadata for existing loaded peer references.
/// Never cache raw message bodies, access hashes, new peers, or server state.
pub(crate) async fn refresh_folder_metadata(
    wire: &Wire,
    requested: &[PeerId],
) -> Result<Vec<DialogMetadata>, Failure> {
    if requested.len() > 32 {
        return Err(Failure::Input);
    }
    let mut peers = Vec::new();
    let mut allowed = std::collections::HashSet::new();
    for &peer in requested {
        if allowed.contains(&peer) {
            continue;
        }
        match resolve(wire, peer).await {
            Ok(reference) => {
                peers.push(
                    t::InputDialogPeer {
                        peer: reference.into(),
                    }
                    .into(),
                );
                allowed.insert(peer);
            }
            Err(Failure::UnknownPeer) => {}
            Err(error) => return Err(error),
        }
    }
    if peers.is_empty() {
        return Ok(Vec::new());
    }
    let data: t::messages::PeerDialogs = wire
        .checked(&f::messages::GetPeerDialogs { peers })
        .await?
        .into();
    if data.dialogs.len() > allowed.len()
        || data.users.len() > 1000
        || data.chats.len() > 1000
        || data.messages.len() > 1000
    {
        return Err(Failure::Protocol);
    }
    let mut kinds = HashMap::new();
    for user in data.users {
        if let e::User::User(user) = user
            && !user.min
            && allowed.contains(&PeerId(user.id))
        {
            let kind = Kind::user(Some(user.bot), Some(user.contact));
            kinds
                .entry(PeerId(user.id))
                .and_modify(|previous| {
                    if *previous != kind {
                        *previous = Kind::Unknown;
                    }
                })
                .or_insert(kind);
        }
    }
    let mut dates = HashMap::new();
    for message in data.messages {
        let (peer, id, date) = match message {
            e::Message::Message(m) => (peer_id(&m.peer_id)?, m.id, m.date),
            e::Message::Service(m) => (peer_id(&m.peer_id)?, m.id, m.date),
            _ => continue,
        };
        if allowed.contains(&peer) && id > 0 && date > 0 {
            dates
                .entry((peer, id))
                .and_modify(|prior| {
                    if *prior != Some(date) {
                        *prior = None;
                    }
                })
                .or_insert(Some(date));
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut rows = Vec::new();
    for raw in data.dialogs {
        let e::Dialog::Dialog(dialog) = raw else {
            return Err(Failure::Protocol);
        };
        let peer = peer_id(&dialog.peer)?;
        if !allowed.contains(&peer) || !seen.insert(peer) || dialog.top_message < 0 {
            return Err(Failure::Protocol);
        }
        let date = dates.get(&(peer, dialog.top_message)).copied().flatten();
        rows.push(DialogMetadata {
            peer,
            kind: kinds.get(&peer).copied().unwrap_or(Kind::Unknown),
            has_unread_mention: (dialog.unread_mentions_count >= 0)
                .then_some(dialog.unread_mentions_count > 0),
            activity: date.map(|date| (dialog.top_message, date)),
        });
    }
    Ok(rows)
}

pub(crate) enum PageRequest {
    History(Option<MessageId>),
    Matches {
        before: Option<MessageId>,
        query: String,
    },
    Around(MessageId),
}
pub(crate) struct HistoryPage {
    pub head: Option<MessageId>,
    pub next: Option<MessageId>,
    pub messages: Vec<Message>,
    pub reactions: Option<crate::reaction_counts::Page>,
    pub revoked: Vec<i32>,
    pub chats: Vec<e::Chat>,
}

pub(crate) async fn history(
    wire: &Wire,
    targets: &mut Targets,
    hints: &mut crate::typing::Ingress,
    peer: PeerId,
    page: PageRequest,
) -> Result<HistoryPage, Failure> {
    let owner = wire.session.owner()?.ok_or(Failure::Identity)?;
    let input = resolve(wire, peer).await?;
    wire.session.protect_open(peer)?;
    let offset_id = match &page {
        PageRequest::History(before) | PageRequest::Matches { before, .. } => {
            before.map_or(0, |id| id.0)
        }
        PageRequest::Around(id) => id.0,
    };
    let regular = matches!(page, PageRequest::History(_));
    let searching = matches!(page, PageRequest::Matches { .. });
    let window = matches!(page, PageRequest::Around(_));
    let response = if let PageRequest::Matches { query, .. } = page {
        wire.invoke(&f::messages::Search {
            peer: input.into(),
            q: query,
            from_id: None,
            saved_peer_id: None,
            saved_reaction: None,
            top_msg_id: None,
            filter: e::MessagesFilter::InputMessagesFilterEmpty,
            min_date: 0,
            max_date: 0,
            offset_id,
            add_offset: 0,
            limit: PAGE,
            max_id: 0,
            min_id: 0,
            hash: 0,
        })
        .await?
    } else {
        wire.invoke(&f::messages::GetHistory {
            peer: input.into(),
            offset_id,
            offset_date: 0,
            add_offset: if window { -11 } else { 0 },
            limit: if window { 21 } else { PAGE },
            max_id: 0,
            min_id: 0,
            hash: 0,
        })
        .await?
    };
    let at_head = match &response {
        e::messages::Messages::Slice(m) => m.offset_id_offset.unwrap_or(0) == 0,
        e::messages::Messages::ChannelMessages(m) => m.offset_id_offset.unwrap_or(0) == 0,
        _ => true,
    };
    let (messages, users, chats, total) = match response {
        e::messages::Messages::Messages(m) => (m.messages, m.users, m.chats, None),
        e::messages::Messages::Slice(m) => {
            (m.messages, m.users, m.chats, Some((m.count, m.inexact)))
        }
        e::messages::Messages::ChannelMessages(m) => {
            (m.messages, m.users, m.chats, Some((m.count, m.inexact)))
        }
        e::messages::Messages::NotModified(_) => return Err(Failure::Protocol),
    };
    if messages.len()
        > if window {
            21
        } else if searching {
            PAGE as usize
        } else {
            100
        }
    {
        return Err(Failure::Protocol);
    }
    // A cached PeerInfo can retain the old hash of a deleted or restricted
    // user. Inspect the direct participant before this lossy conversion,
    // including search replies, without granting access from an undated page.
    if peer.0 > 0 && peer.0 != owner && users.len() <= 10_000 {
        let mut matching = users.iter().filter(|u| u.id() == peer.0);
        if let Some(raw) = matching.next() {
            if matching.next().is_some() {
                // Inspect the entire ambiguous input to catch conflicting
                // duplicates and any terminal deletion, in either order.
                hints.inspect(&users, None);
            } else {
                hints.inspect(std::slice::from_ref(raw), None);
            }
        }
    }
    cache(wire, &users, &chats).await?;
    targets.names.learn(&users, &chats);
    // Keep only aggregate snapshots until the normal projection, revocation
    // and deduplication steps determine which rows actually reach the UI.
    let reactions = if regular && peer.0 > 0 && peer.0 != owner && hints.allows(peer.0) {
        crate::reaction_counts::Page::collect(&wire.session, peer, &messages, owner).await
    } else {
        None
    };
    // History and search both advance by raw IDs, including omitted media,
    // service messages and protected rows. A context window never paginates.
    let len = messages.len() as i32;
    // Projection can remove every row. Only a complete, unshifted empty
    // response proves that the previous head no longer exists.
    let head = if regular && offset_id == 0 && at_head {
        match (len, total) {
            (0, None | Some((0, false))) => Some(MessageId(0)),
            (0, _) | (_, Some((_, true))) => None,
            (_, Some((count, _))) if count < len => None,
            _ => messages
                .iter()
                .map(|m| row_key(m).1)
                .max()
                .filter(|id| *id > 0)
                .map(MessageId),
        }
    } else {
        None
    };
    let more = if regular {
        total.map_or(len >= PAGE, |(count, inexact)| inexact || count > len)
    } else {
        searching && (len >= PAGE || total.is_some_and(|(count, _)| count > len))
    };
    let mut next: Option<MessageId> = None;
    let mut result = Vec::with_capacity(messages.len());
    let mut revoked = Vec::new();
    for raw in messages {
        let (source, id) = row_key(&raw);
        if let Some(source) = source
            && peer_id(source)? != peer
        {
            return Err(Failure::Protocol);
        }
        if more && id > 0 && (offset_id == 0 || id < offset_id) && next.is_none_or(|n| id < n.0) {
            next = Some(MessageId(id));
        }
        if let e::Message::Message(m) = &raw
            && restricted(m)
            && m.id > 0
        {
            revoked.push(m.id);
            continue;
        }
        targets.observe(&raw, owner)?;
        let document = targets.documents.get(&raw, wire.session.home_dc_id()?);
        let byline = targets.names.byline(&raw, owner);
        if let Some(mut message) = project(raw, document)? {
            message.byline = byline;
            result.push(message);
        }
    }
    result.sort_unstable_by_key(|m| m.id.0);
    result.dedup_by_key(|m| m.id);
    if !revoked.is_empty() {
        // A conflicting duplicate cannot restore a protected revision.
        revoked.sort_unstable();
        revoked.dedup();
        result.retain(|m| revoked.binary_search(&m.id.0).is_err());
    }
    if !window && offset_id != 0 {
        result.retain(|row| row.id.0 < offset_id);
    }
    if regular && next == Some(MessageId(1)) {
        next = None;
    }
    Ok(HistoryPage {
        head,
        next,
        messages: result,
        reactions,
        revoked,
        chats,
    })
}

pub(crate) async fn read(wire: &Wire, peer: PeerId, through: MessageId) -> Result<(), Failure> {
    let reference = resolve(wire, peer).await?;
    if reference.id.kind() == PeerKind::Channel {
        if !wire
            .invoke(&f::channels::ReadHistory {
                channel: reference.into(),
                max_id: through.0,
            })
            .await?
        {
            return Err(Failure::Denied);
        }
    } else {
        let e::messages::AffectedMessages::Messages(ack) = wire
            .invoke(&f::messages::ReadHistory {
                peer: reference.into(),
                max_id: through.0,
            })
            .await?;
        // An already-read row can legitimately advance the update counter by zero.
        if ack.pts <= 0 || ack.pts_count < 0 || ack.pts_count > ack.pts {
            return Err(Failure::Unconfirmed);
        }
    }
    Ok(())
}

pub(crate) async fn typing(wire: &Wire, peer: PeerId) -> Result<(), Failure> {
    let reference = resolve(wire, peer).await?;
    if !wire
        .invoke(&f::messages::SetTyping {
            peer: reference.into(),
            top_msg_id: None,
            action: e::SendMessageAction::SendMessageTypingAction,
        })
        .await?
    {
        return Err(Failure::Denied);
    }
    Ok(())
}

fn reply(id: MessageId) -> e::InputReplyTo {
    t::InputReplyToMessage {
        reply_to_msg_id: id.0,
        top_msg_id: None,
        reply_to_peer_id: None,
        quote_text: None,
        quote_entities: None,
        quote_offset: None,
        monoforum_peer_id: None,
        todo_item_id: None,
        poll_option: None,
        quote_rich: None,
    }
    .into()
}

/// Returns the confirmed ID, and the date and author if the reply has them.
pub(crate) async fn send(
    wire: &Wire,
    item: &Intent,
    names: &mut crate::authors::Names,
) -> Result<(MessageId, Option<(i32, crate::Byline)>), Failure> {
    let reference = resolve(wire, item.peer).await?;
    // The intent may have waited for a connection, a UI slot or an explicit retry.
    item.options.check_schedule()?;
    let response = wire
        .invoke(&f::messages::SendMessage {
            no_webpage: item.options.no_webpage,
            silent: item.options.silent,
            background: false,
            clear_draft: false,
            noforwards: false,
            update_stickersets_order: false,
            invert_media: false,
            allow_paid_floodskip: false,
            peer: reference.into(),
            reply_to: item.reply_to.map(reply),
            message: item.text.clone(),
            random_id: item.random_id,
            reply_markup: None,
            entities: None,
            schedule_date: item.options.schedule_date,
            schedule_repeat_period: None,
            send_as: None,
            quick_reply_shortcut: None,
            effect: None,
            allow_paid_stars: None,
            suggested_post: None,
            rich_message: None,
        })
        .await?;
    let id = acknowledgement(&response, item.random_id)?;
    // The server has accepted the message. Nothing below may turn that into
    // a failure, which would leave the intent waiting for another attempt.
    let owner = wire.session.owner().ok().flatten();
    let sent = owner.and_then(|owner| names.sent(&response, item.peer, id, owner));
    Ok((id, sent))
}

fn acknowledgement(response: &tl::enums::Updates, random_id: i64) -> Result<MessageId, Failure> {
    let find = |update: &e::Update| match update {
        e::Update::MessageId(ack) if ack.random_id == random_id => Some(ack.id),
        _ => None,
    };
    match response {
        e::Updates::UpdateShortSentMessage(m) => Some(m.id),
        e::Updates::UpdateShort(u) => find(&u.update),
        e::Updates::Updates(u) => u.updates.iter().find_map(find),
        e::Updates::Combined(u) => u.updates.iter().find_map(find),
        _ => None,
    }
    .filter(|id| *id > 0)
    .map(MessageId)
    .ok_or(Failure::Unconfirmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_matching_ack_can_finish_an_intent() {
        let ack = || {
            e::Updates::UpdateShort(t::UpdateShort {
                update: t::UpdateMessageId {
                    random_id: 29,
                    id: 7,
                }
                .into(),
                date: 1,
            })
        };
        assert_eq!(acknowledgement(&ack(), 29), Ok(MessageId(7)));
        assert_eq!(acknowledgement(&ack(), 30), Err(Failure::Unconfirmed));
        assert_eq!(
            acknowledgement(&e::Updates::TooLong, 29),
            Err(Failure::Unconfirmed)
        );
    }

    #[test]
    fn ids_from_different_peer_kinds_do_not_alias() {
        let user = peer_id(&t::PeerUser { user_id: 12 }.into()).unwrap();
        let chat = peer_id(&t::PeerChat { chat_id: 12 }.into()).unwrap();
        let channel = peer_id(&t::PeerChannel { channel_id: 12 }.into()).unwrap();
        assert_ne!(user, chat);
        assert_ne!(chat, channel);
        assert_ne!(channel, user);
        assert!(peer_id(&t::PeerChat { chat_id: i64::MIN }.into()).is_err());
        assert!(
            peer_id(
                &t::PeerChannel {
                    channel_id: i64::MIN
                }
                .into()
            )
            .is_err()
        );
        assert!(
            peer_id(
                &t::PeerChannel {
                    channel_id: i64::MAX
                }
                .into()
            )
            .is_err()
        );
    }
}
