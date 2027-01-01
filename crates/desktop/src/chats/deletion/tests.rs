// SPDX-License-Identifier: GPL-3.0-or-later
//! The whole chat page with a real pointer and keyboard. The question is always
//! opened in the menu of a message, never by calling its functions.
use super::*;
use crate::{
    chats::{question, render},
    model::fixture,
    profile::Settings,
};
use eframe::egui::{
    self, Event as Input, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2, accesskit,
    vec2,
};
use oblique_telegram::{AccountId, Auth, Dialog, Event, GroupDetails, NotifyDefaults};
use std::sync::Weak;

mod long_frame;
mod renewed;

const PERSON: PeerId = PeerId(2);
const GROUP: PeerId = PeerId(-34);
const SUPERGROUP: PeerId = PeerId(-1_000_000_000_098);
const CHANNEL: PeerId = PeerId(-1_000_000_000_099);
const TITLE: &str = "Удалить сообщение?";
const ITEM: &str = "Удалить…";
const CANCEL: &str = "Отмена";
const DELETE: &str = "Удалить";
const ALSO: &str = "Также удалить у собеседника";
const ALL: &str = "Удалить у всех участников";
const FINAL: &str = "Отменить удаление нельзя.";
/// The person has written the second and the third one.
const OWN: MessageId = MessageId(3);
const FOREIGN: MessageId = MessageId(5);

fn details(kind: GroupKind, role: GroupRole, admin: &[GroupAction]) -> GroupInfo {
    GroupInfo::Active(GroupDetails {
        kind,
        members: None,
        role: Some(role),
        protected: false,
        admin: admin.into(),
        personal: None,
        defaults: None,
        community: false,
    })
}

fn member(kind: GroupKind) -> GroupInfo {
    details(kind, GroupRole::Member, &[])
}

fn dialog(peer: PeerId, title: &str, group: Option<GroupInfo>) -> Dialog {
    Dialog {
        group: group.map(Into::into),
        peer,
        title: title.into(),
        preview: String::new(),
        top_message: MessageId(6),
        read_inbox_max_id: MessageId(6),
        unread: 0,
        head: Default::default(),
        unread_mark: Some(false),
        pinned: false,
        mute: oblique_telegram::dialog_mute::DialogMute::Unknown,
        archived: false,
    }
}

fn offer(reach: Reach) -> DeletionOffer {
    DeletionOffer {
        total: 1,
        album: false,
        reach,
    }
}

fn both(others: u16) -> Reach {
    Reach::Choice { others, bot: false }
}

const GONE_NOW: Outcome = Outcome {
    gone: 1,
    left: 0,
    others_unknown: false,
};

struct Spot {
    label: String,
    role: accesskit::Role,
    area: Rect,
    enabled: bool,
    on: bool,
}

struct Screen {
    ctx: Context,
    m: Model,
    settings: Settings,
    size: Vec2,
    time: f64,
    focused: bool,
    spots: Vec<Spot>,
    /// Everything which is painted or told to a screen reader.
    text: String,
}

impl Screen {
    fn new(peer: PeerId) -> Self {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 1, 0);
        let owner = details(GroupKind::Broadcast, GroupRole::Owner, &[]);
        let dialogs = vec![
            dialog(PERSON, "Елена", None),
            dialog(GROUP, "Поход", Some(member(GroupKind::Group))),
            dialog(SUPERGROUP, "Фотоклуб", Some(member(GroupKind::Supergroup))),
            dialog(CHANNEL, "Новости", Some(owner)),
        ];
        let page = Event::Dialogs {
            archived: false,
            dialogs,
            more: false,
        };
        m.ingest(m.scope, page);
        let defaults = NotifyDefaults {
            owner: Some(PeerId(900)),
            ..Default::default()
        };
        m.ingest(m.scope, Event::NotifyDefaults(defaults));
        m.open(peer);
        fixture::populate(&mut m, peer, 6);
        let t = m.timelines.get_mut(&peer).unwrap();
        t.end = true;
        t.passive = true;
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
            p.apply(ui);
            let wallpaper = &mut Default::default();
            render(ui, &mut self.m, &mut self.settings, p, wallpaper);
            show(ui.ctx(), &mut self.m, p);
        });
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        let told = nodes.iter().flat_map(|(_, node)| {
            let texts = [node.label(), node.value(), node.description()];
            texts.into_iter().flatten().map(str::to_owned)
        });
        let painted = out.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
            _ => None,
        });
        self.text = told.chain(painted).collect::<Vec<_>>().join("\n");
        let spot = |(_, node): &(_, accesskit::Node)| {
            let b = node.bounds()?;
            Some(Spot {
                // egui names a label by its value.
                label: node.label().or(node.value())?.to_owned(),
                role: node.role(),
                area: Rect::from_min_max(
                    Pos2::new(b.x0 as f32, b.y0 as f32),
                    Pos2::new(b.x1 as f32, b.y1 as f32),
                ),
                enabled: !node.is_disabled(),
                on: node.toggled() == Some(accesskit::Toggled::True),
            })
        };
        self.spots = nodes.iter().filter_map(spot).collect();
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
        use accesskit::Role::{Button, CheckBox};
        let mut spots = self.spots.iter();
        spots.find(|spot| matches!(spot.role, Button | CheckBox) && spot.label == label)
    }

    fn area(&self, label: &str) -> Rect {
        let spot = self.spot(label);
        spot.unwrap_or_else(|| panic!("{label}: {}", self.text))
            .area
    }

    fn enabled(&self, label: &str) -> Option<bool> {
        self.spot(label).map(|spot| spot.enabled)
    }

    fn choose(&mut self, label: &str) {
        let pos = self.area(label).center();
        self.click(pos, PointerButton::Primary);
        self.settle();
    }

    /// The place of a message in the chat.
    fn bubble(&self, id: MessageId) -> Rect {
        let peer = self.m.primary.unwrap();
        let text = &row(&self.m, peer, id).unwrap().text;
        let mut spots = self.spots.iter();
        // An own one also says whether it has been read.
        let own = |s: &&Spot| {
            s.role == accesskit::Role::Label && s.label.lines().any(|line| line.starts_with(text))
        };
        spots.find(own).expect(text).area
    }

    fn menu(&mut self, id: MessageId) {
        // Far enough from the last click not to be its second half.
        self.wait();
        let pos = self.bubble(id).center();
        self.click(pos, PointerButton::Secondary);
        self.settle();
        assert!(self.spot("Ответить").is_some(), "{}", self.text);
    }

    /// The question while Telegram has not said anything yet.
    fn ask(&mut self, id: MessageId) -> u64 {
        self.menu(id);
        self.choose(ITEM);
        self.checking(id)
    }

    fn checking(&mut self, id: MessageId) -> u64 {
        let commands = std::mem::take(&mut self.m.commands);
        let Some(Command::CheckDeletion {
            request,
            peer,
            ids,
            ticket,
        }) = commands.last()
        else {
            panic!("expected the check of one message")
        };
        let (request, peer) = (*request, *peer);
        assert!(Some(peer) == self.m.primary && **ids == [id]);
        assert_eq!(ticket.strong_count(), 1);
        assert!(self.text.contains(TITLE) && self.spot(DELETE).is_none());
        request
    }

    fn offer(&mut self, request: u64, result: Result<DeletionOffer, Failure>) {
        let peer = self.m.primary.unwrap();
        self.tell(Event::DeletionOffer {
            request,
            peer,
            result,
        });
    }

    /// The question about this message, ready for an answer.
    fn question(&mut self, id: MessageId, reach: Reach) -> u64 {
        let request = self.ask(id);
        self.offer(request, Ok(offer(reach)));
        self.wait();
        assert!(self.asking() && self.enabled(DELETE) == Some(true));
        request
    }

    fn focus(&self) -> Option<Pos2> {
        let id = self.ctx.memory(|memory| memory.focused())?;
        Some(self.ctx.read_response(id)?.rect.center())
    }

    fn asking(&self) -> bool {
        self.spot(CANCEL).is_some()
    }

    fn sent(&mut self) -> (u64, bool, Weak<()>) {
        let commands = std::mem::take(&mut self.m.commands);
        let [
            Command::DeleteMessages {
                request,
                peer,
                others,
                ref ticket,
            },
        ] = commands[..]
        else {
            panic!("expected one deletion")
        };
        assert_eq!(Some(peer), self.m.primary);
        (request, others, ticket.clone())
    }

    /// The person has confirmed it, and the request is on its way.
    fn delete(&mut self, id: MessageId, reach: Reach) -> u64 {
        let request = self.question(id, reach);
        self.choose(DELETE);
        assert_eq!(self.sent().0, request);
        request
    }

    fn tell(&mut self, event: Event) {
        self.m.ingest(self.m.scope, event);
        self.settle();
    }

    fn gone(&mut self, id: MessageId) {
        let peer = self.m.primary;
        let ids = vec![id];
        self.tell(Event::Deleted { peer, ids });
    }

    fn answer(&mut self, request: u64, result: Result<Outcome, Failure>) {
        let peer = self.m.primary.unwrap();
        self.tell(Event::MessagesDeleted {
            request,
            peer,
            result,
        });
    }

    fn has(&self, id: MessageId) -> bool {
        row(&self.m, self.m.primary.unwrap(), id).is_some()
    }

    fn change(&mut self, id: MessageId, act: impl FnOnce(&mut Message)) {
        let mut row = row(&self.m, self.m.primary.unwrap(), id).unwrap().clone();
        act(&mut row);
        self.tell(Event::Message(row));
    }

    fn group(&mut self, info: GroupInfo) {
        let peer = self.m.primary.unwrap();
        self.tell(Event::Groups(vec![(peer, info.into())]));
    }

    fn notice(&self) -> &str {
        self.m.notice.as_deref().unwrap_or_default()
    }
}

#[test]
fn the_item_stands_at_every_message_which_can_be_deleted() {
    use GroupAction::{DeleteMessages, PostMessages};
    use GroupKind::{Broadcast, Community, Gigagroup, Group, Supergroup};
    use GroupRole::{Admin, Member, Owner};
    // Whether it stands at a foreign message, an own one, and an own service line.
    let (all, own, none) = ([true; 3], [false, true, false], [false; 3]);
    for (peer, info, expected) in [
        (PERSON, None, all),
        (GROUP, None, all),
        (GROUP, Some(details(Group, Member, &[])), all),
        (GROUP, Some(GroupInfo::Left), all),
        (GROUP, Some(GroupInfo::Unavailable), none),
        (SUPERGROUP, None, none),
        (SUPERGROUP, Some(GroupInfo::Left), none),
        (SUPERGROUP, Some(details(Supergroup, Member, &[])), own),
        (SUPERGROUP, Some(details(Supergroup, Admin, &[])), own),
        (SUPERGROUP, Some(details(Gigagroup, Member, &[])), own),
        (
            SUPERGROUP,
            Some(details(Supergroup, Admin, &[DeleteMessages])),
            all,
        ),
        (SUPERGROUP, Some(details(Supergroup, Owner, &[])), all),
        (SUPERGROUP, Some(details(Community, Owner, &[])), none),
        (CHANNEL, Some(details(Broadcast, Member, &[])), none),
        (
            CHANNEL,
            Some(details(Broadcast, Admin, &[PostMessages])),
            own,
        ),
        (
            CHANNEL,
            Some(details(Broadcast, Admin, &[DeleteMessages])),
            all,
        ),
        (CHANNEL, Some(details(Broadcast, Owner, &[])), all),
    ] {
        let mut m = Screen::new(peer).m;
        let index = m.indices[&peer];
        m.dialogs[index].group = info.map(Into::into);
        let rights = Rights::of(&m, peer);
        let foreign = row(&m, peer, FOREIGN).unwrap().clone();
        let mine = row(&m, peer, OWN).unwrap().clone();
        let mut service = mine.clone();
        service.extra.kind = Kind::Service("Вы изменили фото".into());
        let stands = [&foreign, &mine, &service].map(|row| rights.cover(row));
        assert_eq!(stands, expected, "{}", peer.0);
        // Neither the first line of a chat nor a message without a number.
        for id in [1, 0, -5] {
            let mut row = mine.clone();
            row.id = MessageId(id);
            assert!(!rights.cover(&row));
        }
    }
}

#[test]
fn every_kind_of_a_message_can_be_chosen_in_the_menu() {
    use oblique_telegram::TextKind::*;
    for kind in [Plain, Formatted, Acknowledged, Other] {
        for id in [OWN, FOREIGN] {
            let mut x = Screen::new(PERSON);
            x.change(id, |row| {
                row.text_kind = kind;
                row.extra.protected = true;
                if kind == Other {
                    row.extra.kind = Kind::Voice { seconds: 12 };
                }
            });
            x.ask(id);
            let line = if kind == Other {
                "Голосовое сообщение 0:12, "
            } else {
                ""
            };
            let shown = format!("{line}{}", row(&x.m, PERSON, id).unwrap().text);
            assert!(x.text.lines().any(|line| line == shown), "{}", x.text);
        }
    }
    let mut x = Screen::new(CHANNEL);
    x.group(member(GroupKind::Broadcast));
    x.menu(OWN);
    assert!(x.spot(ITEM).is_none());
}

/// The same reasons as beside every other action which needs Telegram.
#[test]
fn the_item_waits_for_the_connection_and_the_message() {
    let mut x = Screen::new(PERSON);
    x.tell(Event::Repairing);
    x.menu(OWN);
    assert_eq!(x.enabled(ITEM), Some(false));
    ask(&mut x.m, PERSON, OWN);
    assert!(x.m.deletion.is_none() && x.m.commands.is_empty());
    x.tap(Key::Escape);
    // The connection is back, but it has not told the messages yet.
    x.tell(Event::Auth(Auth::Authorized));
    x.m.commands.clear();
    x.menu(OWN);
    assert_eq!(x.enabled(ITEM), Some(false));
    ask(&mut x.m, PERSON, OWN);
    assert!(x.m.deletion.is_none() && x.m.commands.is_empty());
}

#[test]
fn the_question_says_who_loses_the_message() {
    let bot = Reach::Choice {
        others: 0,
        bot: true,
    };
    let private = "Исчезнет из вашей истории на всех устройствах. У собеседника останется.";
    let group = "Исчезнет только у вас. У остальных участников останется.";
    // The bot has written this one itself.
    let mut x = Screen::new(PERSON);
    x.question(FOREIGN, bot);
    let only = |line| line == "Исчезнет только из вашей истории.";
    assert!(x.text.lines().any(only) && !x.text.contains("Бот"));
    for (peer, reach, label, text) in [
        (
            PERSON,
            both(1),
            Some(ALSO),
            "Исчезнет у вас и у собеседника.",
        ),
        (PERSON, both(0), None, private),
        (
            PERSON,
            bot,
            None,
            "Исчезнет из вашей истории. Бот его уже получил.",
        ),
        (
            PERSON,
            Reach::Saved,
            None,
            "Исчезнет из «Избранного» на всех устройствах. Другой копии может не быть.",
        ),
        (
            GROUP,
            both(1),
            Some(ALL),
            "Исчезнет у вас и у остальных участников.",
        ),
        (GROUP, both(0), None, group),
        (
            SUPERGROUP,
            Reach::Everyone,
            None,
            "Исчезнет у всех участников чата.",
        ),
        (
            CHANNEL,
            Reach::Everyone,
            None,
            "Исчезнет у всех подписчиков канала.",
        ),
    ] {
        for album in [false, true] {
            let mut x = Screen::new(peer);
            let request = x.ask(OWN);
            assert!(x.text.contains("Проверяем, у кого его можно удалить…"));
            let mut offer = offer(reach);
            offer.album = album;
            x.offer(request, Ok(offer));
            let has = |x: &Screen, line: &str| x.text.lines().any(|l| l == line);
            assert!(has(&x, text) && has(&x, FINAL), "{}", x.text);
            assert_eq!(has(&x, "Остальные сообщения альбома останутся."), album);
            let boxes = [ALSO, ALL].map(|label| x.spot(label).map(|spot| spot.on));
            let expected = [ALSO, ALL].map(|l| (label == Some(l)).then_some(true));
            assert_eq!(boxes, expected);
            // The other text comes with the other choice.
            if let Some(label) = label {
                x.choose(label);
                assert_eq!(x.spot(label).map(|spot| spot.on), Some(false));
                let off = if peer == PERSON { private } else { group };
                assert!(has(&x, off) && !has(&x, text), "{}", x.text);
            }
        }
    }
}

#[test]
fn the_box_decides_what_is_sent() {
    for (peer, label) in [(PERSON, ALSO), (GROUP, ALL)] {
        for (clicks, expected) in [(0, true), (1, false), (2, true)] {
            let mut x = Screen::new(peer);
            let request = x.question(OWN, both(1));
            for _ in 0..clicks {
                x.choose(label);
                x.wait();
            }
            x.choose(DELETE);
            let (sent, others, ticket) = x.sent();
            assert_eq!((sent, others), (request, expected));
            assert_eq!(ticket.strong_count(), 1);
            assert!(!x.asking() && x.text.contains("Ждём ответа Telegram."));
        }
    }
    // Without a choice nothing is asked for the others.
    for (peer, reach) in [
        (PERSON, both(0)),
        (PERSON, Reach::Saved),
        (CHANNEL, Reach::Everyone),
    ] {
        let mut x = Screen::new(peer);
        x.question(OWN, reach);
        x.choose(DELETE);
        assert!(!x.sent().1);
    }
}

#[test]
fn what_nobody_can_delete_here_is_only_explained() {
    for (result, text) in [
        (Ok(Reach::Refused), REFUSED.to_owned()),
        (Ok(Reach::Unpaid), UNPAID.to_owned()),
        (Err(Failure::Changed), network(Failure::Changed)),
        (
            Err(Failure::Denied),
            "Сообщение не удалено. Telegram отклонил действие.".into(),
        ),
        (
            Err(Failure::Timeout),
            format!("{NOT_DELETED} {}", network(Failure::Slow)),
        ),
    ] {
        let mut x = Screen::new(CHANNEL);
        let request = x.ask(OWN);
        x.offer(request, result.map(offer));
        assert!(x.m.deletion.is_none() && !x.asking() && x.has(OWN));
        assert_eq!((x.notice(), x.m.error), (text.as_str(), true));
        // The next question starts without it.
        x.ask(OWN);
        assert_eq!(x.notice(), "");
    }
}

#[test]
fn a_double_click_never_reaches_the_answer() {
    // Learn where the dangerous button is going to appear.
    let mut x = Screen::new(PERSON);
    x.question(OWN, both(1));
    let danger = x.area(DELETE).center();

    let mut x = Screen::new(PERSON);
    let request = x.ask(OWN);
    x.wait();
    // The answer comes under the pointer which was pressed for something else.
    x.button(danger, PointerButton::Primary, true);
    x.offer(request, Ok(offer(both(1))));
    assert_eq!(x.enabled(DELETE), Some(false));
    x.button(danger, PointerButton::Primary, false);
    for _ in 0..3 {
        x.click(danger, PointerButton::Primary);
    }
    assert!(x.asking() && x.m.commands.is_empty());
    x.wait();
    x.choose(DELETE);
    x.sent();

    // The first of the two came too early, so the second one means nothing.
    let mut x = Screen::new(PERSON);
    let request = x.ask(OWN);
    x.offer(request, Ok(offer(both(1))));
    x.at(x.time + 0.35, vec![]);
    x.click(danger, PointerButton::Primary);
    assert_eq!(x.enabled(DELETE), Some(false));
    x.at(x.time + 0.12, vec![]);
    x.draw(vec![]);
    assert_eq!(x.enabled(DELETE), Some(true));
    x.click(danger, PointerButton::Primary);
    assert!(x.asking() && x.m.commands.is_empty());

    // The second click of the one in the menu can also land outside.
    let mut x = Screen::new(PERSON);
    x.ask(OWN);
    let outside = Pos2::new(5., 690.);
    x.click(outside, PointerButton::Primary);
    x.settle();
    assert!(x.asking());
    x.wait();
    x.click(outside, PointerButton::Primary);
    x.settle();
    assert!(!x.asking() && x.m.deletion.is_none());
}

#[test]
fn only_a_fresh_key_on_the_right_button_answers() {
    // The first focus is on the harmless one.
    let mut x = Screen::new(PERSON);
    x.question(OWN, both(1));
    x.tap(Key::Enter);
    assert!(!x.asking() && x.m.deletion.is_none() && x.m.commands.is_empty());

    for key in [Key::Enter, Key::Space] {
        let mut x = Screen::new(PERSON);
        x.menu(OWN);
        let mut steps = 0;
        while x.focus() != Some(x.area(ITEM).center()) {
            x.tap(Key::Tab);
            steps += 1;
            assert!(steps < 60, "never reached");
        }
        // Held since the menu, long after the question has come.
        x.key(key, true, false);
        x.settle();
        let request = x.checking(OWN);
        for _ in 0..40 {
            x.key(key, true, true);
        }
        x.offer(request, Ok(offer(both(1))));
        for _ in 0..40 {
            x.key(key, true, true);
        }
        x.tap(Key::Tab);
        for _ in 0..40 {
            x.key(key, true, true);
        }
        assert!(x.asking() && x.m.commands.is_empty());
        assert_eq!(x.enabled(DELETE), Some(false));
        x.key(key, false, false);
        x.wait();
        let mut steps = 0;
        while x.focus() != Some(x.area(DELETE).center()) {
            x.tap(Key::Tab);
            steps += 1;
            assert!(steps < 6, "never reached");
        }
        x.tap(key);
        x.settle();
        assert_eq!(x.sent().0, request);
    }

    // The keyboard also reaches the box, and Escape says no.
    let mut x = Screen::new(PERSON);
    x.question(OWN, both(1));
    x.tap(Key::Tab);
    x.tap(Key::Tab);
    assert_eq!(x.focus(), Some(x.area(ALSO).center()));
    x.key(Key::Space, true, false);
    assert_eq!(x.spot(ALSO).map(|spot| spot.on), Some(false));
    // It is still down when the focus moves on.
    x.tap(Key::Tab);
    x.tap(Key::Tab);
    assert_eq!(x.focus(), Some(x.area(DELETE).center()));
    for _ in 0..40 {
        x.key(Key::Space, true, true);
    }
    x.key(Key::Space, false, false);
    assert!(x.asking() && x.m.commands.is_empty());
    x.tap(Key::Escape);
    assert!(x.m.deletion.is_none() && x.m.commands.is_empty() && x.m.notice.is_none());
}

#[test]
fn a_message_stays_until_telegram_has_deleted_it() {
    let mut x = Screen::new(PERSON);
    let request = x.delete(OWN, both(1));
    assert!(x.has(OWN) && x.m.notice.is_none());
    // Another question would take the ticket of this one.
    ask(&mut x.m, PERSON, FOREIGN);
    assert!(x.m.commands.is_empty());
    // Closing the message neither stops the request nor hides the result.
    x.choose("Закрыть");
    assert!(x.m.deletion.as_ref().is_some_and(|d| d.busy()));
    x.menu(FOREIGN);
    assert_eq!(x.enabled(ITEM), Some(false));
    x.tap(Key::Escape);
    x.gone(OWN);
    assert!(!x.has(OWN) && x.m.deletion.is_some());
    x.answer(request, Ok(GONE_NOW));
    assert!(x.m.deletion.is_none() && x.m.notice.is_none());
    x.menu(FOREIGN);
    assert_eq!(x.enabled(ITEM), Some(true));
}

#[test]
fn a_result_is_told_as_far_as_it_is_known() {
    use Failure::*;
    let failed = |error| format!("{NOT_DELETED} {}", network(error));
    let unknown = || UNKNOWN.to_owned();
    let left = Outcome {
        gone: 0,
        left: 1,
        others_unknown: true,
    };
    let copy = Outcome {
        others_unknown: true,
        ..GONE_NOW
    };
    for (result, text) in [
        (
            Ok(left),
            "Сообщение не удалено. Оно осталось в чате.".into(),
        ),
        (Ok(copy), COPY_LEFT.into()),
        (
            Err(Stale),
            "Сообщение не удалено. Запрос отменён до отправки.".into(),
        ),
        (Err(Changed), CHANGED.into()),
        (Err(Denied), failed(Denied)),
        (Err(FloodWait(30)), failed(FloodWait(30))),
        (Err(Busy), failed(Busy)),
        (Err(Stopped), failed(Stopped)),
        (Err(UnknownPeer), failed(UnknownPeer)),
        (Err(Input), failed(Input)),
        (Err(Unsupported), failed(Unsupported)),
        (Err(Unconfirmed), unknown()),
        (Err(Timeout), unknown()),
        (Err(Offline), unknown()),
        (Err(Proxy), unknown()),
        (Err(Protocol), unknown()),
        (Err(Server), unknown()),
        (Err(Identity), unknown()),
    ] {
        let mut x = Screen::new(PERSON);
        let request = x.delete(OWN, both(1));
        x.answer(request, result);
        assert_eq!((x.notice(), x.m.error), (text.as_str(), true));
        // Nothing is ever claimed about everybody, nor sent again.
        assert!(!text.contains("у всех") && x.has(OWN));
        x.wait();
        assert!(x.m.deletion.is_none() && x.m.commands.is_empty());
    }
}

#[test]
fn the_word_about_a_copy_goes_with_the_next_deletion() {
    let mut x = Screen::new(PERSON);
    let request = x.delete(OWN, both(1));
    x.gone(OWN);
    let copy = Outcome {
        others_unknown: true,
        ..GONE_NOW
    };
    x.answer(request, Ok(copy));
    // A question alone does not answer it.
    let next = MessageId(2);
    x.question(next, both(1));
    assert_eq!(x.notice(), COPY_LEFT);
    x.choose(DELETE);
    let request = x.sent().0;
    assert_eq!(x.notice(), "");
    x.gone(next);
    x.answer(request, Ok(GONE_NOW));
    assert_eq!(x.notice(), "");
}

#[test]
fn a_doubt_stays_until_the_chat_shows_the_result() {
    let mut x = Screen::new(PERSON);
    let request = x.delete(OWN, both(1));
    x.answer(request, Err(Failure::Unconfirmed));
    x.tell(Event::Failed(Failure::Denied));
    assert!(x.notice().ends_with(UNKNOWN));
    // Another message says nothing about this one.
    x.gone(MessageId(4));
    assert!(x.notice().ends_with(UNKNOWN));
    x.gone(OWN);
    assert!(!x.notice().contains(UNKNOWN) && x.m.deletion_doubts.is_empty());

    // The worker has the chat loaded again before it says so.
    let mut x = Screen::new(PERSON);
    let request = x.delete(OWN, both(1));
    let rows: Vec<_> = x.m.timelines[&PERSON].rows.iter().cloned().collect();
    x.tell(Event::HistoryReset { peer: Some(PERSON) });
    x.answer(request, Err(Failure::Unconfirmed));
    assert!(x.notice().ends_with(UNKNOWN));
    let page = |x: &mut Screen, rows: Vec<Message>| {
        fixture::history(&mut x.m, PERSON, None, rows);
        x.settle();
    };
    let mut without = rows.clone();
    without.retain(|row| row.id != OWN);
    page(&mut x, without);
    assert!(!x.notice().contains(UNKNOWN));

    // As long as it still stands there, nobody knows.
    let mut x = Screen::new(PERSON);
    let request = x.delete(OWN, both(1));
    x.tell(Event::HistoryReset { peer: Some(PERSON) });
    x.answer(request, Err(Failure::Unconfirmed));
    page(&mut x, rows);
    assert!(x.has(OWN) && x.notice().ends_with(UNKNOWN));
    // The next confirmed attempt gets an answer of its own.
    let request = x.delete(OWN, both(1));
    assert!(!x.notice().contains(UNKNOWN));
    x.gone(OWN);
    x.answer(request, Ok(GONE_NOW));
    assert!(!x.notice().contains(UNKNOWN));
}

#[test]
fn two_doubts_go_one_after_the_other_and_a_forgotten_one_stays() {
    let lose = |x: &mut Screen, id| {
        let request = x.delete(id, both(1));
        x.answer(request, Err(Failure::Timeout));
        assert_eq!(x.notice().matches(UNKNOWN).count(), 1);
    };
    let mut x = Screen::new(PERSON);
    lose(&mut x, OWN);
    lose(&mut x, FOREIGN);
    x.gone(OWN);
    assert_eq!(x.notice(), UNKNOWN);
    x.gone(FOREIGN);
    assert_eq!(x.notice(), "");

    // The person has closed the first one.
    let mut x = Screen::new(PERSON);
    lose(&mut x, OWN);
    x.m.notice = None;
    lose(&mut x, FOREIGN);
    x.gone(FOREIGN);
    assert_eq!(x.notice(), "");

    // After a lock nobody knows which message it was.
    let mut x = Screen::new(PERSON);
    x.m.recall_advice(UNKNOWN.into());
    lose(&mut x, OWN);
    x.gone(OWN);
    assert_eq!(x.notice(), UNKNOWN);
}

type Act = fn(&mut Screen);

/// What closes a question, and whether it says that the message has gone.
const CHANGES: [(&str, bool, Act); 11] = [
    ("text", false, |x| x.change(OWN, |row| row.text.push('!'))),
    ("edited", false, |x| x.change(OWN, |row| row.edited = true)),
    ("kind", false, |x| {
        x.change(OWN, |row| row.extra.kind = Kind::Photo)
    }),
    ("deleted", true, |x| x.gone(OWN)),
    ("chat", false, |x| x.m.open(PERSON)),
    ("group", false, |x| x.group(GroupInfo::Unavailable)),
    ("rights", false, |x| x.group(member(GroupKind::Broadcast))),
    ("reset", false, |x| {
        x.tell(Event::HistoryReset { peer: None });
        x.m.notice = None;
    }),
    ("window", false, |x| x.focused = false),
    ("page", false, |x| question::close(&mut x.m)),
    ("lock", false, |x| question::withdraw(&mut x.m)),
];

#[test]
fn whatever_changes_below_an_open_question_closes_it() {
    for (name, gone, act) in CHANGES {
        for checked in [false, true] {
            let mut x = Screen::new(CHANNEL);
            let ticket = if checked {
                x.question(OWN, Reach::Everyone);
                Weak::new()
            } else {
                x.menu(OWN);
                x.choose(ITEM);
                match &x.m.commands[..] {
                    [Command::CheckDeletion { ticket, .. }] => ticket.clone(),
                    _ => panic!("expected the check of one message"),
                }
            };
            act(&mut x);
            x.settle();
            assert!(x.m.deletion.is_none() && !x.asking(), "{name}");
            // During the check nobody has seen yet what has changed.
            let changed = !checked && ["text", "edited", "kind"].contains(&name);
            let why = match name {
                _ if gone => GONE,
                _ if changed => &network(Failure::Changed),
                _ => "",
            };
            assert_eq!(x.notice(), why, "{name}");
            // The worker sees that nobody waits for it any more.
            assert_eq!(ticket.strong_count(), 0, "{name}");
            // It does not come back with the window either.
            x.focused = true;
            x.wait();
            assert!(!x.asking(), "{name}");
        }
    }
}

/// The words and the kind can stay the same, and it was marked as edited before.
#[cfg(feature = "lab")]
#[test]
fn another_picture_or_file_closes_the_question() {
    let picture = |id| {
        let picture = oblique_telegram::Picture::lab_with_files(id, (800, 600), &[], false, &[]);
        Some(picture)
    };
    // Each of them is a revision of its own, as after a reaction.
    let file = |size| Some(oblique_telegram::Document::lab_png(PERSON, OWN, size));
    type Edit = Box<dyn Fn(&mut Message)>;
    let acts: [(&str, Edit, bool); 6] = [
        ("same", Box::new(|_| ()), true),
        (
            "revision",
            Box::new(move |row| row.document = file(1000)),
            true,
        ),
        (
            "no picture",
            Box::new(|row| row.extra.picture = None),
            false,
        ),
        (
            "picture",
            Box::new(move |row| row.extra.picture = picture(6)),
            false,
        ),
        ("no file", Box::new(|row| row.document = None), false),
        (
            "file",
            Box::new(move |row| row.document = file(2000)),
            false,
        ),
    ];
    for (name, act, stays) in acts {
        let mut x = Screen::new(PERSON);
        x.change(OWN, |row| {
            row.edited = true;
            row.extra.picture = picture(5);
            row.document = file(1000);
        });
        ask(&mut x.m, PERSON, OWN);
        x.settle();
        let request = x.checking(OWN);
        x.change(OWN, &act);
        assert_eq!(x.m.deletion.is_some(), stays, "{name}");
        // The question has not even come yet.
        let why = network(Failure::Changed);
        assert_eq!(x.notice(), if stays { "" } else { &why }, "{name}");
        if stays {
            x.offer(request, Ok(offer(both(1))));
            x.wait();
            x.change(OWN, &act);
            assert_eq!(x.enabled(DELETE), Some(true), "{name}");
        }
    }
}

/// In an ordinary group the item stays, but the message would stay for others.
#[test]
fn a_lost_right_to_delete_the_messages_of_others_closes_the_question() {
    use GroupAction::{DeleteMessages, PinMessages};
    let info = |role, admin: &[GroupAction]| details(GroupKind::Group, role, admin);
    let admin = || info(GroupRole::Admin, &[DeleteMessages]);
    let owner = || info(GroupRole::Owner, &[]);
    for (name, before, after, stays) in [
        ("member", admin(), member(GroupKind::Group), false),
        (
            "less",
            admin(),
            info(GroupRole::Admin, &[PinMessages]),
            false,
        ),
        ("left", admin(), GroupInfo::Left, false),
        ("owner", owner(), member(GroupKind::Group), false),
        ("still", owner(), admin(), true),
        ("more", member(GroupKind::Group), admin(), true),
    ] {
        let mut x = Screen::new(GROUP);
        x.group(before);
        x.question(FOREIGN, both(1));
        x.group(after);
        assert_eq!(x.asking(), stays, "{name}");
        assert!(x.m.commands.is_empty(), "{name}");
    }
}

/// A minimised window draws nothing, but the check must not go on.
#[test]
fn an_event_closes_the_question_without_a_frame() {
    let mut x = Screen::new(PERSON);
    x.ask(OWN);
    let gone = Event::Deleted {
        peer: Some(PERSON),
        ids: vec![OWN],
    };
    x.m.ingest(x.m.scope, gone);
    assert!(x.m.deletion.is_none() && x.notice() == GONE);
}

#[test]
fn a_confirmed_deletion_waits_for_its_answer_whatever_changes() {
    for (name, _, act) in CHANGES {
        let mut x = Screen::new(CHANNEL);
        let request = x.delete(OWN, Reach::Everyone);
        act(&mut x);
        x.settle();
        assert!(x.m.deletion.as_ref().is_some_and(|d| d.busy()), "{name}");
        x.m.notice = None;
        let answer = Event::MessagesDeleted {
            request,
            peer: CHANNEL,
            result: Err(Failure::Denied),
        };
        x.tell(answer);
        assert!(x.m.deletion.is_none(), "{name}");
        assert!(x.notice().starts_with(NOT_DELETED), "{name}");
    }
}

/// The change and the click reach the window in the same frame.
#[test]
fn a_change_right_before_the_click_wins() {
    let mut x = Screen::new(PERSON);
    x.question(OWN, both(1));
    let danger = x.area(DELETE).center();
    x.button(danger, PointerButton::Primary, true);
    let mut row = row(&x.m, PERSON, OWN).unwrap().clone();
    row.text = "Другой текст".into();
    x.m.timelines.get_mut(&PERSON).unwrap().rows[2] = row;
    x.button(danger, PointerButton::Primary, false);
    x.settle();
    assert!(x.m.commands.is_empty() && x.m.deletion.is_none());
}

#[test]
fn a_break_leaves_a_doubt_only_about_what_was_sent() {
    let events: [fn() -> Event; 2] = [|| Event::Repairing, || Event::Auth(Auth::Offline)];
    for event in events {
        // Nothing was deleted while Telegram only answered a question.
        for checked in [false, true] {
            let mut x = Screen::new(PERSON);
            if checked {
                x.question(OWN, both(1));
            } else {
                x.ask(OWN);
            }
            x.tell(event());
            assert!(x.m.deletion.is_none() && !x.notice().contains("удал"));
        }
        // This one never left the window.
        let mut x = Screen::new(PERSON);
        x.question(OWN, both(1));
        x.choose(DELETE);
        assert_eq!(x.m.commands.len(), 1);
        x.tell(event());
        assert!(x.m.deletion.is_none() && !x.notice().contains("удал"));
        assert!(x.m.commands.is_empty());

        let mut x = Screen::new(PERSON);
        x.question(OWN, both(1));
        x.choose(DELETE);
        let (request, _, ticket) = x.sent();
        x.tell(event());
        assert_eq!(ticket.strong_count(), 0);
        assert!(x.m.error && x.notice().ends_with(UNKNOWN));
        // What the worker reports next must not hide it.
        x.tell(Event::MessagesDeleted {
            request,
            peer: PERSON,
            result: Err(Failure::Denied),
        });
        x.tell(Event::Failed(Failure::Offline));
        x.tell(Event::Auth(Auth::Authorized));
        assert!(x.notice().ends_with(UNKNOWN));
    }
}

/// The numbers of the messages stay valid, and only an answer ends the waiting.
#[test]
fn a_reset_drops_a_queued_check_but_never_a_queued_deletion() {
    for all in [false, true] {
        let reset = || Event::HistoryReset {
            peer: (!all).then_some(PERSON),
        };
        let kept = |x: &Screen| {
            let ours = |c: &&Command| {
                matches!(
                    c,
                    Command::CheckDeletion { .. } | Command::DeleteMessages { .. }
                )
            };
            x.m.commands.iter().filter(ours).count()
        };
        let mut x = Screen::new(PERSON);
        x.menu(OWN);
        x.choose(ITEM);
        assert_eq!(kept(&x), 1);
        x.tell(reset());
        assert!(kept(&x) == 0 && x.m.deletion.is_none());

        let mut x = Screen::new(PERSON);
        let request = x.question(OWN, both(1));
        x.choose(DELETE);
        x.tell(reset());
        assert!(kept(&x) == 1 && x.text.contains("Ждём ответа Telegram."));
        x.answer(request, Ok(GONE_NOW));
        assert!(x.m.deletion.is_none() && !x.text.contains("Ждём ответа Telegram."));
    }
}

/// Streamer mode hides the chat or the text. Then nobody can tell what goes.
#[test]
fn a_hidden_message_is_neither_shown_nor_confirmed() {
    use crate::streamer::{EVERYWHERE, MODE};
    let hide = |x: &mut Screen, on| {
        for bit in [MODE, EVERYWHERE] {
            x.settings.theme.streamer.set(bit, on);
        }
        x.settle();
    };
    let secret = |x: &Screen| {
        let secrets = ["Елена", "тайна", "Голосовое сообщение 0:12"];
        secrets.iter().any(|secret| x.text.contains(secret))
    };
    let mut x = Screen::new(PERSON);
    x.change(OWN, |row| {
        row.text = "тайна".into();
        row.extra.kind = Kind::Voice { seconds: 12 };
    });
    x.question(OWN, both(1));
    assert!(secret(&x) && !x.text.contains(HIDDEN));
    hide(&mut x, true);
    assert!(!secret(&x), "{}", x.text);
    assert!(x.text.contains(HIDDEN) && x.spot(DELETE).is_none());
    // Neither does the keyboard find another button.
    for _ in 0..4 {
        x.tap(Key::Tab);
    }
    x.tap(Key::Enter);
    assert!(x.m.commands.is_empty());
    if !x.asking() {
        hide(&mut x, false);
        x.question(OWN, both(1));
    }
    hide(&mut x, false);
    x.choose(DELETE);
    x.sent();
    // The mode may be switched on while the answer is on its way.
    hide(&mut x, true);
    assert!(!secret(&x) && x.text.contains("Ждём ответа Telegram."));
}

#[test]
fn an_answer_to_something_else_changes_nothing() {
    let mut x = Screen::new(PERSON);
    let request = x.ask(OWN);
    let wrong = |x: &mut Screen, request, peer| {
        for result in [Ok(offer(both(1))), Err(Failure::Denied)] {
            x.tell(Event::DeletionOffer {
                request,
                peer,
                result,
            });
        }
        for result in [Ok(GONE_NOW), Err(Failure::Denied)] {
            x.tell(Event::MessagesDeleted {
                request,
                peer,
                result,
            });
        }
        assert!(x.m.deletion.is_some() && x.m.notice.is_none());
    };
    wrong(&mut x, request - 1, PERSON);
    wrong(&mut x, request, GROUP);
    assert!(x.spot(DELETE).is_none());
    x.offer(request, Ok(offer(both(1))));
    x.wait();
    x.choose(DELETE);
    x.sent();
    wrong(&mut x, request - 1, PERSON);
    wrong(&mut x, request, GROUP);
    assert!(x.text.contains("Ждём ответа Telegram."));
    x.answer(request, Ok(GONE_NOW));
    assert!(x.m.deletion.is_none());
}

/// The chat list, the counter and a chosen reply learn it from the same event
/// as after a deletion on another device.
#[test]
fn an_unread_message_and_a_chosen_reply_go_with_the_message_once() {
    let mut x = Screen::new(PERSON);
    let index = x.m.indices[&PERSON];
    let last = MessageId(6);
    let before = row(&x.m, PERSON, FOREIGN).unwrap().text.clone();
    let d = &mut x.m.dialogs[index];
    (d.unread, d.read_inbox_max_id, d.top_message) = (2, MessageId(4), last);
    let head = row(&x.m, PERSON, last).unwrap().clone();
    let d = &mut x.m.dialogs[index];
    (d.preview, d.head) = (head.preview(), head.head());
    x.m.replies.insert(PERSON, last);
    let request = x.delete(last, both(1));
    assert_eq!(x.m.dialogs[index].unread, 2);
    for _ in 0..2 {
        x.gone(last);
        x.answer(request, Ok(GONE_NOW));
        let d = &x.m.dialogs[index];
        assert_eq!((d.unread, d.preview.as_str()), (1, before.as_str()));
        assert!(!x.m.replies.contains_key(&PERSON) && x.m.notice.is_none());
    }
}

/// The rows above the deleted one keep their place on the screen, and the end
/// of the chat stays the end.
#[test]
fn the_view_does_not_jump() {
    let chat = || {
        let mut x = Screen::new(PERSON);
        fixture::populate(&mut x.m, PERSON, 60);
        for row in &mut x.m.timelines.get_mut(&PERSON).unwrap().rows {
            row.text = format!("Сообщение номер {}.", row.id.0);
        }
        x.m.commands.clear();
        x.settle();
        x
    };
    let visible = |x: &Screen| -> Vec<MessageId> {
        let rows = &x.m.timelines[&PERSON].rows;
        let shown = |row: &&Message| {
            let mut spots = x.spots.iter();
            spots.any(|s| s.label.contains(&row.text) && s.area.top() > 60.)
        };
        rows.iter().filter(shown).map(|row| row.id).collect()
    };
    let delete = |x: &mut Screen, id| {
        let request = x.delete(id, both(1));
        x.gone(id);
        x.answer(request, Ok(GONE_NOW));
        x.wait();
    };
    // At the end of the chat.
    let mut x = chat();
    let bottom = x.bubble(MessageId(60)).bottom();
    delete(&mut x, MessageId(60));
    assert!((x.bubble(MessageId(59)).bottom() - bottom).abs() < 1.);

    // Somewhere above it.
    let mut x = chat();
    let over = x.bubble(MessageId(55)).center();
    let wheel = Input::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0., 700.),
        modifiers: Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
    };
    x.draw(vec![Input::PointerMoved(over), wheel]);
    for _ in 0..40 {
        x.draw(vec![]);
    }
    let shown = visible(&x);
    let (first, middle) = (shown[0], shown[shown.len() / 2]);
    assert!(middle.0 < 55);
    let top = x.bubble(first).top();
    delete(&mut x, middle);
    assert!((x.bubble(first).top() - top).abs() < 1.);
    // The next one takes the place of the first.
    delete(&mut x, first);
    let next = visible(&x)[0];
    assert!(next.0 > first.0 && next.0 <= first.0 + 2);
    assert!((x.bubble(next).top() - top).abs() < 60.);
}

#[test]
fn a_small_window_shows_the_whole_question() {
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(420., 480.));
    for peer in [PERSON, GROUP, CHANNEL] {
        let mut x = Screen::new(peer);
        x.size = screen.size();
        let index = x.m.indices[&peer];
        x.m.dialogs[index].title = "Ш".repeat(200);
        x.change(OWN, |row| {
            row.text = format!("{}{}", "Щ\n".repeat(90), "Щ".repeat(500));
        });
        ask(&mut x.m, peer, OWN);
        x.settle();
        let request = x.m.next_edit_request() - 1;
        let whole = |x: &Screen, labels: &[&str]| {
            for label in labels {
                assert!(screen.contains_rect(x.area(label)), "{label}");
            }
        };
        whole(&x, &[CANCEL]);
        let reach = if peer == CHANNEL {
            Reach::Everyone
        } else {
            both(1)
        };
        let album = DeletionOffer {
            album: true,
            ..offer(reach)
        };
        x.offer(request, Ok(album));
        x.wait();
        match peer {
            PERSON => whole(&x, &[ALSO, CANCEL, DELETE]),
            GROUP => whole(&x, &[ALL, CANCEL, DELETE]),
            _ => whole(&x, &[CANCEL, DELETE]),
        }
        let mut lines = x.spots.iter().filter(|spot| spot.label == FINAL);
        assert!(lines.all(|spot| screen.contains_rect(spot.area)));
        x.choose(DELETE);
        whole(&x, &["Закрыть"]);
    }
}
