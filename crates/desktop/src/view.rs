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
    pub fn drafts<'a>(&'a self, live: &'a Drafts) -> &'a Drafts {
        self.staged.as_ref().unwrap_or(live)
    }
}

impl Model {
    pub fn stage_view(&mut self, scope: Scope, drafts: Drafts, view: View) {
        if self.scope != scope || self.drafts_ready {
            return;
        }
        self.drafts_ready = true;
        self.resume.view = view;
        self.resume.staged = Some(drafts);
        self.restore_view();
    }

    pub fn suspend_view(&mut self) {
        if self.drafts_ready && self.auth == Auth::Authorized {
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
        let timeline = self.timelines.get_mut(&pane.peer).unwrap();
        timeline.passive = true;
        timeline.anchor = pane.anchor;
        timeline.restore = pane.anchor.is_some();
    }

    pub fn capture_view(&mut self) {
        if self.auth != Auth::Authorized || !self.drafts_ready || self.resume.staged.is_some() {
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
        let mut draw = |m: &mut Model, events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    focused: true,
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
        let retry = draw(&mut m, vec![click(pos, false)]).expect("retry control");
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
