// SPDX-License-Identifier: GPL-3.0-or-later
//! The whole chat page with a real pointer and keyboard. The menu is always
//! opened on the row of the chat, never by calling its functions.
use crate::{
    chat_keys,
    chats::{removal, render},
    model::{Model, fixture},
    profile::Settings,
};
use eframe::egui::{
    Context, Event as Input, Id, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2,
    accesskit, vec2,
};
use oblique_telegram::{
    AccountId, Auth, ChatRemoval, Command, Dialog, Event, Failure, GroupDetails, GroupInfo,
    GroupKind, GroupRole, MessageId, NotifyDefaults, PeerId, Scope,
};
use std::sync::Weak;

const PERSON: PeerId = PeerId(2);
const GROUP: PeerId = PeerId(-34);
const SUPERGROUP: PeerId = PeerId(-1_000_000_000_098);
const CHANNEL: PeerId = PeerId(-1_000_000_000_099);
const READ: &str = "Пометить прочитанным";
const UNREAD: &str = "Пометить непрочитанным";
const DELETE: &str = "Удалить чат…";
const LEAVE: &str = "Выйти из группы…";
const LEAVE_CHANNEL: &str = "Выйти из канала…";
const OWNER: &str = "Выйти нельзя: вы владелец";
const CANCEL: &str = "Отмена";
const ERASE: &str = "Удалить у себя";
const EXIT: &str = "Выйти";

fn active(kind: GroupKind, role: Option<GroupRole>) -> GroupInfo {
    GroupInfo::Active(GroupDetails {
        kind,
        members: None,
        role,
        protected: false,
        admin: Box::new([]),
        personal: None,
        defaults: None,
        community: false,
    })
}

fn member(kind: GroupKind) -> GroupInfo {
    active(kind, Some(GroupRole::Member))
}

fn dialog(peer: PeerId, title: &str, group: Option<GroupInfo>) -> Dialog {
    Dialog {
        group: group.map(Into::into),
        peer,
        title: title.into(),
        preview: String::new(),
        top_message: MessageId(70),
        read_inbox_max_id: MessageId(60),
        unread: 0,
        head: Default::default(),
        unread_mark: Some(false),
        pinned: false,
        mute: oblique_telegram::dialog_mute::DialogMute::Unknown,
        archived: false,
    }
}

struct Spot {
    label: String,
    area: Rect,
    enabled: bool,
}

struct Screen {
    ctx: Context,
    m: Model,
    settings: Settings,
    size: Vec2,
    time: f64,
    focused: bool,
    held: Vec<Key>,
    spots: Vec<Spot>,
    text: String,
}

impl Screen {
    fn new() -> Self {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 1, 5);
        let dialogs = vec![
            dialog(PERSON, "Елена", None),
            dialog(GROUP, "Поход", Some(member(GroupKind::Group))),
            dialog(SUPERGROUP, "Фотоклуб", Some(member(GroupKind::Supergroup))),
            dialog(CHANNEL, "Новости", Some(member(GroupKind::Broadcast))),
        ];
        let page = Event::Dialogs {
            archived: false,
            dialogs,
            more: false,
        };
        m.ingest(m.scope, page);
        own(&mut m, Some(PeerId(900)));
        m.commands.clear();
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut screen = Self {
            ctx,
            m,
            settings: Settings::default(),
            size: vec2(1000., 700.),
            time: 0.,
            focused: true,
            held: vec![],
            spots: vec![],
            text: String::new(),
        };
        screen.settle();
        screen
    }

    fn at(&mut self, time: f64, events: Vec<Input>) {
        self.time = time;
        let input = RawInput {
            focused: self.focused,
            time: Some(self.time),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            events,
            ..Default::default()
        };
        let p = self.settings.theme.palette(false);
        let mut out = self.ctx.run_ui(input, |ui| {
            let wallpaper = &mut Default::default();
            render(ui, &mut self.m, &mut self.settings, p, wallpaper);
            removal::show(ui.ctx(), &mut self.m, p);
        });
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        self.text = nodes
            .iter()
            .flat_map(|(_, node)| [node.label(), node.value(), node.placeholder()])
            .flatten()
            .collect::<Vec<_>>()
            .join("\n");
        self.spots = nodes
            .iter()
            .filter(|(_, node)| node.role() == accesskit::Role::Button)
            .filter_map(|(_, node)| {
                let b = node.bounds()?;
                Some(Spot {
                    label: node.label()?.to_owned(),
                    area: Rect::from_min_max(
                        Pos2::new(b.x0 as f32, b.y0 as f32),
                        Pos2::new(b.x1 as f32, b.y1 as f32),
                    ),
                    enabled: !node.is_disabled(),
                })
            })
            .collect();
    }

    fn draw(&mut self, events: Vec<Input>) {
        self.at(self.time + 0.02, events);
    }

    fn settle(&mut self) {
        for _ in 0..4 {
            self.draw(vec![]);
        }
    }

    /// Long enough for the question to accept an answer.
    fn wait(&mut self) {
        self.at(self.time + 0.6, vec![]);
        self.settle();
    }

    fn button(&mut self, pos: Pos2, button: PointerButton, pressed: bool) {
        self.draw(vec![
            Input::PointerMoved(pos),
            Input::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
    }

    fn click(&mut self, pos: Pos2, button: PointerButton) {
        self.button(pos, button, true);
        self.button(pos, button, false);
    }

    fn key(&mut self, key: Key, pressed: bool, repeat: bool) {
        self.held.retain(|held| *held != key);
        if pressed {
            self.held.push(key);
        }
        self.draw(vec![Input::Key {
            key,
            physical_key: None,
            pressed,
            repeat,
            modifiers: Modifiers::NONE,
        }]);
    }

    fn tap(&mut self, key: Key) {
        self.key(key, true, false);
        self.key(key, false, false);
    }

    fn spot(&self, label: &str) -> Option<&Spot> {
        self.spots.iter().find(|spot| spot.label == label)
    }

    fn area(&self, label: &str) -> Rect {
        let labels: Vec<_> = self.spots.iter().map(|spot| &spot.label).collect();
        let spot = self.spot(label);
        spot.unwrap_or_else(|| panic!("{label}: {labels:?}")).area
    }

    fn enabled(&self, label: &str) -> Option<bool> {
        self.spot(label).map(|spot| spot.enabled)
    }

    fn choose(&mut self, label: &str) {
        let pos = self.area(label).center();
        self.click(pos, PointerButton::Primary);
        self.settle();
    }

    fn open(&mut self, peer: PeerId) {
        // Far enough from the last click not to be its second half.
        self.wait();
        let row = chat_keys::row_id(self.m.scope, peer);
        let row = self.ctx.read_response(row).unwrap().rect;
        self.click(row.center(), PointerButton::Secondary);
        self.settle();
        assert!(self.spot("В архив").is_some());
    }

    /// Opens the question and waits until it accepts an answer.
    fn ask(&mut self, peer: PeerId, item: &str) {
        self.open(peer);
        self.choose(item);
        assert!(self.asking() && self.m.commands.is_empty());
        self.wait();
    }

    fn focus(&self) -> Option<Rect> {
        let id = self.ctx.memory(|memory| memory.focused())?;
        Some(self.ctx.read_response(id)?.rect)
    }

    fn asking(&self) -> bool {
        self.spot(CANCEL).is_some()
    }

    fn row(&mut self, peer: PeerId) -> &mut Dialog {
        &mut self.m.dialogs[self.m.indices[&peer]]
    }

    fn tell(&mut self, event: Event) {
        self.m.ingest(self.m.scope, event);
        self.settle();
    }

    fn sent(&mut self) -> Sent {
        let commands = std::mem::take(&mut self.m.commands);
        let [
            Command::RemoveChat {
                request,
                peer,
                removal,
                ref ticket,
            },
        ] = commands[..]
        else {
            panic!("expected the removal of one chat")
        };
        Sent {
            request,
            peer,
            removal,
            ticket: ticket.clone(),
        }
    }

    fn answer(&mut self, sent: &Sent, result: Result<bool, Failure>) {
        self.tell(Event::ChatRemoved {
            request: sent.request,
            peer: sent.peer,
            result,
        });
    }

    fn notice(&self) -> &str {
        self.m.notice.as_deref().unwrap_or_default()
    }
}

#[derive(Clone)]
struct Sent {
    request: u64,
    peer: PeerId,
    removal: ChatRemoval,
    ticket: Weak<()>,
}

fn own(m: &mut Model, owner: Option<PeerId>) {
    let defaults = NotifyDefaults {
        owner,
        ..Default::default()
    };
    m.ingest(m.scope, Event::NotifyDefaults(defaults));
}

mod items;
mod question;
#[cfg(feature = "lab")]
mod waits;
