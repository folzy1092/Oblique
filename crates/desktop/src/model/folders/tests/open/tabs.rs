// SPDX-License-Identifier: GPL-3.0-or-later
//! What the chat list and the tabs above it do on the screen.
use super::reading::{all_chats, text};
use super::*;
use eframe::egui::{
    Context, Event as Input, FullOutput, Key, Modifiers, MouseWheelSource, MouseWheelUnit, Pos2,
    RawInput, Rect, Shape, TouchPhase, vec2,
};

/// One window which stays open between its frames.
struct Screen {
    ctx: Context,
    time: f64,
    s: crate::profile::Settings,
}

impl Screen {
    fn new() -> Self {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let (time, s) = Default::default();
        Self { ctx, time, s }
    }

    fn frame(&mut self, m: &mut Model, events: Vec<Input>) -> FullOutput {
        self.time += 0.1;
        let input = RawInput {
            time: Some(self.time),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200., 800.))),
            focused: true,
            events,
            ..Default::default()
        };
        let s = &mut self.s;
        let mut out = self.ctx.run_ui(input, |ui| {
            let p = s.theme.palette(false);
            p.apply(ui);
            crate::chats::render(ui, m, s, p, &mut Default::default());
        });
        out.textures_delta.clear();
        out
    }

    fn settle(&mut self, m: &mut Model) -> FullOutput {
        for _ in 0..12 {
            self.frame(m, vec![]);
        }
        self.frame(m, vec![])
    }

    /// The label of what has the focus after the key has been pressed.
    fn press(&mut self, m: &mut Model, key: Key) -> (String, FullOutput) {
        self.chord(m, key, Modifiers::NONE)
    }

    fn chord(&mut self, m: &mut Model, key: Key, modifiers: Modifiers) -> (String, FullOutput) {
        let press = |pressed| Input::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        };
        self.frame(m, vec![press(true), press(false)]);
        let out = self.settle(m);
        (focus(&out), out)
    }
}

fn focus(out: &FullOutput) -> String {
    let tree = out.platform_output.accesskit_update.as_ref().unwrap();
    let node = tree.nodes.iter().find(|(id, _)| *id == tree.focus);
    let label = node.and_then(|(_, node)| node.label());
    label.unwrap_or_default().to_owned()
}

/// The words which are wholly on the screen.
fn words(out: &FullOutput) -> Vec<String> {
    let shapes = out.shapes.iter().filter_map(|shape| match &shape.shape {
        Shape::Text(text) => {
            let rect = crate::text_layout_bounds(text);
            let whole = shape.clip_rect.expand(1.).contains_rect(rect);
            whole.then(|| text.galley.text().to_owned())
        }
        _ => None,
    });
    shapes.collect()
}

fn sees(out: &FullOutput, text: &str) -> bool {
    words(out).iter().any(|word| word == text)
}

fn many_folders() -> FolderSet {
    let titles: Vec<_> = (0..12).map(|i| format!("Папка {i:02}")).collect();
    let folders = titles.iter().map(|title| (title.as_str(), &[][..], PEOPLE));
    lab_folders(&folders.collect::<Vec<_>>())
}

fn refuse(m: &mut Model) {
    m.folders.plan.outdated();
    let mut now = Instant::now();
    for _ in 0..3 {
        let ticket = asked(m, now).unwrap();
        answer(m, ticket, Err(Failure::Server));
        now += PAUSE * 2;
    }
    assert!(m.folders.plan.refused());
}

#[test]
fn the_button_beside_the_tabs_takes_neither_the_open_one_nor_the_focus_away() {
    for id in [2, 13] {
        let mut m = people(3);
        open(&mut m, many_folders(), id);
        m.primary = None;
        let open = format!("Папка {:02}", id - 2);
        let mut screen = Screen::new();
        let out = screen.settle(&mut m);
        assert!(sees(&out, &open) && !sees(&out, "Повторить"));
        assert!((0..40).any(|_| screen.press(&mut m, Key::Tab).0 == open));
        refuse(&mut m);
        let out = screen.settle(&mut m);
        assert!(sees(&out, &open) && sees(&out, "Повторить"));
        assert_eq!(focus(&out), open);
        m.folder_action(Action::Refresh(SCOPE));
        let out = screen.settle(&mut m);
        assert!(sees(&out, &open) && !sees(&out, "Повторить"));
        assert_eq!(focus(&out), open);
    }
}

#[test]
fn the_keyboard_reaches_a_tab_shows_it_and_opens_it() {
    let mut m = people(3);
    open(&mut m, many_folders(), 2);
    m.folder_action(Action::Choose(SCOPE, TabId::All));
    m.primary = None;
    let mut screen = Screen::new();
    screen.settle(&mut m);
    let mut tabs = HashSet::new();
    for _ in 0..40 {
        let (focus, out) = screen.press(&mut m, Key::Tab);
        if focus.starts_with("Папка ") {
            assert!(sees(&out, &focus), "{focus}");
            tabs.insert(focus);
        }
    }
    assert_eq!(tabs.len(), 12);
    let tab = "Папка 05";
    assert!((0..40).any(|_| screen.press(&mut m, Key::Tab).0 == tab));
    assert_eq!(screen.press(&mut m, Key::Enter).0, tab);
    assert_eq!(m.folders.book.selected(SCOPE), Some(TabId::Folder(7)));
}

/// Otherwise the next press of a key would open another folder.
#[test]
fn a_tab_keeps_the_focus_when_another_one_appears_before_it() {
    let mut m = people(3);
    open(&mut m, many_folders(), 2);
    m.primary = None;
    let mut screen = Screen::new();
    let tab = "Папка 05";
    assert!((0..40).any(|_| screen.press(&mut m, Key::Tab).0 == tab));
    m.ingest(SCOPE, Event::FoldersInvalidated);
    let ticket = asked(&mut m, Instant::now()).unwrap();
    answer(&mut m, ticket, Ok(lab_moved_to_front(many_folders(), 10)));
    assert_eq!(focus(&screen.settle(&mut m)), tab);
}

/// The strip does not run through all the tabs again.
#[test]
fn the_open_tab_stays_in_view_while_the_button_comes_and_goes() {
    let mut m = people(3);
    open(&mut m, many_folders(), 8);
    let mut screen = Screen::new();
    screen.settle(&mut m);
    for refused in [true, false] {
        if refused {
            refuse(&mut m);
        } else {
            m.folder_action(Action::Refresh(SCOPE));
        }
        for _ in 0..12 {
            let out = screen.frame(&mut m, vec![]);
            assert_eq!(sees(&out, "Повторить"), refused);
            assert!(sees(&out, "Папка 06"));
        }
    }
}

/// Neither a whole folder nor a part of it hides that some chats wait.
#[test]
fn a_folder_says_that_some_of_its_chats_have_not_come() {
    const WAITS: &str = "Часть чатов папки ещё не загружена";
    for named in [&[1, 901, 902][..], &[901]] {
        let mut m = people(3);
        let named: Vec<_> = named.iter().copied().map(PeerId).collect();
        open(&mut m, lab_ordered_folder(&named), 2);
        assert!(!says(&mut m, WAITS) && !says(&mut m, EMPTY));
        let (ticket, _) = asked_chats(&mut m, Instant::now()).unwrap();
        assert!(
            !says(&mut m, WAITS) && !says(&mut m, EMPTY),
            "they are coming"
        );
        answer_chats(&mut m, ticket, Err(Failure::FloodWait(1800)));
        assert!(says(&mut m, WAITS) && !says(&mut m, EMPTY));
        m.folder_action(Action::Choose(SCOPE, TabId::All));
        assert!(!says(&mut m, WAITS));
    }
}

#[test]
fn an_empty_folder_says_so_while_another_question_waits() {
    let mut m = people(3);
    let groups = Rules {
        contacts: false,
        groups: true,
        ..PEOPLE
    };
    open(&mut m, folder(groups), 2);
    // One doubtful date elsewhere, and its reading is refused once.
    m.ingest(SCOPE, lost(2));
    let now = Instant::now();
    assert!(asked_chats(&mut m, now).is_none());
    let (ticket, _) = asked_chats(&mut m, now + REVISIT).unwrap();
    answer_chats(&mut m, ticket, Err(Failure::Proxy));
    for id in [TabId::All, TabId::Folder(2)] {
        m.folder_action(Action::Choose(SCOPE, id));
    }
    assert!(asked_chats(&mut m, now).is_none());
    assert!(says(&mut m, EMPTY));
}

/// The server has chats 1 to 999, and the first one wrote last.
fn server_page(m: &mut Model, chats: std::ops::RangeInclusive<i64>) {
    let more = *chats.end() < 899;
    let rows = chats.map(|peer| (row(PeerId(peer), false), dated(peer)));
    let (dialogs, facts): (Vec<_>, Vec<_>) = rows.unzip();
    m.ingest(SCOPE, Event::FolderMetadata(facts));
    let archived = false;
    m.ingest(
        SCOPE,
        Event::Dialogs {
            archived,
            dialogs,
            more,
        },
    );
}

fn dated(peer: i64) -> DialogMetadata {
    fact(PeerId(peer), 900_000 - peer as i32)
}

/// A folder of old chats has been open for a moment, and they stand below the
/// first page now.
fn after_a_folder_of_old_chats() -> Model {
    let mut m = people(50);
    m.pages = [DialogPage::More, DialogPage::End];
    let named: Vec<_> = (900..1000).map(PeerId).collect();
    open(&mut m, lab_ordered_folder(&named), 2);
    let (ticket, peers) = asked_chats(&mut m, Instant::now()).unwrap();
    let rows = peers.iter().map(|p| (row(*p, false), dated(p.0))).unzip();
    answer_chats(&mut m, ticket, Ok(rows));
    m.folder_action(Action::Choose(SCOPE, TabId::All));
    assert_eq!(numbers(&mut m).len(), 150);
    m.commands.clear();
    m
}

#[test]
fn the_list_continues_with_its_next_page_and_not_with_the_old_chats_of_a_folder() {
    let mut m = after_a_folder_of_old_chats();
    assert_eq!(numbers(&mut m)[50..52], [900, 901]);
    m.prefetch_dialogs(20..40);
    assert!(m.commands.is_empty(), "there are enough rows below");
    // Among the old chats nothing is missing nearby. Otherwise the whole list
    // would be read while the user looks at them.
    m.prefetch_dialogs(70..90);
    assert!(m.commands.is_empty());
    m.prefetch_dialogs(35..48);
    assert!(matches!(
        m.commands[..],
        [Command::Dialogs { archived: false }]
    ));
    server_page(&mut m, 51..=100);
    assert_eq!(numbers(&mut m)[50..52], [51, 52]);
    m.commands.clear();
    m.prefetch_dialogs(35..48);
    assert!(m.commands.is_empty());
}

#[test]
fn the_end_of_the_list_does_not_read_the_whole_account() {
    let mut m = after_a_folder_of_old_chats();
    let mut screen = Screen::new();
    screen.settle(&mut m);
    // One turn of the wheel to the end, and then nobody touches anything.
    let turn = Input::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(0., -100_000.),
        phase: TouchPhase::Move,
        source: MouseWheelSource::Unknown,
        modifiers: Modifiers::NONE,
    };
    screen.frame(
        &mut m,
        vec![Input::PointerMoved(Pos2::new(200., 400.)), turn],
    );
    let mut pages = 0;
    for _ in 0..200 {
        for command in std::mem::take(&mut m.commands) {
            if let Command::Dialogs { archived: false } = command {
                let first = 51 + 50 * pages;
                server_page(&mut m, first..=(first + 49).min(899));
                pages += 1;
            }
        }
        screen.frame(&mut m, vec![]);
    }
    assert!((1..=2).contains(&pages), "{pages}");
}

/// The order has changed on another device while the user reads further down.
#[test]
fn a_new_order_of_the_pins_moves_the_view_by_no_more_than_its_rows() {
    for pins in [&[5, 1, 2, 3, 4][..], &[5, 6]] {
        let mut m = people(30);
        all_chats(&mut m);
        for peer in [5, 4, 3, 2, 1].map(PeerId) {
            m.ingest(SCOPE, Event::DialogPinned { peer, pinned: true });
        }
        assert_eq!(numbers(&mut m)[..6], [1, 2, 3, 4, 5, 6]);
        // The fifth row is the first on the screen.
        m.capture_dialog_anchor(4. * 60. + 7., 60.);
        let (archived, peers) = (false, pins.iter().copied().map(PeerId).collect());
        m.ingest(SCOPE, Event::PinnedOrder { archived, peers });
        assert_eq!(numbers(&mut m)[..pins.len()], *pins);
        let offset = m.shifted_dialog_offset(60.);
        assert!(offset.is_none_or(|offset| offset >= 240.), "{offset:?}");
    }
    // An old chat loses its pin and goes far down.
    let mut m = people(16);
    all_chats(&mut m);
    for peer in [14, 2, 1].map(PeerId) {
        m.ingest(SCOPE, Event::DialogPinned { peer, pinned: true });
    }
    assert_eq!(numbers(&mut m)[..4], [1, 2, 14, 3]);
    m.capture_dialog_anchor(2. * 60. + 7., 60.);
    let (archived, peers) = (false, [1, 2].map(PeerId).to_vec());
    m.ingest(SCOPE, Event::PinnedOrder { archived, peers });
    assert_eq!(numbers(&mut m)[12..15], [13, 14, 15]);
    assert_eq!(m.shifted_dialog_offset(60.), Some(67.));
}

/// The last change tells where a chat stands which comes later.
#[test]
fn a_pinned_chat_takes_its_place_among_the_pins() {
    let mut m = people(4);
    all_chats(&mut m);
    let (archived, peers) = (false, [901, 1, 902, 2].map(PeerId).to_vec());
    m.ingest(SCOPE, Event::PinnedOrder { archived, peers });
    let mut rows = [902, 901].map(|peer| (row(PeerId(peer), false), dated(peer)));
    for (row, _) in &mut rows {
        row.pinned = true;
    }
    let (ticket, _) = asked_chats(&mut m, Instant::now()).unwrap();
    answer_chats(&mut m, ticket, Ok(rows.clone().into_iter().unzip()));
    assert_eq!(numbers(&mut m), [901, 1, 902, 2, 3, 4]);
    // A page is newer than what has been said before it.
    for order in [[901, 1, 902, 2], [2, 902, 1, 901]] {
        let row = |peer| Dialog {
            pinned: true,
            ..row(PeerId(peer), false)
        };
        let page = Event::Dialogs {
            archived,
            dialogs: order.map(row).to_vec(),
            more: false,
        };
        m.ingest(SCOPE, page);
        assert_eq!(numbers(&mut m)[..4], order);
    }
}

/// What the tabs say to a screen reader.
fn tabs(screen: &mut Screen, m: &mut Model) -> Vec<String> {
    let out = screen.settle(m);
    let tree = out.platform_output.accesskit_update.unwrap();
    let labels = tree.nodes.iter().filter_map(|(_, node)| node.label());
    let labels: Vec<_> = labels.collect();
    let tab = |title| {
        let whole = |label: &&&str| {
            let rest = label.strip_prefix(title);
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(", "))
        };
        labels.iter().find(whole).map(|label| (*label).to_owned())
    };
    ["Все чаты", "Все", "Люди"]
        .into_iter()
        .filter_map(tab)
        .collect()
}

fn unread(m: &mut Model, id: i64, count: u32) {
    let peer = PeerId(id);
    let i = m.indices[&peer];
    m.dialogs[i].unread = count;
    // Any event may have changed it.
    m.ingest(SCOPE, Event::FolderMetadata(vec![]));
}

#[test]
fn a_tab_has_the_number_of_its_unread_chats() {
    let mut m = people(5);
    let people = Rules {
        exclude_archived: true,
        ..PEOPLE
    };
    let named = [PeerId(1), PeerId(2), PeerId(3)];
    let folders = [("Все", &[][..], PEOPLE), ("Люди", &named[..], people)];
    let ticket = asked(&mut m, Instant::now()).unwrap();
    answer(&mut m, ticket, Ok(lab_folders(&folders)));
    m.primary = None;
    let mut screen = Screen::new();
    assert_eq!(tabs(&mut screen, &mut m), ["Все чаты", "Все", "Люди"]);

    // Chats count, not messages, and a mark counts as well.
    unread(&mut m, 4, 70);
    let marked = Some(true);
    let peer = PeerId(5);
    m.ingest(SCOPE, Event::DialogUnreadMark { peer, marked });
    let two = ["Все чаты", "Все", "Люди"].map(|tab| format!("{tab}, 2 непрочитанных чата"));
    assert_eq!(tabs(&mut screen, &mut m), two);

    // The archive is a place of its own, but a folder can name a chat there.
    for id in [3, 4] {
        m.ingest(
            SCOPE,
            Event::Archived {
                peer: PeerId(id),
                archived: true,
            },
        );
    }
    unread(&mut m, 3, 1);
    let now = [
        "Все чаты, 1 непрочитанный чат",
        "Все, 3 непрочитанных чата",
        "Люди, 2 непрочитанных чата",
    ];
    assert_eq!(tabs(&mut screen, &mut m), now);

    // Nobody can read a chat which the account has lost, and the list has a
    // supergroup instead of the group which it was before.
    let i = m.indices[&PeerId(3)];
    let one = ["Все чаты", "Все", "Люди"].map(|tab| format!("{tab}, 1 непрочитанный чат"));
    for gone in [GroupInfo::Unavailable, GroupInfo::Migrated] {
        m.dialogs[i].group = Some(std::sync::Arc::new(gone));
        for count in [1, 0] {
            unread(&mut m, 4, count);
        }
        assert_eq!(tabs(&mut screen, &mut m), one);
    }
}

/// The fill and the line of the number on the first tab.
fn pill(out: &FullOutput) -> Option<[eframe::egui::Color32; 2]> {
    let pill = |shape: &eframe::egui::epaint::ClippedShape| match &shape.shape {
        Shape::Rect(rect) if rect.rect.height() == 18. => Some([rect.fill, rect.stroke.color]),
        _ => None,
    };
    out.shapes.iter().find_map(pill)
}

#[test]
fn a_number_has_no_fill_until_one_of_its_chats_gets_the_sound_back() {
    const NONE: eframe::egui::Color32 = eframe::egui::Color32::TRANSPARENT;
    let mut m = people(3);
    for id in [1, 2] {
        let end = UnixTime::new(1_000 + 100 * id).unwrap();
        let i = m.indices[&PeerId(id)];
        m.dialogs[i].mute = DialogMute::Explicit(MuteSetting::Until(end));
        m.dialogs[i].unread = 1;
    }
    all_chats(&mut m);
    m.primary = None;
    let mut screen = Screen::new();
    let p = screen.s.theme.palette(false);
    let out = screen.settle(&mut m);
    // The open tab has a fill of its own.
    assert_eq!(pill(&out), Some([NONE, p.text]));
    m.folder_action(Action::Choose(SCOPE, TabId::Folder(2)));
    let out = screen.settle(&mut m);
    assert_eq!(pill(&out), Some([NONE, p.muted]));
    m.folder_action(Action::Choose(SCOPE, TabId::All));
    screen.s.theme.loud_folders = true;
    assert_eq!(tabs(&mut screen, &mut m)[0], "Все чаты");
    // No event tells this, only the time.
    m.clock.set(1_100, Instant::now());
    assert_eq!(
        tabs(&mut screen, &mut m)[0],
        "Все чаты, 1 непрочитанный чат"
    );
    screen.s.theme.loud_folders = false;
    let out = screen.settle(&mut m);
    assert_eq!(pill(&out), Some([p.primary, NONE]));
    assert_eq!(
        tabs(&mut screen, &mut m)[0],
        "Все чаты, 2 непрочитанных чата"
    );
}

#[test]
fn without_the_tab_of_all_chats_the_first_folder_is_open() {
    let mut m = people(5);
    m.primary = None;
    let mut screen = Screen::new();
    screen.s.theme.hide_all_chats = true;
    // There are no folders yet.
    screen.settle(&mut m);
    assert_eq!(shown(&m).len(), 5);
    let named = [PeerId(1), PeerId(2)];
    let both = || {
        let folders = [("Люди", &named[..], Rules::default()), ("Все", &[], PEOPLE)];
        lab_folders(&folders)
    };
    let ticket = asked(&mut m, Instant::now()).unwrap();
    answer(&mut m, ticket, Ok(both()));
    let open = |m: &Model| m.folders.book.selected(SCOPE);
    assert_eq!(tabs(&mut screen, &mut m), ["Все", "Люди"]);
    assert_eq!(open(&m), Some(TabId::Folder(2)));
    assert_eq!(shown(&m).len(), 2);

    // The choice of the person holds, and so does the archive.
    m.folder_action(Action::Choose(SCOPE, TabId::Folder(3)));
    screen.settle(&mut m);
    assert_eq!(open(&m), Some(TabId::Folder(3)));
    m.select_folder(true);
    screen.settle(&mut m);
    assert!(m.archived && open(&m) == Some(TabId::All));
    m.select_folder(false);
    screen.settle(&mut m);
    assert_eq!(open(&m), Some(TabId::Folder(2)));

    // The open folder is deleted on another device, and then the last one.
    m.ingest(SCOPE, Event::FoldersInvalidated);
    let ticket = asked(&mut m, Instant::now()).unwrap();
    answer(&mut m, ticket, Ok(lab_folders(&[])));
    assert!(tabs(&mut screen, &mut m).is_empty());
    assert_eq!(shown(&m).len(), 5);

    screen.s.theme.hide_all_chats = false;
    m.ingest(SCOPE, Event::FoldersInvalidated);
    let ticket = asked(&mut m, Instant::now()).unwrap();
    answer(&mut m, ticket, Ok(both()));
    assert_eq!(tabs(&mut screen, &mut m), ["Все чаты", "Все", "Люди"]);
    assert_eq!(open(&m), Some(TabId::All));
}

#[test]
fn the_keyboard_goes_from_one_folder_to_the_next() {
    const DOWN: Key = Key::ArrowDown;
    const UP: Key = Key::ArrowUp;
    let chord = Modifiers::COMMAND | Modifiers::CTRL | Modifiers::SHIFT;
    let mut m = people(5);
    let (first, second) = ([PeerId(1)], [PeerId(2), PeerId(3)]);
    let (first, second) = (&first[..], &second[..]);
    let folders = [
        ("Работа", first, Rules::default()),
        ("Друзья", second, Rules::default()),
    ];
    let ticket = asked(&mut m, Instant::now()).unwrap();
    answer(&mut m, ticket, Ok(lab_folders(&folders)));
    let mut screen = Screen::new();
    screen.settle(&mut m);
    let go = |screen: &mut Screen, m: &mut Model, key| {
        screen.chord(m, key, chord);
        (m.folders.book.selected(SCOPE).unwrap(), m.primary)
    };
    let (work, friends) = (TabId::Folder(2), TabId::Folder(3));
    let chat = m.primary;
    assert!(chat.is_some());
    // It stops at both ends, and the open chat stays.
    assert_eq!(go(&mut screen, &mut m, UP), (TabId::All, chat));
    assert_eq!(go(&mut screen, &mut m, DOWN), (work, chat));
    assert_eq!(go(&mut screen, &mut m, DOWN), (friends, chat));
    assert_eq!(go(&mut screen, &mut m, DOWN), (friends, chat));
    assert_eq!(go(&mut screen, &mut m, UP), (work, chat));
    // A hidden tab is no aim.
    screen.s.theme.hide_all_chats = true;
    assert_eq!(go(&mut screen, &mut m, UP), (work, chat));
    screen.s.theme.hide_all_chats = false;
    assert_eq!(go(&mut screen, &mut m, UP), (TabId::All, chat));
    // In a text these keys select lines.
    let field = crate::chat_keys::composer_id(SCOPE, chat.unwrap());
    screen.ctx.memory_mut(|mem| mem.request_focus(field));
    assert_eq!(go(&mut screen, &mut m, DOWN), (TabId::All, chat));
    screen.ctx.memory_mut(|mem| mem.surrender_focus(field));
    // But the filter of the list has none as long as it is empty.
    let field = crate::chat_keys::list_id(SCOPE);
    screen.ctx.memory_mut(|mem| mem.request_focus(field));
    assert_eq!(go(&mut screen, &mut m, DOWN), (work, chat));
    m.filter = "чат".into();
    assert_eq!(go(&mut screen, &mut m, DOWN), (work, chat));
    m.filter.clear();
    assert!(screen.ctx.memory(|mem| mem.has_focus(field)));
    screen.ctx.memory_mut(|mem| mem.surrender_focus(field));
    // The search stands in place of the tabs.
    m.global_search.open();
    screen.settle(&mut m);
    for text in [true, false] {
        if !text {
            let field = crate::chats::global_search::query_id();
            screen.ctx.memory_mut(|mem| mem.surrender_focus(field));
        }
        assert_eq!(go(&mut screen, &mut m, DOWN), (work, chat));
    }
    m.global_search.close();
    screen.settle(&mut m);
    // From the archive it goes on to the first folder.
    m.select_folder(true);
    assert_eq!(go(&mut screen, &mut m, DOWN), (work, None));
    assert!(!m.archived);

    // With Premium the tab of all chats can stand anywhere, hidden or not.
    for place in 0..3 {
        m.ingest(SCOPE, Event::FoldersInvalidated);
        let ticket = asked(&mut m, Instant::now()).unwrap();
        answer(&mut m, ticket, Ok(lab_all_at(lab_folders(&folders), place)));
        screen.s.theme.hide_all_chats = true;
        m.folder_action(Action::Choose(SCOPE, work));
        screen.settle(&mut m);
        let steps = [DOWN, DOWN, UP, UP].map(|key| go(&mut screen, &mut m, key).0);
        assert_eq!(steps, [friends, friends, work, work], "{place}");
    }
}

/// Nothing of this comes as an event.
#[test]
fn a_number_goes_when_the_chat_is_read_here_or_its_message_expires() {
    const END: i32 = 1_900_000_010;
    for way in 0..3 {
        let mut m = people(3);
        all_chats(&mut m);
        m.primary = None;
        let peer = PeerId(1);
        if way == 2 {
            let Event::Message(mut message) = text(peer, 500, 950_000) else {
                unreachable!()
            };
            message.extra.expires = Some(END);
            m.ingest(SCOPE, Event::Message(message));
            m.clock.set(END - 10, Instant::now());
        } else {
            // It stands for a message which has gone meanwhile.
            let i = m.indices[&peer];
            m.dialogs[i].read_inbox_max_id = m.dialogs[i].top_message;
            unread(&mut m, 1, 1);
        }
        let mut screen = Screen::new();
        assert_eq!(
            tabs(&mut screen, &mut m),
            ["Все чаты, 1 непрочитанный чат"],
            "{way}"
        );
        match way {
            0 => m.mark_read(peer, m.dialog(peer).unwrap().top_message),
            1 => m.open(peer),
            _ => {
                m.clock.set(END, Instant::now());
                m.expire();
            }
        }
        assert_eq!(tabs(&mut screen, &mut m), ["Все чаты"], "{way}");
    }
}

#[test]
fn numbers_do_not_push_a_tab_out_of_view() {
    let titles: Vec<_> = (2..22).map(|i| format!("Папка {i:02}")).collect();
    let set: Vec<_> = titles
        .iter()
        .map(|t| (t.as_str(), &[][..], PEOPLE))
        .collect();
    for id in [2, 11, 21] {
        let mut m = people(30);
        open(&mut m, lab_folders(&set), id);
        m.primary = None;
        let mut screen = Screen::new();
        let held = if id == 2 {
            // Here the focus is somewhere behind the open tab.
            screen.settle(&mut m);
            let seven = |_| screen.press(&mut m, Key::Tab).0 == titles[5];
            assert!((0..60).any(seven));
            &titles[5]
        } else {
            &titles[id as usize - 2]
        };
        for read in [0, 1, 12, 30, 1, 0] {
            for peer in 1..=30 {
                unread(&mut m, peer, u32::from(peer <= read));
            }
            let out = screen.settle(&mut m);
            assert!(sees(&out, held), "{held} with {read}");
        }
    }
}
