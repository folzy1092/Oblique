// SPDX-License-Identifier: GPL-3.0-or-later
//! Typed Layer 233 mapping only. No RPC is sent by this module. The adapter
//! must obtain before/after rights and the exact dialog through the same
//! authenticated worker, with queued-update/recovery/weak fences at every await,
//! then call take_request immediately before one non-retried dispatch.
//! It must use checked_read_origin (payload error scoped, raw error genuine),
//! not cache any raw dialog/message/user or expose it in Debug/logs.
use super::{Body, Current, Error, Key, Live, Remote, Upload};
use grammers_client::tl::{enums as e, functions as f, types as t};
use zeroize::Zeroize;

fn direct_user(user: &t::User, owner: i64, peer: i64) -> Result<(), Error> {
    if user.id != peer || user.min {
        return Err(Error::Changed);
    }
    if owner <= 0
        || peer <= 0
        || owner == peer
        || user.is_self
        || user.bot
        || user.deleted
        || user.restricted
        || user.restriction_reason.is_some()
        || user.contact_require_premium
        || user.send_paid_messages_stars.is_some()
    {
        return Err(Error::Denied);
    }
    Ok(())
}

pub(crate) fn rights(full: &e::users::UserFull, live: Live<'_>) -> Result<(), Error> {
    live.check(live.current)?;
    let peer = live.current.key.peer.0;
    let e::users::UserFull::Full(full) = full;
    let e::UserFull::Full(info) = &full.full_user;
    if info.id != peer || full.users.len() > 512 || full.chats.len() > 512 {
        return Err(Error::Changed);
    }
    let mut matched = full.users.iter().filter(|user| user.id() == peer);
    let Some(e::User::User(user)) = matched.next() else {
        return Err(Error::Changed);
    };
    if matched.next().is_some() {
        return Err(Error::Changed);
    }
    direct_user(user, live.owner, peer)?;
    let e::PeerSettings::Settings(settings) = &info.settings;
    if info.blocked
        || info.bot_info.is_some()
        || info.contact_require_premium
        || info.ttl_period.is_some()
        || info.noforwards_my_enabled
        || info.noforwards_peer_enabled
        || info.send_paid_messages_stars.is_some()
        || settings.charge_paid_message_stars.is_some()
    {
        return Err(Error::Denied);
    }
    Ok(())
}

fn draft(raw: e::DraftMessage) -> Result<Remote, Error> {
    match raw {
        e::DraftMessage::Empty(empty) if empty.date.is_none_or(|date| date > 0) => {
            Ok(Remote::Empty(empty.date))
        }
        e::DraftMessage::Empty(_) => Err(Error::Changed),
        e::DraftMessage::Message(mut found) => {
            if found.date <= 0
                || found.message.is_empty()
                || found.no_webpage
                || found.invert_media
                || found.reply_to.is_some()
                || found
                    .entities
                    .as_ref()
                    .is_some_and(|entities| !entities.is_empty())
                || found.media.is_some()
                || found.effect.is_some()
                || found.suggested_post.is_some()
                || found.rich_message.is_some()
            {
                found.message.zeroize();
                return Err(Error::Unsupported);
            }
            Ok(Remote::Text {
                date: found.date,
                body: Body::new(found.message)?,
            })
        }
    }
}

/// A live UpdateDraftMessage is only an invalidation/review hint. It is not
/// sufficient authority to overwrite the local editor or send a draft. The
/// caller must inspect with fresh exact GetPeerDialogs and rights.
pub(crate) fn update_hint(key: Key, update: &t::UpdateDraftMessage) -> bool {
    key.valid()
        && matches!(&update.peer, e::Peer::User(user) if user.user_id == key.peer.0)
        && update.top_msg_id.is_none()
        && update.saved_peer_id.is_none()
}

fn direct_input(key: Key, input: &e::InputPeer) -> bool {
    key.valid() && matches!(input, e::InputPeer::User(user) if user.user_id == key.peer.0)
}
pub(crate) fn dialog_request(
    key: Key,
    input: e::InputPeer,
) -> Result<f::messages::GetPeerDialogs, Error> {
    if !direct_input(key, &input) {
        return Err(Error::Invalid);
    }
    Ok(f::messages::GetPeerDialogs {
        peers: vec![t::InputDialogPeer { peer: input }.into()],
    })
}

/// Hold the owned TL payload until the post-read permission and lease
/// fences pass. Clear ordinary draft/message texts on every exit, including
/// a wrong dialog, malformed rights, cancellation and unsupported input.
/// This does not claim to wipe internal serialization or transport scratch.
pub(crate) struct DialogRead(e::messages::PeerDialogs);

impl From<e::messages::PeerDialogs> for DialogRead {
    fn from(response: e::messages::PeerDialogs) -> Self {
        Self(response)
    }
}
#[cfg(test)]
impl From<t::messages::PeerDialogs> for DialogRead {
    fn from(response: t::messages::PeerDialogs) -> Self {
        Self(response.into())
    }
}
impl Drop for DialogRead {
    fn drop(&mut self) {
        let e::messages::PeerDialogs::Dialogs(response) = &mut self.0;
        for dialog in &mut response.dialogs {
            if let e::Dialog::Dialog(row) = dialog
                && let Some(e::DraftMessage::Message(draft)) = &mut row.draft
            {
                draft.message.zeroize();
            }
        }
        for message in &mut response.messages {
            if let e::Message::Message(row) = message {
                row.message.zeroize();
            }
        }
    }
}

fn dialog_projection(live: Live<'_>, response: &mut DialogRead) -> Result<Remote, Error> {
    let e::messages::PeerDialogs::Dialogs(response) = &mut response.0;
    let peer = live.current.key.peer.0;
    if response.dialogs.len() != 1
        || response.users.len() > 512
        || response.chats.len() > 512
        || response.messages.len() > 512
    {
        return Err(Error::Changed);
    }
    let mut users = response.users.iter().filter(|user| user.id() == peer);
    // Peer metadata may be omitted in a dialog result; fresh full rights are
    // mandatory on both sides. Any matching contradiction still wins.
    if let Some(first) = users.next() {
        let e::User::User(user) = first else {
            return Err(Error::Changed);
        };
        if users.next().is_some() {
            return Err(Error::Changed);
        }
        direct_user(user, live.owner, peer)?;
    }
    let Some(e::Dialog::Dialog(row)) = response.dialogs.first_mut() else {
        return Err(Error::Changed);
    };
    if !matches!(&row.peer, e::Peer::User(user) if user.user_id == peer)
        || row.view_forum_as_messages
        || row.ttl_period.is_some()
    {
        return Err(Error::Denied);
    }
    match row.draft.take() {
        Some(observed) => draft(observed),
        None => Ok(Remote::Empty(None)),
    }
}

/// Pure certificate from three ordered responses for the same visible scope.
/// A fresh current lease and exact ordinary mode are required at both ends.
/// No hidden entity, attachment, quote/reply or topic draft becomes plain text.
pub(crate) struct Proof {
    current: Current,
    owner: i64,
    remote: Remote,
}
impl Proof {
    pub(crate) fn into_remote(self) -> Remote {
        self.remote
    }
}

pub(crate) fn observe(
    expected: Current,
    live: Live<'_>,
    before: &e::users::UserFull,
    mut response: DialogRead,
    after: &e::users::UserFull,
) -> Result<Proof, Error> {
    live.check(expected)?;
    rights(before, live)?;
    rights(after, live)?;
    let observed = dialog_projection(live, &mut response)?;
    live.check(expected)?;
    Ok(Proof {
        current: expected,
        owner: live.owner,
        remote: observed,
    })
}

/// The UI consent must be consumed and remote proof checked at the worker,
/// and the same owner/current lease must still hold immediately before send.
/// The returned generated TL request contains the text: do not log or store it.
/// No automatic retry: Bool true only means accepted, not future remote equality.
pub(crate) fn take_request(
    upload: Upload,
    live: Live<'_>,
    fresh: Proof,
    input: e::InputPeer,
) -> Result<f::messages::SaveDraft, Error> {
    if !direct_input(live.current.key, &input) {
        return Err(Error::Invalid);
    }
    if fresh.current != live.current || fresh.owner != live.owner {
        return Err(Error::Stale);
    }
    let body = upload.prepare(live, &fresh.remote)?.take(live)?;
    Ok(f::messages::SaveDraft {
        no_webpage: false,
        invert_media: false,
        reply_to: None,
        peer: input,
        message: body.text().to_owned(),
        entities: None,
        media: None,
        effect: None,
        suggested_post: None,
        rich_message: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AccountId, PeerId, Scope, cloud_drafts::Inspection};
    use grammers_client::tl::{Deserializable, Identifiable, Serializable};
    use std::sync::Arc;
    fn current() -> Current {
        Current {
            key: Key {
                scope: Scope {
                    account: AccountId(1),
                    generation: 1,
                },
                peer: PeerId(6),
                owner: 7,
            },
            revision: 1,
            ordinary: true,
        }
    }
    fn input(id: i64) -> e::InputPeer {
        t::InputPeerUser {
            user_id: id,
            access_hash: 3,
        }
        .into()
    }
    fn ordinary(text: &str) -> t::DraftMessage {
        t::DraftMessage {
            no_webpage: false,
            invert_media: false,
            reply_to: None,
            message: text.into(),
            entities: None,
            media: None,
            date: 3,
            effect: None,
            suggested_post: None,
            rich_message: None,
        }
    }
    fn user(id: i64) -> t::User {
        let mut bare = vec![0; 8];
        bare.extend_from_slice(&id.to_le_bytes());
        t::User::from_bytes(&bare).unwrap()
    }
    fn full() -> t::users::UserFull {
        let mut bare = vec![0; 8];
        bare.extend_from_slice(&6i64.to_le_bytes());
        bare.extend_from_slice(&t::PeerSettings::CONSTRUCTOR_ID.to_le_bytes());
        bare.extend_from_slice(&[0; 4]);
        bare.extend_from_slice(&t::PeerNotifySettings::CONSTRUCTOR_ID.to_le_bytes());
        bare.extend_from_slice(&[0; 8]);
        t::users::UserFull {
            full_user: t::UserFull::from_bytes(&bare).unwrap().into(),
            chats: vec![],
            users: vec![user(6).into()],
        }
    }
    fn response(id: i64, found: Option<e::DraftMessage>) -> t::messages::PeerDialogs {
        t::messages::PeerDialogs {
            dialogs: vec![
                t::Dialog {
                    pinned: false,
                    unread_mark: false,
                    view_forum_as_messages: false,
                    peer: t::PeerUser { user_id: id }.into(),
                    top_message: 1,
                    read_inbox_max_id: 0,
                    read_outbox_max_id: 0,
                    unread_count: 0,
                    unread_mentions_count: 0,
                    unread_reactions_count: 0,
                    unread_poll_votes_count: 0,
                    notify_settings: t::PeerNotifySettings::from_bytes(&[0; 4]).unwrap().into(),
                    pts: None,
                    draft: found,
                    folder_id: None,
                    ttl_period: None,
                }
                .into(),
            ],
            messages: vec![],
            chats: vec![],
            users: vec![user(id).into()],
            state: t::updates::State {
                pts: 1,
                qts: 0,
                date: 3,
                seq: 1,
                unread_count: 0,
            }
            .into(),
        }
    }
    fn live(ticket: &std::sync::Weak<()>) -> Live<'_> {
        Live {
            current: current(),
            owner: 7,
            ordered: true,
            rights: true,
            ticket,
        }
    }
    #[test]
    fn exact_typed_reads_exclude_topics_saved_peers_and_foreign_updates() {
        let key = current().key;
        let request = dialog_request(key, input(6)).unwrap();
        assert!(
            matches!(request.peers.as_slice(), [e::InputDialogPeer::Peer(p)] if matches!(&p.peer,e::InputPeer::User(u) if u.user_id==6))
        );
        assert!(matches!(dialog_request(key, input(7)), Err(Error::Invalid)));
        let mut update = t::UpdateDraftMessage {
            peer: t::PeerUser { user_id: 6 }.into(),
            top_msg_id: None,
            saved_peer_id: None,
            draft: t::DraftMessageEmpty { date: None }.into(),
        };
        assert!(update_hint(key, &update));
        update.top_msg_id = Some(2);
        assert!(!update_hint(key, &update));
        update.top_msg_id = None;
        update.saved_peer_id = Some(t::PeerUser { user_id: 7 }.into());
        assert!(!update_hint(key, &update));
        update.saved_peer_id = None;
        update.peer = t::PeerUser { user_id: 7 }.into();
        assert!(!update_hint(key, &update));
    }
    #[test]
    fn draft_projection_preserves_exact_unicode_and_refuses_hidden_modes() {
        assert_eq!(draft(ordinary("Я 😀 \n").into()).unwrap().text(), "Я 😀 \n");
        assert!(matches!(
            draft(t::DraftMessageEmpty { date: None }.into()),
            Ok(Remote::Empty(None))
        ));
        let mut raw = ordinary("hidden");
        raw.no_webpage = true;
        assert!(matches!(draft(raw.into()), Err(Error::Unsupported)));
        let mut raw = ordinary("hidden");
        raw.entities = Some(vec![
            t::MessageEntitySpoiler {
                offset: 0,
                length: 6,
            }
            .into(),
        ]);
        assert!(matches!(draft(raw.into()), Err(Error::Unsupported)));
        let mut raw = ordinary("hidden");
        raw.date = 0;
        assert!(matches!(draft(raw.into()), Err(Error::Unsupported)));
    }
    #[test]
    fn fresh_full_rights_and_exact_dialog_before_and_after() {
        let lease = Arc::new(());
        let weak = Arc::downgrade(&lease);
        let fresh = || response(6, Some(ordinary("cloud").into())).into();
        let good = || -> e::users::UserFull { full().into() };
        assert_eq!(
            observe(current(), live(&weak), &good(), fresh(), &good())
                .unwrap()
                .into_remote()
                .text(),
            "cloud"
        );
        assert!(matches!(
            observe(
                current(),
                live(&weak),
                &good(),
                response(77, None).into(),
                &good()
            ),
            Err(Error::Denied)
        ));
        let mut duplicate = full();
        duplicate.users.push(t::UserEmpty { id: 6 }.into());
        assert!(matches!(
            observe(current(), live(&weak), &duplicate.into(), fresh(), &good()),
            Err(Error::Changed)
        ));
        let mut denied = full();
        let e::UserFull::Full(ref mut details) = denied.full_user;
        details.ttl_period = Some(60);
        assert!(matches!(
            observe(current(), live(&weak), &good(), fresh(), &denied.into()),
            Err(Error::Denied)
        ));
        let mut wrong = response(6, None);
        wrong.users.push(t::UserEmpty { id: 6 }.into());
        assert!(matches!(
            observe(current(), live(&weak), &good(), wrong.into(), &good()),
            Err(Error::Changed)
        ));
        drop(lease);
        assert!(matches!(
            observe(current(), live(&weak), &good(), fresh(), &good()),
            Err(Error::Stale)
        ));
    }
    #[test]
    fn one_shot_save_draft_has_only_text_and_peer_or_explicit_clear() {
        let lease = Arc::new(());
        let weak = Arc::downgrade(&lease);
        let live = Live {
            current: current(),
            owner: 7,
            ordered: true,
            rights: true,
            ticket: &weak,
        };
        for text in ["Я😀", ""] {
            let expected = draft(ordinary("old").into()).unwrap();
            let upload = Inspection::new(current(), Body::new(text.into()).unwrap(), expected)
                .unwrap()
                .keep_local(current(), &Body::new(text.into()).unwrap())
                .unwrap();
            let fresh = observe(
                current(),
                live,
                &full().into(),
                response(6, Some(ordinary("old").into())).into(),
                &full().into(),
            )
            .unwrap();
            let request = take_request(upload, live, fresh, input(6)).unwrap();
            assert_eq!(request.message, text);
            assert!(matches!(&request.peer,e::InputPeer::User(u) if u.user_id==6));
            assert_eq!(
                u32::from_le_bytes(request.to_bytes()[4..8].try_into().unwrap()),
                0
            );
        }
    }
}
