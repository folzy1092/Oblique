//! The menu of one row of the chat list, opened and used with a pointer.
use super::*;
use crate::{
    chat_keys,
    chats::list,
    model::{Model, fixture},
    profile::Settings,
};
use eframe::egui::{
    Context, Event as Input, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2, accesskit,
    vec2,
};
use oblique_telegram::{
    AccountId, Command, Event, Failure, GroupDetails, GroupInfo, GroupKind, PeerId, Scope,
    dialog_mute::{DialogMute, MuteSetting, UnixTime},
};

const PEER: PeerId = PeerId(2);
/// Which private chat is Saved Messages.
fn own(m: &mut Model, owner: Option<PeerId>) {
    let defaults = oblique_telegram::NotifyDefaults {
        owner,
        ..Default::default()
    };
    m.ingest(m.scope, Event::NotifyDefaults(defaults));
}

struct Screen {
    ctx: Context,
    m: Model,
    size: Vec2,
    time: f64,
    spots: Vec<(String, Rect)>,
}

impl Screen {
    fn new(mute: DialogMute) -> Self {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 3, 0);
        own(&mut m, Some(PeerId(900)));
        m.ingest(m.scope, Event::DialogMute { peer: PEER, mute });
        m.commands.clear();
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut screen = Self {
            ctx,
            m,
            size: vec2(700., 600.),
            time: 0.,
            spots: vec![],
        };
        screen.settle();
        screen
    }

    fn draw(&mut self, events: Vec<Input>) {
        self.time += 0.1;
        let input = RawInput {
            focused: true,
            time: Some(self.time),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            events,
            ..Default::default()
        };
        let s = Settings::default();
        let p = s.theme.palette(false);
        let mut out = self
            .ctx
            .run_ui(input, |ui| list(ui, &mut self.m, &s, p, None));
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        self.spots = nodes
            .iter()
            .filter(|(_, node)| node.role() == accesskit::Role::Button)
            .filter_map(|(_, node)| {
                let b = node.bounds()?;
                let area = Rect::from_min_max(
                    Pos2::new(b.x0 as f32, b.y0 as f32),
                    Pos2::new(b.x1 as f32, b.y1 as f32),
                );
                Some((node.label()?.to_owned(), area))
            })
            .collect();
    }

    fn settle(&mut self) {
        for _ in 0..4 {
            self.draw(vec![]);
        }
    }

    fn click(&mut self, pos: Pos2, button: PointerButton) {
        self.draw(vec![Input::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.draw(vec![Input::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }
        self.settle();
    }

    fn spot(&self, label: &str) -> Option<Rect> {
        let found = self.spots.iter().find(|(text, _)| text.starts_with(label));
        found.map(|(_, area)| *area)
    }

    fn open(&mut self) {
        self.open_at(PEER, 0.5);
    }

    /// Right-clicks a row at a part of its width.
    fn open_at(&mut self, peer: PeerId, part: f32) {
        let row = chat_keys::row_id(self.m.scope, peer);
        let row = self.ctx.read_response(row).unwrap().rect;
        let pos = Pos2::new(row.left() + row.width() * part, row.center().y);
        self.click(pos, PointerButton::Secondary);
        assert!(self.spot("В архив").is_some(), "{:?}", self.spots);
    }

    fn key(&mut self, key: Key) {
        for pressed in [true, false] {
            self.draw(vec![Input::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]);
        }
        self.settle();
    }

    fn mute(&mut self, mute: DialogMute) {
        let scope = self.m.scope;
        self.m.ingest(scope, Event::DialogMute { peer: PEER, mute });
    }

    fn choose(&mut self, label: &str) {
        let area = self.spot(label);
        let area = area.unwrap_or_else(|| panic!("{label}: {:?}", self.spots));
        self.click(area.center(), PointerButton::Primary);
    }

    fn offers(&self) -> [bool; 2] {
        [ON, OFF].map(|label| self.spot(label).is_some())
    }

    fn sent(&mut self) -> MuteChange {
        let commands = std::mem::take(&mut self.m.commands);
        let [
            Command::Mute {
                peer: PEER, change, ..
            },
        ] = commands[..]
        else {
            panic!(
                "expected one change, not {}: {:?}",
                commands.len(),
                self.spots
            )
        };
        change
    }
}

fn active(kind: GroupKind) -> GroupInfo {
    GroupInfo::Active(GroupDetails {
        kind,
        members: None,
        role: None,
        protected: false,
        admin: Box::new([]),
        personal: None,
        defaults: None,
        community: false,
    })
}

fn explicit(setting: MuteSetting) -> DialogMute {
    DialogMute::Explicit(setting)
}

#[test]
fn an_audible_chat_is_muted_for_the_chosen_period_and_a_muted_one_is_turned_on() {
    for (label, change) in [
        ("Навсегда", MuteChange::Forever),
        ("На 8 часов", MuteChange::For(28_800)),
        ("На 1 день", MuteChange::For(86_400)),
    ] {
        let mut x = Screen::new(explicit(MuteSetting::Audible));
        x.open();
        assert_eq!(x.offers(), [false, true]);
        x.choose(OFF);
        x.choose(label);
        assert_eq!(x.sent(), change);
        // The whole menu is gone, and nothing opened behind it.
        assert!(x.spot("В архив").is_none() && x.spot(label).is_none());
        assert_eq!(x.m.primary, Some(PeerId(1)));
    }
    let mut x = Screen::new(explicit(MuteSetting::Forever));
    x.open();
    assert_eq!(x.offers(), [true, false]);
    x.choose(ON);
    assert_eq!(x.sent(), MuteChange::Off);
    assert!(x.spot("В архив").is_none());
}

#[test]
fn every_period_can_be_reached_in_the_smallest_window() {
    let mut x = Screen::new(explicit(MuteSetting::Audible));
    x.size = vec2(420., 260.);
    x.settle();
    x.open();
    x.choose(OFF);
    let screen = Rect::from_min_size(Pos2::ZERO, x.size);
    let first = x.spot("Навсегда").expect("the list of periods");
    assert!(screen.contains_rect(first), "{first:?}");
    x.draw(vec![Input::PointerMoved(first.center())]);
    for _ in 0..12 {
        x.draw(vec![Input::MouseWheel {
            unit: eframe::egui::MouseWheelUnit::Point,
            delta: vec2(0., -120.),
            phase: eframe::egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
            source: eframe::egui::MouseWheelSource::Unknown,
        }]);
    }
    x.settle();
    let last = x.spot("На 3 месяца").expect("the last period");
    assert!(screen.contains_rect(last), "{last:?}");
    x.choose("На 3 месяца");
    assert_eq!(x.sent(), MuteChange::For(8_035_200));
}

/// The list opens under a resting pointer. It must never cover the item which
/// opened it, or a click meant for the item would choose a period.
#[test]
fn a_click_on_the_item_itself_never_chooses_a_period() {
    for size in [
        vec2(420., 480.),
        vec2(420., 520.),
        vec2(480., 600.),
        vec2(700., 480.),
    ] {
        for (peer, part) in [(1, 0.1), (1, 0.9), (2, 0.5), (3, 0.3), (3, 0.9)] {
            let mut x = Screen::new(explicit(MuteSetting::Audible));
            for d in &mut x.m.dialogs {
                d.mute = explicit(MuteSetting::Audible);
            }
            x.size = size;
            x.settle();
            x.open_at(PeerId(peer), part);
            let item = x.spot(OFF).unwrap();
            for across in [0.2, 0.8, 0.95] {
                let pos = Pos2::new(item.left() + item.width() * across, item.center().y);
                x.draw(vec![Input::PointerMoved(pos)]);
                x.settle();
                x.click(pos, PointerButton::Primary);
                assert!(x.m.commands.is_empty(), "{size:?} {peer} {part} {across}");
            }
        }
    }
}

#[test]
fn the_keyboard_scrolls_to_the_period_it_reaches() {
    let mut x = Screen::new(explicit(MuteSetting::Audible));
    x.size = vec2(420., 260.);
    x.settle();
    x.open();
    x.choose(OFF);
    let screen = Rect::from_min_size(Pos2::ZERO, x.size);
    let last = "На 3 месяца";
    assert!(!x.spot(last).is_some_and(|area| screen.contains_rect(area)));
    for _ in 0..40 {
        x.key(Key::Tab);
        let focus = x.ctx.memory(|memory| memory.focused());
        let area = focus.and_then(|id| x.ctx.read_response(id)).map(|r| r.rect);
        if let Some(area) = area.filter(|area| x.spot(last) == Some(*area)) {
            assert!(screen.contains_rect(area), "{area:?}");
            x.key(Key::Enter);
            assert_eq!(x.sent(), MuteChange::For(8_035_200));
            assert!(x.spot("В архив").is_none());
            return;
        }
    }
    panic!("the last period was never reached: {:?}", x.spots);
}

#[test]
fn nothing_is_offered_until_the_answer_and_a_failure_offers_it_again() {
    let scope = Screen::new(DialogMute::Unknown).m.scope;
    let muted = Ok(explicit(MuteSetting::Forever));
    for (result, offers, noticed) in [
        (muted, [true, false], false),
        (Err(Failure::Denied), [false, true], true),
        (Err(Failure::Busy), [false, true], true),
        (Err(Failure::Unconfirmed), [true, true], true),
    ] {
        let mut x = Screen::new(explicit(MuteSetting::Audible));
        x.open();
        x.choose(OFF);
        x.choose("Навсегда");
        let request = x.m.muting[&PEER];
        x.sent();
        // Another device or an earlier connection does not end the waiting.
        x.mute(explicit(MuteSetting::Audible));
        let answer = |request, result| Event::Muted {
            request,
            peer: PEER,
            result,
        };
        x.m.ingest(scope, answer(request - 1, muted));
        x.m.ingest(scope, answer(request - 1, Err(Failure::Unconfirmed)));
        assert!(x.m.notice.is_none());
        x.open();
        assert_eq!(x.offers(), [false; 2]);
        assert!(x.spot("Меняем уведомления…").is_some());
        x.key(Key::Escape);
        x.m.ingest(scope, answer(request, result));
        assert_eq!((x.m.notice.is_some(), x.m.error), (noticed, noticed));
        x.settle();
        x.open();
        assert_eq!(x.offers(), offers);
        assert!(x.spot("Меняем уведомления…").is_none());
    }
    // An answer which never comes, because the connection is gone.
    let mut x = Screen::new(explicit(MuteSetting::Audible));
    x.m.muting.insert(PEER, 1);
    x.m.ingest(scope, Event::Auth(oblique_telegram::Auth::Offline));
    assert!(x.m.muting.is_empty());
}

/// Another device may change the chat while its menu is open.
#[test]
fn an_open_menu_never_turns_an_action_into_its_opposite() {
    let mut x = Screen::new(explicit(MuteSetting::Forever));
    x.open();
    x.mute(explicit(MuteSetting::Audible));
    x.settle();
    assert_eq!(x.offers(), [true, false]);
    x.choose(ON);
    assert_eq!(x.sent(), MuteChange::Off);
    x.m.muting.clear();
    x.open();
    assert_eq!(x.offers(), [false, true]);
}

/// The chat turns out to be a forum, Saved Messages or gone while its menu is
/// open. The items stay in their places, but do nothing.
#[test]
fn an_open_menu_loses_its_actions_together_with_the_chat() {
    for case in 0..3 {
        for submenu in [false, true] {
            let mut x = Screen::new(explicit(MuteSetting::Audible));
            x.open();
            let item = x.spot(OFF).unwrap();
            let next = x.spot("Открыть рядом").unwrap();
            if submenu {
                x.choose(OFF);
            }
            let period = x.spot("Навсегда");
            assert_eq!(period.is_some(), submenu);
            let index = x.m.indices[&PEER];
            match case {
                0 => x.m.dialogs[index].group = Some(active(GroupKind::Forum).into()),
                1 => x.m.dialogs[index].group = Some(GroupInfo::Left.into()),
                _ => own(&mut x.m, Some(PEER)),
            }
            x.settle();
            assert_eq!(x.spot("Открыть рядом"), Some(next));
            for area in [Some(item), period].into_iter().flatten() {
                x.click(area.center(), PointerButton::Primary);
            }
            assert!(x.m.muting.is_empty());
            let muted = |command: &Command| matches!(command, Command::Mute { .. });
            assert!(!x.m.commands.iter().any(muted));
        }
    }
}

/// The deadline is a date of the server, which this computer may not share.
#[test]
fn a_wrong_clock_neither_hides_a_mute_nor_stretches_it() {
    let now = || {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        now.unwrap().as_secs() as i64
    };
    for ahead in [-1200, 0, 7200] {
        let until = UnixTime::new(now() + ahead + 900).unwrap();
        let mut x = Screen::new(explicit(MuteSetting::Until(until)));
        let date = (now() + ahead) as i32;
        x.m.clock.set(date, std::time::Instant::now());
        x.settle();
        x.open();
        assert_eq!(x.offers(), [true, false], "{ahead}");
        let shown = x.spots.iter().find(|(text, _)| text.starts_with(ON));
        assert!(shown.unwrap().0.ends_with("15 мин"), "{shown:?}");
    }
}

#[test]
fn an_unknown_state_offers_both_and_chats_without_the_setting_offer_none() {
    let mut x = Screen::new(DialogMute::Unknown);
    x.open();
    assert_eq!(x.offers(), [true, true]);

    // A chat which follows its category, once the category is known.
    let mut x = Screen::new(DialogMute::Inherit);
    x.m.ingest(
        x.m.scope,
        Event::NotifyDefaults(oblique_telegram::NotifyDefaults {
            users: Some(MuteSetting::Forever),
            owner: Some(PeerId(900)),
            ..Default::default()
        }),
    );
    x.open();
    assert_eq!(x.offers(), [true, false]);

    // Saved Messages, and any private chat which could still be them.
    for owner in [Some(PEER), None] {
        let mut x = Screen::new(explicit(MuteSetting::Audible));
        own(&mut x.m, owner);
        x.open();
        assert_eq!(x.offers(), [false; 2]);
    }

    let kinds = [
        (active(GroupKind::Forum), [false; 2]),
        (active(GroupKind::Community), [false; 2]),
        (active(GroupKind::Group), [false, true]),
        (active(GroupKind::Supergroup), [false, true]),
        (active(GroupKind::Broadcast), [false, true]),
        // It may be a forum, or no notifications come from it any more.
        (GroupInfo::Partial, [false; 2]),
        (GroupInfo::Left, [false; 2]),
        (GroupInfo::Migrated, [false; 2]),
        (GroupInfo::Inactive, [false; 2]),
        (GroupInfo::Unavailable, [false; 2]),
    ];
    for (group, expected) in kinds {
        let mut x = Screen::new(explicit(MuteSetting::Audible));
        let index = x.m.dialogs.iter().position(|d| d.peer == PEER).unwrap();
        x.m.dialogs[index].group = Some(group.into());
        x.open();
        assert_eq!(x.offers(), expected);
    }
}

/// The settings of the account are a separate matter: the change itself reads
/// the chat's own ones.
#[test]
fn a_private_chat_can_be_muted_when_the_common_settings_were_refused() {
    let mut x = Screen::new(explicit(MuteSetting::Audible));
    own(&mut x.m, None);
    x.m.ingest(x.m.scope, Event::NotifyDefaultsFailed(Failure::Server));
    x.open();
    assert_eq!(x.offers(), [false; 2]);
    for (owner, expected) in [(PeerId(900), [false, true]), (PEER, [false; 2])] {
        let mut x = Screen::new(explicit(MuteSetting::Audible));
        own(&mut x.m, None);
        x.m.ingest(x.m.scope, Event::Owner(owner));
        x.m.ingest(x.m.scope, Event::NotifyDefaultsFailed(Failure::Server));
        x.open();
        assert_eq!(x.offers(), expected);
    }
}

#[test]
fn the_time_left_is_shown_beside_a_temporary_mute() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let until = UnixTime::new(now + 3 * 3600).unwrap();
    let mut x = Screen::new(explicit(MuteSetting::Until(until)));
    x.open();
    let shown = x.spots.iter().find(|(text, _)| text.starts_with(ON));
    assert!(shown.unwrap().0.ends_with("3 ч"), "{shown:?}");

    let day = 86_400;
    for (seconds, expected) in [
        (-5, None),
        (60, None),
        (61, Some("1 мин")),
        (59 * 60, Some("59 мин")),
        (59 * 60 + 1, Some("1 ч")),
        (23 * 3600, Some("23 ч")),
        (23 * 3600 + 1, Some("1 дн.")),
        (6 * day, Some("6 дн.")),
        (6 * day + 1, Some("1 нед.")),
        (21 * day, Some("3 нед.")),
        (31 * day, Some("1 мес.")),
        (366 * day, Some("1 г.")),
        (367 * day, None),
        (i64::MAX, None),
    ] {
        assert_eq!(left(seconds).as_deref(), expected, "{seconds}");
    }
}
