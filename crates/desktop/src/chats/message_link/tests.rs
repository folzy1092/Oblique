//! The real menu in synthetic chats, with the answers of the worker played.
use super::*;
use crate::{chats, model::fixture, profile::Settings, streamer::SWITCHES};
use eframe::egui::{
    Context, Event as Input, Key, Modifiers, OutputCommand, PointerButton, Pos2, RawInput, Rect,
    accesskit::Role, vec2,
};
use oblique_telegram::{
    AccountId, Auth, Command, Event, GroupDetails, GroupRole, Limits, Message, Scope, TextKind,
};

const PERSON: PeerId = PeerId(1);
const GROUP: PeerId = PeerId(-2);
const SUPER: PeerId = PeerId(-1_000_000_000_003);
const CHANNEL: PeerId = PeerId(-1_000_000_000_004);
const ROW: MessageId = MessageId(2);
const MESSAGE: &str = "Копировать ссылку на сообщение";
const POST: &str = "Копировать ссылку на публикацию";
const PUBLIC: &str = "https://t.me/name/2";
const MEMBERS: &str = "https://t.me/c/4/2";
/// What the message says, and what streamer mode shows instead.
const ROWS: [&str; 2] = ["Строка", "Скрытое сообщение"];

fn group(kind: GroupKind, protected: bool) -> Option<Arc<GroupInfo>> {
    let details = GroupDetails {
        kind,
        members: Some(7),
        role: Some(GroupRole::Member),
        protected,
        admin: Box::new([]),
        personal: None,
        defaults: Some(Limits {
            actions: Box::new([oblique_telegram::GroupAction::SendMessages]),
            until_date: 0,
        }),
        community: false,
    };
    Some(Arc::new(GroupInfo::Active(details)))
}

struct Screen {
    ctx: Context,
    m: Model,
    s: Settings,
    time: f64,
    spots: Vec<(String, Rect)>,
    /// Everything that reached the clipboard since the last look.
    copied: Vec<String>,
}

impl Screen {
    fn new() -> Self {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 6, 0);
        let mut dialogs = std::mem::take(&mut m.dialogs);
        for (i, peer, kind) in [
            (1, GROUP, GroupKind::Group),
            (2, SUPER, GroupKind::Supergroup),
            (3, CHANNEL, GroupKind::Broadcast),
        ] {
            dialogs[i].peer = peer;
            dialogs[i].group = group(kind, false);
        }
        m.indices.clear();
        m.filtered.clear();
        m.ingest(
            m.scope,
            Event::Dialogs {
                archived: false,
                dialogs,
                more: false,
            },
        );
        for peer in [PERSON, GROUP, SUPER, CHANNEL] {
            m.open(peer);
            fixture::populate(&mut m, peer, 3);
            m.timelines.get_mut(&peer).unwrap().passive = true;
        }
        m.commands.clear();
        let mut x = Self {
            ctx: Context::default(),
            m,
            s: Settings::default(),
            time: 0.,
            spots: vec![],
            copied: vec![],
        };
        x.row().text = "Строка".into();
        x.settle();
        x
    }

    /// The message whose menu is used, in the chat on the left.
    fn row(&mut self) -> &mut Message {
        let t = self.m.timelines.get_mut(&self.m.primary.unwrap()).unwrap();
        t.rows.iter_mut().find(|row| row.id == ROW).unwrap()
    }

    fn draw(&mut self, mut events: Vec<Input>, modifiers: Modifiers) {
        self.ctx.enable_accesskit();
        self.time += 0.2;
        events.insert(0, Input::ModifiersChanged(modifiers));
        let input = RawInput {
            focused: true,
            time: Some(self.time),
            events,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1500., 760.))),
            ..Default::default()
        };
        let p = self.s.theme.palette(false);
        let mut out = self.ctx.run_ui(input, |ui| {
            p.apply(ui);
            chats::render(ui, &mut self.m, &mut self.s, p, &mut Default::default());
        });
        out.textures_delta.clear();
        let out = out.platform_output;
        self.copied
            .extend(out.commands.into_iter().filter_map(|c| match c {
                OutputCommand::CopyText(text) => Some(text),
                _ => None,
            }));
        self.spots = out.accesskit_update.unwrap().nodes.iter().fold(
            vec![],
            |mut spots: Vec<_>, (_, node)| {
                if let Some(b) = node.bounds() {
                    let name = node.label().or(node.value()).unwrap_or_default();
                    let min = Pos2::new(b.x0 as f32, b.y0 as f32);
                    let max = Pos2::new(b.x1 as f32, b.y1 as f32);
                    let button = node.role() == Role::Button;
                    if button || ROWS.iter().any(|text| name.contains(text)) {
                        spots.push((name.to_owned(), Rect::from_min_max(min, max)));
                    }
                }
                spots
            },
        );
    }

    fn settle(&mut self) {
        for _ in 0..3 {
            self.draw(vec![], Modifiers::NONE);
        }
    }

    fn click(&mut self, label: &str, button: PointerButton, modifiers: Modifiers) {
        let found = self.spots.iter().find(|(text, _)| text.contains(label));
        let pos = found.unwrap_or_else(|| panic!("no {label}: {:?}", self.spots));
        let pos = pos.1.center();
        self.draw(vec![Input::PointerMoved(pos)], modifiers);
        for pressed in [true, false] {
            let press = Input::PointerButton {
                pos,
                button,
                pressed,
                modifiers,
            };
            self.draw(vec![press], modifiers);
        }
    }

    fn menu(&mut self) -> Option<&'static str> {
        let shown = |row: &&&str| self.spots.iter().any(|(text, _)| text.contains(**row));
        let row = ROWS.iter().find(shown).unwrap();
        self.click(row, PointerButton::Secondary, Modifiers::NONE);
        self.settle();
        assert!(self.spots.iter().any(|(text, _)| text == "Ответить"));
        let shown = |label: &&str| self.spots.iter().any(|(text, _)| text == label);
        let found: Vec<_> = [MESSAGE, POST].into_iter().filter(shown).collect();
        assert!(found.len() < 2);
        found.first().copied()
    }

    /// Chooses the item and returns the request which left the window, if any.
    fn choose(&mut self, modifiers: Modifiers) -> Option<(u64, std::sync::Weak<()>)> {
        let label = self.menu().unwrap();
        self.click(label, PointerButton::Primary, modifiers);
        let peer = self.m.primary;
        let mut commands = std::mem::take(&mut self.m.commands);
        // The panel beside the chat asks for its details by itself.
        commands.retain(|c| !matches!(c, Command::Profile { .. }));
        match &commands[..] {
            [] => None,
            [
                Command::CopyMessageLink {
                    request,
                    peer: found,
                    id: ROW,
                    ticket,
                },
            ] if Some(*found) == peer => Some((*request, ticket.clone())),
            _ => panic!("not one request for the link"),
        }
    }

    fn press(&mut self) -> u64 {
        self.choose(Modifiers::NONE).unwrap().0
    }

    fn answer(&mut self, request: u64, link: &str) {
        let link = MessageLink::parse(link, self.m.primary.unwrap(), ROW).unwrap();
        let result = Ok(link);
        self.m
            .ingest(self.m.scope, Event::MessageLink { request, result });
    }

    fn copied(&mut self) -> Vec<String> {
        self.settle();
        std::mem::take(&mut self.copied)
    }
}

#[test]
fn every_message_of_a_channel_or_supergroup_offers_its_link() {
    let mut x = Screen::new();
    for (peer, expected) in [
        (PERSON, None),
        (GROUP, None),
        (SUPER, Some(MESSAGE)),
        (CHANNEL, Some(POST)),
    ] {
        x.m.open(peer);
        x.row().text = "Строка".into();
        for kind in [
            TextKind::Plain,
            TextKind::Acknowledged,
            TextKind::Poll,
            TextKind::Other,
        ] {
            x.row().text_kind = kind;
            x.settle();
            assert_eq!(x.menu(), expected, "{peer:?} {kind:?}");
            x.draw(vec![key(Key::Escape)], Modifiers::NONE);
        }
    }
    // The peer kind decides, before the details and whatever they say.
    for (info, expected) in [
        (None, MESSAGE),
        (Some(Arc::new(GroupInfo::Partial)), MESSAGE),
        (Some(Arc::new(GroupInfo::Left)), MESSAGE),
        (group(GroupKind::Forum, false), MESSAGE),
        (group(GroupKind::Gigagroup, true), MESSAGE),
        (group(GroupKind::Broadcast, true), POST),
    ] {
        let i = x.m.indices[&CHANNEL];
        x.m.dialogs[i].group = info;
        x.m.open(CHANNEL);
        x.settle();
        assert_eq!(x.menu(), Some(expected));
        x.draw(vec![key(Key::Escape)], Modifiers::NONE);
    }
}

fn key(key: Key) -> Input {
    Input::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn one_press_asks_once_and_copies_its_own_answer_once() {
    for (link, notice) in [
        (PUBLIC, "Публичная ссылка скопирована."),
        (MEMBERS, "откроется только у участников"),
    ] {
        let mut x = Screen::new();
        let request = x.press();
        assert!(x.copied().is_empty() && x.m.notice.is_none());
        x.answer(request + 1, PUBLIC);
        assert!(x.copied().is_empty());
        // The message may be loaded anew in the meantime. Its ID stays.
        let peer = Some(CHANNEL);
        x.m.ingest(x.m.scope, Event::HistoryReset { peer });
        x.m.commands.clear();
        x.answer(request, link);
        assert_eq!(x.copied(), [link]);
        assert!(x.m.notice.as_ref().unwrap().contains(notice) && !x.m.error);
        x.answer(request, link);
        assert!(x.copied().is_empty() && x.m.commands.is_empty());
    }
}

#[test]
fn ctrl_copies_the_form_for_members_at_once_without_a_request() {
    let ctrl = Modifiers {
        ctrl: true,
        ..Modifiers::COMMAND
    };
    let mut x = Screen::new();
    let earlier = x.press();
    assert!(x.choose(ctrl).is_none());
    assert_eq!(std::mem::take(&mut x.copied), [MEMBERS]);
    assert!(x.m.notice.as_ref().unwrap().contains("у участников"));
    // The answer to the press before it comes too late.
    x.answer(earlier, PUBLIC);
    assert!(x.copied().is_empty());
}

#[test]
fn the_latest_press_wins() {
    let mut x = Screen::new();
    let (first, ticket) = x.choose(Modifiers::NONE).unwrap();
    assert!(ticket.strong_count() == 1);
    let second = x.press();
    assert!(ticket.strong_count() == 0, "the first may still be sent");
    x.answer(first, MEMBERS);
    assert!(x.copied().is_empty());
    x.answer(second, PUBLIC);
    assert_eq!(x.copied(), [PUBLIC]);
}

#[test]
fn a_failure_copies_nothing_and_says_why() {
    use Failure::*;
    for (error, reason) in [
        (Timeout, "отвечает слишком медленно"),
        (Slow, "отвечает слишком медленно"),
        (Offline, "Проверьте сеть"),
        (Denied, "Telegram отклонил"),
        (FloodWait(17), "17 с"),
        (Unsupported, "не поддерживает"),
    ] {
        let mut x = Screen::new();
        let request = x.press();
        x.m.notice = Some(chats::forward::UNCERTAIN.into());
        let result = Err(error);
        x.m.ingest(x.m.scope, Event::MessageLink { request, result });
        let notice = x.m.notice.clone().unwrap();
        assert!(notice.starts_with("Ссылка не скопирована."), "{notice}");
        assert!(notice.contains(reason) && x.m.error, "{notice}");
        assert!(!notice.contains("Проверьте результат"), "{notice}");
        assert!(notice.contains(chats::forward::UNCERTAIN), "{notice}");
        x.answer(request, PUBLIC);
        assert!(x.copied().is_empty());
        // Good news keeps the advice as well.
        let request = x.press();
        x.answer(request, PUBLIC);
        assert_eq!(x.copied(), [PUBLIC]);
        assert!(x.m.notice.unwrap().contains(chats::forward::UNCERTAIN));
    }
}

#[test]
fn a_lost_connection_drops_the_link_and_still_says_why() {
    for ready in [false, true] {
        let mut x = Screen::new();
        let request = x.press();
        if ready {
            x.answer(request, PUBLIC);
        }
        x.m.ingest(x.m.scope, Event::Auth(Auth::Offline));
        let result = Err(Failure::Timeout);
        x.m.ingest(x.m.scope, Event::MessageLink { request, result });
        assert!(x.m.notice.as_ref().unwrap().contains("слишком медленно"));
    }
    // Back in the same chat on the next connection.
    let mut x = Screen::new();
    let request = x.press();
    let dialogs = x.m.dialogs.clone();
    x.answer(request, PUBLIC);
    x.m.ingest(x.m.scope, Event::Auth(Auth::Offline));
    x.m.ingest(x.m.scope, Event::Auth(Auth::Authorized));
    x.m.ingest(
        x.m.scope,
        Event::Dialogs {
            archived: false,
            dialogs,
            more: false,
        },
    );
    x.m.open(CHANNEL);
    assert_eq!(x.m.primary, Some(CHANNEL));
    assert!(x.copied().is_empty());
}

#[test]
fn leaving_the_chat_or_the_account_drops_the_answer() {
    type Leave = fn(&mut Model);
    let cases: [(Leave, bool); 6] = [
        (|m| m.open(SUPER), false),
        (|m| m.select_folder(true), false),
        (|m| m.primary = None, false),
        (|m| m.scope.generation += 1, false),
        // The chat stays in sight next to the new one, on either side.
        (|m| m.secondary = m.primary.replace(SUPER), true),
        (
            |m| {
                m.split_pick = true;
                m.open(SUPER);
            },
            true,
        ),
    ];
    for (i, (leave, stays)) in cases.into_iter().enumerate() {
        let mut x = Screen::new();
        let request = x.press();
        let scope = x.m.scope;
        let link = MessageLink::parse(PUBLIC, CHANNEL, ROW).unwrap();
        leave(&mut x.m);
        x.settle();
        let result = Ok(link);
        x.m.ingest(scope, Event::MessageLink { request, result });
        assert_eq!(x.copied().len(), usize::from(stays), "{i}");
    }
}

#[test]
fn streamer_mode_offers_no_link_and_drops_one_on_its_way() {
    let mode = |parts: &[&str]| {
        let bit = |key| SWITCHES.iter().find(|(k, _, _)| *k == key).unwrap().1;
        Streamer::from(parts.iter().fold(0, |bits, key| bits | bit(*key)))
    };
    let on = ["streamer_mode", "streamer_everywhere"];
    for (part, hidden) in [
        ("streamer_channels_name", true),
        ("streamer_channels_text", true),
        ("streamer_full", true),
        ("streamer_channels_avatar", false),
        ("streamer_groups_name", false),
    ] {
        let mut x = Screen::new();
        let streamer = mode(&[on[0], on[1], part]);
        let (request, ticket) = x.choose(Modifiers::NONE).unwrap();
        x.s.theme.streamer = streamer;
        x.settle();
        assert_eq!(ticket.strong_count() == 0, hidden, "{part}");
        x.answer(request, PUBLIC);
        assert_eq!(x.copied().is_empty(), hidden, "{part}");
        assert_eq!(x.menu(), (!hidden).then_some(POST), "{part}");
    }
}

#[test]
fn another_window_or_escape_takes_the_press_back() {
    let left = |focused, events: Vec<Input>| {
        let ctx = Context::default();
        let input = RawInput {
            focused,
            events,
            ..Default::default()
        };
        let mut found = None;
        ctx.run_ui(input, |ui| found = Some(ui.input(super::left)))
            .drop_without_applying_deltas();
        found.unwrap()
    };
    assert!(!left(true, vec![]));
    assert!(!left(true, vec![key(Key::Enter)]));
    assert!(left(false, vec![]));
    assert!(left(true, vec![key(Key::Escape)]));
    let away = [false, true].map(Input::WindowFocused);
    assert!(left(true, away.into()));
}
