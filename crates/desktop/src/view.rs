//! Only local, user-authored drafts and numeric view positions go to the vault.
//! The live model, conversation contents and pending commands never serialize.
use crate::model::Model;
use crate::profile::{Drafts, MAX_DRAFT_BYTES, MAX_DRAFT_PEERS};
use oblique_telegram::{Auth, MessageId, PeerId, Scope};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use zeroize::Zeroize;

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pane {
    peer: PeerId,
    anchor: Option<(MessageId, f32)>,
}

impl Pane {
    fn valid(self) -> bool {
        self.peer.0 != 0
            && self
                .anchor
                .is_none_or(|(id, offset)| id.0 > 0 && (0.0..=2_000_000.).contains(&offset))
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct View {
    primary: Option<Pane>,
    secondary: Option<Pane>,
    // egui cursor positions are Unicode scalar indices, not UTF-8 byte offsets.
    cursors: HashMap<i64, usize>,
    // The draft map still holds the revision owned by the outbox writer.
    // New input and its independent cursor live here until that handoff.
    #[serde(
        default,
        skip_serializing_if = "HashMap::is_empty",
        deserialize_with = "read_pairs"
    )]
    pairs: HashMap<i64, Second>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Second {
    text: String,
    cursor: Option<usize>,
}

impl Drop for Second {
    fn drop(&mut self) {
        self.text.zeroize();
    }
}

fn read_pairs<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<HashMap<i64, Second>, D::Error> {
    // A duplicated peer is ambiguous. Collecting directly into a HashMap
    // would silently discard one of the drafts before validation.
    struct Pairs;
    impl<'de> serde::de::Visitor<'de> for Pairs {
        type Value = HashMap<i64, Second>;

        fn expecting(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            out.write_str("nonempty draft pairs")
        }

        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut source: M,
        ) -> Result<Self::Value, M::Error> {
            let mut pairs = HashMap::new();
            while let Some((id, pair)) = source.next_entry()? {
                if pairs.len() == MAX_DRAFT_PEERS || pairs.insert(id, pair).is_some() {
                    return Err(serde::de::Error::custom("invalid draft pairs"));
                }
            }
            if pairs.is_empty() {
                return Err(serde::de::Error::custom("empty draft pairs"));
            }
            Ok(pairs)
        }
    }
    input.deserialize_map(Pairs)
}

impl View {
    pub(crate) fn draft_version(&self) -> u8 {
        if self.pairs.is_empty() { 1 } else { 2 }
    }

    pub fn valid(&self, drafts: &Drafts) -> bool {
        self.primary.is_none_or(Pane::valid)
            && self.secondary.is_none_or(|other| {
                other.valid() && self.primary.is_some_and(|main| main.peer != other.peer)
            })
            && self.pairs.len() <= MAX_DRAFT_PEERS
            && self.pairs.iter().all(|(peer, second)| {
                *peer != 0
                    && drafts.get(peer).is_some_and(|text| !text.is_empty())
                    && !second.text.is_empty()
                    && second.text.len() <= MAX_DRAFT_BYTES
                    && second
                        .cursor
                        .is_none_or(|i| i <= second.text.chars().count())
            })
            && self.cursors.len() <= MAX_DRAFT_PEERS
            && self.cursors.iter().all(|(peer, &index)| {
                drafts
                    .get(peer)
                    .is_some_and(|text| !text.is_empty() && index <= text.chars().count())
            })
    }

    pub(crate) fn second(&self, peer: PeerId) -> Option<&str> {
        self.pairs.get(&peer.0).map(|p| p.text.as_str())
    }

    pub(crate) fn set_second(&mut self, peer: PeerId, text: String) {
        if text.is_empty() {
            self.drop_second(peer);
            return;
        }
        let second = self.pairs.entry(peer.0).or_default();
        second.cursor = second.cursor.map(|i| i.min(text.chars().count()));
        second.text.zeroize();
        second.text = text;
    }

    pub(crate) fn drop_second(&mut self, peer: PeerId) {
        self.pairs.remove(&peer.0);
    }

    /// Retire the submitted revision, including its cursor. Any newer
    /// draft becomes the sole remaining text, even if its bytes are equal.
    pub(crate) fn promote_second(&mut self, peer: PeerId, drafts: &mut Drafts) {
        if let Some(mut text) = drafts.remove(&peer.0) {
            text.zeroize();
        }
        self.cursors.remove(&peer.0);
        if let Some(mut second) = self.pairs.remove(&peer.0) {
            drafts.insert(peer.0, std::mem::take(&mut second.text));
            self.set_cursor(peer, second.cursor);
        }
    }

    pub fn cursor(&self, peer: PeerId) -> Option<usize> {
        if let Some(second) = self.pairs.get(&peer.0) {
            return second.cursor;
        }
        self.cursors.get(&peer.0).copied()
    }
    pub fn set_cursor(&mut self, peer: PeerId, index: Option<usize>) -> bool {
        if let Some(second) = self.pairs.get_mut(&peer.0) {
            return std::mem::replace(&mut second.cursor, index) != index;
        }
        match index {
            Some(index) => self.cursors.insert(peer.0, index) != Some(index),
            None => self.cursors.remove(&peer.0).is_some(),
        }
    }
}

#[derive(Default, PartialEq)]
enum Waiting {
    #[default]
    None,
    Primary,
    Secondary,
}

#[derive(Default)]
pub struct Resume {
    pub view: View,
    // Before authorization and during a disconnect the composer has no text.
    staged: Option<Drafts>,
    waiting: Waiting,
}

impl Resume {
    pub fn cancel(&mut self) {
        self.waiting = Waiting::None;
    }
    /// The chat is gone, so a later start must not wait for it.
    pub(crate) fn forget(&mut self, peer: PeerId) {
        let is = |pane: Option<Pane>| pane.is_some_and(|pane| pane.peer == peer);
        self.view.drop_second(peer);
        self.view.set_cursor(peer, None);
        if is(self.view.secondary) {
            self.view.secondary = None;
        }
        if is(self.view.primary) {
            self.view.primary = self.view.secondary.take();
            self.cancel();
        }
    }
    pub(crate) fn has_staged_drafts(&self) -> bool {
        self.staged.is_some()
    }
    pub fn drafts<'a>(&'a self, live: &'a Drafts) -> &'a Drafts {
        self.staged.as_ref().unwrap_or(live)
    }
}

impl Model {
    pub fn stage_view(&mut self, scope: Scope, drafts: Drafts, view: View) {
        if self.scope != scope || self.drafts_ready {
            return;
        }
        self.cloud_draft_bump();
        self.drafts_ready = true;
        self.resume.view = view;
        self.resume.staged = Some(drafts);
        self.restore_view();
    }

    pub fn suspend_view(&mut self) {
        if self.drafts_ready && self.shows_chats() {
            self.cloud_draft_bump();
            self.capture_view();
            self.resume.staged = Some(std::mem::take(&mut self.drafts));
            self.resume.cancel();
        }
    }

    // Peers come from the current worker's authorized dialog pages. A missing
    // peer never causes a speculative request or a walk through older pages.
    pub fn restore_view(&mut self) {
        if self.auth != Auth::Authorized || !self.drafts_ready {
            return;
        }
        if let Some(drafts) = self.resume.staged.take() {
            self.cloud_draft_bump();
            self.drafts = drafts;
            for (&peer, timeline) in &mut self.timelines {
                timeline.restore_cursor = self.resume.view.cursor(peer);
            }
            if self.primary.is_none() && self.resume.view.primary.is_some() {
                self.resume.waiting = Waiting::Primary;
            }
        }
        if self.resume.waiting == Waiting::Primary
            && let Some(pane) = self.resume.view.primary
            && self.dialog(pane.peer).is_some()
        {
            self.restore_pane(pane, false);
            if self.resume.view.secondary.is_some() {
                self.resume.waiting = Waiting::Secondary;
            }
        }
        if self.resume.waiting == Waiting::Secondary
            && let Some(pane) = self.resume.view.secondary
            && self.dialog(pane.peer).is_some()
        {
            self.restore_pane(pane, true);
        }
    }

    fn restore_pane(&mut self, pane: Pane, secondary: bool) {
        self.split_pick = secondary;
        self.open(pane.peer);
        self.timelines
            .get_mut(&pane.peer)
            .unwrap()
            .restore_anchor(pane.anchor);
    }

    pub fn capture_view(&mut self) {
        if !self.shows_chats() || !self.drafts_ready || self.resume.staged.is_some() {
            return;
        }
        if self.resume.waiting == Waiting::Primary {
            return;
        }
        let pane = |peer| {
            self.timelines.get(&peer).map(|t| Pane {
                peer,
                anchor: t.anchor,
            })
        };
        let primary = self.primary.and_then(pane);
        let mut secondary = self.secondary.and_then(pane);
        if self.resume.waiting == Waiting::Secondary {
            if primary.is_some() && self.secondary.is_none() {
                secondary = self.resume.view.secondary;
            } else {
                self.resume.cancel();
            }
        }
        if (primary, secondary) != (self.resume.view.primary, self.resume.view.secondary) {
            // Pane-close buttons and Escape can hide a history without
            // opening another one. Scrolling alone never walks the cache.
            if primary.map(|p| p.peer) != self.resume.view.primary.map(|p| p.peer)
                || secondary.map(|p| p.peer) != self.resume.view.secondary.map(|p| p.peer)
            {
                self.trim_timelines();
            }
            self.resume.view.primary = primary;
            self.resume.view.secondary = secondary;
            self.draft_changed = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{chats, model::fixture, profile::Settings};
    use eframe::egui::{self, pos2, vec2};
    use oblique_telegram::{AccountId, Command, Dialog, Event};

    fn scope() -> Scope {
        Scope {
            account: AccountId(3),
            generation: 7,
        }
    }
    fn view() -> View {
        View {
            primary: Some(Pane {
                peer: PeerId(1),
                anchor: Some((MessageId(12), 4.5)),
            }),
            secondary: Some(Pane {
                peer: PeerId(2),
                anchor: Some((MessageId(21), 0.)),
            }),
            cursors: HashMap::from([(1, 2)]),
            pairs: Default::default(),
        }
    }
    fn dialog(m: &mut Model, id: i64) {
        let peer = PeerId(id);
        m.indices.insert(peer, m.dialogs.len());
        m.dialogs.push(Dialog {
            head: Default::default(),
            unread_mark: None,
            mute: oblique_telegram::dialog_mute::DialogMute::Unknown,
            group: None,
            peer,
            title: format!("test {id}"),
            preview: "not a draft".to_owned(),
            top_message: MessageId(100),
            read_inbox_max_id: MessageId(0),
            unread: 22,
            archived: false,
            pinned: false,
        });
        m.refilter();
        m.restore_view();
    }
    fn drafts() -> Drafts {
        HashMap::from([(1, "Я🌕 тест".to_owned())])
    }

    #[test]
    fn late_reads_and_delayed_dialogs_respect_manual_selection() {
        let mut m = Model::new(scope());
        m.ingest(scope(), Event::Auth(Auth::Authorized));
        m.commands.clear();
        for stale in [
            Scope {
                generation: 6,
                ..scope()
            },
            Scope {
                account: AccountId(4),
                ..scope()
            },
        ] {
            m.stage_view(stale, drafts(), view());
        }
        assert!(!m.drafts_ready && m.drafts.is_empty());
        dialog(&mut m, 3);
        m.open(PeerId(3));
        m.stage_view(scope(), drafts(), view());
        dialog(&mut m, 1);
        dialog(&mut m, 2);
        assert_eq!(m.primary, Some(PeerId(3)));
        assert!(m.secondary.is_none());
        assert_eq!(m.commands.len(), 1);
        m.open(PeerId(1));
        assert_eq!(m.timelines[&PeerId(1)].restore_cursor, Some(2));
        m.ingest(scope(), Event::Auth(Auth::Offline));
        m.ingest(scope(), Event::Auth(Auth::Authorized));
        m.commands.clear();
        dialog(&mut m, 2);
        assert!(m.primary.is_none() && m.commands.is_empty());
        m.open(PeerId(2));
        dialog(&mut m, 1);
        assert_eq!(m.primary, Some(PeerId(2)));
        assert!(m.secondary.is_none());
    }

    #[test]
    fn reconnect_anchor_survives_visible_pages_until_the_saved_row_is_reached() {
        let (mut m, rows) = reconnect(300);
        let ctx = egui::Context::default();
        let saved = Some((MessageId(300), 4.5));
        for from in [451, 401, 351, 301, 251] {
            deliver(&mut m, &rows, from);
            assert_eq!(m.timelines[&PeerId(1)].anchor, saved);
            render_history(&ctx, &mut m, vec![]);
            let (id, offset) = m.resume.view.primary.unwrap().anchor.unwrap();
            assert_eq!(id, MessageId(300));
            assert!((offset - 4.5).abs() < 1.);
            assert!(m.timelines[&PeerId(1)].passive);
        }
        assert!(m.commands.is_empty());
        assert!(!m.timelines[&PeerId(1)].loading);
        assert!(!m.timelines[&PeerId(1)].restore);
        assert_eq!(m.dialog(PeerId(1)).unwrap().unread, 500);
    }

    #[test]
    fn reconnect_anchor_pauses_after_eight_pages_and_continues_only_on_request() {
        let (mut m, rows) = reconnect(11);
        for from in [451, 401, 351, 301, 251, 201, 151, 101] {
            deliver(&mut m, &rows, from);
        }
        let ctx = egui::Context::default();
        render_history(&ctx, &mut m, vec![]);
        assert!(m.commands.is_empty() && !m.timelines[&PeerId(1)].loading);
        let saved = Some((MessageId(11), 4.5));
        assert_eq!(m.resume.view.primary.unwrap().anchor, saved);
        m.request_history(PeerId(1));
        deliver(&mut m, &rows, 51);
        deliver(&mut m, &rows, 1);
        assert_eq!(m.timelines[&PeerId(1)].anchor, saved);
        render_history(&ctx, &mut m, vec![]);
        assert_eq!(m.timelines[&PeerId(1)].anchor.unwrap().0, MessageId(11));
        assert!(m.commands.is_empty());
    }

    #[test]
    fn reconnect_anchor_stops_on_navigation_and_rejects_stale_or_failed_pages() {
        let (mut m, rows) = reconnect(30);
        deliver(&mut m, &rows, 451);
        let failed = m.commands[0]
            .failure_scope()
            .failed(oblique_telegram::Failure::Busy);
        m.ingest(
            Scope {
                generation: 6,
                ..scope()
            },
            failed,
        );
        assert!(m.timelines[&PeerId(1)].loading);
        m.open(PeerId(2));
        assert!(matches!(
            m.commands.pop(),
            Some(Command::History {
                peer: PeerId(2),
                ..
            })
        ));
        deliver(&mut m, &rows, 401);
        assert!(m.commands.is_empty());
        assert_eq!(m.primary, Some(PeerId(2)));

        let (mut m, rows) = reconnect(30);
        deliver(&mut m, &rows, 451);
        let failed = m.commands.pop().unwrap().failure_scope();
        m.ingest(scope(), failed.failed(oblique_telegram::Failure::Busy));
        render_history(&egui::Context::default(), &mut m, vec![]);
        assert!(!m.timelines[&PeerId(1)].loading && m.commands.is_empty());
        assert_eq!(
            m.resume.view.primary.unwrap().anchor,
            Some((MessageId(30), 4.5))
        );
    }

    #[test]
    fn reconnect_anchor_stops_at_the_nearest_successor_of_a_missing_row() {
        let (mut m, rows) = reconnect(430);
        deliver(&mut m, &rows, 451);
        assert!(matches!(m.commands.as_slice(), [Command::History { .. }]));
        m.commands.clear();
        let mut page = rows[400..450].to_vec();
        page.retain(|row| row.id != MessageId(430));
        fixture::history(&mut m, PeerId(1), Some(MessageId(401)), page);
        render_history(&egui::Context::default(), &mut m, vec![]);
        assert!(m.commands.is_empty());
        assert_eq!(m.timelines[&PeerId(1)].anchor.unwrap().0, MessageId(431));
    }

    #[test]
    fn reconnect_anchor_yields_to_scrolling_during_the_last_request() {
        let (mut m, rows) = reconnect(430);
        m.dialogs[m.indices[&PeerId(1)]].unread = 0;
        deliver(&mut m, &rows, 451);
        let ctx = egui::Context::default();
        render_history(&ctx, &mut m, vec![]);
        scroll_before_late_page(&ctx, &mut m, &rows);
    }

    #[test]
    fn manual_input_wins_on_the_frame_that_prepends_a_history_page() {
        for (saved, editor, wheel) in [
            (410, false, true),
            (410, false, false),
            (410, true, false),
            (310, false, true),
        ] {
            let (mut m, rows) = reconnect(saved);
            let peer = PeerId(1);
            if !editor {
                m.dialogs[m.indices[&peer]].unread = 0;
            }
            deliver(&mut m, &rows, 451);
            let ctx = egui::Context::default();
            render_history(&ctx, &mut m, vec![]);
            let pos = if editor {
                ctx.read_response(crate::chat_keys::composer_id(m.scope, peer))
                    .unwrap()
                    .interact_rect
                    .center()
            } else {
                pos2(625., 350.)
            };
            let action = if wheel {
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0., 120.),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: Default::default(),
                }
            } else {
                egui::Event::PointerButton {
                    pos,
                    pressed: true,
                    button: egui::PointerButton::Primary,
                    modifiers: Default::default(),
                }
            };
            deliver(&mut m, &rows, 401);
            assert!(m.timelines[&peer].restore);
            assert_eq!(m.timelines[&peer].loading, saved == 310);
            render_history(&ctx, &mut m, vec![egui::Event::PointerMoved(pos), action]);
            let t = &m.timelines[&peer];
            assert!(t.anchor.is_some_and(|(id, _)| id.0 >= 451));
            if editor {
                assert!(t.passive);
                assert_eq!(m.dialog(peer).unwrap().unread, 500);
            }
            if saved == 310 {
                // Already dispatched before input, but no further requests.
                deliver(&mut m, &rows, 351);
                render_history(&ctx, &mut m, vec![]);
                assert!(m.timelines[&peer].anchor.is_some_and(|(id, _)| id.0 >= 451));
            }
            assert!(m.commands.is_empty());
        }
    }

    #[test]
    fn reconnect_anchor_yields_to_the_editor_before_scrolling() {
        let (mut m, rows) = reconnect(430);
        m.dialogs[m.indices[&PeerId(1)]].unread = 0;
        deliver(&mut m, &rows, 451);
        let ctx = egui::Context::default();
        render_history(&ctx, &mut m, vec![]);
        let pos = ctx
            .read_response(crate::chat_keys::composer_id(m.scope, PeerId(1)))
            .unwrap()
            .interact_rect
            .center();
        for pressed in [true, false] {
            render_history(
                &ctx,
                &mut m,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        pressed,
                        button: egui::PointerButton::Primary,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        let t = &m.timelines[&PeerId(1)];
        assert!(t.loading && !t.passive && !t.restore);
        assert!(t.anchor.is_some_and(|(id, _)| id.0 >= 451));
        scroll_before_late_page(&ctx, &mut m, &rows);
    }

    fn scroll_before_late_page(
        ctx: &egui::Context,
        m: &mut Model,
        rows: &[oblique_telegram::Message],
    ) {
        render_history(
            ctx,
            m,
            vec![
                egui::Event::PointerMoved(pos2(625., 350.)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0., 250.),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: Default::default(),
                },
            ],
        );
        assert!(!m.timelines[&PeerId(1)].passive);
        deliver(m, rows, 401);
        render_history(ctx, m, vec![]);
        let (id, _) = m.timelines[&PeerId(1)].anchor.unwrap();
        assert!(id.0 >= 451);
        assert!(m.commands.is_empty());
    }

    #[test]
    fn reopening_a_restoring_chat_cancels_the_seek_even_if_the_late_page_is_empty() {
        let peer = PeerId(1);
        for keyboard in [false, true] {
            let (mut m, rows) = reconnect(30);
            deliver(&mut m, &rows, 451);
            m.open(PeerId(2));
            assert!(matches!(
                m.commands.pop(),
                Some(Command::History {
                    peer: PeerId(2),
                    ..
                })
            ));
            if keyboard {
                crate::chat_keys::open_passive(&mut m, peer);
            } else {
                m.open(peer);
            }
            assert_eq!(m.timelines[&peer].passive, keyboard);
            assert!(m.timelines[&peer].anchor.is_none());
            assert!(matches!(m.commands.as_slice(), [Command::History { .. }]));
            m.commands.clear();
            fixture::history(&mut m, peer, Some(MessageId(401)), vec![]);
            assert!(m.commands.is_empty());
            assert!(!m.timelines[&peer].loading);
            // A deliberate request still continues from the raw cursor.
            m.request_history(peer);
            deliver(&mut m, &rows, 351);
            assert!(m.commands.is_empty());
        }
    }

    fn reconnect(anchor: i32) -> (Model, Vec<oblique_telegram::Message>) {
        let mut m = Model::new(scope());
        fixture::load(&mut m, 2, 500);
        let t = m.timelines.get_mut(&PeerId(1)).unwrap();
        t.anchor = Some((MessageId(anchor), 4.5));
        let rows = t.rows.iter().cloned().collect();
        m.dialogs[m.indices[&PeerId(1)]].unread = 500;
        m.capture_view();
        let dialogs = m.dialogs.clone();
        m.ingest(scope(), Event::Auth(Auth::Offline));
        m.ingest(scope(), Event::Auth(Auth::Authorized));
        assert!(matches!(m.commands.as_slice(), [Command::Dialogs { .. }]));
        m.commands.clear();
        m.ingest(
            scope(),
            Event::Dialogs {
                archived: false,
                dialogs,
                more: false,
            },
        );
        (m, rows)
    }

    fn deliver(m: &mut Model, rows: &[oblique_telegram::Message], from: usize) {
        let [
            Command::History {
                peer: PeerId(1),
                request,
                before,
            },
        ] = m.commands.as_slice()
        else {
            panic!("expected exactly one history request");
        };
        assert_eq!(*before, (from < 451).then_some(MessageId(from as i32 + 50)));
        let request = *request;
        m.commands.clear();
        m.ingest(
            scope(),
            Event::History {
                peer: PeerId(1),
                request,
                head: None,
                next: Some(MessageId(from as i32)),
                messages: rows[from - 1..from + 49].to_vec(),
            },
        );
    }

    fn render_history(ctx: &egui::Context, m: &mut Model, mut events: Vec<egui::Event>) {
        let mut settings = Settings {
            active: 3,
            ..Settings::default()
        };
        for _ in 0..3 {
            let mut frame = ctx.run_ui(
                egui::RawInput {
                    focused: true,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(1440., 800.),
                    )),
                    events: std::mem::take(&mut events),
                    ..Default::default()
                },
                |ui| {
                    let palette = settings.theme.palette(false);
                    chats::render(ui, m, &mut settings, palette, &mut Default::default());
                },
            );
            frame.textures_delta.clear();
            // The details of a person ask for the contact list on their own.
            m.commands
                .retain(|command| !matches!(command, Command::Contacts { .. }));
            m.capture_view();
        }
    }

    #[test]
    fn restored_panes_do_not_acknowledge_until_individually_used() {
        let mut m = Model::new(scope());
        m.stage_view(scope(), drafts(), view());
        m.ingest(scope(), Event::Auth(Auth::Authorized));
        m.commands.clear();
        dialog(&mut m, 1);
        assert!(m.secondary.is_none());
        m.capture_view();
        assert_eq!(m.resume.view.secondary.unwrap().peer, PeerId(2));
        dialog(&mut m, 2);
        assert_eq!(m.commands.len(), 2);
        assert!(
            m.commands
                .iter()
                .all(|c| matches!(c, Command::History { .. }))
        );
        m.commands.clear();

        let ctx = egui::Context::default();
        let mut settings = Settings {
            active: 3,
            ..Settings::default()
        };
        let mut wallpaper = Default::default();
        let mut time = 0.;
        let mut draw = |m: &mut Model, events| {
            time += 0.05;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    focused: true,
                    time: Some(time),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(1440., 800.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let palette = settings.theme.palette(false);
                    chats::render(ui, m, &mut settings, palette, &mut wallpaper);
                },
            );
            output.textures_delta.clear();
            output.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "Повторить отметку о прочтении" => {
                    Some(crate::text_layout_bounds(t).center())
                }
                _ => None,
            })
        };
        draw(&mut m, vec![]);
        for peer in [PeerId(1), PeerId(2)] {
            assert!(m.timelines[&peer].restore);
            fixture::populate(&mut m, peer, 100);
        }
        for _ in 0..4 {
            draw(&mut m, vec![]);
        }
        assert!(m.commands.is_empty());
        assert_eq!(m.timelines[&PeerId(1)].anchor.unwrap().0, MessageId(12));
        assert_eq!(m.timelines[&PeerId(2)].anchor.unwrap().0, MessageId(21));
        let pos = pos2(625., 350.);
        draw(&mut m, vec![egui::Event::PointerMoved(pos)]);
        assert!(m.commands.is_empty());
        draw(
            &mut m,
            vec![egui::Event::PointerButton {
                pos,
                pressed: true,
                button: egui::PointerButton::Primary,
                modifiers: Default::default(),
            }],
        );
        // A text press may become a drag, depending on platform font
        // geometry. Nothing may acknowledge the other pane, and an
        // undecided text press must be allowed to wait for its release.
        assert!(matches!(
            m.commands.as_slice(),
            [] | [Command::Read {
                peer: PeerId(1),
                ..
            }]
        ));
        assert!(m.timelines[&PeerId(2)].passive);
        draw(
            &mut m,
            vec![egui::Event::PointerButton {
                pos,
                pressed: false,
                button: egui::PointerButton::Primary,
                modifiers: Default::default(),
            }],
        );
        assert!(matches!(
            m.commands.as_slice(),
            [Command::Read {
                peer: PeerId(1),
                ..
            }]
        ));
        assert!(m.timelines[&PeerId(2)].passive);
        assert_eq!(m.dialog(PeerId(1)).unwrap().read_inbox_max_id, MessageId(0));
        let command = m.commands.pop().unwrap();
        m.ingest(
            m.scope,
            command
                .failure_scope()
                .failed(oblique_telegram::Failure::Denied),
        );
        for _ in 0..8 {
            draw(&mut m, vec![]);
        }
        assert!(m.commands.is_empty());
        assert!(m.read_failed(PeerId(1)));
        assert!(m.timelines[&PeerId(2)].passive);
        m.request_read(PeerId(2), MessageId(21), true);
        assert!(m.commands.is_empty());
        let click = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Default::default(),
        };
        let retry = draw(&mut m, vec![]).expect("retry control");
        draw(
            &mut m,
            vec![egui::Event::PointerMoved(retry), click(retry, true)],
        );
        draw(&mut m, vec![click(retry, false)]);
        for _ in 0..3 {
            draw(&mut m, vec![]);
        }
        assert!(matches!(
            m.commands.as_slice(),
            [Command::Read {
                peer: PeerId(1),
                request: 2,
                ..
            }]
        ));
        assert!(m.timelines[&PeerId(2)].passive);
    }
}
