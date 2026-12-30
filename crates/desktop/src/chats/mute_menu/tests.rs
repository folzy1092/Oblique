//! The menu of one row of the chat list, opened and used with a pointer.
use super::*;
use crate::{
    chat_keys,
    chats::list,
    model::{Model, fixture},
    profile::Settings,
};
use eframe::egui::{
    Context, Event as Input, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2, accesskit, vec2,
};
use oblique_telegram::{
    AccountId, Command, Event, GroupDetails, GroupInfo, GroupKind, PeerId, Scope,
    dialog_mute::{DialogMute, MuteSetting, UnixTime},
};

const PEER: PeerId = PeerId(2);
const ON: &str = "Включить уведомления";
const OFF: &str = "Отключить уведомления";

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
        let row = chat_keys::row_id(self.m.scope, PEER);
        let row = self.ctx.read_response(row).unwrap().rect;
        self.click(row.center(), PointerButton::Secondary);
        assert!(self.spot("В архив").is_some(), "{:?}", self.spots);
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
        let [Command::Mute { peer: PEER, change }] = commands[..] else {
            panic!(
                "expected one change, not {}: {:?}",
                commands.len(),
                self.spots
            )
        };
        change
    }
}

fn explicit(setting: MuteSetting) -> DialogMute {
    DialogMute::Explicit(setting)
}

#[test]
fn an_audible_chat_is_muted_for_the_chosen_period_and_a_muted_one_is_turned_on() {
    for (label, change) in [
        ("Навсегда", MuteChange::Forever),
        ("На 8 часов", MuteChange::For(28_800)),
        ("На 3 месяца", MuteChange::For(8_035_200)),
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
            ..Default::default()
        }),
    );
    x.open();
    assert_eq!(x.offers(), [true, false]);

    // Saved Messages.
    let mut x = Screen::new(explicit(MuteSetting::Audible));
    x.m.ingest(
        x.m.scope,
        Event::NotifyDefaults(oblique_telegram::NotifyDefaults {
            owner: Some(PEER),
            ..Default::default()
        }),
    );
    x.open();
    assert_eq!(x.offers(), [false; 2]);

    let kinds = [
        (GroupKind::Forum, [false; 2]),
        (GroupKind::Community, [false; 2]),
        (GroupKind::Supergroup, [false, true]),
        (GroupKind::Broadcast, [false, true]),
    ];
    for (kind, expected) in kinds {
        let mut x = Screen::new(explicit(MuteSetting::Audible));
        let index = x.m.dialogs.iter().position(|d| d.peer == PEER).unwrap();
        x.m.dialogs[index].group = Some(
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
            .into(),
        );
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
