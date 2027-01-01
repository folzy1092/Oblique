// SPDX-License-Identifier: GPL-3.0-or-later
//! Fresh, authenticated, ordinary direct bot-message proof. This module
//! never caches the raw dialog, sends a read receipt or opens returned URLs.
use crate::{
    Failure, Kind,
    bot_callback::{Intent, Key},
    chats, content,
};
use grammers_client::tl::{enums as e, functions as f, types as t};
use zeroize::{Zeroize, Zeroizing};

const MAX_PEERS: usize = 512;

fn direct_bot(user: &t::User, key: Key) -> Result<(), Failure> {
    if user.id != key.peer.0 || user.min || user.access_hash.is_none() {
        return Err(Failure::Unconfirmed);
    }
    if !user.bot
        || user.is_self
        || user.deleted
        || user.restricted
        || user.restriction_reason.is_some()
        || user.scam
        || user.fake
        || user.contact_require_premium
        || user.send_paid_messages_stars.is_some()
        || user.bot_forum_view
    {
        return Err(Failure::Denied);
    }
    Ok(())
}

fn matching_user(users: &[e::User], key: Key, required: bool) -> Result<(), Failure> {
    let mut matched = users.iter().filter(|user| user.id() == key.peer.0);
    match matched.next() {
        Some(e::User::User(user)) if matched.next().is_none() => direct_bot(user, key),
        None if !required => Ok(()),
        _ => Err(Failure::Unconfirmed),
    }
}

pub(super) fn rights(response: &e::users::UserFull, key: Key) -> Result<(), Failure> {
    let e::users::UserFull::Full(full) = response;
    let e::UserFull::Full(info) = &full.full_user;
    if info.id != key.peer.0 || full.users.len().saturating_add(full.chats.len()) > MAX_PEERS {
        return Err(Failure::Unconfirmed);
    }
    matching_user(&full.users, key, true)?;
    let e::PeerSettings::Settings(settings) = &info.settings;
    if info.blocked
        || info.contact_require_premium
        || info.noforwards_my_enabled
        || info.noforwards_peer_enabled
        || info.ttl_period.is_some()
        || info.send_paid_messages_stars.is_some()
        || info.unofficial_security_risk
        || settings.charge_paid_message_stars.is_some()
        || info
            .bot_info
            .as_ref()
            .is_some_and(|e::BotInfo::Info(bot)| bot.user_id.is_some_and(|id| id != key.peer.0))
    {
        return Err(Failure::Denied);
    }
    Ok(())
}

/// The exact raw direct incoming bot row. First slice is regular plain text
/// with typed inline markup, not an ephemeral/business/forum/payment context.
/// A bot message's from_id may be omitted in a normal private dialog.
fn ordinary(row: &t::Message, key: Key) -> bool {
    key.valid()
        && row.id == key.message.0
        && crate::bot_callback::direct_row(row) == Some(key.peer)
        && !chats::restricted(row)
}

/// Owned read answer, never learned or stored. Wipe ordinary raw message text
/// and every callback payload even on a malformed/wrong-peer or stale exit.
pub(super) struct MessageRead(pub(super) e::messages::Messages);
impl Drop for MessageRead {
    fn drop(&mut self) {
        let messages = match &mut self.0 {
            e::messages::Messages::Messages(batch) => &mut batch.messages,
            e::messages::Messages::Slice(batch) => &mut batch.messages,
            e::messages::Messages::ChannelMessages(batch) => &mut batch.messages,
            e::messages::Messages::NotModified(_) => return,
        };
        for row in messages {
            if let e::Message::Message(row) = row {
                row.message.zeroize();
                if let Some(e::ReplyMarkup::ReplyInlineMarkup(markup)) = &mut row.reply_markup {
                    for row in &mut markup.rows {
                        let e::KeyboardInlineButtonRow::Row(row) = row;
                        for button in &mut row.buttons {
                            let e::KeyboardInlineButton::Button(button) = button;
                            button.text.zeroize();
                            if let e::InlineButtonType::Callback(callback) = &mut button.r#type {
                                callback.data.zeroize();
                            }
                        }
                    }
                }
            }
        }
    }
}

pub(super) fn prove(
    response: &MessageRead,
    intent: &Intent,
) -> Result<Zeroizing<Vec<u8>>, Failure> {
    let key = intent.key();
    let e::messages::Messages::Messages(batch) = &response.0 else {
        return Err(Failure::Changed);
    };
    if batch.messages.len() != 1
        || !batch.topics.is_empty()
        || batch.users.len().saturating_add(batch.chats.len()) > MAX_PEERS
    {
        return Err(Failure::Unconfirmed);
    }
    matching_user(&batch.users, key, false)?;
    let Some(e::Message::Message(row)) = batch.messages.first() else {
        return Err(Failure::Changed);
    };
    if !ordinary(row, key) {
        return Err(Failure::Denied);
    }
    let (fresh, text) = content::extra(row);
    if fresh.mark != key.mark || !text || !matches!(fresh.kind, Kind::Text) || fresh.bar().is_some()
    {
        return Err(Failure::Changed);
    }
    // Extra.mark omits raw callback data and labels. Compare the sealed exact
    // raw coordinates/type/label/data independently, never merely a mark.
    let markup = row.reply_markup.as_ref().ok_or(Failure::Changed)?;
    intent.data(markup).ok_or(Failure::Changed)
}

pub(super) struct Dispatch(pub(super) f::messages::GetBotCallbackAnswer);
impl Dispatch {
    pub(super) fn new(
        key: Key,
        input: e::InputPeer,
        mut data: Zeroizing<Vec<u8>>,
    ) -> Result<Self, Failure> {
        if !matches!(&input,e::InputPeer::User(user) if user.user_id == key.peer.0)
            || !key.valid()
            || data.is_empty()
            || data.len() > 64
        {
            return Err(Failure::Stale);
        }
        Ok(Self(f::messages::GetBotCallbackAnswer {
            game: false,
            peer: input,
            msg_id: key.message.0,
            data: Some(std::mem::take(&mut *data)),
            password: None,
        }))
    }
}
impl Drop for Dispatch {
    fn drop(&mut self) {
        if let Some(data) = &mut self.0.data {
            data.zeroize();
        }
    }
}
