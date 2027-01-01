// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::model::fixture;
use egui::{Context, Event, FullOutput, Key, Modifiers, PointerButton, RawInput};
use oblique_telegram::{AccountId, Command, MessageId, Scope};

fn model(n: usize) -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 3,
    });
    fixture::load(&mut m, n, 6);
    m.timelines.get_mut(&PeerId(1)).unwrap().passive = true;
    m
}

fn draw(ctx: &Context, m: &mut Model, size: Vec2, events: Vec<Event>) -> FullOutput {
    // The side panel reads the details of every chat it shows.
    let mut s = Settings {
        profile: false,
        ..Default::default()
    };
    let mut frame = ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            focused: true,
            events,
            ..Default::default()
        },
        |ui| {
            let p = s.theme.palette(false);
            p.apply(ui);
            render(ui, m, &mut s, p, &mut Default::default());
        },
    );
    frame.textures_delta.clear();
    // The details of a person ask for the contact list by themselves.
    m.commands
        .retain(|c| !matches!(c, Command::Contacts { .. }));
    frame
}

fn label(frame: &FullOutput, text: &str) -> Rect {
    frame
        .shapes
        .iter()
        .find_map(|s| {
            let egui::Shape::Text(t) = &s.shape else {
                return None;
            };
            let r = crate::text_layout_bounds(t);
            (t.galley.text() == text && s.clip_rect.expand(1.).contains_rect(r)).then_some(r)
        })
        .unwrap_or_else(|| panic!("Missing or clipped {text}"))
}

fn key(key: Key) -> Vec<Event> {
    [true, false]
        .map(|pressed| Event::Key {
            key,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
            physical_key: None,
        })
        .into()
}

#[test]
fn quick_chat_reorder_between_press_and_release_does_not_open_either_peer() {
    use oblique_telegram::{Event as Update, MessageId};
    for (repaint_before_release, later_move) in
        [(false, false), (true, false), (false, true), (true, true)]
    {
        let ctx = Context::default();
        let mut m = model(3);
        m.dialogs[1].title = "Чат 2".into();
        m.dialogs[2].title = "Чат 3".into();
        // Keep both labels out of the ordinary list.
        m.set_dialog_filter(DialogFilter::Pinned);
        let frame = |m: &mut Model, events| draw(&ctx, m, vec2(1080., 680.), events);
        frame(&mut m, vec![]);
        let initial = frame(&mut m, vec![]);
        let pos = label(&initial, "Чат 2").center();
        let moved_to = label(&initial, "Чат 3").center();
        let click = |pressed| {
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]
        };
        frame(&mut m, click(true));
        let mut row = m.timelines[&PeerId(1)].rows[0].clone();
        row.peer = PeerId(3);
        row.id = MessageId(7);
        row.edited = false;
        row.outgoing = false;
        m.ingest(m.scope, Update::Message(row));
        if repaint_before_release {
            frame(&mut m, vec![]);
        }
        let mut release = click(false);
        if later_move {
            release.push(Event::PointerMoved(moved_to));
        }
        let out = frame(&mut m, release);
        assert!(label(&out, "Чат 3").contains(pos));
        assert!(label(&out, "Чат 2").contains(moved_to));
        assert_eq!(m.primary, Some(PeerId(1)));
        assert!(m.commands.is_empty());

        frame(&mut m, click(true));
        frame(&mut m, click(false));
        assert_eq!(m.primary, Some(PeerId(3)));
    }
}

/// A peer-specific ID is necessary, but not sufficient: the previous frame
/// may still deliver its pointer release after the current row has moved.
#[test]
fn ordinary_row_release_after_same_frame_change_never_targets_old_coordinates() {
    use oblique_telegram::{Event as Update, MessageId};
    #[derive(Clone, Copy)]
    enum Change {
        Promote,
        Archive,
        Filter,
    }
    for (change, button, repaint, split, later_move) in [
        (Change::Promote, PointerButton::Primary, false, false, false),
        (Change::Promote, PointerButton::Primary, true, true, false),
        (
            Change::Promote,
            PointerButton::Secondary,
            false,
            false,
            false,
        ),
        (Change::Promote, PointerButton::Primary, false, false, true),
        (
            Change::Promote,
            PointerButton::Secondary,
            false,
            false,
            true,
        ),
        (Change::Archive, PointerButton::Primary, false, false, false),
        (
            Change::Archive,
            PointerButton::Secondary,
            false,
            true,
            false,
        ),
        (Change::Filter, PointerButton::Primary, false, false, false),
        (
            Change::Filter,
            PointerButton::Secondary,
            false,
            false,
            false,
        ),
    ] {
        let ctx = Context::default();
        let mut m = model(4);
        if split {
            m.split_pick = true;
            chat_keys::open_passive(&mut m, PeerId(4));
            fixture::populate(&mut m, PeerId(4), 6);
        }
        m.commands.clear();
        let original = (m.primary, m.secondary);
        let peer = PeerId(2);
        m.dialogs[1].title = "Order A".into();
        m.dialogs[2].title = "Order B".into();
        let id = chat_keys::row_id(m.scope, peer);
        let frame = |m: &mut Model, events| draw(&ctx, m, vec2(1440., 840.), events);
        frame(&mut m, vec![]);
        let initial = frame(&mut m, vec![]);
        let pos = ctx
            .read_response(id)
            .expect("ordinary row visible")
            .interact_rect
            .center();
        let moved_to = ctx
            .read_response(chat_keys::row_id(m.scope, PeerId(3)))
            .unwrap()
            .interact_rect
            .center();
        let painted_y = |frame: &FullOutput, title: &str| {
            frame
                .shapes
                .iter()
                .find_map(|s| {
                    let egui::Shape::Text(t) = &s.shape else {
                        return None;
                    };
                    let r = crate::text_layout_bounds(t);
                    (t.galley.text() == title
                        && (r.center().y - pos.y).abs() < 150.
                        && s.clip_rect.expand(1.).contains_rect(r))
                    .then_some(r.center().y)
                })
                .expect("ordinary list title painted")
        };
        let old_y = painted_y(&initial, "Order A");
        let moved_y = painted_y(&initial, "Order B");
        assert!(old_y < moved_y);
        let click = |pressed| {
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]
        };
        frame(&mut m, click(true));
        match change {
            Change::Promote => {
                let mut row = m.timelines[&PeerId(1)].rows[0].clone();
                row.peer = PeerId(3);
                row.id = MessageId(7);
                row.date = 100;
                row.edited = false;
                row.outgoing = false;
                m.ingest(m.scope, Update::Message(row));
            }
            Change::Archive => m.ingest(
                m.scope,
                Update::Archived {
                    peer,
                    archived: true,
                },
            ),
            Change::Filter => m.set_dialog_filter(DialogFilter::Pinned),
        }
        if repaint {
            frame(&mut m, vec![]);
        }
        let mut release = click(false);
        if later_move {
            release.push(Event::PointerMoved(moved_to));
        }
        let out = frame(&mut m, release);
        assert_eq!((m.primary, m.secondary), original);
        assert!(!Popup::is_any_open(&ctx));
        assert!(m.commands.is_empty());
        assert!(m.timelines.values().all(|t| t.passive));
        if let Change::Promote = change {
            assert!(m.indices[&PeerId(3)] < m.indices[&peer]);
            // read_response outside a pass can still expose preceding-pass
            // hit geometry. Assert the positions actually painted this pass.
            assert!((painted_y(&out, "Order A") - moved_y).abs() < 1.);
            assert!((painted_y(&out, "Order B") - old_y).abs() < 1.);
            frame(&mut m, vec![]);
            let new = ctx.read_response(id).unwrap().interact_rect;
            assert!(!new.contains(pos) && new.contains(moved_to));
            // A subsequent explicit click on the moved row is still valid.
            let pos = new.center();
            for pressed in [true, false] {
                frame(
                    &mut m,
                    vec![
                        Event::PointerMoved(pos),
                        Event::PointerButton {
                            pos,
                            button: PointerButton::Secondary,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ],
                );
            }
            frame(&mut m, vec![]);
            assert!(Popup::is_any_open(&ctx));
            assert_eq!((m.primary, m.secondary), original);
            assert!(m.commands.is_empty());
        }
    }
}

#[test]
fn raw_release_position_ignores_later_move_and_rejects_ambiguous_buttons() {
    let old = pos2(20., 30.);
    let new = pos2(20., 100.);
    let release = |button| Event::PointerButton {
        pos: old,
        button,
        pressed: false,
        modifiers: Modifiers::NONE,
    };
    for button in [PointerButton::Primary, PointerButton::Secondary] {
        let events = [release(button), Event::PointerMoved(new)];
        assert_eq!(unique_release_position(&events, button), Some(old));
        assert_eq!(
            unique_release_position(&[release(button), release(button)], button),
            None
        );
        assert_eq!(
            unique_release_position(&[Event::PointerMoved(new)], button),
            None
        );
    }
    let both = [
        release(PointerButton::Primary),
        release(PointerButton::Secondary),
    ];
    assert_eq!(unique_release_position(&both, PointerButton::Primary), None);
    assert_eq!(
        unique_release_position(&both, PointerButton::Secondary),
        None
    );
}

#[test]
fn genuine_touch_hold_opens_only_the_current_row() {
    use oblique_telegram::{Event as Update, MessageId};
    for promote in [false, true] {
        let ctx = Context::default();
        let mut m = model(3);
        let frame = |m: &mut Model, time, events| {
            let mut s = Settings::default();
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1080., 680.))),
                    focused: true,
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let p = s.theme.palette(false);
                    p.apply(ui);
                    render(ui, m, &mut s, p, &mut Default::default());
                },
            );
            out.textures_delta.clear();
            // See `draw`. The panel beside the chat reads the details itself.
            m.commands
                .retain(|c| !matches!(c, Command::Contacts { .. } | Command::Profile { .. }));
        };
        frame(&mut m, 0., vec![]);
        frame(&mut m, 0.1, vec![]);
        let id = chat_keys::row_id(m.scope, PeerId(2));
        let pos = ctx.read_response(id).unwrap().interact_rect.center();
        let touch = |phase| Event::Touch {
            device_id: egui::TouchDeviceId(1),
            id: egui::TouchId(1),
            phase,
            pos,
            force: None,
        };
        frame(
            &mut m,
            0.2,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
                touch(egui::TouchPhase::Start),
            ],
        );
        if promote {
            let mut row = m.timelines[&PeerId(1)].rows[0].clone();
            row.peer = PeerId(3);
            row.id = MessageId(7);
            row.date = 100;
            row.edited = false;
            row.outgoing = false;
            m.ingest(m.scope, Update::Message(row));
        }
        frame(&mut m, 1.2, vec![touch(egui::TouchPhase::Move)]);
        assert_eq!(Popup::is_any_open(&ctx), !promote);
        assert_eq!(m.primary, Some(PeerId(1)));
        assert!(m.commands.is_empty());
        assert!(m.timelines[&PeerId(1)].passive);
    }
}

#[test]
fn ordinary_row_keyboard_activation_remains_passive() {
    let ctx = Context::default();
    let mut m = model(3);
    let peer = PeerId(2);
    chat_keys::open_passive(&mut m, peer);
    fixture::populate(&mut m, peer, 6);
    chat_keys::open_passive(&mut m, PeerId(1));
    m.commands.clear();
    let frame = |m: &mut Model, events| draw(&ctx, m, vec2(1440., 840.), events);
    frame(&mut m, vec![]);
    ctx.memory_mut(|mem| mem.request_focus(chat_keys::row_id(m.scope, peer)));
    frame(&mut m, key(Key::Enter));
    assert_eq!(m.primary, Some(peer));
    assert!(m.timelines[&peer].passive);
    assert!(m.commands.is_empty());
}

#[test]
fn keyboard_filter_preserves_split_and_query_and_returns_focus_without_reading() {
    let ctx = Context::default();
    let mut m = model(10);
    m.split_pick = true;
    chat_keys::open_passive(&mut m, PeerId(2));
    fixture::populate(&mut m, PeerId(2), 6);
    m.commands.clear();
    m.filter = "студия".into();
    m.edit_filter();
    m.pages[0] = DialogPage::More;
    let frame = |m: &mut Model, events| draw(&ctx, m, vec2(1440., 840.), events);
    let search = chat_keys::list_id(m.scope);
    ctx.memory_mut(|memory| memory.request_focus(search));
    frame(&mut m, vec![]);
    frame(&mut m, key(Key::Tab));
    let button = ctx.memory(|memory| memory.focused()).unwrap();
    let search_rect = ctx.read_response(search).unwrap().interact_rect;
    let trigger = ctx.read_response(button).unwrap().interact_rect;
    assert!(
        trigger.left() >= search_rect.right() && trigger.y_range().contains(search_rect.center().y)
    );
    frame(&mut m, key(Key::Enter));
    frame(&mut m, vec![]);
    assert!(Popup::is_any_open(&ctx));
    frame(&mut m, key(Key::ArrowDown));
    frame(&mut m, vec![]);
    frame(&mut m, key(Key::Enter));
    let out = frame(&mut m, vec![]);
    assert_eq!(m.dialog_filter(), DialogFilter::Unread);
    assert!(m.filtered.is_empty());
    label(&out, "Среди загруженных чатов ничего не найдено");
    assert!(ctx.memory(|memory| memory.has_focus(button)));
    assert!(!Popup::is_any_open(&ctx));
    frame(&mut m, key(Key::Space));
    frame(&mut m, vec![]);
    assert!(Popup::is_any_open(&ctx));
    frame(&mut m, key(Key::Escape));
    assert!(!Popup::is_any_open(&ctx));
    assert!(ctx.memory(|memory| memory.has_focus(button)));
    assert_eq!(m.filter, "студия");
    assert_eq!((m.primary, m.secondary), (Some(PeerId(1)), Some(PeerId(2))));
    assert!(m.timelines.values().all(|t| t.passive));
    assert!(m.commands.is_empty());
}

#[test]
fn keyboard_selects_groups_and_channels_without_opening_a_chat_or_fetching_pages() {
    let ctx = Context::default();
    let mut m = model(10);
    m.set_dialog_filter(DialogFilter::Pinned);
    m.pages[0] = DialogPage::More;
    let frame = |m: &mut Model, events| draw(&ctx, m, vec2(1080., 680.), events);
    ctx.memory_mut(|mem| mem.request_focus(chat_keys::list_id(m.scope)));
    frame(&mut m, vec![]);
    frame(&mut m, key(Key::Tab));
    let button = ctx.memory(|mem| mem.focused()).unwrap();
    for (filter, empty) in [
        (DialogFilter::Groups, "Среди загруженных чатов нет групп"),
        (
            DialogFilter::Channels,
            "Среди загруженных чатов нет каналов",
        ),
    ] {
        frame(&mut m, key(Key::Enter));
        frame(&mut m, vec![]);
        assert!(Popup::is_any_open(&ctx));
        frame(&mut m, key(Key::ArrowDown));
        frame(&mut m, vec![]);
        frame(&mut m, key(Key::Enter));
        let out = frame(&mut m, vec![]);
        assert_eq!(m.dialog_filter(), filter);
        label(&out, empty);
        label(&out, "Ещё диалоги");
        assert!(!Popup::is_any_open(&ctx));
        assert!(ctx.memory(|mem| mem.has_focus(button)));
        assert!(m.commands.is_empty() && m.timelines[&PeerId(1)].passive);
        assert_eq!(m.primary, Some(PeerId(1)));
    }
}

#[test]
fn compact_filter_menu_and_empty_page_only_load_on_explicit_click() {
    let ctx = Context::default();
    let mut m = model(2);
    m.primary = None;
    m.pages[0] = DialogPage::More;
    m.set_dialog_filter(DialogFilter::Pinned);
    let size = vec2(420., 480.);
    let screen = Rect::from_min_size(Pos2::ZERO, size);
    let click = |m: &mut Model, pos| {
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        draw(&ctx, m, size, vec![Event::PointerMoved(pos), button(true)]);
        draw(&ctx, m, size, vec![button(false)]);
        draw(&ctx, m, size, vec![])
    };
    let out = draw(&ctx, &mut m, size, vec![]);
    let trigger = label(&out, "Закреплённые");
    assert!(trigger.left() >= label(&out, "Поиск").right());
    let behind = label(&out, "Студия").center();
    click(&mut m, trigger.center());
    click(&mut m, behind);
    assert!(!Popup::is_any_open(&ctx));
    assert!(m.primary.is_none() && m.commands.is_empty());
    let mut out = click(&mut m, trigger.center());
    for text in ["Все", "Непрочитанные", "Закреплённые", "Группы", "Каналы"]
    {
        assert!(screen.contains_rect(label(&out, text)));
    }
    for filter in [DialogFilter::Groups, DialogFilter::Channels] {
        out = click(&mut m, label(&out, filter.title()).center());
        assert_eq!(m.dialog_filter(), filter);
        assert!(!Popup::is_any_open(&ctx));
        assert!(m.primary.is_none() && m.commands.is_empty());
        label(&out, empty(&m).unwrap());
        out = click(&mut m, label(&out, filter.title()).center());
    }
    let out = click(&mut m, label(&out, "Непрочитанные").center());
    assert_eq!(m.dialog_filter(), DialogFilter::Unread);
    assert!(m.primary.is_none() && m.filtered.is_empty() && m.commands.is_empty());
    label(&out, "Среди загруженных чатов нет непрочитанных");
    let next = label(&out, "Ещё диалоги");
    assert!(screen.contains_rect(next));
    click(&mut m, next.center());
    assert!(matches!(
        m.commands.as_slice(),
        [Command::Dialogs { archived: false }]
    ));
    assert_eq!(m.page(), DialogPage::Loading);
    m.commands.clear();
    let mut next_dialog = m.dialogs[1].clone();
    next_dialog.peer = PeerId(3);
    next_dialog.unread = 1;
    m.ingest(
        m.scope,
        oblique_telegram::Event::Dialogs {
            archived: false,
            dialogs: vec![next_dialog],
            more: true,
        },
    );
    draw(&ctx, &mut m, size, vec![]);
    assert_eq!(m.filtered, [m.indices[&PeerId(3)]]);
    assert!(m.commands.is_empty());
}

#[test]
fn narrow_filter_caption_keeps_full_accessible_name_beside_long_search() {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let mut m = model(10);
    m.filter = "Ш".repeat(128);
    m.edit_filter();
    // 240 points for the side panel, including the 8-point margins.
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(224., 480.));
    for mode in crate::theme::Mode::ALL {
        let mut settings = Settings::default();
        settings.theme.mode = mode;
        let p = settings.theme.palette(false);
        for (filter, short) in [
            (DialogFilter::All, "Все"),
            (DialogFilter::Unread, "Непроч."),
            (DialogFilter::Pinned, "Закреп."),
            (DialogFilter::Groups, "Группы"),
            (DialogFilter::Channels, "Каналы"),
        ] {
            m.set_dialog_filter(filter);
            let mut search = Rect::NOTHING;
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    p.apply(ui);
                    list(ui, &mut m, &settings, p, None);
                    assert!(ui.min_rect().right() <= screen.right() + 1.);
                    search = ctx
                        .read_response(chat_keys::list_id(m.scope))
                        .unwrap()
                        .interact_rect;
                },
            );
            out.textures_delta.clear();
            let caption = label(&out, short);
            assert!(
                search.width() >= 70. && search.right() <= caption.left(),
                "{short}: {search:?} vs {caption:?}"
            );
            assert!(search.y_range().contains(caption.center().y));
            let full = format!("Фильтр загруженных чатов — {}", filter.title());
            let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
            let (_, trigger) = nodes
                .iter()
                .find(|(_, node)| node.label() == Some(full.as_str()))
                .unwrap();
            assert_eq!(trigger.has_popup(), Some(egui::accesskit::HasPopup::Menu));
            assert_eq!(trigger.is_expanded(), Some(false));
        }
    }
    assert!(m.commands.is_empty());
}

#[test]
fn unread_filter_keeps_the_visible_peer_and_offset_across_updates() {
    use oblique_telegram::{Event as Update, MessageId};
    let ctx = Context::default();
    let mut m = model(10_000);
    m.set_dialog_filter(DialogFilter::Unread);
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(289., 600.));
    let settings = Settings::default();
    let p = settings.theme.palette(false);
    let render = |m: &mut Model, reveal, events| {
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ui| {
                p.apply(ui);
                list(ui, m, &settings, p, reveal);
            },
        );
        out.textures_delta.clear();
        assert!(out.shapes.len() < 1000);
        let vis = out.shapes.iter().find_map(|s| {
            let egui::Shape::Text(t) = &s.shape else {
                return None;
            };
            let r = crate::text_layout_bounds(t);
            (t.galley.text().starts_with("Группа №") && s.clip_rect.expand(1.).contains_rect(r))
                .then(|| (t.galley.text().to_owned(), r.top()))
        });
        vis.unwrap()
    };
    render(&mut m, Some(1800), vec![]);
    let before = render(&mut m, None, vec![]);
    let first = m.dialogs[m.filtered[0]].peer;
    let inbox = |unread| Update::Inbox {
        peer: first,
        through: MessageId(6),
        unread,
    };
    m.ingest(m.scope, inbox(0));
    assert_eq!(render(&mut m, None, vec![]), before);
    m.ingest(m.scope, inbox(1));
    assert_eq!(render(&mut m, None, vec![]), before);
    let peer = m.dialogs[m.filtered[2000]].peer;
    m.ingest(m.scope, Update::DialogPinned { peer, pinned: true });
    assert_eq!(render(&mut m, None, vec![]), before);

    // A simultaneous keyboard jump wins over another off-screen removal.
    m.ingest(m.scope, inbox(0));
    let target = m.dialogs[m.filtered[500]].title.clone();
    assert_eq!(render(&mut m, Some(500), vec![]).0, target);
    let wheel = Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0., -500.),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: Modifiers::NONE,
    };
    render(
        &mut m,
        None,
        vec![Event::PointerMoved(pos2(120., 250.)), wheel],
    );
    assert_ne!(render(&mut m, None, vec![]).0, target);
    assert!(m.commands.is_empty());
}

#[test]
fn unread_filter_stays_at_top_when_an_earlier_dialog_gains_an_unread_message() {
    use oblique_telegram::{Event as Update, MessageId};
    let ctx = Context::default();
    let mut m = model(100);
    m.primary = None;
    m.set_dialog_filter(DialogFilter::Unread);
    let frame = |m: &mut Model| draw(&ctx, m, vec2(420., 480.), vec![]);
    frame(&mut m);
    let start = label(&frame(&mut m), "Поход выходного дня").top();
    let mut row = m.timelines[&PeerId(1)].rows[0].clone();
    row.id = MessageId(7);
    row.outgoing = false;
    row.edited = false;
    m.ingest(m.scope, Update::Message(row));
    assert_eq!(m.dialogs[m.filtered[0]].peer, PeerId(1));
    frame(&mut m);
    assert_eq!(label(&frame(&mut m), "Студия").top(), start);
    assert!(m.commands.is_empty());
}

/// Somebody writes in another chat, which goes above all the others.
fn message(m: &mut Model, peer: i64) {
    let mut row = m.timelines[&PeerId(1)].rows[0].clone();
    row.peer = PeerId(peer);
    row.id = MessageId(7_000);
    row.date = 950_000;
    row.edited = false;
    row.outgoing = false;
    m.ingest(m.scope, oblique_telegram::Event::Message(row));
}

fn rest(ctx: &Context, m: &mut Model, size: Vec2) -> FullOutput {
    for _ in 0..6 {
        draw(ctx, m, size, vec![]);
    }
    draw(ctx, m, size, vec![])
}

fn click(pos: Pos2, button: PointerButton, pressed: bool) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        },
    ]
}

fn places(frame: &FullOutput, text: &str) -> Vec<Rect> {
    let place = |s: &egui::epaint::ClippedShape| {
        let egui::Shape::Text(t) = &s.shape else {
            return None;
        };
        let r = crate::text_layout_bounds(t);
        (t.galley.text() == text && s.clip_rect.expand(1.).contains_rect(r)).then_some(r)
    };
    frame.shapes.iter().filter_map(place).collect()
}

fn shown(frame: &FullOutput, text: &str) -> Option<Rect> {
    places(frame, text).first().copied()
}

#[test]
fn a_message_during_the_choice_does_not_change_the_recipient_of_a_forward() {
    let size = vec2(1200., 800.);
    for keyboard in [false, true] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut m = model(6);
        for d in &mut m.dialogs {
            (d.group, d.pinned, d.archived) = (None, false, false);
            d.title = format!("Собеседник {}", d.peer.0);
        }
        rest(&ctx, &mut m, size);
        crate::chats::forward::begin(&mut m, PeerId(1), MessageId(6));
        // The list hears nothing in its first half second.
        for _ in 0..35 {
            draw(&ctx, &mut m, size, vec![]);
        }
        let frame = rest(&ctx, &mut m, size);
        let wanted = "3 · Собеседник 3";
        let at = shown(&frame, wanted).unwrap().center();
        if keyboard {
            let focused = |frame: &FullOutput| {
                let tree = frame.platform_output.accesskit_update.as_ref().unwrap();
                let focus = tree.nodes.iter().find(|(id, _)| *id == tree.focus);
                focus.and_then(|(_, node)| node.label().map(str::to_owned))
            };
            let mut frame = frame;
            for _ in 0..40 {
                if focused(&frame).as_deref() == Some(wanted) {
                    break;
                }
                draw(&ctx, &mut m, size, key(Key::Tab));
                frame = rest(&ctx, &mut m, size);
            }
            assert_eq!(focused(&frame).as_deref(), Some(wanted));
        } else {
            draw(&ctx, &mut m, size, click(at, PointerButton::Primary, true));
        }
        message(&mut m, 5);
        // One above can no longer be chosen, so the others move up.
        m.dialogs
            .iter_mut()
            .find(|d| d.peer == PeerId(2))
            .unwrap()
            .title
            .clear();
        if keyboard {
            draw(&ctx, &mut m, size, key(Key::Enter));
        } else {
            draw(&ctx, &mut m, size, click(at, PointerButton::Primary, false));
        }
        let frame = rest(&ctx, &mut m, size);
        assert_eq!(m.dialogs[0].peer, PeerId(5), "the list itself has moved");
        assert!(shown(&frame, "ID 3").is_some(), "keyboard {keyboard}");
        // A chat which has come since goes below those which were there.
        let mut late = m.dialogs[0].clone();
        (late.peer, late.title) = (PeerId(40), "Новый собеседник".into());
        let last = m.dialogs.len();
        m.dialogs.insert(0, late);
        for (i, d) in m.dialogs.iter().enumerate() {
            m.indices.insert(d.peer, i);
        }
        assert_eq!(m.dialogs.len(), last + 1);
        // Neither does the question.
        for _ in 0..35 {
            draw(&ctx, &mut m, size, vec![]);
        }
        let back = shown(&frame, "Назад").unwrap().center();
        for pressed in [true, false] {
            draw(
                &ctx,
                &mut m,
                size,
                click(back, PointerButton::Primary, pressed),
            );
        }
        let frame = rest(&ctx, &mut m, size);
        let top = |text: &str| shown(&frame, text).unwrap().top();
        assert!(top("5 · Собеседник 5") > top("3 · Собеседник 3"));
        assert!(top("40 · Новый собеседник") > top("6 · Собеседник 6"));
    }
}

#[test]
fn the_menu_of_a_chat_stays_open_when_its_row_moves_out_of_the_view() {
    let size = vec2(1200., 800.);
    let ctx = Context::default();
    let mut m = model(60);
    for d in &mut m.dialogs {
        (d.pinned, d.archived) = (false, false);
        d.title = format!("Собеседник {}", d.peer.0);
    }
    m.refilter();
    rest(&ctx, &mut m, size);
    let wheel = Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0., -30. * 68.),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: Modifiers::NONE,
    };
    let over = vec![Event::PointerMoved(pos2(200., 400.)), wheel];
    draw(&ctx, &mut m, size, over);
    // The wheel scrolls smoothly for a while.
    for _ in 0..9 {
        rest(&ctx, &mut m, size);
    }
    let frame = rest(&ctx, &mut m, size);
    let (peer, at) = (20..50)
        .find_map(|peer| {
            let row = shown(&frame, &format!("Собеседник {peer}"))?;
            (row.top() > 200.).then_some((peer, row.center()))
        })
        .unwrap();
    for pressed in [true, false] {
        draw(
            &ctx,
            &mut m,
            size,
            click(at, PointerButton::Secondary, pressed),
        );
    }
    let frame = rest(&ctx, &mut m, size);
    let before = shown(&frame, "В архив").unwrap();
    let open = m.primary;
    m.commands.clear();
    message(&mut m, peer);
    let frame = rest(&ctx, &mut m, size);
    assert_eq!(m.dialogs[0].peer, PeerId(peer));
    // Its name is only in the bar of the first ten chats now.
    let names = places(&frame, &format!("Собеседник {peer}"));
    assert!(names.iter().all(|name| name.top() > 700.));
    assert_eq!(shown(&frame, "В архив"), Some(before), "the same place");
    let at = before.center();
    for pressed in [true, false] {
        draw(
            &ctx,
            &mut m,
            size,
            click(at, PointerButton::Primary, pressed),
        );
    }
    assert!(matches!(
        m.commands[..],
        [Command::Archive { peer: chat, archived: true }] if chat == PeerId(peer)
    ));
    assert_eq!(m.primary, open, "no row below the menu was pressed");
    let frame = rest(&ctx, &mut m, size);
    assert!(shown(&frame, "Открыть рядом").is_none() && !Popup::is_any_open(&ctx));
}
