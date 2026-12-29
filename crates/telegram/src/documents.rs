//! Deliberate exports of individual plain-text files in ordinary user dialogs.
//! No URL, filesystem path, file reference or access hash comes from the UI.
use crate::{Event, Failure, MessageId, PeerId, chats, wire::Wire};
use grammers_client::tl::{enums as e, functions as f, types as t};
use grammers_session::Session;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Weak},
    time::Duration,
};
use zeroize::Zeroizing;

const LIMIT: i32 = 256 * 1024;
const MAX_SELECTIONS: usize = 2048;
type Key = (PeerId, MessageId);

#[derive(PartialEq, Eq)]
struct Metadata {
    key: Key,
    owner: i64,
    id: i64,
    dc: i32,
    date: i32,
    edited: Option<i32>,
    out: bool,
    name: String,
    size: usize,
}

/// An opaque observed revision. Never serialize or use the displayed name as a path.
#[derive(Clone)]
pub struct Document(Arc<Metadata>);
impl PartialEq for Document {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for Document {}
impl Document {
    pub fn name(&self) -> &str {
        &self.0.name
    }
    pub fn size(&self) -> usize {
        self.0.size
    }
    pub fn message(&self) -> Key {
        self.0.key
    }
}

fn metadata(m: &t::Message, owner: i64) -> Option<(Metadata, &t::Document)> {
    let e::Peer::User(user) = &m.peer_id else {
        return None;
    };
    let sender = if m.out { owner } else { user.user_id };
    if owner <= 0
        || user.user_id <= 0
        || m.id <= 0
        || m.date <= 0
        || m.message.len() > 16_384
        || m.from_id
            .as_ref()
            .is_some_and(|p| !matches!(p, e::Peer::User(u) if u.user_id == sender))
        || m.noforwards
        || m.ttl_period.is_some()
        || m.restriction_reason.is_some()
        || m.fwd_from.is_some()
        || m.saved_peer_id.is_some()
        || m.via_bot_id.is_some()
        || m.via_business_bot_id.is_some()
        || m.guestchat_via_from.is_some()
        || m.paid_message_stars.is_some()
        || m.paid_suggested_post_stars
        || m.paid_suggested_post_ton
        || m.suggested_post.is_some()
        || m.post
        || m.post_author.is_some()
        || m.grouped_id.is_some()
        || m.rich_message.is_some()
        || m.video_processing_pending
        || m.legacy
        || m.offline
        || m.media_unread
        || m.from_scheduled
        || m.schedule_repeat_period.is_some()
        || m.reply_markup.is_some()
        || m.quick_reply_shortcut_id.is_some()
        || m.report_delivery_until_date.is_some()
    {
        return None;
    }
    let Some(e::MessageMedia::Document(media)) = &m.media else {
        return None;
    };
    if media.nopremium
        || media.spoiler
        || media.video
        || media.round
        || media.voice
        || media.ttl_seconds.is_some()
        || media.alt_documents.is_some()
        || media.video_cover.is_some()
        || media.video_timestamp.is_some()
    {
        return None;
    }
    let Some(e::Document::Document(file)) = &media.document else {
        return None;
    };
    let [e::DocumentAttribute::Filename(name)] = file.attributes.as_slice() else {
        return None;
    };
    if file.id == 0
        || file.access_hash == 0
        || file.dc_id <= 0
        || file.date <= 0
        || !(1..=512).contains(&file.file_reference.len())
        || !(1..=i64::from(LIMIT)).contains(&file.size)
        || file.mime_type != "text/plain"
        || file.thumbs.is_some()
        || file.video_thumbs.is_some()
    {
        return None;
    }
    // No path punctuation, invisible directional overrides or double extensions.
    let stem = name.file_name.strip_suffix(".txt")?;
    if stem.is_empty()
        || stem.len() > 96
        || stem.trim() != stem
        || !stem
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
    {
        return None;
    }
    Some((
        Metadata {
            key: (PeerId(user.user_id), MessageId(m.id)),
            owner,
            id: file.id,
            dc: file.dc_id,
            date: m.date,
            edited: m.edit_date,
            out: m.out,
            name: name.file_name.clone(),
            size: file.size as usize,
        },
        file,
    ))
}

#[derive(Default)]
pub(crate) struct Selections(HashMap<Key, Document>);

impl Selections {
    pub(crate) fn observe(&mut self, raw: &e::Message, owner: i64) {
        let (peer, id) = chats::row_key(raw);
        let Some(e::Peer::User(u)) = peer else { return };
        let key = (PeerId(u.user_id), MessageId(id));
        if let e::Message::Message(m) = raw
            && let Some((meta, _)) = metadata(m, owner)
        {
            // Overlapping history pages and search results may repeat the
            // current document. Preserve the displayed revision in that case.
            if self.0.get(&key).is_some_and(|doc| doc.0.as_ref() == &meta) {
                return;
            }
            if self.0.len() == MAX_SELECTIONS {
                self.0.clear();
            }
            self.0.insert(key, Document(Arc::new(meta)));
        } else {
            self.0.remove(&key);
        }
    }

    pub(crate) fn deleted(&mut self, peer: Option<PeerId>, ids: &[i32]) {
        let ids: HashSet<_> = ids.iter().copied().collect();
        self.0
            .retain(|(p, id), _| peer.is_some_and(|peer| *p != peer) || !ids.contains(&id.0));
    }

    pub(crate) fn get(&self, raw: &e::Message, dc: i32) -> Option<Document> {
        let (Some(e::Peer::User(u)), id) = chats::row_key(raw) else {
            return None;
        };
        self.0
            .get(&(PeerId(u.user_id), MessageId(id)))
            .filter(|d| d.0.dc == dc)
            .cloned()
    }

    pub(crate) async fn download(
        &self,
        wire: &Wire,
        doc: &Document,
        ticket: &Weak<()>,
    ) -> Result<Event, Failure> {
        let expected = doc.0.as_ref();
        if self.0.get(&expected.key) != Some(doc)
            || wire.session.owner()? != Some(expected.owner)
            || wire.session.home_dc_id()? != expected.dc
        {
            return Err(Failure::Changed);
        }
        // Single bounded transfer on the existing account queue. No retries,
        // authorization export, cross-DC migration, or parallel sender.
        let bytes = tokio::time::timeout(Duration::from_secs(15), fetch(wire, expected, ticket))
            .await
            .map_err(|_| Failure::Timeout)??;
        Ok(Event::Downloaded {
            document: doc.clone(),
            ticket: ticket.clone(),
            bytes,
        })
    }
}

async fn active(ticket: &Weak<()>) -> Result<(), Failure> {
    tokio::task::yield_now().await;
    if ticket.strong_count() == 0 {
        return Err(Failure::Stale);
    }
    Ok(())
}

async fn revalidate(
    wire: &Wire,
    expected: &Metadata,
    ticket: &Weak<()>,
) -> Result<t::InputDocumentFileLocation, Failure> {
    let (peer, id) = expected.key;
    active(ticket).await?;
    let input = chats::resolve(wire, peer).await?;
    let e::users::UserFull::Full(full) = wire
        .checked(&f::users::GetFullUser { id: input.into() })
        .await?;
    let e::UserFull::Full(info) = full.full_user;
    let e::PeerSettings::Settings(settings) = &info.settings;
    let mut users = full.users.iter().filter_map(|u| match u {
        e::User::User(u) if u.id == peer.0 => Some(u),
        _ => None,
    });
    let user = users.next().ok_or(Failure::Denied)?;
    if users.next().is_some()
        || user.min
        || user.bot
        || user.deleted
        || user.restricted
        || user.restriction_reason.is_some()
        || user.is_self != (peer.0 == expected.owner)
        || info.id != peer.0
        || info.noforwards_my_enabled
        || info.noforwards_peer_enabled
        || info.ttl_period.is_some()
        || info.send_paid_messages_stars.is_some()
        || user.send_paid_messages_stars.is_some()
        || settings.charge_paid_message_stars.is_some()
    {
        return Err(Failure::Denied);
    }
    active(ticket).await?;
    let batch = wire
        .checked(&f::messages::GetMessages {
            id: vec![t::InputMessageId { id: id.0 }.into()],
        })
        .await?;
    let e::messages::Messages::Messages(rows) = batch else {
        return Err(Failure::Changed);
    };
    let [e::Message::Message(m)] = rows.messages.as_slice() else {
        return Err(Failure::Changed);
    };
    let (meta, file) = metadata(m, expected.owner).ok_or(Failure::Changed)?;
    if &meta != expected {
        return Err(Failure::Changed);
    }
    Ok(t::InputDocumentFileLocation {
        id: file.id,
        access_hash: file.access_hash,
        file_reference: file.file_reference.clone(),
        thumb_size: String::new(),
    })
}

async fn fetch(
    wire: &Wire,
    expected: &Metadata,
    ticket: &Weak<()>,
) -> Result<Zeroizing<Vec<u8>>, Failure> {
    let location = revalidate(wire, expected, ticket).await?;
    active(ticket).await?;
    let response = wire
        .checked(&f::upload::GetFile {
            precise: false,
            cdn_supported: false,
            location: location.into(),
            offset: 0,
            limit: LIMIT,
        })
        .await?;
    let e::upload::File::File(file) = response else {
        return Err(Failure::Unsupported);
    };
    let bytes = Zeroizing::new(file.bytes);
    // TL has no text storage type. Reject any specific media type or partial response.
    if !matches!(file.r#type, e::storage::FileType::FileUnknown)
        || bytes.len() != expected.size
        || std::str::from_utf8(&bytes).is_err()
        || bytes.contains(&0)
    {
        return Err(Failure::Unsupported);
    }
    revalidate(wire, expected, ticket).await?;
    active(ticket).await?;
    Ok(bytes)
}
