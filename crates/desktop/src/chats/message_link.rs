// SPDX-License-Identifier: GPL-3.0-or-later
//! One explicit public-message link copy. The worker must confirm the
//! authoritative row and public-channel permissions before returning a URL.
use super::{Route, active_window, may_copy, shot};
use crate::model::Model;
use eframe::egui;
use oblique_telegram::{
    Command, Failure, GroupAction, GroupInfo, GroupKind, Message, MessageId, PeerId, Scope,
    TextKind,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use zeroize::{Zeroize, Zeroizing};

pub(crate) struct PendingLink {
    scope: Scope,
    primary: Option<PeerId>,
    secondary: Option<PeerId>,
    visible_split: Option<bool>,
    source: Message,
    request: u64,
    ticket: Arc<()>,
    started: Instant,
    result: Option<Zeroizing<String>>,
}

impl Drop for PendingLink {
    fn drop(&mut self) {
        self.source.text.zeroize();
    }
}

/// A public link identifies a source chat and message. Respect the current
/// effective streamer policy, not the switches captured when consent was given.
pub(crate) fn privacy_allowed(
    m: &Model,
    peer: PeerId,
    streamer: crate::streamer::Streamer,
) -> bool {
    m.dialog(peer).is_some_and(|dialog| {
        let hide = streamer.elsewhere(peer, dialog.group.as_deref());
        !hide.name && !hide.text
    })
}

/// Evaluate outside the mutable history borrow when rendering row menus.
pub(crate) fn panel_allowed(m: &Model, peer: PeerId) -> bool {
    if !may_copy(m, peer)
        || m.forward.is_some()
        || m.poll.is_some()
        || m.shot.is_some()
        || m.change.is_some()
        || m.save_document.is_some()
        || m.guard.pending.is_some()
        || m.details.is_some()
        || m.split_pick
    {
        return false;
    }
    #[cfg(feature = "lab")]
    if m.offline_fixture {
        return false;
    }
    matches!(
        m.dialog(peer).and_then(|d| d.group.as_deref()),
        Some(GroupInfo::Active(group))
            if !group.protected
                && group.role.is_some()
                && ![group.personal.as_ref(), group.defaults.as_ref()].into_iter().flatten()
                    .any(|limits| limits.actions.contains(&GroupAction::ViewMessages))
                && matches!(group.kind, GroupKind::Broadcast | GroupKind::Supergroup)
    )
}

pub(crate) fn row_candidate(row: &Message, peer: PeerId) -> bool {
    row.peer == peer
        && row.id.0 > 0
        && row.date > 0
        && row.document.is_none()
        && row.text_kind != TextKind::Acknowledged
        && !row.text.trim().is_empty()
        && row.text.len() <= 16_384
        && row.text.encode_utf16().count() <= 4096
}

fn candidate(m: &Model, peer: PeerId, id: MessageId) -> Option<&Message> {
    if !panel_allowed(m, peer) {
        return None;
    }
    let (_, row) = shot::loaded(m, peer, id)?;
    (row.id == id && row_candidate(row, peer)).then_some(row)
}

impl PendingLink {
    fn current(&self, m: &Model) -> bool {
        self.scope == m.scope
            && self.primary == m.primary
            && self.secondary == m.secondary
            && self.started.elapsed() < Duration::from_secs(25)
            && candidate(m, self.source.peer, self.source.id).is_some_and(|row| row == &self.source)
    }
}

/// Public-channel visibility itself is not in the local Dialog projection.
/// The menu action explicitly checks it, without promising a link for a
/// private channel. Never enable known protected/unknown-membership rows.
pub(crate) fn available(m: &Model, peer: PeerId, id: MessageId) -> bool {
    m.message_link.is_none() && candidate(m, peer, id).is_some()
}

/// Escape and a close request revoke consent even if another widget consumes
/// the key or the application later cancels the close to save local state.
pub(crate) fn input_allowed(input: &egui::InputState) -> bool {
    input.raw.viewport_id == egui::ViewportId::ROOT
        && active_window(input)
        && input.viewport().focused != Some(false)
        && !input.raw.events.iter().any(|e| {
            matches!(
                e,
                egui::Event::WindowFocused(false)
                    | egui::Event::Key {
                        key: egui::Key::Escape,
                        pressed: true,
                        ..
                    }
            )
        })
        && !input.viewport().close_requested()
        && !input.key_pressed(egui::Key::Escape)
}

pub(crate) fn begin(
    ctx: &egui::Context,
    m: &mut Model,
    peer: PeerId,
    id: MessageId,
    streamer: crate::streamer::Streamer,
) {
    if !ctx.input(input_allowed) || !privacy_allowed(m, peer, streamer) || !available(m, peer, id) {
        return;
    }
    let Some(source) = candidate(m, peer, id).cloned() else {
        return;
    };
    let ticket = Arc::new(());
    let Some(request) = m.enqueue_message_link(source.clone(), Arc::downgrade(&ticket)) else {
        return;
    };
    m.message_link = Some(PendingLink {
        scope: m.scope,
        primary: m.primary,
        secondary: m.secondary,
        visible_split: None,
        source,
        request,
        ticket,
        started: Instant::now(),
        result: None,
    });
}

pub(crate) fn cancel(m: &mut Model) {
    if let Some(pending) = m.message_link.take() {
        m.commands.retain(|c| !matches!(c, Command::CopyMessageLink { request, .. } if *request == pending.request));
    }
}

/// Called at worker ingress and final dispatch; drop both pending and already
/// prepared links. The weak worker ticket cannot be resurrected on reveal.
pub(crate) fn revoke_hidden(m: &mut Model, streamer: crate::streamer::Streamer) {
    if m.message_link
        .as_ref()
        .is_some_and(|p| !privacy_allowed(m, p.source.peer, streamer))
    {
        cancel(m);
    }
    m.commands.retain(|cmd| match cmd {
        Command::CopyMessageLink { ticket, .. } => ticket.strong_count() > 0,
        _ => true,
    });
}

/// A recovered history interval can contain the same visible row. Old
/// consent cannot survive its replacement, even if the text is unchanged.
pub(crate) fn history_reset(m: &mut Model, peer: Option<PeerId>) {
    let affected = |p| peer.is_none_or(|target| target == p);
    if m.message_link
        .as_ref()
        .is_some_and(|p| affected(p.source.peer))
    {
        cancel(m);
    }
    m.commands.retain(|c| match c {
        Command::CopyMessageLink { source, .. } => !affected(source.peer),
        _ => true,
    });
}

pub(crate) fn revoke(m: &mut Model) {
    if m.message_link.as_ref().is_some_and(|p| !p.current(m)) {
        cancel(m);
    }
}

// This is an extra UI boundary guard; authoritative username binding is
// checked in the worker. Never hand a malformed internal event to clipboard.
fn public_shape(link: &str, message: MessageId) -> bool {
    if link.len() > 64 || message.0 <= 0 {
        return false;
    }
    let Some((name, id)) = link
        .strip_prefix("https://t.me/")
        .and_then(|p| p.split_once('/'))
    else {
        return false;
    };
    (1..=32).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && id == message.0.to_string()
}

pub(crate) fn finished(m: &mut Model, request: u64, result: Result<Zeroizing<String>, Failure>) {
    revoke(m);
    let Some(pending) = m.message_link.as_mut() else {
        return;
    };
    if pending.request != request || pending.result.is_some() {
        return;
    }
    match result {
        Ok(link) if public_shape(&link, pending.source.id) => pending.result = Some(link),
        _ => {
            cancel(m);
            m.error = true;
            m.notice = Some("Публичная ссылка недоступна или права изменились.".into());
        }
    }
}

/// Only the active visible chat frame can consume a result. Scope/row/rights
/// are checked again after the worker's final preflight. The result is taken
/// once and never retained as a message property or a persistent setting.
pub(crate) fn show(
    ctx: &egui::Context,
    m: &mut Model,
    split: bool,
    frame_allowed: bool,
    route: Option<&Route>,
    streamer: crate::streamer::Streamer,
) {
    revoke_hidden(m, streamer);
    if !frame_allowed
        || !ctx.input(input_allowed)
        || matches!(
            route,
            Some(Route::Player | Route::Settings | Route::Accounts | Route::Contacts)
        )
    {
        cancel(m);
        return;
    }
    revoke(m);
    let Some(pending) = m.message_link.as_mut() else {
        return;
    };
    if (!split && m.secondary == Some(pending.source.peer))
        || pending
            .visible_split
            .is_some_and(|previous| previous != split)
    {
        cancel(m);
        return;
    }
    pending.visible_split = Some(split);
    if pending.result.is_none() {
        ctx.request_repaint_after(
            Duration::from_secs(25).saturating_sub(pending.started.elapsed()),
        );
        return;
    }
    // The policy is current at the clipboard boundary as well. On hiding,
    // the ready Zeroizing URL is dropped rather than published.
    revoke_hidden(m, streamer);
    let Some(mut pending) = m.message_link.take() else {
        return;
    };
    let Some(link) = pending.result.take() else {
        return;
    };
    // Strong ticket belongs entirely to this transient request, and dropping
    // it after use revokes any delayed worker callback.
    let _ticket = &pending.ticket;
    ctx.copy_text(link.as_str().to_owned());
    m.notice = Some("Ссылка скопирована.".into());
    m.error = false;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::fixture;
    use oblique_telegram::{AccountId, Auth, Command, Dialog, Event, GroupDetails, GroupRole};

    const PEER: PeerId = PeerId(-1_000_000_000_073);
    const ID: MessageId = MessageId(42);

    fn group(protected: bool) -> GroupInfo {
        GroupInfo::Active(GroupDetails {
            kind: GroupKind::Broadcast,
            members: Some(12),
            role: Some(GroupRole::Member),
            protected,
            admin: Box::new([]),
            personal: None,
            defaults: None,
            community: false,
        })
    }

    fn model() -> Model {
        let scope = Scope {
            account: AccountId(1),
            generation: 3,
        };
        let mut m = Model::new(scope);
        m.auth = Auth::Authorized;
        m.drafts_ready = true;
        m.ingest(
            scope,
            Event::Dialogs {
                archived: false,
                dialogs: vec![Dialog {
                    group: Some(Arc::new(group(false))),
                    peer: PEER,
                    title: "Synthetic channel".into(),
                    preview: "Synthetic".into(),
                    top_message: ID,
                    read_inbox_max_id: ID,
                    unread: 0,
                    unread_mark: None,
                    pinned: false,
                    mute: oblique_telegram::dialog_mute::DialogMute::Unknown,
                    archived: false,
                }],
                more: false,
            },
        );
        m.open(PEER);
        m.commands.clear();
        fixture::history(
            &mut m,
            PEER,
            None,
            vec![Message {
                peer: PEER,
                id: ID,
                text: "Synthetic".into(),
                text_kind: TextKind::Other,
                outgoing: false,
                date: 123,
                edited: false,
                document: None,
                byline: Default::default(),
            }],
        );
        m
    }

    fn frame(ctx: &egui::Context, m: &mut Model, focused: bool) -> egui::FullOutput {
        ctx.run_ui(
            egui::RawInput {
                focused,
                ..Default::default()
            },
            |ui| show(ui.ctx(), m, false, true, None, Default::default()),
        )
    }

    fn start(ctx: &egui::Context, m: &mut Model) -> u64 {
        ctx.run_ui(
            egui::RawInput {
                focused: true,
                ..Default::default()
            },
            |ui| begin(ui.ctx(), m, PEER, ID, Default::default()),
        )
        .drop_without_applying_deltas();
        m.message_link.as_ref().unwrap().request
    }

    fn copied(out: &egui::FullOutput) -> bool {
        out.platform_output
            .commands
            .iter()
            .any(|c| matches!(c, egui::OutputCommand::CopyText(_)))
    }

    fn link() -> Zeroizing<String> {
        Zeroizing::new("https://t.me/fixture_name/42".to_owned())
    }

    #[test]
    fn only_exact_current_result_copies_once() {
        let mut m = model();
        let ctx = egui::Context::default();
        let request = start(&ctx, &mut m);
        assert!(m.message_link.is_some());
        assert!(
            matches!(m.commands.pop(), Some(Command::CopyMessageLink { request: q, ref source, ref ticket }) if q == request && source.peer == PEER && source.id == ID && ticket.strong_count() > 0)
        );
        // A stale event cannot copy or clear the current request.
        finished(&mut m, request + 1, Ok(link()));
        assert!(!copied(&frame(&ctx, &mut m, true)));
        m.ingest(
            m.scope,
            Event::MessageLink {
                request,
                result: Ok(link()),
            },
        );
        assert!(copied(&frame(&ctx, &mut m, true)));
        assert!(m.message_link.is_none());
        assert!(!copied(&frame(&ctx, &mut m, true)));
        finished(&mut m, request, Ok(link()));
        assert!(!copied(&frame(&ctx, &mut m, true)));
    }

    #[test]
    fn focus_account_group_row_and_window_changes_revoke_late_result() {
        for reason in 0..6 {
            let mut m = model();
            let ctx = egui::Context::default();
            let request = start(&ctx, &mut m);
            let weak = Arc::downgrade(&m.message_link.as_ref().unwrap().ticket);
            finished(&mut m, request, Ok(link()));
            let focused = reason != 0;
            match reason {
                1 => m.scope.generation += 1,
                2 => {
                    let i = m.indices[&PEER];
                    m.dialogs[i].group = Some(Arc::new(group(true)));
                }
                3 => m.timelines.get_mut(&PEER).unwrap().rows[0].text = "Changed".into(),
                4 => m.primary = None,
                5 => m.secondary = Some(PeerId(77)),
                _ => {}
            }
            assert!(!copied(&frame(&ctx, &mut m, focused)), "{reason}");
            assert!(m.message_link.is_none());
            assert!(weak.upgrade().is_none());
            finished(&mut m, request, Ok(link()));
            assert!(!copied(&frame(&ctx, &mut m, true)));
        }
    }

    #[test]
    fn malformed_event_and_split_change_never_copy() {
        let mut m = model();
        let ctx = egui::Context::default();
        let request = start(&ctx, &mut m);
        finished(
            &mut m,
            request,
            Ok(Zeroizing::new("https://t.me/fixture_name/43".into())),
        );
        assert!(m.error && m.message_link.is_none());
        assert!(!copied(&frame(&ctx, &mut m, true)));

        let request = start(&ctx, &mut m);
        assert!(!copied(&frame(&ctx, &mut m, true)));
        finished(&mut m, request, Ok(link()));
        let f = ctx.run_ui(
            egui::RawInput {
                focused: true,
                ..Default::default()
            },
            |ui| show(ui.ctx(), &mut m, true, true, None, Default::default()),
        );
        assert!(!copied(&f) && m.message_link.is_none());
    }

    #[test]
    fn same_frame_navigation_close_and_consumed_escape_revoke_ready_link() {
        for reason in 0..9 {
            let mut m = model();
            let ctx = egui::Context::default();
            let request = start(&ctx, &mut m);
            let weak = Arc::downgrade(&m.message_link.as_ref().unwrap().ticket);
            finished(&mut m, request, Ok(link()));
            let mut input = egui::RawInput {
                focused: true,
                ..Default::default()
            };
            if reason == 3 {
                input
                    .viewports
                    .get_mut(&egui::ViewportId::ROOT)
                    .unwrap()
                    .events
                    .push(egui::ViewportEvent::Close);
            }
            if reason == 4 {
                input.events.push(egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            if reason == 5 {
                input.events.extend([
                    egui::Event::WindowFocused(false),
                    egui::Event::WindowFocused(true),
                ]);
            }
            if reason == 6 {
                input
                    .viewports
                    .get_mut(&egui::ViewportId::ROOT)
                    .unwrap()
                    .focused = Some(false);
            }
            let route = match reason {
                0 => Some(Route::Player),
                1 => Some(Route::Settings),
                2 => Some(Route::Accounts),
                8 => Some(Route::Contacts),
                _ => None,
            };
            let output = ctx.run_ui(input, |ui| {
                // Synthesize the auxiliary viewport input at the predicate
                // without creating an actual secondary OS window.
                let allowed = if reason == 7 {
                    ui.ctx().input_mut(|i| {
                        let old = i.raw.viewport_id;
                        i.raw.viewport_id = egui::ViewportId::from_hash_of("auxiliary-fixture");
                        let allowed = input_allowed(i);
                        i.raw.viewport_id = old;
                        allowed
                    })
                } else {
                    ui.ctx().input(input_allowed)
                };
                if reason == 4 {
                    ui.ctx()
                        .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
                }
                show(
                    ui.ctx(),
                    &mut m,
                    false,
                    allowed,
                    route.as_ref(),
                    Default::default(),
                );
            });
            assert!(!copied(&output), "{reason}");
            assert!(m.message_link.is_none());
            assert!(weak.upgrade().is_none());
            finished(&mut m, request, Ok(link()));
            assert!(!copied(&frame(&ctx, &mut m, true)));
        }
    }

    #[test]
    fn personal_or_default_view_restriction_revokes_ready_and_future_links() {
        for personal in [false, true] {
            let mut m = model();
            let ctx = egui::Context::default();
            let request = start(&ctx, &mut m);
            let weak = Arc::downgrade(&m.message_link.as_ref().unwrap().ticket);
            finished(&mut m, request, Ok(link()));
            let GroupInfo::Active(mut details) = group(false) else {
                unreachable!()
            };
            let restricted = Some(oblique_telegram::Limits {
                actions: Box::new([GroupAction::ViewMessages]),
                until_date: 0,
            });
            if personal {
                details.personal = restricted;
            } else {
                details.defaults = restricted;
            }
            let i = m.indices[&PEER];
            m.dialogs[i].group = Some(Arc::new(GroupInfo::Active(details)));
            assert!(!panel_allowed(&m, PEER));
            assert!(!copied(&frame(&ctx, &mut m, true)));
            assert!(m.message_link.is_none());
            assert!(weak.upgrade().is_none());
            assert!(!available(&m, PEER, ID));
            finished(&mut m, request, Ok(link()));
            assert!(!copied(&frame(&ctx, &mut m, true)));
        }
    }

    #[test]
    fn error_creates_no_clipboard_output() {
        let mut m = model();
        let ctx = egui::Context::default();
        let request = start(&ctx, &mut m);
        finished(&mut m, request, Err(Failure::Denied));
        assert!(m.error && m.message_link.is_none());
        assert!(!copied(&frame(&ctx, &mut m, true)));
    }

    #[test]
    fn history_reset_revokes_matching_consent_and_preserves_unrelated_commands() {
        let mut m = model();
        let ctx = egui::Context::default();
        let request = start(&ctx, &mut m);
        let weak = Arc::downgrade(&m.message_link.as_ref().unwrap().ticket);
        history_reset(&mut m, Some(PeerId(77)));
        assert!(m.message_link.is_some());
        assert!(
            m.commands
                .iter()
                .any(|c| matches!(c, Command::CopyMessageLink { request: q, .. } if *q == request))
        );
        m.commands.push(Command::Dialogs { archived: true });
        finished(&mut m, request, Ok(link()));
        m.ingest(m.scope, Event::HistoryReset { peer: Some(PEER) });
        assert!(m.message_link.is_none());
        assert!(weak.upgrade().is_none());
        assert!(
            !m.commands
                .iter()
                .any(|c| matches!(c, Command::CopyMessageLink { .. }))
        );
        assert!(
            m.commands
                .iter()
                .any(|c| matches!(c, Command::Dialogs { archived: true }))
        );
        finished(&mut m, request, Ok(link()));
        assert!(!copied(&frame(&ctx, &mut m, true)));
    }

    #[test]
    fn poll_in_other_pane_revokes_ready_link_without_canceling_poll() {
        let mut m = model();
        let other = PeerId(7);
        let scope = m.scope;
        m.ingest(
            scope,
            Event::Dialogs {
                archived: false,
                dialogs: vec![Dialog {
                    group: None,
                    peer: other,
                    title: "Synthetic contact".into(),
                    preview: String::new(),
                    top_message: ID,
                    read_inbox_max_id: ID,
                    unread: 0,
                    unread_mark: None,
                    pinned: false,
                    mute: oblique_telegram::dialog_mute::DialogMute::Unknown,
                    archived: false,
                }],
                more: false,
            },
        );
        m.split_pick = true;
        m.open(other);
        m.commands.clear();
        fixture::history(
            &mut m,
            other,
            None,
            vec![Message {
                peer: other,
                id: ID,
                text: "Synthetic poll".into(),
                text_kind: TextKind::Poll,
                outgoing: false,
                date: 123,
                edited: false,
                document: None,
                byline: Default::default(),
            }],
        );
        assert_eq!(m.primary, Some(PEER));
        assert_eq!(m.secondary, Some(other));
        let ctx = egui::Context::default();
        let request = start(&ctx, &mut m);
        let weak = Arc::downgrade(&m.message_link.as_ref().unwrap().ticket);
        finished(&mut m, request, Ok(link()));
        crate::chats::poll::begin(&mut m, other, ID);
        assert!(m.poll.is_some());
        assert!(!panel_allowed(&m, PEER));
        assert!(!copied(&frame(&ctx, &mut m, true)));
        assert!(m.message_link.is_none());
        assert!(weak.upgrade().is_none());
        assert!(m.poll.is_some());
        assert!(
            !m.commands
                .iter()
                .any(|c| matches!(c, Command::CopyMessageLink { .. }))
        );
        assert!(
            m.commands
                .iter()
                .any(|c| matches!(c, Command::OpenPoll { peer, .. } if *peer == other))
        );
    }

    #[test]
    fn actual_streamer_policy_discards_pending_and_ready_links_without_replaying() {
        use crate::streamer::{SWITCHES, Streamer};
        let bit = |key| SWITCHES.iter().find(|(k, _, _)| *k == key).unwrap().1;
        let mode = bit("streamer_mode");
        let everywhere = bit("streamer_everywhere");
        let name = bit("streamer_channels_name");
        let text = bit("streamer_channels_text");
        let avatar = bit("streamer_channels_avatar");
        let cases = [
            (0, false),
            (mode | name | text, false),
            (mode | everywhere | avatar, false),
            (mode | everywhere | name, true),
            (mode | everywhere | text, true),
            (mode | bit("streamer_full"), true),
        ];
        for (bits, hidden) in cases {
            for ready in [false, true] {
                let mut m = model();
                let ctx = egui::Context::default();
                let request = start(&ctx, &mut m);
                assert!(privacy_allowed(&m, PEER, Streamer::from(0)));
                let weak = Arc::downgrade(&m.message_link.as_ref().unwrap().ticket);
                let state = Streamer::from(bits);
                assert_eq!(privacy_allowed(&m, PEER, state), !hidden);
                if ready {
                    finished(&mut m, request, Ok(link()));
                } else {
                    // Same production helper as pre-ingress and dispatch.
                    revoke_hidden(&mut m, state);
                    finished(&mut m, request, Ok(link()));
                }
                let run = |m: &mut Model, state| {
                    ctx.run_ui(
                        egui::RawInput {
                            focused: true,
                            ..Default::default()
                        },
                        |ui| show(ui.ctx(), m, false, true, None, state),
                    )
                };
                // Ready-before-hide exercises the clipboard gate even if no
                // intervening polling or explicit cancel has occurred.
                assert_eq!(copied(&run(&mut m, state)), !hidden);
                assert!(m.message_link.is_none());
                assert!(weak.upgrade().is_none());
                if hidden {
                    assert!(m.commands.is_empty());
                    ctx.run_ui(
                        egui::RawInput {
                            focused: true,
                            ..Default::default()
                        },
                        |ui| begin(ui.ctx(), &mut m, PEER, ID, state),
                    )
                    .drop_without_applying_deltas();
                    assert!(m.message_link.is_none() && m.commands.is_empty());
                }
                finished(&mut m, request, Ok(link()));
                assert!(!copied(&run(&mut m, Streamer::from(0))));
                assert!(m.message_link.is_none());
                assert!(m.commands.iter().all(|cmd| match cmd {
                    Command::CopyMessageLink { ticket, .. } => ticket.strong_count() == 0,
                    _ => true,
                }));
            }
        }
    }

    #[test]
    fn hidden_category_during_event_batch_revokes_old_link_even_if_allowed_again() {
        use crate::streamer::{SWITCHES, Streamer};
        let bit = |key| SWITCHES.iter().find(|(k, _, _)| *k == key).unwrap().1;
        let mode = bit("streamer_mode");
        let everywhere = bit("streamer_everywhere");
        for hide_bit in [bit("streamer_groups_name"), bit("streamer_groups_text")] {
            let streamer = Streamer::from(mode | everywhere | hide_bit);
            for ready in [false, true] {
                let mut m = model();
                let ctx = egui::Context::default();
                let request = start(&ctx, &mut m);
                let weak = Arc::downgrade(&m.message_link.as_ref().unwrap().ticket);
                assert!(privacy_allowed(&m, PEER, streamer));
                if ready {
                    finished(&mut m, request, Ok(link()));
                }
                let GroupInfo::Active(mut hidden) = group(false) else {
                    unreachable!()
                };
                hidden.kind = GroupKind::Supergroup;
                m.ingest(
                    m.scope,
                    Event::Groups(vec![(PEER, Arc::new(GroupInfo::Active(hidden)))]),
                );
                // The row and permission remain valid; only category changes.
                assert!(panel_allowed(&m, PEER));
                assert!(!privacy_allowed(&m, PEER, streamer));
                revoke_hidden(&mut m, streamer); // Immediately after ingress.
                m.ingest(m.scope, Event::Groups(vec![(PEER, Arc::new(group(false)))]));
                revoke_hidden(&mut m, streamer); // Same batch, now permitted.
                assert!(privacy_allowed(&m, PEER, streamer));
                assert!(weak.upgrade().is_none());
                finished(&mut m, request, Ok(link()));
                let output = ctx.run_ui(
                    egui::RawInput {
                        focused: true,
                        ..Default::default()
                    },
                    |ui| show(ui.ctx(), &mut m, false, true, None, streamer),
                );
                assert!(!copied(&output));
                assert!(m.message_link.is_none() && m.commands.is_empty());
            }
        }
    }
}
