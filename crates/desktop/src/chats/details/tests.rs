mod browsing;
mod profile;

use super::*;
use crate::{chats, profile::Settings, theme::Mode};
use egui::{Context, Event, FullOutput, Key, Modifiers, PointerButton, Pos2, Rect, Shape};
use oblique_telegram::{AccountId, Auth, Dialog, Event as Network, MessageId, Scope};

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
        community: false,
    }
}

fn start_search(m: &mut Model) -> u64 {
    m.timelines.get_mut(&FIRST).unwrap().query = "test".into();
    m.find(FIRST, crate::model::Find::First);
    let oblique_telegram::Command::Search { request, .. } = m.commands.pop().unwrap() else {
        panic!()
    };
    request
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
        head: Default::default(),
        unread_mark: None,
        mute: oblique_telegram::dialog_mute::DialogMute::Unknown,
        peer,
        title: title.into(),
        group: Some(info.into()),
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
    let output = draw_with_actions(ctx, m, s, size, events);
    // The details of a person need the contact list, once per connection. The
    // one request for the details themselves is tested in profile/tests.rs.
    m.commands.retain(|command| {
        use oblique_telegram::Command::{Contacts, Profile};
        !matches!(command, Contacts { .. } | Profile { .. })
    });
    assert!(m.commands.is_empty());
    output
}

fn draw_with_actions(
    ctx: &Context,
    m: &mut Model,
    s: &mut Settings,
    size: Vec2,
    events: Vec<Event>,
) -> FullOutput {
    let input = egui::RawInput {
        events,
        ..Default::default()
    };
    draw_input(ctx, m, s, size, input)
}

fn draw_input(
    ctx: &Context,
    m: &mut Model,
    s: &mut Settings,
    size: Vec2,
    mut input: egui::RawInput,
) -> FullOutput {
    input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, size));
    let mut output = ctx.run_ui(input, |ui| {
        let p = s.theme.palette(false);
        p.apply(ui);
        chats::render(ui, m, s, p, &mut Default::default());
    });
    output.textures_delta.clear();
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
            let rect = crate::text_layout_bounds(t);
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
            "Бессрочно",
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
    member.defaults.as_mut().unwrap().until_date = i32::MAX;
    member.admin = Box::new([]);
    member.personal = Some(Limits {
        actions: Box::new([GroupAction::SendPlain]),
        until_date: 1_900_000_000,
    });
    m.dialogs[0].group = Some(GroupInfo::Active(member).into());
    let ctx = Context::default();
    let output = draw(&ctx, &mut m, &mut s, size, vec![]);
    assert!(position(&output, "Ваши ограничения").is_some());
    assert!(position(&output, "Текстовые сообщения").is_some());
    assert!(position(&output, "До 17.03.2030, 17:46 UTC").is_some());
    assert!(position(&output, "Бессрочно").is_some());
    assert!(position(&output, "Права администратора").is_none());
}

#[test]
fn only_a_private_chat_offers_a_contact_change_once_the_list_is_known() {
    let size = vec2(1440., 960.);
    let mut s = Settings::default();
    let add = "Добавить в контакты";
    let mut group = model(false);
    let ctx = Context::default();
    draw(&ctx, &mut group, &mut s, size, vec![]);
    let output = draw(&ctx, &mut group, &mut s, size, vec![]);
    assert!(position(&output, "Загружено сообщений").is_some());
    assert!(position(&output, add).is_none());

    let mut m = Model::new(group.scope);
    crate::model::fixture::load(&mut m, 2, 3);
    m.auth = oblique_telegram::Auth::Authorized;
    let ctx = Context::default();
    draw_with_actions(&ctx, &mut m, &mut s, size, vec![]);
    let output = draw_with_actions(&ctx, &mut m, &mut s, size, vec![]);
    assert!(position(&output, add).is_none());
    let lists = m.commands.iter().filter_map(|command| match command {
        oblique_telegram::Command::Contacts { request } => Some(*request),
        _ => None,
    });
    let [request] = lists.collect::<Vec<_>>()[..] else {
        panic!("expected one request for the list");
    };
    m.commands.clear();
    let scope = m.scope;
    // Without the list nobody is called a stranger, but Telegram can be asked.
    let error = oblique_telegram::Failure::Unsupported;
    m.ingest(
        scope,
        oblique_telegram::Event::ContactsFailed { request, error },
    );
    let output = draw(&ctx, &mut m, &mut s, size, vec![]);
    let output = (position(&output, "Проверить этот контакт"), output);
    assert!(output.0.is_some() && position(&output.1, add).is_none());
    m.request_contacts();
    let Some(oblique_telegram::Command::Contacts { request }) = m.commands.pop() else {
        panic!("expected another request")
    };
    let contacts = vec![oblique_telegram::Contact {
        peer: PeerId(1),
        name: "Анна".into(),
    }];
    m.ingest(
        scope,
        oblique_telegram::Event::Contacts { request, contacts },
    );
    let output = draw(&ctx, &mut m, &mut s, size, vec![]);
    assert!(position(&output, "Удалить из контактов").is_some());
    m.request_contacts();
    let Some(oblique_telegram::Command::Contacts { request }) = m.commands.pop() else {
        panic!("expected another request")
    };
    let contacts = vec![];
    m.ingest(
        scope,
        oblique_telegram::Event::Contacts { request, contacts },
    );
    let output = draw(&ctx, &mut m, &mut s, size, vec![]);
    let pos = position(&output, add).unwrap();
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let press = vec![Event::PointerMoved(pos), button(true)];
    draw(&ctx, &mut m, &mut s, size, press);
    draw_with_actions(&ctx, &mut m, &mut s, size, vec![button(false)]);
    // The names for the window, and nothing which changes the account.
    use oblique_telegram::{Command, people_search::Ask};
    assert!(matches!(
        m.commands[..],
        [Command::Person {
            ask: Ask::Card(PeerId(1)),
            ..
        }]
    ));
}

#[test]
fn compact_and_split_titles_open_the_matching_modal_and_escape_restores_focus() {
    for (split, size, title, peer, label) in [
        (
            false,
            vec2(420., 480.),
            "Мастерская",
            FIRST,
            "Добавить участников",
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
        for _ in 0..3 {
            draw(&ctx, &mut m, &mut s, size, vec![]);
        }
        assert!(ctx.memory(|mem| mem.has_focus(opener)), "{title}");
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

#[test]
fn revocation_evicts_only_this_scopes_preview_and_timeline_and_preserves_drafts() {
    let mut m = model(true);
    m.dialogs[0].preview = "Local preview".into();
    m.filter = "preview".into();
    m.refilter();
    let message = oblique_telegram::Message {
        byline: Default::default(),
        peer: FIRST,
        id: MessageId(9),
        text: "Local preview".into(),
        outgoing: false,
        date: 1234,
        text_kind: oblique_telegram::TextKind::Plain,
        edited: false,
        document: None,
        extra: Default::default(),
    };
    m.ingest(m.scope, Network::Message(message.clone()));
    m.drafts.insert(FIRST.0, "my draft".into());
    m.replies.insert(FIRST, MessageId(9));
    m.guard.pending = Some(crate::paste_guard::Prompt::new(&m, FIRST, false));
    let revoke = || Network::Groups(vec![(FIRST, GroupInfo::Unavailable.into())]);
    m.ingest(
        Scope {
            account: AccountId(2),
            ..m.scope
        },
        revoke(),
    );
    assert_eq!(m.filtered.len(), 1);
    assert!(m.timelines.contains_key(&FIRST) && m.guard.pending.is_some());
    m.ingest(m.scope, revoke());
    assert!(m.guard.pending.is_none());
    // Revalidation in the confirmation path also rejects a stale prompt.
    m.guard.pending = Some(crate::paste_guard::Prompt::new(&m, FIRST, false));
    m.confirm_send();
    assert!(m.commands.is_empty());
    assert!(m.filtered.is_empty() && m.dialogs[0].preview.is_empty());
    assert!(matches!(
        m.dialogs[0].group.as_deref(),
        Some(GroupInfo::Unavailable)
    ));
    assert!(m.timelines[&FIRST].rows.is_empty() && !m.replies.contains_key(&FIRST));
    m.ingest(
        m.scope,
        Network::History {
            peer: FIRST,
            request: 1,
            head: None,
            next: None,
            messages: vec![message.clone()],
        },
    );
    m.ingest(m.scope, Network::Message(message));
    m.open(FIRST);
    m.request_send(FIRST);
    assert!(m.timelines[&FIRST].rows.is_empty());
    m.capture_view();
    assert!(m.resume.view.valid(&m.drafts));
    assert!(m.timelines.contains_key(&SECOND));
    assert_eq!(m.drafts[&FIRST.0], "my draft");
    assert!(m.commands.is_empty());
}

#[test]
fn compact_permissions_scroll_and_backdrop_dismissal_does_not_activate_history() {
    let ctx = Context::default();
    let mut s = Settings::default();
    let mut m = model(false);
    let size = vec2(420., 480.);
    m.details = Some((FIRST, egui::Id::unique("opener")));
    draw(&ctx, &mut m, &mut s, size, vec![]);
    draw(&ctx, &mut m, &mut s, size, vec![]);
    let mut output = draw(&ctx, &mut m, &mut s, size, vec![]);
    assert!(position(&output, "Загружено сообщений").is_none());
    for _ in 0..6 {
        output = draw(
            &ctx,
            &mut m,
            &mut s,
            size,
            vec![
                Event::PointerMoved(egui::pos2(210., 260.)),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0., -350.),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }
    assert!(position(&output, "Загружено сообщений").is_some());
    let pos = egui::pos2(6., 240.);
    for pressed in [true, false] {
        draw(
            &ctx,
            &mut m,
            &mut s,
            size,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }
    assert!(m.details.is_none());
    assert_eq!(m.primary, Some(FIRST));
    assert!(m.timelines[&FIRST].passive);
}

#[test]
fn revocation_closes_search_and_shortcuts_cannot_reopen_hidden_editors() {
    use crate::chat_keys;
    let ctx = Context::default();
    let size = vec2(420., 480.);
    let mut s = Settings::default();
    let mut m = model(false);
    let key = |key, modifiers| {
        [true, false]
            .map(|pressed| Event::Key {
                key,
                modifiers,
                pressed,
                repeat: false,
                physical_key: None,
            })
            .into()
    };
    let ctrl = Modifiers::COMMAND | Modifiers::CTRL;
    draw(&ctx, &mut m, &mut s, size, vec![]);
    draw(&ctx, &mut m, &mut s, size, key(Key::F, ctrl));
    assert!(chat_keys::search_open(&ctx, m.scope, FIRST));
    m.ingest(
        m.scope,
        Network::Groups(vec![(FIRST, GroupInfo::Unavailable.into())]),
    );
    draw(&ctx, &mut m, &mut s, size, vec![]);
    assert!(!chat_keys::search_open(&ctx, m.scope, FIRST));
    for modifier in [ctrl, Modifiers::COMMAND | Modifiers::MAC_CMD] {
        draw(&ctx, &mut m, &mut s, size, key(Key::F, modifier));
        assert!(!chat_keys::search_open(&ctx, m.scope, FIRST));
        draw(&ctx, &mut m, &mut s, size, key(Key::F6, modifier));
        assert!(!ctx.memory(|mem| mem.has_focus(chat_keys::composer_id(m.scope, FIRST))));
    }
    draw(
        &ctx,
        &mut m,
        &mut s,
        size,
        key(Key::Escape, Modifiers::NONE),
    );
    assert!(m.primary.is_none());
}

#[test]
fn search_selection_can_only_reach_the_clipboards_while_copy_is_allowed() {
    use egui::OutputCommand::{CopyText, TextSelectionSettled};
    const BODY: &str = "Synthetic search result";
    for protected in [false, true] {
        let mut m = model(false);
        let mut info = forum();
        info.protected = protected;
        m.ingest(
            m.scope,
            Network::Groups(vec![(FIRST, GroupInfo::Active(info).into())]),
        );
        let request = start_search(&mut m);
        m.ingest(
            m.scope,
            Network::Search {
                request,
                next: None,
                peer: FIRST,
                messages: vec![oblique_telegram::Message {
                    byline: Default::default(),
                    peer: FIRST,
                    id: MessageId(9),
                    text: BODY.into(),
                    outgoing: false,
                    date: 1234,
                    text_kind: oblique_telegram::TextKind::Plain,
                    edited: false,
                    document: None,
                    extra: Default::default(),
                }],
            },
        );
        let ctx = Context::default();
        let mut settings = Settings::default();
        crate::chat_keys::show_search(&ctx, m.scope, FIRST, true);
        let mut frame =
            |model: &mut Model, events| draw(&ctx, model, &mut settings, vec2(480., 650.), events);
        frame(&mut m, vec![]);
        let center = position(&frame(&mut m, vec![]), BODY).unwrap();
        let start = center - vec2(35., 0.);
        let end = center + vec2(35., 0.);
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(
            &mut m,
            vec![Event::PointerMoved(start), button(start, true)],
        );
        frame(&mut m, vec![Event::PointerMoved(end)]);
        let release = frame(&mut m, vec![button(end, false)]);
        let copy = frame(&mut m, vec![Event::Copy]);
        let commands = || {
            release
                .platform_output
                .commands
                .iter()
                .chain(&copy.platform_output.commands)
        };
        let body = |s: &str| !s.is_empty() && BODY.contains(s);
        assert_eq!(
            commands().any(|c| matches!(c, TextSelectionSettled(s) if body(s))),
            !protected
        );
        assert_eq!(
            commands().any(|c| matches!(c, CopyText(s) if body(s))),
            !protected
        );

        // A selection made before the incoming restriction may still exist in egui.
        m.ingest(
            m.scope,
            Network::Groups(vec![(FIRST, GroupInfo::Active(forum()).into())]),
        );
        for event in [Event::Copy, Event::Cut] {
            let output = frame(&mut m, vec![event]);
            assert!(
                !output
                    .platform_output
                    .commands
                    .iter()
                    .any(|c| { matches!(c, CopyText(s) | TextSelectionSettled(s) if body(s)) })
            );
        }
    }
}

#[test]
fn jump_to_search_result_is_passive_scoped_and_keeps_history_contiguous() {
    let mut m = model(false);
    let rows: Vec<_> = (1..=2000)
        .map(|n| oblique_telegram::Message {
            byline: Default::default(),
            peer: FIRST,
            id: MessageId(n),
            text: format!("Строка {n}"),
            outgoing: false,
            date: 1_750_000_000 + n,
            text_kind: oblique_telegram::TextKind::Plain,
            edited: false,
            document: None,
            extra: Default::default(),
        })
        .collect();
    let found = rows[149].clone();
    let mut earlier = rows[0].clone();
    earlier.id = MessageId(9999);
    earlier.text = "Вне загруженного диапазона".into();
    crate::model::fixture::history(&mut m, FIRST, None, rows);
    let ctx = Context::default();
    let mut settings = Settings::default();
    crate::chat_keys::show_search(&ctx, m.scope, FIRST, true);
    let mut frame = |model: &mut Model, events| {
        draw_with_actions(&ctx, model, &mut settings, vec2(620., 720.), events)
    };
    for (row, active) in [(earlier, false), (found, true)] {
        let request = start_search(&mut m);
        m.ingest(
            m.scope,
            Network::Search {
                request,
                next: None,
                peer: FIRST,
                messages: vec![row],
            },
        );
        frame(&mut m, vec![]);
        let output = frame(&mut m, vec![]);
        let pos = position(&output, "Перейти").unwrap();
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(&mut m, vec![Event::PointerMoved(pos), button(true)]);
        frame(&mut m, vec![button(false)]);
        let output = frame(&mut m, vec![]);
        assert_eq!(crate::chat_keys::search_open(&ctx, m.scope, FIRST), !active);
        let timeline = &m.timelines[&FIRST];
        assert!(timeline.passive);
        assert_eq!(timeline.rows.len(), 2000);
        if active {
            assert!(position(&output, "Строка 150").is_some());
            assert_eq!(timeline.anchor.map(|a| a.0), Some(MessageId(150)));
        } else {
            let Some(oblique_telegram::Command::SearchContext {
                request, around, ..
            }) = m.commands.pop()
            else {
                panic!()
            };
            assert_eq!(around, MessageId(9999));
            m.ingest(
                m.scope,
                Network::Search {
                    peer: FIRST,
                    request,
                    next: None,
                    messages: vec![],
                },
            );
            assert!(m.timelines[&FIRST].search.unavailable);
        }
        assert!(m.commands.is_empty());
    }
}
