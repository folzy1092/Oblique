//! Every place that shows a chat, drawn with everything hidden.
use super::*;
use crate::actions::{Change, Operation};
use crate::chat_keys;
use eframe::egui::{Event, PointerButton, Vec2, accesskit::Role};
use oblique_telegram::{
    Author, Byline, Event as Telegram, GroupDetails, Headers, Kind, Reply, Target,
};

const GROUP: PeerId = PeerId(-1_000_000_000_003);
const CHANNEL: PeerId = PeerId(-1_000_000_000_004);

struct Screen {
    ctx: Context,
    m: Model,
    s: Settings,
    size: Vec2,
    time: f64,
    /// Readable texts of the last frame, painted and for screen readers.
    text: Vec<String>,
    /// Buttons and labels which are not disabled.
    spots: Vec<(String, Rect)>,
    saved: bool,
}

fn group(kind: GroupKind) -> std::sync::Arc<GroupInfo> {
    GroupInfo::Active(GroupDetails {
        kind,
        members: Some(7),
        role: None,
        protected: false,
        admin: Box::new([]),
        personal: None,
        defaults: None,
        community: false,
    })
    .into()
}

impl Screen {
    fn new(bits: u32) -> Self {
        let mut m = Model::new(Scope {
            account: AccountId(1),
            generation: 1,
        });
        fixture::load(&mut m, 6, 0);
        let mut dialogs = std::mem::take(&mut m.dialogs);
        dialogs[2].peer = GROUP;
        dialogs[2].group = Some(group(GroupKind::Supergroup));
        dialogs[3].peer = CHANNEL;
        dialogs[3].group = Some(group(GroupKind::Broadcast));
        for (i, d) in dialogs.iter_mut().enumerate() {
            d.title = format!("Имя-секрет-{i}");
            d.preview = format!("Превью-секрет-{i}");
        }
        m.indices.clear();
        m.filtered.clear();
        let more = false;
        m.ingest(
            m.scope,
            Telegram::Dialogs {
                archived: false,
                dialogs,
                more,
            },
        );
        for peer in [PEER, GROUP, CHANNEL] {
            m.open(peer);
            fixture::populate(&mut m, peer, 4);
            let t = m.timelines.get_mut(&peer).unwrap();
            t.passive = true;
            for row in &mut t.rows {
                row.text = format!("Текст-секрет {}", row.id.0);
                if peer != PEER {
                    row.byline = Byline {
                        group: 9,
                        author: Some(Author {
                            name: "Автор-секрет".into(),
                            color: 1,
                        }),
                        ..Default::default()
                    };
                }
            }
        }
        // Kinds and service lines say as much as a text does.
        let kind = |m: &mut Model, peer, kind| {
            let rows = &mut m.timelines.get_mut(&peer).unwrap().rows;
            rows[3].text_kind = oblique_telegram::TextKind::Other;
            rows[3].extra.kind = kind;
        };
        let name = "Файл-секрет.pdf".into();
        kind(&mut m, PEER, Kind::File { name });
        kind(&mut m, GROUP, Kind::Service("Автор-секрет здесь".into()));
        let name = "Песня-секрет".into();
        kind(&mut m, CHANNEL, Kind::Audio { name });
        for peer in [PEER, GROUP, CHANNEL] {
            let rows = &mut m.timelines.get_mut(&peer).unwrap().rows;
            for (i, quote) in [(1, None), (2, Some("Цитата-секрет".into()))] {
                rows[i].extra.above = Some(std::sync::Arc::new(Headers {
                    reply: Some(Reply {
                        to: Target::Here(MessageId(1)),
                        quote,
                        spare: false,
                    }),
                    forward: Some(Author {
                        name: "Источник-секрет".into(),
                        color: 2,
                    }),
                    copied: true,
                }));
            }
        }
        m.primary = Some(PEER);
        m.secondary = None;
        m.drafts.insert(GROUP.0, "Черновик-секрет".into());
        m.commands.clear();
        let mut s = Settings {
            quick: true,
            profile: true,
            ..Default::default()
        };
        s.theme.streamer.set(bits, true);
        Self {
            ctx: Context::default(),
            m,
            s,
            size: vec2(1180., 760.),
            time: 10.,
            text: vec![],
            spots: vec![],
            saved: false,
        }
    }

    fn draw(&mut self, events: Vec<Event>) {
        self.ctx.enable_accesskit();
        // Long enough for a tooltip after two frames.
        self.time += 0.4;
        let input = RawInput {
            focused: true,
            time: Some(self.time),
            events,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            ..Default::default()
        };
        let p = self.s.theme.palette(false);
        let (ctx, m, s) = (self.ctx.clone(), &mut self.m, &mut self.s);
        let mut saved = false;
        let out = ctx.run_ui(input, |ui| {
            p.apply(ui);
            let route = chats::render(ui, m, s, p, &mut Default::default());
            saved |= matches!(route, Some(chats::Route::Save));
            crate::actions::confirm(&ctx, m, p);
            chats::deletion::show(&ctx, m, p);
        });
        self.saved |= saved;
        self.text.clear();
        for clipped in &out.shapes {
            if let Shape::Text(t) = &clipped.shape {
                self.text.push(t.galley.text().to_owned());
            }
        }
        let tree = out.platform_output.accesskit_update.as_ref().unwrap();
        self.spots.clear();
        for (_, node) in &tree.nodes {
            for text in [node.label(), node.value(), node.description()] {
                self.text.extend(text.map(str::to_owned));
            }
            if matches!(node.role(), Role::Button | Role::Label)
                && !node.is_disabled()
                && let Some(b) = node.bounds()
            {
                self.spots.push((
                    // egui names a label by its value.
                    node.label().or(node.value()).unwrap_or_default().to_owned(),
                    Rect::from_min_max(
                        Pos2::new(b.x0 as f32, b.y0 as f32),
                        Pos2::new(b.x1 as f32, b.y1 as f32),
                    ),
                ));
            }
        }
        out.drop_without_applying_deltas();
    }

    fn settle(&mut self) {
        for _ in 0..3 {
            self.draw(vec![]);
        }
    }

    fn click(&mut self, label: &str) {
        self.press(label, PointerButton::Primary);
    }

    fn press(&mut self, label: &str, button: PointerButton) {
        let found = self.spots.iter().find(|(text, _)| text == label);
        let (_, rect) = found.unwrap_or_else(|| panic!("no button {label}"));
        let pos = rect.center();
        let press = |pressed| Event::PointerButton {
            pos,
            pressed,
            button,
            modifiers: Default::default(),
        };
        self.draw(vec![Event::PointerMoved(pos), press(true)]);
        self.draw(vec![press(false)]);
        self.draw(vec![]);
    }

    fn secrets(&self) -> Vec<&String> {
        // "И" is the letter on the avatar of every chat here.
        let secret = |t: &&String| t.contains("секрет") || *t == "И";
        self.text.iter().filter(secret).collect()
    }
}

type Setup = fn(&mut Screen);

/// The name, what to open, and a text which proves that it is open.
const PLACES: [(&str, Setup); 14] = [
    ("chat", |_| ()),
    ("list without names in the quick row", |x| {
        x.s.theme.quick_names = false;
        x.s.compact = true;
    }),
    ("narrow list", |x| {
        x.size = vec2(500., 600.);
        x.m.primary = None;
    }),
    ("group", |x| {
        // What the user types stays visible in the field itself.
        x.m.drafts.remove(&GROUP.0);
        x.m.primary = Some(GROUP);
    }),
    ("channel", |x| x.m.primary = Some(CHANNEL)),
    ("split", |x| {
        x.size = vec2(1500., 760.);
        x.m.drafts.remove(&GROUP.0);
        x.m.secondary = Some(GROUP);
    }),
    ("search", |x| {
        chat_keys::show_search(&x.ctx, x.m.scope, PEER, true);
        let t = x.m.timelines.get_mut(&PEER).unwrap();
        t.results = t.rows.iter().cloned().collect();
        t.search.shown = true;
    }),
    ("details", |x| {
        x.size = vec2(700., 700.);
        x.m.details = Some((PEER, eframe::egui::Id::unique("screen")));
    }),
    ("forward", |x| {
        chats::forward::begin(&mut x.m, PEER, MessageId(1));
        assert!(x.m.forward.is_some());
    }),
    ("question before a forward", |x| {
        x.m.notify_defaults.owner = Some(PeerId(6));
        x.m.drafts.remove(&GROUP.0);
        x.m.primary = Some(GROUP);
        chats::forward::begin(&mut x.m, GROUP, MessageId(1));
        x.settle();
        x.click("Избранное");
        assert!(x.m.forward.as_ref().is_some_and(|f| f.asks()));
    }),
    ("forward which waits", |x| {
        x.m.ingest(
            x.m.scope,
            Telegram::ForwardPending {
                request: None,
                peer: PEER,
                random_id: 1,
                left: 3,
                options: Default::default(),
            },
        );
    }),
    ("pending", |x| {
        x.m.ingest(
            x.m.scope,
            Telegram::Pending {
                reply_to: Some(MessageId(1)),
                options: Default::default(),
                request: None,
                peer: PEER,
                random_id: 1,
                text: "Очередь-секрет".into(),
            },
        );
    }),
    ("delete", |x| {
        chats::deletion::ask(&mut x.m, PEER, MessageId(4));
        assert!(x.m.deletion.is_some());
    }),
    ("replace", |x| change(x, Operation::Replace)),
];

fn change(x: &mut Screen, operation: Operation) {
    let rows = &x.m.timelines[&PEER].rows;
    let row = rows.iter().find(|row| row.outgoing).unwrap().clone();
    x.m.change = Change::new(x.m.scope, &row, operation);
    assert!(x.m.change.is_some());
}

#[test]
fn no_place_shows_a_hidden_chat() {
    for (name, setup) in PLACES {
        // Without the mode every place shows more than the bare chat does, or
        // the check below would prove nothing.
        let mut x = Screen::new(0);
        setup(&mut x);
        x.settle();
        assert!(!x.secrets().is_empty(), "{name} is not on the screen");
        for bits in [MODE | EVERYWHERE | CHANNELS, MODE | FULL] {
            let mut x = Screen::new(bits);
            setup(&mut x);
            x.settle();
            assert!(x.secrets().is_empty(), "{name}: {:?}", x.secrets());
        }
    }
}

#[test]
fn each_part_is_hidden_by_its_own_choice() {
    const LETTER: &str = "И";
    let kinds = PRIVATE | BOTS | GROUPS | CHANNELS;
    for (part, hidden, visible) in [
        (AVATARS, &[LETTER][..], "Имя-секрет-1"),
        (NAMES, &["Имя-секрет", LETTER], "Превью-секрет-1"),
        (
            TEXTS,
            &["Превью-секрет", "Черновик-секрет", "Текст-секрет"],
            "Имя-секрет-1",
        ),
    ] {
        let mut x = Screen::new(MODE | EVERYWHERE);
        x.s.theme.streamer.set(kinds, false);
        x.s.theme.streamer.set(kinds & part, true);
        x.settle();
        let has = |part: &str| {
            let same = |t: &String| t == part || part != LETTER && t.contains(part);
            x.text.iter().any(same)
        };
        assert!(has(visible), "{visible}");
        for text in hidden {
            assert!(!has(text), "{text}: {:?}", x.text);
        }
    }
}

#[test]
fn a_wholly_hidden_row_has_no_unread_count() {
    for (bits, shown) in [(0, true), (MODE | FULL, false)] {
        let mut x = Screen::new(bits);
        x.s.profile = false;
        for d in &mut x.m.dialogs {
            d.unread = 731;
        }
        x.settle();
        assert_eq!(x.text.iter().any(|t| t == "731"), shown);
    }
}

#[test]
fn hints_under_the_pointer_show_nothing_hidden() {
    let mut x = Screen::new(MODE | FULL);
    x.settle();
    for (label, rect) in x.spots.clone() {
        x.draw(vec![Event::PointerMoved(rect.center())]);
        x.settle();
        assert!(x.secrets().is_empty(), "{label}: {:?}", x.secrets());
    }
}

#[test]
fn an_anonymous_administrator_does_not_give_the_group_away() {
    // Groups are hidden, people are not. Such an author is the group itself.
    let mut x = Screen::new(MODE | EVERYWHERE);
    x.s.theme.streamer.set((PRIVATE | BOTS) & NAMES, false);
    x.m.primary = Some(GROUP);
    let title = x.m.dialog(GROUP).unwrap().title.clone();
    for row in &mut x.m.timelines.get_mut(&GROUP).unwrap().rows {
        row.byline.author.as_mut().unwrap().name = title.as_str().into();
    }
    x.settle();
    assert!(!x.text.iter().any(|t| t.contains(&title)), "{:?}", x.text);
}

#[test]
fn the_menu_of_a_hidden_message_makes_no_snapshot() {
    for (bits, label, allowed) in [
        (0, "Текст-секрет 1", true),
        (MODE | FULL, "Скрытое сообщение", false),
    ] {
        let mut x = Screen::new(bits);
        x.settle();
        x.press(label, PointerButton::Secondary);
        let offers = ["Ответить", "Снимок сообщения…"]
            .map(|label| x.spots.iter().any(|(text, _)| text == label));
        assert_eq!(offers, [true, allowed]);
        if allowed {
            x.click("Снимок сообщения…");
            x.settle();
            assert!(x.m.shot.is_some());
            x.s.theme.streamer.0 = MODE | FULL;
            x.settle();
            assert!(x.m.shot.is_none(), "an open snapshot outlived the mode");
        }
    }
}

#[test]
fn nothing_is_forwarded_to_a_chat_whose_name_is_hidden() {
    let numbered = |x: &Screen| {
        x.text
            .iter()
            .any(|t| t.contains("ID 2") || t.starts_with("2 · "))
    };
    let explained = |x: &Screen| x.text.iter().any(|t| t.starts_with("Имена скрыты режимом"));
    let mut x = Screen::new(MODE | FULL);
    chats::forward::begin(&mut x.m, PEER, MessageId(1));
    x.settle();
    assert!(explained(&x) && !numbered(&x), "{:?}", x.text);
    assert!(x.secrets().is_empty(), "{:?}", x.secrets());

    x.s.theme.streamer.set(MODE, false);
    // The window grows to the length of the list.
    for _ in 0..4 {
        x.settle();
    }
    assert!(!explained(&x));
    let target = x.spots.iter().find(|(text, _)| text.starts_with("2 · "));
    let target = target.expect("a chat to forward to").0.clone();
    x.click(&target);
    x.settle();
    assert!(numbered(&x) && x.spots.iter().any(|(text, _)| text == "Переслать"));

    // Turned on over the question, which can no longer be checked.
    x.s.theme.streamer.set(MODE, true);
    x.settle();
    assert!(explained(&x) && !numbered(&x), "{:?}", x.text);
    assert!(!x.spots.iter().any(|(text, _)| text == "Переслать"));
    assert!(x.secrets().is_empty(), "{:?}", x.secrets());
}

#[test]
fn each_kind_of_chat_is_hidden_from_the_recipients_by_itself() {
    let listed = |x: &Screen| {
        let number = |peer: i64| x.text.iter().any(|t| t.starts_with(&format!("{peer} · ")));
        let saved = x.text.iter().any(|t| t == "Избранное");
        [number(2), number(GROUP.0), number(CHANNEL.0), saved]
    };
    let own = |x: &mut Screen| x.m.notify_defaults.owner = Some(PeerId(6));
    for (names, shown) in [
        (0, [true; 4]),
        (GROUPS, [true, false, true, true]),
        (CHANNELS, [true, true, false, true]),
        (PRIVATE, [false, true, true, true]),
        (FULL, [false, false, false, true]),
    ] {
        let part = if names == FULL { FULL } else { names & NAMES };
        let mut x = Screen::new(0);
        own(&mut x);
        // The channel takes messages from its author.
        let GroupInfo::Active(mut details) = GroupInfo::clone(&group(GroupKind::Broadcast)) else {
            unreachable!()
        };
        details.role = Some(oblique_telegram::GroupRole::Owner);
        let channel = x.m.dialogs.iter_mut().find(|d| d.peer == CHANNEL);
        channel.unwrap().group = Some(GroupInfo::Active(details).into());
        let streamer = &mut x.s.theme.streamer;
        streamer.set(MODE | EVERYWHERE, true);
        streamer.set(FULL | PRIVATE | BOTS | GROUPS | CHANNELS, false);
        streamer.set(part, true);
        chats::forward::begin(&mut x.m, PEER, MessageId(1));
        x.settle();
        assert_eq!(listed(&x), shown, "{part:x}");
    }
    // Saved Messages say nothing about anybody, so their question stays. But
    // nobody could tell what would go.
    let mut x = Screen::new(0);
    own(&mut x);
    chats::forward::begin(&mut x.m, PEER, MessageId(1));
    x.settle();
    x.click("Избранное");
    x.s.theme.streamer.set(MODE | FULL, true);
    x.settle();
    assert!(x.m.forward.as_ref().is_some_and(|f| f.asks()));
    assert!(x.secrets().is_empty(), "{:?}", x.secrets());
    assert!(!x.text.iter().any(|t| t == "Переслать"));
    x.s.theme.streamer.set(MODE, false);
    x.settle();
    x.click("Переслать");
    assert!(x.m.commands.iter().any(|c| matches!(
        c,
        oblique_telegram::Command::Forward {
            destination: PeerId(6),
            ..
        }
    )));
}

#[test]
fn the_rail_button_ends_the_mode_once_and_never_covers_another() {
    const END: &str = "Выключить режим стримера";
    let mut x = Screen::new(MODE | EVERYWHERE);
    x.settle();
    x.click(END);
    assert!(x.saved && !x.s.theme.streamer.on());
    assert!(x.s.theme.streamer.switch(EVERYWHERE));
    assert!(!x.spots.iter().any(|(text, _)| text == END));

    x.s.theme.streamer.set(MODE, true);
    x.m.primary = None;
    let mut shown = [false; 2];
    for height in (250..=600).step_by(10) {
        x.size = vec2(420., height as f32);
        x.settle();
        let end = x.spots.iter().find(|(text, _)| text == END);
        shown[usize::from(end.is_some())] = true;
        let Some((_, end)) = end else { continue };
        for (text, rect) in x.spots.iter().filter(|(text, _)| text != END) {
            let common = rect.intersect(*end);
            assert!(!common.is_positive(), "{height}: {text}");
        }
    }
    assert_eq!(shown, [true; 2]);
}

#[cfg(feature = "lab")]
#[test]
fn a_hidden_picture_opens_neither_by_a_click_nor_after_the_mode_is_turned_on() {
    let mut x = Screen::new(MODE | FULL);
    crate::attachment::fixture::install(&mut x.m, PEER);
    x.settle();
    x.click("Скрытое сообщение");
    assert!(x.m.save_document.is_none() && !asked(&x.m));
    // The details beside the chat do not lead to the file either.
    x.settle();
    let listed = |x: &Screen| x.text.iter().any(|t| t == "В загруженной истории");
    assert!(!listed(&x));

    x.s.theme.streamer.set(MODE, false);
    x.settle();
    assert!(listed(&x));
    let row = &x.m.timelines[&PEER].rows;
    let caption = row.iter().rfind(|r| r.document.is_some()).unwrap();
    let caption = caption.text.clone();
    let label = x.spots.iter().find(|(text, _)| text.contains(&caption));
    let label = label.expect("the picture is visible").0.clone();
    x.click(&label);
    let asked = x.m.commands.pop().expect("a visible picture must open");
    let oblique_telegram::Command::Download {
        document, ticket, ..
    } = &asked
    else {
        panic!("not a download")
    };
    crate::attachment::fixture::deliver(&mut x.m, document, ticket);
    x.s.theme.streamer.set(MODE, true);
    for _ in 0..200 {
        x.draw(vec![]);
        assert!(!x.text.iter().any(|t| t.contains("320 × 180")));
        if x.m.save_document.is_none() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("the picture is still waiting to be shown");
}

#[test]
fn a_hidden_poll_opens_neither_by_a_click_nor_stays_open_after_the_mode_is_turned_on() {
    let mut x = Screen::new(MODE | FULL);
    x.m.ingest(x.m.scope, Telegram::Owner(PeerId(5)));
    #[cfg(feature = "lab")]
    {
        x.m.offline_fixture = false;
    }
    let row = x.m.timelines.get_mut(&PEER).unwrap().rows.back_mut();
    let row = row.unwrap();
    row.text_kind = oblique_telegram::TextKind::Poll;
    row.text = "Опрос · Открыть".into();
    x.settle();
    x.click("Скрытое сообщение");
    assert!(x.m.poll.is_none() && !asked(&x.m));

    x.s.theme.streamer.set(MODE, false);
    x.settle();
    let label = x.spots.iter().find(|(text, _)| text.contains("Опрос"));
    let label = label.expect("the poll is visible").0.clone();
    x.click(&label);
    assert!(x.m.poll.is_some());
    assert!(matches!(
        x.m.commands.pop(),
        Some(oblique_telegram::Command::OpenPoll { .. })
    ));
    x.settle();
    assert!(x.m.poll.is_some());
    x.s.theme.streamer.set(MODE, true);
    x.draw(vec![]);
    assert!(x.m.poll.is_none());
}

#[test]
fn a_message_being_prepared_and_a_pair_of_drafts_stay_hidden() {
    let shown = |x: &Screen, text: &str| x.text.iter().any(|t| t.contains(text));
    for (bits, hidden) in [(0, false), (MODE | EVERYWHERE, true), (MODE | FULL, true)] {
        let mut x = Screen::new(bits);
        let ctx = x.ctx.clone();
        x.m.update_composer(&ctx, PEER, "Отправка-секрет".into());
        x.m.request_send(PEER);
        x.m.confirm_send();
        x.settle();
        assert!(shown(&x, "Подготовка…"));
        assert_eq!(shown(&x, "Отправка-секрет"), !hidden);

        let mut x = Screen::new(bits);
        x.m.drafts.insert(PEER.0, "Первый-секрет".into());
        x.m.resume.view.set_second(PEER, "Второй".into());
        x.settle();
        x.click("Выбрать черновик");
        x.settle();
        assert_eq!(shown(&x, "Первый-секрет"), !hidden);
        // Nothing can be deleted unseen.
        assert_eq!(shown(&x, "Удалить первый"), !hidden);
        assert_eq!(shown(&x, "Тексты скрыты"), hidden);
    }
}
