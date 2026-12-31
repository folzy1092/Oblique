// SPDX-License-Identifier: GPL-3.0-or-later
//! Pure typed Layer 233 sendMedia construction. No connection or RPC.
//! Protocol references: https://core.telegram.org/api/poll and the official
//! Telegram Desktop data/data_poll.cpp (PollDataToMTP; input answers, hash 0).
//! The caller supplies independently verified current send permissions, a
//! current account lease, authenticated owner, and full freshly resolved
//! peer records. This does not fetch records or authenticate a caller.
//! No logging, automatic retry, payment, scheduling or unsupported peer path.
use super::{Access, Ack, Consent, Draft, Plan, Scope, State, Ticket};
use grammers_client::tl::{enums as e, functions as f, types as t};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Rights {
    /// Fresh authenticated permission to send a normal poll; not inferred
    /// merely from absence of a local restriction.
    Allowed,
    Denied,
    Unknown,
}

/// Not Clone; scope, owner and resolved target remain private.
pub struct CurrentPeer {
    scope: Scope,
    owner: i64,
    access: Access,
    input: e::InputPeer,
}

fn valid_owner(owner: i64) -> bool {
    (1..=0xffffffffff).contains(&owner)
}

impl CurrentPeer {
    pub fn direct(
        scope: Scope,
        owner: i64,
        raw: &e::User,
        full: &e::UserFull,
        rights: Rights,
    ) -> Option<Self> {
        let e::User::User(user) = raw else {
            return None;
        };
        let e::UserFull::Full(info) = full;
        let e::PeerSettings::Settings(settings) = &info.settings;
        let hash = user.access_hash.filter(|hash| *hash != 0)?;
        if rights != Rights::Allowed
            || !valid_owner(owner)
            || scope.peer() <= 0
            || scope.peer() == owner
            || user.id != scope.peer()
            || info.id != user.id
            || user.is_self
            || user.bot
            || user.min
            || user.deleted
            || user.restricted
            || user.restriction_reason.is_some()
            || user.contact_require_premium
            || info.contact_require_premium
            || info.bot_info.is_some()
            || info.blocked
            || info.noforwards_my_enabled
            || info.noforwards_peer_enabled
            || info.ttl_period.is_some()
            || user.send_paid_messages_stars.is_some()
            || info.send_paid_messages_stars.is_some()
            || settings.charge_paid_message_stars.is_some()
        {
            return None;
        }
        Some(Self {
            scope,
            owner,
            access: Access::DirectAllowed,
            input: e::InputPeer::User(t::InputPeerUser {
                user_id: user.id,
                access_hash: hash,
            }),
        })
    }

    pub fn basic_group(
        scope: Scope,
        owner: i64,
        raw: &e::Chat,
        full: &e::ChatFull,
        rights: Rights,
    ) -> Option<Self> {
        let e::Chat::Chat(chat) = raw else {
            return None;
        };
        let e::ChatFull::Full(info) = full else {
            return None;
        };
        let e::ChatParticipants::Participants(participants) = &info.participants else {
            return None;
        };
        let chat_id = scope.peer().checked_neg()?;
        if rights != Rights::Allowed
            || !valid_owner(owner)
            || chat_id <= 0
            || chat.id != chat_id
            || info.id != chat_id
            || participants.chat_id != chat_id
            || chat.left
            || chat.deactivated
            || chat.noforwards
            || chat.migrated_to.is_some()
            || info.ttl_period.is_some()
            || chat.participants_count <= 0
            || participants.participants.len() > 10_000
            || participants
                .participants
                .iter()
                .filter(|p| match p {
                    e::ChatParticipant::Participant(p) => p.user_id == owner,
                    e::ChatParticipant::Creator(p) => p.user_id == owner,
                    e::ChatParticipant::Admin(p) => p.user_id == owner,
                })
                .count()
                != 1
            || chat
                .default_banned_rights
                .as_ref()
                .is_some_and(|e::ChatBannedRights::Rights(r)| {
                    r.view_messages || r.send_messages || r.send_media || r.send_polls
                })
        {
            return None;
        }
        Some(Self {
            scope,
            owner,
            access: Access::BasicGroupAllowed,
            input: e::InputPeer::Chat(t::InputPeerChat { chat_id }),
        })
    }
}

/// Non-Clone grant bound to the exact validated scope and authenticated owner.
pub struct WireConsent {
    consent: Consent,
    owner: i64,
}

impl WireConsent {
    pub fn confirm(peer: &CurrentPeer, draft: Draft, explicitly_confirmed: bool) -> Option<Self> {
        Some(Self {
            consent: Consent::confirm(peer.scope, draft, peer.access, explicitly_confirmed)?,
            owner: peer.owner,
        })
    }
}

pub struct WirePlan {
    plan: Plan,
    owner: i64,
    poll_id: i64,
}

/// Non-Clone single handoff. The final authenticated worker may consume it
/// under its existing lease/send fence. Do not copy or reuse raw RPC values.
pub struct WireRequest {
    ticket: Ticket,
    body: f::messages::SendMedia,
}

impl WireRequest {
    pub fn into_parts(self) -> (Ticket, f::messages::SendMedia) {
        (self.ticket, self.body)
    }
}

fn plain(text: &str) -> e::TextWithEntities {
    t::TextWithEntities {
        text: text.to_owned(),
        entities: Vec::new(),
    }
    .into()
}

impl WirePlan {
    /// Caller supplies fresh independently generated, nonzero identifiers.
    /// No counter here is a substitute for a fresh sendMedia random_id.
    pub fn begin(consent: WireConsent, poll_id: i64, random_id: i64) -> Option<Self> {
        if poll_id == 0 || random_id == 0 || poll_id == random_id {
            return None;
        }
        Some(Self {
            plan: Plan::begin(consent.consent, random_id)?,
            owner: consent.owner,
            poll_id,
        })
    }
    pub fn state(&self) -> State {
        self.plan.state()
    }

    /// The caller must reconstruct CurrentPeer from fresh evidence under its
    /// current account lease. Missing or changed evidence cancels this attempt.
    pub fn take_request(
        &mut self,
        current: Scope,
        peer: Option<&CurrentPeer>,
    ) -> Option<WireRequest> {
        let Some(peer) = peer.filter(|p| p.scope == current && p.owner == self.owner) else {
            self.plan.cancel();
            return None;
        };
        let input = self.plan.take_request(current, peer.access)?;
        let ticket = input.ticket();
        let poll = t::Poll {
            id: self.poll_id,
            closed: false,
            public_voters: false,
            multiple_choice: input.multiple_choice(),
            quiz: false,
            open_answers: false,
            revoting_disabled: false,
            shuffle_answers: false,
            hide_results_until_close: false,
            creator: false,
            subscribers_only: false,
            question: plain(input.question()),
            answers: input
                .options()
                .map(|text| {
                    t::InputPollAnswer {
                        text: plain(text),
                        media: None,
                    }
                    .into()
                })
                .collect(),
            close_period: None,
            close_date: None,
            countries_iso2: None,
            hash: 0,
        };
        let media = t::InputMediaPoll {
            poll: poll.into(),
            correct_answers: None,
            attached_media: None,
            solution: None,
            solution_entities: None,
            solution_media: None,
        };
        Some(WireRequest {
            ticket,
            body: f::messages::SendMedia {
                silent: false,
                background: false,
                clear_draft: false,
                noforwards: false,
                update_stickersets_order: false,
                invert_media: false,
                allow_paid_floodskip: false,
                peer: peer.input.clone(),
                reply_to: None,
                media: e::InputMedia::Poll(Box::new(media)),
                message: String::new(),
                random_id: input.random_id(),
                reply_markup: None,
                entities: None,
                schedule_date: None,
                schedule_repeat_period: None,
                send_as: None,
                quick_reply_shortcut: None,
                effect: None,
                allow_paid_stars: None,
                suggested_post: None,
            },
        })
    }

    /// The network adapter is responsible for authenticating/correlating ACKs.
    /// Timeout, unexpected response or dropped transport is Unknown.
    pub fn acknowledge(&mut self, current: Scope, owner: i64, ticket: Ticket, ack: Ack) -> bool {
        if owner != self.owner {
            self.plan.cancel();
            return false;
        }
        self.plan.acknowledge(current, ticket, ack)
    }
    pub fn cancel(&mut self) {
        self.plan.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::super::Mode;
    use super::*;
    use grammers_client::tl::Serializable;
    fn user() -> t::User {
        t::User {
            is_self: false,
            contact: false,
            mutual_contact: false,
            deleted: false,
            bot: false,
            bot_chat_history: false,
            bot_nochats: false,
            verified: false,
            restricted: false,
            min: false,
            bot_inline_geo: false,
            support: false,
            scam: false,
            apply_min_photo: false,
            fake: false,
            bot_attach_menu: false,
            premium: false,
            attach_menu_enabled: false,
            bot_can_edit: false,
            close_friend: false,
            stories_hidden: false,
            stories_unavailable: false,
            contact_require_premium: false,
            bot_business: false,
            bot_has_main_app: false,
            bot_forum_view: false,
            bot_forum_can_manage_topics: false,
            bot_can_manage_bots: false,
            bot_guestchat: false,
            bot_guard: false,
            bot_forum_sidebar: false,
            id: 45,
            access_hash: Some(12345),
            first_name: None,
            last_name: None,
            username: None,
            phone: None,
            photo: None,
            status: None,
            bot_info_version: None,
            restriction_reason: None,
            bot_inline_placeholder: None,
            lang_code: None,
            emoji_status: None,
            usernames: None,
            stories_max_id: None,
            color: None,
            profile_color: None,
            bot_active_users: None,
            bot_verification_icon: None,
            send_paid_messages_stars: None,
            linked_community_id: None,
        }
    }
    fn user_full() -> t::UserFull {
        t::UserFull {
            blocked: false,
            phone_calls_available: false,
            phone_calls_private: false,
            can_pin_message: false,
            has_scheduled: false,
            video_calls_available: false,
            voice_messages_forbidden: false,
            translations_disabled: false,
            stories_pinned_available: false,
            blocked_my_stories_from: false,
            wallpaper_overridden: false,
            contact_require_premium: false,
            read_dates_private: false,
            sponsored_enabled: false,
            can_view_revenue: false,
            bot_can_manage_emoji_status: false,
            display_gifts_button: false,
            noforwards_my_enabled: false,
            noforwards_peer_enabled: false,
            unofficial_security_risk: false,
            id: 45,
            about: None,
            settings: peer_settings().into(),
            personal_photo: None,
            profile_photo: None,
            fallback_photo: None,
            notify_settings: notify_settings().into(),
            bot_info: None,
            pinned_msg_id: None,
            common_chats_count: 0,
            folder_id: None,
            ttl_period: None,
            theme: None,
            private_forward_name: None,
            bot_group_admin_rights: None,
            bot_broadcast_admin_rights: None,
            wallpaper: None,
            stories: None,
            business_work_hours: None,
            business_location: None,
            business_greeting_message: None,
            business_away_message: None,
            business_intro: None,
            birthday: None,
            personal_channel_id: None,
            personal_channel_message: None,
            stargifts_count: None,
            starref_program: None,
            bot_verification: None,
            send_paid_messages_stars: None,
            disallowed_gifts: None,
            stars_rating: None,
            stars_my_pending_rating: None,
            stars_my_pending_rating_date: None,
            main_tab: None,
            saved_music: None,
            note: None,
            bot_manager_id: None,
            wallet_card: None,
            share_theme: None,
        }
    }
    fn peer_settings() -> t::PeerSettings {
        t::PeerSettings {
            report_spam: false,
            add_contact: false,
            block_contact: false,
            share_contact: false,
            need_contacts_exception: false,
            report_geo: false,
            autoarchived: false,
            invite_members: false,
            request_chat_broadcast: false,
            business_bot_paused: false,
            business_bot_can_reply: false,
            geo_distance: None,
            request_chat_title: None,
            request_chat_date: None,
            business_bot_id: None,
            business_bot_manage_url: None,
            charge_paid_message_stars: None,
            registration_month: None,
            phone_country: None,
            name_change_date: None,
            photo_change_date: None,
        }
    }
    fn notify_settings() -> t::PeerNotifySettings {
        t::PeerNotifySettings {
            show_previews: None,
            silent: None,
            mute_until: None,
            ios_sound: None,
            android_sound: None,
            other_sound: None,
            stories_muted: None,
            stories_hide_sender: None,
            stories_ios_sound: None,
            stories_android_sound: None,
            stories_other_sound: None,
        }
    }
    fn chat() -> t::Chat {
        t::Chat {
            creator: false,
            left: false,
            deactivated: false,
            call_active: false,
            call_not_empty: false,
            noforwards: false,
            id: 34,
            title: "Synthetic".into(),
            photo: e::ChatPhoto::Empty,
            participants_count: 1,
            date: 1,
            version: 1,
            migrated_to: None,
            admin_rights: None,
            default_banned_rights: None,
        }
    }
    fn chat_full() -> t::ChatFull {
        t::ChatFull {
            can_set_username: false,
            has_scheduled: false,
            translations_disabled: false,
            has_welcome_messages: false,
            id: 34,
            about: String::new(),
            participants: t::ChatParticipants {
                chat_id: 34,
                version: 1,
                participants: vec![
                    t::ChatParticipantCreator {
                        user_id: 77,
                        rank: None,
                    }
                    .into(),
                ],
            }
            .into(),
            chat_photo: None,
            notify_settings: notify_settings().into(),
            exported_invite: None,
            bot_info: None,
            pinned_msg_id: None,
            folder_id: None,
            call: None,
            ttl_period: None,
            groupcall_default_join_as: None,
            theme_emoticon: None,
            requests_pending: None,
            recent_requesters: None,
            available_reactions: None,
            reactions_limit: None,
        }
    }
    fn bans() -> t::ChatBannedRights {
        t::ChatBannedRights {
            view_messages: false,
            send_messages: false,
            send_media: false,
            send_stickers: false,
            send_gifs: false,
            send_games: false,
            send_inline: false,
            embed_links: false,
            send_polls: false,
            change_info: false,
            invite_users: false,
            pin_messages: false,
            manage_topics: false,
            send_photos: false,
            send_videos: false,
            send_roundvideos: false,
            send_audios: false,
            send_voices: false,
            send_docs: false,
            send_plain: false,
            edit_rank: false,
            send_reactions: false,
            manage_linked_peers: false,
            until_date: 0,
        }
    }

    fn scope(peer: i64) -> Scope {
        Scope::new(1, 2, peer).unwrap()
    }
    fn draft(mode: Mode) -> Draft {
        Draft::new(" Q ", &[" A ", "B"], mode).unwrap()
    }
    fn direct() -> CurrentPeer {
        CurrentPeer::direct(
            scope(45),
            77,
            &user().into(),
            &user_full().into(),
            Rights::Allowed,
        )
        .unwrap()
    }
    fn basic() -> CurrentPeer {
        CurrentPeer::basic_group(
            scope(-34),
            77,
            &chat().into(),
            &chat_full().into(),
            Rights::Allowed,
        )
        .unwrap()
    }
    fn plan(peer: &CurrentPeer, mode: Mode) -> WirePlan {
        WirePlan::begin(
            WireConsent::confirm(peer, draft(mode), true).unwrap(),
            123,
            456,
        )
        .unwrap()
    }
    #[test]
    fn exact_layer233_payload_and_flags() {
        for (peer, mode) in [(direct(), Mode::Single), (basic(), Mode::Multiple)] {
            let mut plan = plan(&peer, mode);
            let (ticket, body) = plan
                .take_request(peer.scope, Some(&peer))
                .unwrap()
                .into_parts();
            assert_eq!(body.peer, peer.input);
            assert_eq!(body.random_id, 456);
            assert!(
                body.message.is_empty()
                    && body.entities.is_none()
                    && body.allow_paid_stars.is_none()
            );
            assert!(
                body.reply_to.is_none() && body.send_as.is_none() && body.schedule_date.is_none()
            );
            assert!(!body.silent && !body.clear_draft && !body.allow_paid_floodskip);
            assert_eq!(&body.to_bytes()[..4], &0x0330e77fu32.to_le_bytes());
            let e::InputMedia::Poll(media) = body.media else {
                panic!("not poll")
            };
            assert!(
                media.correct_answers.is_none()
                    && media.solution.is_none()
                    && media.attached_media.is_none()
            );
            let e::Poll::Poll(poll) = media.poll;
            assert_eq!((poll.id, poll.hash), (123, 0));
            assert_eq!(poll.multiple_choice, mode == Mode::Multiple);
            assert!(
                !poll.public_voters
                    && !poll.quiz
                    && !poll.closed
                    && !poll.creator
                    && !poll.open_answers
            );
            assert!(
                !poll.shuffle_answers
                    && !poll.revoting_disabled
                    && !poll.subscribers_only
                    && !poll.hide_results_until_close
            );
            assert!(
                poll.close_date.is_none()
                    && poll.close_period.is_none()
                    && poll.countries_iso2.is_none()
            );
            let e::TextWithEntities::Entities(question) = poll.question;
            assert_eq!(question.text, "Q");
            assert!(question.entities.is_empty());
            assert_eq!(poll.answers.len(), 2);
            for (answer, expected) in poll.answers.iter().zip(["A", "B"]) {
                let e::PollAnswer::InputPollAnswer(answer) = answer else {
                    panic!("output constructor")
                };
                assert!(answer.media.is_none());
                let e::TextWithEntities::Entities(text) = &answer.text;
                assert_eq!(text.text, expected);
                assert!(text.entities.is_empty());
            }
            assert!(plan.take_request(peer.scope, Some(&peer)).is_none());
            assert!(plan.acknowledge(peer.scope, 77, ticket, Ack::Accepted));
            assert_eq!(plan.state(), State::Accepted);
        }
    }
    #[test]
    fn deny_unknown_rights_and_wrong_peers() {
        for rights in [Rights::Denied, Rights::Unknown] {
            assert!(
                CurrentPeer::direct(scope(45), 77, &user().into(), &user_full().into(), rights)
                    .is_none()
            );
            assert!(
                CurrentPeer::basic_group(
                    scope(-34),
                    77,
                    &chat().into(),
                    &chat_full().into(),
                    rights
                )
                .is_none()
            );
        }
        assert!(
            CurrentPeer::direct(
                scope(46),
                77,
                &user().into(),
                &user_full().into(),
                Rights::Allowed
            )
            .is_none()
        );
        assert!(
            CurrentPeer::direct(
                scope(45),
                45,
                &user().into(),
                &user_full().into(),
                Rights::Allowed
            )
            .is_none()
        );
        assert!(
            CurrentPeer::basic_group(
                scope(-35),
                77,
                &chat().into(),
                &chat_full().into(),
                Rights::Allowed
            )
            .is_none()
        );
        assert!(
            CurrentPeer::basic_group(
                scope(-34),
                78,
                &chat().into(),
                &chat_full().into(),
                Rights::Allowed
            )
            .is_none()
        );
    }
    #[test]
    fn direct_restrictions_and_paid_paths_are_denied() {
        let denied_user = |u: t::User| {
            CurrentPeer::direct(
                scope(45),
                77,
                &u.into(),
                &user_full().into(),
                Rights::Allowed,
            )
            .is_none()
        };
        let mut u = user();
        u.bot = true;
        assert!(denied_user(u));
        let mut u = user();
        u.min = true;
        assert!(denied_user(u));
        let mut u = user();
        u.deleted = true;
        assert!(denied_user(u));
        let mut u = user();
        u.access_hash = None;
        assert!(denied_user(u));
        let mut u = user();
        u.send_paid_messages_stars = Some(2);
        assert!(denied_user(u));
        let denied_full = |f: t::UserFull| {
            CurrentPeer::direct(scope(45), 77, &user().into(), &f.into(), Rights::Allowed).is_none()
        };
        let mut f = user_full();
        f.blocked = true;
        assert!(denied_full(f));
        let mut f = user_full();
        f.ttl_period = Some(30);
        assert!(denied_full(f));
        let mut f = user_full();
        f.noforwards_peer_enabled = true;
        assert!(denied_full(f));
        let mut f = user_full();
        f.send_paid_messages_stars = Some(3);
        assert!(denied_full(f));
        let mut f = user_full();
        let mut s = peer_settings();
        s.charge_paid_message_stars = Some(2);
        f.settings = s.into();
        assert!(denied_full(f));
    }
    #[test]
    fn group_restrictions_and_duplicate_membership_are_denied() {
        let denied_chat = |c: t::Chat| {
            CurrentPeer::basic_group(
                scope(-34),
                77,
                &c.into(),
                &chat_full().into(),
                Rights::Allowed,
            )
            .is_none()
        };
        let mut c = chat();
        c.left = true;
        assert!(denied_chat(c));
        let mut c = chat();
        c.noforwards = true;
        assert!(denied_chat(c));
        let mut c = chat();
        let mut r = bans();
        r.send_polls = true;
        c.default_banned_rights = Some(r.into());
        assert!(denied_chat(c));
        let mut f = chat_full();
        let e::ChatParticipants::Participants(p) = &mut f.participants else {
            unreachable!()
        };
        p.participants.push(
            t::ChatParticipantCreator {
                user_id: 77,
                rank: None,
            }
            .into(),
        );
        assert!(
            CurrentPeer::basic_group(scope(-34), 77, &chat().into(), &f.into(), Rights::Allowed)
                .is_none()
        );
    }
    #[test]
    fn consent_lease_stale_and_unknown_outcome() {
        let peer = direct();
        assert!(WireConsent::confirm(&peer, draft(Mode::Single), false).is_none());
        for (id, random) in [(0, 2), (1, 0), (2, 2)] {
            assert!(
                WirePlan::begin(
                    WireConsent::confirm(&peer, draft(Mode::Single), true).unwrap(),
                    id,
                    random
                )
                .is_none()
            );
        }
        let mut p = plan(&peer, Mode::Single);
        assert!(p.take_request(scope(45), None).is_none());
        assert_eq!(p.state(), State::Cancelled);
        let mut p = plan(&peer, Mode::Single);
        assert!(p.take_request(scope(45), Some(&basic())).is_none());
        assert_eq!(p.state(), State::Cancelled);
        let mut p = plan(&peer, Mode::Single);
        let (ticket, _) = p.take_request(scope(45), Some(&peer)).unwrap().into_parts();
        assert!(p.acknowledge(scope(45), 77, ticket, Ack::Unknown));
        assert_eq!(p.state(), State::Uncertain);
        assert!(p.take_request(scope(45), Some(&peer)).is_none());
        let mut p = plan(&peer, Mode::Single);
        let (ticket, _) = p.take_request(scope(45), Some(&peer)).unwrap().into_parts();
        assert!(!p.acknowledge(scope(45), 78, ticket, Ack::Accepted));
        assert_eq!(p.state(), State::Uncertain);
    }
}
