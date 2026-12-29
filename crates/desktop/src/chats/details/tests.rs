use super::*;
use crate::{chats, profile::Settings, theme::Mode};
use egui::{Context, Event, FullOutput, Key, Modifiers, PointerButton, Pos2, Rect, Shape};
use oblique_telegram::{AccountId, Dialog, Event as Network, MessageId, Scope};

const FIRST: PeerId = PeerId(-1_000_000_000_007);
const SECOND: PeerId = PeerId(-1_000_000_000_008);

fn forum() -> GroupDetails {
    GroupDetails {
        kind: GroupKind::Forum,
        members: Some(114),
        role: Some(GroupRole::Admin),
        protected: true,
        admin: Box::new([GroupAction::ManageTopics, GroupAction::PinMessages]),
        personal: None,
        defaults: Some(Limits {
            actions: Box::new([GroupAction::SendPolls]),
            until_date: 0,
        }),
    }
}

fn model(split: bool) -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 2,
    });
    m.ingest(m.scope, Network::Auth(Auth::Authorized));
    m.drafts_ready = true;
    let dialogs = [
        (FIRST, "Мастерская", GroupInfo::Active(forum())),
        (SECOND, "Оповещения", GroupInfo::Unavailable),
    ]
    .into_iter()
    .map(|(peer, title, info)| Dialog {
        peer,
        title: title.into(),
        group: Some(Box::new(info)),
        preview: String::new(),
        top_message: MessageId(0),
        read_inbox_max_id: MessageId(0),
        unread: 0,
        pinned: false,
        archived: false,
    })
    .collect();
    m.ingest(
        m.scope,
        Network::Dialogs {
            archived: false,
            dialogs,
            more: false,
        },
    );
    m.open(FIRST);
    if split {
        m.split_pick = true;
        m.open(SECOND);
    }
    for t in m.timelines.values_mut() {
        t.end = true;
        t.passive = true;
        t.loading = false;
    }
    m.commands.clear();
    m
}

fn draw(
    ctx: &Context,
    m: &mut Model,
    s: &mut Settings,
    size: Vec2,
    events: Vec<Event>,
) -> FullOutput {
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            focused: true,
            events,
            ..Default::default()
        },
        |ui| {
            let p = s.theme.palette(false);
            p.apply(ui);
            chats::render(ui, m, s, p, &mut Default::default());
        },
    );
    output.textures_delta.clear();
    assert!(m.commands.is_empty());
    output
}

fn position(output: &FullOutput, label: &str) -> Option<Pos2> {
    output
        .shapes
        .iter()
        .filter_map(|s| {
            let Shape::Text(t) = &s.shape else {
                return None;
            };
            let rect = Rect::from_min_size(t.pos, t.galley.size());
            (t.galley.text() == label && s.clip_rect.contains(rect.center()))
                .then_some(rect.center())
        })
        .max_by(|a, b| a.x.total_cmp(&b.x))
}

#[test]
fn counts_follow_channel_kind_and_russian_number_forms() {
    let mut info = forum();
    assert_eq!(summary(&info), "Форум · 114 участников");
    info.kind = GroupKind::Broadcast;
    for (n, expected) in [
        (0, "0 подписчиков"),
        (1, "1 подписчик"),
        (2, "2 подписчика"),
        (11, "11 подписчиков"),
        (112, "112 подписчиков"),
        (121, "121 подписчик"),
        (204, "204 подписчика"),
    ] {
        info.members = Some(n);
        assert_eq!(summary(&info), format!("Канал · {expected}"));
    }
    info.members = None;
    assert_eq!(summary(&info), "Канал");
}

#[test]
fn docked_panel_renders_only_returned_rights_in_each_style() {
    let mut m = model(false);
    let mut s = Settings::default();
    let size = vec2(1440., 960.);
    for mode in Mode::ALL {
        let ctx = Context::default();
        s.theme.mode = mode;
        draw(&ctx, &mut m, &mut s, size, vec![]);
        let output = draw(&ctx, &mut m, &mut s, size, vec![]);
        for label in [
            "Форум · 114 участников",
            "Пересылка ограничена",
            "Администратор",
            "Управление темами",
            "Закрепление сообщений",
            "Ограничения по умолчанию",
            "Опросы",
        ] {
            assert!(
                position(&output, label).is_some(),
                "Missing {label} in {mode:?}"
            );
        }
        for label in ["Владелец", "Удаление сообщений", "Ваши ограничения"]
        {
            assert!(position(&output, label).is_none());
        }
    }
    let mut member = forum();
    member.role = Some(GroupRole::Member);
    member.admin = Box::new([]);
    member.personal = Some(Limits {
        actions: Box::new([GroupAction::SendPlain]),
        until_date: 1_900_000_000,
    });
    m.dialogs[0].group = Some(Box::new(GroupInfo::Active(member)));
    let ctx = Context::default();
    let output = draw(&ctx, &mut m, &mut s, size, vec![]);
    assert!(position(&output, "Ваши ограничения").is_some());
    assert!(position(&output, "Текстовые сообщения").is_some());
    assert!(position(&output, "До 17.03.2030, 17:46 UTC").is_some());
    assert!(position(&output, "Права администратора").is_none());
}

#[test]
fn compact_and_split_titles_open_the_matching_modal_and_escape_restores_focus() {
    for (split, size, title, peer, label) in [
        (
            false,
            vec2(420., 480.),
            "Мастерская",
            FIRST,
            "Администратор",
        ),
        (
            true,
            vec2(1440., 900.),
            "Оповещения",
            SECOND,
            "Доступ ограничен",
        ),
    ] {
        let ctx = Context::default();
        let mut s = Settings::default();
        let mut m = model(split);
        draw(&ctx, &mut m, &mut s, size, vec![]);
        let output = draw(&ctx, &mut m, &mut s, size, vec![]);
        let pos = position(&output, title).unwrap();
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        draw(
            &ctx,
            &mut m,
            &mut s,
            size,
            vec![Event::PointerMoved(pos), button(true)],
        );
        draw(&ctx, &mut m, &mut s, size, vec![button(false)]);
        let (target, opener) = m.details.unwrap();
        assert_eq!(target, peer);
        draw(&ctx, &mut m, &mut s, size, vec![]);
        let output = draw(&ctx, &mut m, &mut s, size, vec![]);
        assert!(position(&output, label).is_some(), "{label}");
        if split {
            assert!(position(&output, "Администратор").is_none());
            assert!(position(&output, "Загружено сообщений").is_none());
        }
        draw(
            &ctx,
            &mut m,
            &mut s,
            size,
            vec![Event::Key {
                key: Key::Escape,
                pressed: true,
                physical_key: None,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert!(m.details.is_none() && s.profile);
        assert_eq!(
            (m.primary, m.secondary),
            (Some(FIRST), split.then_some(SECOND))
        );
        assert!(ctx.memory(|mem| mem.has_focus(opener)));
        assert!(m.timelines.values().all(|t| t.passive));
    }
}

#[test]
fn going_offline_drops_details_with_the_rest_of_the_dialog() {
    let mut m = model(false);
    m.details = Some((FIRST, egui::Id::unique("opener")));
    let stale = Scope {
        generation: 1,
        ..m.scope
    };
    m.ingest(stale, Network::Auth(Auth::Offline));
    assert!(m.details.is_some() && m.dialog(FIRST).is_some());
    m.ingest(m.scope, Network::Auth(Auth::Offline));
    assert!(m.details.is_none() && m.dialog(FIRST).is_none());
}
