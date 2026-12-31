//! Explicit downloads of text and still image documents in ordinary user dialogs.
//! No URL, filesystem path, file reference or access hash comes from the UI.
use crate::{
    Event, Failure, MessageId, PeerId, chats,
    transfer_plan::{self, Observation, Permission, TransferPlan},
    wire::Wire,
};
use grammers_client::tl::{enums as e, functions as f, types as t};
use grammers_session::Session;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Weak},
    time::Duration,
};
use zeroize::Zeroizing;

const LIMIT: i32 = transfer_plan::MAX_BYTES as i32;
const MAX_SELECTIONS: usize = 2048;
/// The largest file takes fourteen requests in a row. Other commands of the
/// account wait for them, so stop before the 45 seconds of the desktop.
const LONGEST: Duration = Duration::from_secs(40);
type Key = (PeerId, MessageId);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DocumentKind {
    Text,
    Png,
    Jpeg,
}

impl DocumentKind {
    /// Dimensions in the Telegram attributes can be absent or misleading.
    /// Apply the same bound to the decoder's actual header before allocating.
    pub fn valid_dimensions(w: u32, h: u32) -> bool {
        (1..=2048).contains(&w) && (1..=2048).contains(&h) && w * h <= 2 * 1024 * 1024
    }

    fn storage_matches(self, storage: &e::storage::FileType) -> bool {
        use e::storage::FileType;
        matches!(
            (self, storage),
            (Self::Text, FileType::FileUnknown)
                | (Self::Png, FileType::FilePng)
                | (Self::Jpeg, FileType::FileJpeg)
        )
    }

    fn accepts(self, storage: e::storage::FileType, bytes: &[u8]) -> bool {
        use e::storage::FileType;
        match (self, storage) {
            (Self::Text, FileType::FileUnknown) => {
                std::str::from_utf8(bytes).is_ok() && !bytes.contains(&0)
            }
            (Self::Png, FileType::FilePng) => {
                bytes.starts_with(b"\x89PNG\r\n\x1a\n")
                    && bytes.ends_with(b"\0\0\0\0IEND\xaeB\x60\x82")
            }
            (Self::Jpeg, FileType::FileJpeg) => {
                bytes.starts_with(b"\xff\xd8\xff") && bytes.ends_with(b"\xff\xd9")
            }
            _ => false,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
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
    kind: DocumentKind,
    dimensions: Option<(u32, u32)>,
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
    pub fn kind(&self) -> DocumentKind {
        self.0.kind
    }
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        self.0.dimensions
    }
    /// Synthetic-only. The worker requires pointer identity with an observed
    /// selection, so this cannot be used to request a network download.
    #[cfg(feature = "lab")]
    pub fn lab_png(peer: PeerId, id: MessageId, size: usize) -> Self {
        Self(Arc::new(Metadata {
            key: (peer, id),
            owner: 0,
            id: 0,
            dc: 0,
            date: 0,
            edited: None,
            out: false,
            name: "Пейзаж.png".into(),
            size,
            kind: DocumentKind::Png,
            dimensions: None,
        }))
    }
    pub fn name(&self) -> &str {
        &self.0.name
    }
    pub fn size(&self) -> usize {
        self.0.size
    }
    pub fn message(&self) -> Key {
        self.0.key
    }
    /// Whether it is still the same file, whatever else has changed in its
    /// message. For everything which loads it only the same revision counts.
    pub fn same_file(&self, other: &Self) -> bool {
        let (now, then) = (&self.0, &other.0);
        // The kind goes with the name.
        now.id == then.id && now.size == then.size && now.name == then.name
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
    use e::DocumentAttribute::{Filename, ImageSize};
    let (name, dimensions) = match file.attributes.as_slice() {
        [Filename(name)] => (name, None),
        [Filename(name), ImageSize(d)] | [ImageSize(d), Filename(name)]
            if DocumentKind::valid_dimensions(d.w as u32, d.h as u32) =>
        {
            (name, Some((d.w as u32, d.h as u32)))
        }
        _ => return None,
    };
    if file.id == 0
        || file.access_hash == 0
        || file.dc_id <= 0
        || file.date <= 0
        || !(1..=512).contains(&file.file_reference.len())
        || !(1..=i64::from(LIMIT)).contains(&file.size)
        || file.thumbs.as_ref().is_some_and(|t| t.len() > 8)
        || file.video_thumbs.is_some()
    {
        return None;
    }
    // No path punctuation, invisible directional overrides or double extensions.
    let (stem, ext) = name.file_name.rsplit_once('.')?;
    let kind = match (file.mime_type.as_str(), ext) {
        ("text/plain", "txt") if dimensions.is_none() && file.thumbs.is_none() => {
            DocumentKind::Text
        }
        ("image/png", "png") => DocumentKind::Png,
        ("image/jpeg", "jpg" | "jpeg") => DocumentKind::Jpeg,
        _ => return None,
    };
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
            kind,
            dimensions,
        },
        file,
    ))
}

#[derive(Default)]
pub(crate) struct Selections {
    /// Each file with the time it was last seen, counted in files.
    files: HashMap<Key, (u64, Document)>,
    seen: u64,
}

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
            self.seen += 1;
            if let Some((last, doc)) = self.files.get_mut(&key)
                && doc.0.as_ref() == &meta
            {
                *last = self.seen;
                return;
            }
            // The one that arrived longest ago, in a page or in a search.
            if self.files.len() == MAX_SELECTIONS
                && !self.files.contains_key(&key)
                && let Some(oldest) = self.files.iter().min_by_key(|(_, (last, _))| *last)
            {
                let oldest = *oldest.0;
                self.files.remove(&oldest);
            }
            self.files
                .insert(key, (self.seen, Document(Arc::new(meta))));
        } else {
            self.files.remove(&key);
        }
    }

    pub(crate) fn deleted(&mut self, peer: Option<PeerId>, ids: &[i32]) {
        let ids: HashSet<_> = ids.iter().copied().collect();
        self.files
            .retain(|(p, id), _| peer.is_some_and(|peer| *p != peer) || !ids.contains(&id.0));
    }

    pub(crate) fn get(&self, raw: &e::Message, dc: i32) -> Option<Document> {
        let (Some(e::Peer::User(u)), id) = chats::row_key(raw) else {
            return None;
        };
        self.known(&(PeerId(u.user_id), MessageId(id)))
            .filter(|d| d.0.dc == dc)
            .cloned()
    }

    fn known(&self, key: &Key) -> Option<&Document> {
        self.files.get(key).map(|(_, doc)| doc)
    }

    pub(crate) async fn download(
        &self,
        wire: &Wire,
        doc: &Document,
        ticket: &Weak<()>,
    ) -> Result<Event, Failure> {
        let expected = doc.0.as_ref();
        if self.known(&expected.key) != Some(doc)
            || wire.session.owner()? != Some(expected.owner)
            || wire.session.home_dc_id()? != expected.dc
        {
            return Err(Failure::Changed);
        }
        // One bounded transfer on the existing account queue. No retries,
        // authorization export, cross-DC migration, or parallel sender.
        // Giving up frees the queue at once, not after the request in flight.
        let bytes = tokio::select! {
            biased;
            result = wire.within(LONGEST, fetch(wire, expected, ticket)) => result?,
            _ = given_up(ticket) => return Err(Failure::Stale),
        };
        Ok(Event::Downloaded {
            document: doc.clone(),
            ticket: ticket.clone(),
            bytes,
        })
    }
}

/// A weak pointer wakes nobody by itself.
async fn given_up(ticket: &Weak<()>) {
    while ticket.strong_count() > 0 {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn active(ticket: &Weak<()>) -> Result<(), Failure> {
    tokio::task::yield_now().await;
    if ticket.strong_count() == 0 {
        return Err(Failure::Stale);
    }
    Ok(())
}

/// Recheck restrictions for both participants in a direct user chat.
pub(crate) async fn check_direct(wire: &Wire, peer: PeerId, owner: i64) -> Result<(), Failure> {
    if peer.0 <= 0 || owner <= 0 || wire.session.owner()? != Some(owner) {
        return Err(Failure::Denied);
    }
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
    if info.id == peer.0 {
        wire.sharing.full(&info);
    }
    if users.next().is_some()
        || user.min
        || user.bot
        || user.deleted
        || user.restricted
        || user.restriction_reason.is_some()
        || user.is_self != (peer.0 == owner)
        || info.id != peer.0
        || info.blocked
        || info.noforwards_my_enabled
        || info.noforwards_peer_enabled
        || info.ttl_period.is_some()
        || info.send_paid_messages_stars.is_some()
        || user.send_paid_messages_stars.is_some()
        || settings.charge_paid_message_stars.is_some()
    {
        return Err(Failure::Denied);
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
    if wire.session.home_dc_id()? != expected.dc {
        return Err(Failure::Changed);
    }
    check_direct(wire, peer, expected.owner).await?;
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
    if &meta != expected
        || wire.session.owner()? != Some(expected.owner)
        || wire.session.home_dc_id()? != expected.dc
    {
        return Err(Failure::Changed);
    }
    Ok(t::InputDocumentFileLocation {
        id: file.id,
        access_hash: file.access_hash,
        file_reference: file.file_reference.clone(),
        thumb_size: String::new(),
    })
}

fn transfer_observation(expected: &Metadata) -> Observation<'_, Metadata> {
    // Only called after a successful authenticated revalidation of this exact metadata.
    Observation {
        revision: expected,
        size: Some(expected.size as u64),
        permission: if expected.out {
            Permission::OwnFile
        } else {
            Permission::OrdinaryAttachment
        },
    }
}

fn transfer_failure(error: transfer_plan::Error) -> Failure {
    match error {
        transfer_plan::Error::Denied => Failure::Denied,
        transfer_plan::Error::Changed => Failure::Changed,
        transfer_plan::Error::Stale | transfer_plan::Error::Terminal => Failure::Stale,
        _ => Failure::Unsupported,
    }
}

async fn fetch(
    wire: &Wire,
    expected: &Metadata,
    ticket: &Weak<()>,
) -> Result<Zeroizing<Vec<u8>>, Failure> {
    let mut location = revalidate(wire, expected, ticket).await?;
    let mut plan = TransferPlan::new(transfer_observation(expected)).map_err(transfer_failure)?;
    // Capacity is fixed to the admitted size before any network file bytes arrive.
    let mut bytes = Zeroizing::new(Vec::with_capacity(expected.size));
    let mut mtime = None;
    let mut storage = None;
    loop {
        active(ticket).await?;
        let Some(range) = plan
            .next(transfer_observation(expected), bytes.len() as u64)
            .map_err(transfer_failure)?
        else {
            break;
        };
        let response = wire
            .checked(&f::upload::GetFile {
                precise: false,
                cdn_supported: false,
                location: location.into(),
                offset: range.offset() as i64,
                limit: range.limit() as i32,
            })
            .await?;
        let e::upload::File::File(file) = response else {
            return Err(Failure::Unsupported);
        };
        let chunk = Zeroizing::new(file.bytes);
        if !expected.kind.storage_matches(&file.r#type)
            || chunk.len() != range.expected()
            || mtime.is_some_and(|prior| prior != file.mtime)
        {
            return Err(Failure::Unsupported);
        }
        mtime = Some(file.mtime);
        storage = Some(file.r#type);
        // Postcheck this range; this exact refreshed proof also serves as the
        // next range's precheck, with no intermediate external operation.
        location = revalidate(wire, expected, ticket).await?;
        active(ticket).await?;
        plan.accept(
            &range,
            transfer_observation(expected),
            bytes.len() as u64,
            &chunk,
            |offset, data| {
                if offset != bytes.len() as u64 {
                    return None;
                }
                bytes.extend_from_slice(data);
                Some(bytes.len() as u64)
            },
        )
        .map_err(transfer_failure)?;
    }
    plan.finish(transfer_observation(expected), bytes.len() as u64)
        .map_err(transfer_failure)?;
    // No bytes escape until the complete type/signature passes. The preview
    // worker must additionally decode the entire image before displaying it.
    if !storage.is_some_and(|kind| expected.kind.accepts(kind, &bytes)) {
        return Err(Failure::Unsupported);
    }
    active(ticket).await?;
    Ok(bytes)
}
