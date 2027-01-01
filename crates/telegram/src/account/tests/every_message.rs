// SPDX-License-Identifier: GPL-3.0-or-later
//! OB-EVERY-MESSAGE-01. No message disappears without a row, a preview and an
//! event. Synthetic TL only; no test asks for a file.
use super::*;
use crate::content;
use crate::{Kind, Message, TextKind, authors::Names};
use e::{DocumentAttribute as A, MessageAction as S, MessageMedia as M};

mod copies;
mod delivery;
mod pictures;
mod sharing;

const PEER: PeerId = PeerId(6);

fn row(m: t::Message) -> Message {
    chats::project(m.into(), None).unwrap().unwrap()
}

pub(super) fn with(media: M) -> t::Message {
    let mut m = text(20);
    m.message.clear();
    m.media = Some(media);
    m
}

pub(super) fn document(attributes: Vec<A>) -> t::MessageMediaDocument {
    let mut media = t::MessageMediaDocument::from_bytes(&[0; 4]).unwrap();
    media.document = Some(
        t::Document {
            id: 1,
            access_hash: 1,
            file_reference: vec![1],
            date: 1,
            mime_type: "application/octet-stream".into(),
            size: 10,
            thumbs: None,
            video_thumbs: None,
            dc_id: 1,
            attributes,
        }
        .into(),
    );
    media
}

pub(super) fn video(seconds: f64, round: bool) -> A {
    t::DocumentAttributeVideo {
        round_message: round,
        supports_streaming: false,
        nosound: false,
        duration: seconds,
        w: 1,
        h: 1,
        preload_prefix_size: None,
        video_start_ts: None,
        video_codec: None,
    }
    .into()
}

pub(super) fn audio(voice: bool, title: Option<&str>, performer: Option<&str>) -> A {
    t::DocumentAttributeAudio {
        voice,
        duration: 12,
        title: title.map(Into::into),
        performer: performer.map(Into::into),
        waveform: None,
    }
    .into()
}

pub(super) fn file_name(name: &str) -> A {
    t::DocumentAttributeFilename {
        file_name: name.into(),
    }
    .into()
}

pub(super) fn sticker(alt: &str) -> A {
    t::DocumentAttributeSticker {
        mask: false,
        alt: alt.into(),
        stickerset: e::InputStickerSet::Empty,
        mask_coords: None,
    }
    .into()
}

pub(super) fn photo(ttl_seconds: Option<i32>) -> M {
    let mut media = t::MessageMediaPhoto::from_bytes(&[0; 4]).unwrap();
    media.photo = Some(t::PhotoEmpty { id: 1 }.into());
    media.ttl_seconds = ttl_seconds;
    media.into()
}

pub(super) fn words(text: &str) -> e::TextWithEntities {
    t::TextWithEntities {
        text: text.into(),
        entities: vec![],
    }
    .into()
}

pub(super) fn poll(question: &str, quiz: bool) -> M {
    t::MessageMediaPoll {
        poll: t::Poll {
            id: 7,
            closed: false,
            public_voters: false,
            multiple_choice: false,
            quiz,
            open_answers: false,
            revoting_disabled: false,
            shuffle_answers: false,
            hide_results_until_close: false,
            creator: false,
            subscribers_only: false,
            question: words(question),
            answers: vec![],
            close_period: None,
            close_date: None,
            countries_iso2: None,
            hash: 0,
        }
        .into(),
        results: t::PollResults::from_bytes(&[0; 4]).unwrap().into(),
        attached_media: None,
    }
    .into()
}

pub(super) fn service(action: S) -> t::MessageService {
    t::MessageService {
        out: false,
        mentioned: false,
        media_unread: false,
        reactions_are_possible: false,
        silent: false,
        post: false,
        legacy: false,
        id: 30,
        from_id: Some(t::PeerUser { user_id: 6 }.into()),
        peer_id: t::PeerChat { chat_id: 42 }.into(),
        saved_peer_id: None,
        reply_to: None,
        date: 123,
        action,
        reactions: None,
        ttl_period: None,
    }
}

fn person(id: i64, name: &str) -> e::User {
    let e::User::User(mut person) = user(id, id == 5) else {
        unreachable!()
    };
    person.first_name = Some(name.into());
    person.into()
}

fn people(list: &[(i64, &str)]) -> Names {
    let mut names = Names::default();
    let users: Vec<_> = list.iter().map(|(id, name)| person(*id, name)).collect();
    names.learn(&users, &[]);
    names
}

fn said(m: &t::MessageService, names: &Names) -> String {
    let row = content::row(m.clone().into(), None, names, 5);
    row.unwrap().unwrap().extra.kind.line().into_owned()
}

pub(super) fn kinds() -> Vec<(M, &'static str)> {
    let geo = || e::GeoPoint::Empty;
    let mut round = document(vec![video(7.9, false)]);
    round.round = true;
    let mut voice = document(vec![]);
    voice.voice = true;
    vec![
        (photo(None), "Фотография"),
        (document(vec![video(61.7, false)]).into(), "Видео 1:01"),
        (document(vec![video(3723., false)]).into(), "Видео 1:02:03"),
        (document(vec![video(5., false), A::Animated]).into(), "GIF"),
        (round.into(), "Видеосообщение 0:07"),
        (
            document(vec![video(7., true), A::Animated]).into(),
            "Видеосообщение 0:07",
        ),
        (
            document(vec![audio(true, None, None)]).into(),
            "Голосовое сообщение 0:12",
        ),
        (voice.into(), "Голосовое сообщение"),
        (
            document(vec![
                audio(false, Some("Лето"), Some("Хор")),
                file_name("a.mp3"),
            ])
            .into(),
            "Аудиофайл Хор – Лето",
        ),
        (
            document(vec![file_name("a.mp3"), audio(false, None, None)]).into(),
            "Аудиофайл a.mp3",
        ),
        (
            document(vec![video(2., false), sticker("😀")]).into(),
            "Стикер 😀",
        ),
        (document(vec![sticker("")]).into(), "Стикер"),
        (
            document(vec![file_name("report.pdf")]).into(),
            "Файл report.pdf",
        ),
        (document(vec![]).into(), "Файл"),
        (t::MessageMediaGeo { geo: geo() }.into(), "Местоположение"),
        (
            t::MessageMediaGeoLive {
                geo: geo(),
                heading: None,
                period: 60,
                proximity_notification_radius: None,
            }
            .into(),
            "Трансляция местоположения",
        ),
        (
            t::MessageMediaVenue {
                geo: geo(),
                title: "Парк".into(),
                address: "Скрытый адрес".into(),
                provider: String::new(),
                venue_id: String::new(),
                venue_type: String::new(),
            }
            .into(),
            "Местоположение: Парк",
        ),
        (
            t::MessageMediaContact {
                phone_number: "00000".into(),
                first_name: "Вера".into(),
                last_name: String::new(),
                vcard: String::new(),
                user_id: 0,
            }
            .into(),
            "Контакт Вера",
        ),
        (poll("Куда?", true), "Опрос: Куда?"),
        (
            t::MessageMediaDice {
                value: 4,
                emoticon: "🎲".into(),
                game_outcome: None,
            }
            .into(),
            "Бросок 🎲: 4",
        ),
        (
            t::MessageMediaToDo {
                todo: t::TodoList {
                    others_can_append: false,
                    others_can_complete: false,
                    title: words("Дача"),
                    list: vec![],
                }
                .into(),
                completions: None,
            }
            .into(),
            "Список задач «Дача»",
        ),
        (M::Unsupported, "Этот вид сообщений пока не поддерживается"),
        (M::Empty, "Пустое сообщение"),
    ]
}

#[test]
fn every_kind_has_a_row_and_a_line_which_a_caption_follows() {
    for (media, line) in kinds() {
        let mut m = with(media.clone());
        let shown = row(m.clone());
        assert!(
            shown.extra.kind.line() == line,
            "{}",
            shown.extra.kind.line()
        );
        assert_eq!(shown.preview(), line);
        assert!(shown.text.is_empty() && shown.text_kind == TextKind::Other);
        assert!(!shown.extra.protected && shown.extra.expires.is_none());
        m.message = "подпись".into();
        let shown = row(m.clone());
        assert_eq!(shown.text_kind, TextKind::Other);
        match media {
            // The text is all there is.
            M::Empty => assert_eq!(shown.preview(), "подпись"),
            M::Unsupported => assert_eq!(shown.preview(), line),
            _ => {
                assert_eq!(shown.text, "подпись");
                assert_eq!(shown.preview(), format!("{line}, подпись"));
            }
        }
        // None of them is a candidate for an edit, a forward or a picture.
        m.out = true;
        assert!(actions::text_kind(&m) == TextKind::Other);
    }
    let shown = row(text(20));
    let ordinary = crate::Extra {
        mark: shown.extra.mark,
        ..Default::default()
    };
    assert!(shown.extra == ordinary && shown.text_kind == TextKind::Plain);
    assert_eq!(shown.preview(), "test");
}

#[test]
fn an_ordinary_poll_keeps_its_button_and_names_its_question_in_the_list() {
    let shown = row(with(poll("Куда?", false)));
    assert_eq!(shown.text_kind, TextKind::Poll);
    assert_eq!(
        (&*shown.text, &*shown.preview()),
        ("Опрос · Открыть", "Опрос: Куда?")
    );
}

#[test]
fn foreign_names_stay_on_one_line_and_in_one_direction() {
    let long = "я".repeat(5000);
    for (name, line) in [
        ("a\nb\u{202e}fdp.exe", "Файл a bfdp.exe".to_owned()),
        ("\u{200b} ", "Файл".to_owned()),
        (&long, format!("Файл {}", &long[..256])),
    ] {
        let shown = row(with(document(vec![file_name(name)]).into()));
        assert!(shown.extra.kind.line() == line);
        assert_eq!(shown.extra.heap_bytes(), line["Файл".len()..].trim().len());
    }
    let mut m = with(photo(None));
    m.message = long;
    assert_eq!(row(m).preview().chars().count(), 256);
}

#[test]
fn closed_content_leaves_a_neutral_line_only() {
    let mut voice = document(vec![audio(true, None, None), file_name("secret")]);
    voice.ttl_seconds = Some(i32::MAX);
    let mut round = document(vec![video(4., true)]);
    round.ttl_seconds = Some(10);
    let mut clip = document(vec![video(4., false)]);
    clip.ttl_seconds = Some(10);
    let mut gone = clip.clone();
    gone.document = None;
    let mut reason = with(document(vec![file_name("secret")]).into());
    reason.restriction_reason = Some(vec![]);
    for (m, line) in [
        (with(photo(Some(10))), "Фотография больше недоступна"),
        (with(clip.into()), "Исчезающее видео"),
        (with(gone.into()), "Видео больше недоступно"),
        (with(voice.into()), "Одноразовое голосовое сообщение"),
        (with(round.into()), "Одноразовое видеосообщение"),
        (
            with(
                t::MessageMediaPaidMedia {
                    stars_amount: 5,
                    extended_media: vec![],
                }
                .into(),
            ),
            "Платные фото и видео",
        ),
        (
            with(
                t::MessageMediaStory {
                    via_mention: false,
                    peer: peer(),
                    id: 1,
                    story: None,
                }
                .into(),
            ),
            "История",
        ),
        (reason, "Сообщение недоступно"),
    ] {
        let mut m = m;
        m.message = "secret".into();
        let shown = row(m);
        assert_eq!(shown.preview(), line);
        assert!(shown.text.is_empty() && shown.extra.protected);
        assert!(!shown.extra.kind.line().contains("secret"));
    }
}

#[test]
fn a_protected_and_an_expiring_text_are_shown_but_pass_no_strict_check() {
    let mut m = text(20);
    m.out = true;
    m.noforwards = true;
    let shown = row(m.clone());
    assert!(shown.text == "test" && shown.extra.protected);
    assert!(shown.text_kind == TextKind::Other && actions::text_kind(&m) == TextKind::Other);
    m.noforwards = false;
    m.ttl_period = Some(60);
    let shown = row(m.clone());
    assert!(shown.text == "test" && !shown.extra.protected);
    assert_eq!(shown.extra.expires, Some(183));
    assert!(shown.text_kind == TextKind::Other && actions::text_kind(&m) == TextKind::Other);
    m.ttl_period = Some(i32::MAX);
    assert_eq!(row(m.clone()).extra.expires, Some(i32::MAX));
    // No timer, but still not an ordinary message.
    for period in [0, -5] {
        m.ttl_period = Some(period);
        let shown = row(m.clone());
        assert!(shown.extra.expires.is_none() && actions::text_kind(&m) == TextKind::Other);
        let mut limits = content::Restriction::of(&m);
        m.ttl_period = Some(60);
        for _ in 0..2 {
            limits.join(content::Restriction::of(&m));
        }
        let mut raw = m.clone().into();
        limits.impose(&mut raw);
        let shown = chats::project(raw, None).unwrap().unwrap();
        assert_eq!(shown.extra.expires, Some(183));
    }
    let mut line = service(S::PinMessage);
    line.ttl_period = Some(7);
    let shown = chats::project(line.into(), None).unwrap().unwrap();
    assert_eq!(shown.extra.expires, Some(130));
}

#[test]
fn only_an_own_message_sent_at_a_chosen_time_counts_like_an_incoming_one() {
    let mut m = text(20);
    m.from_scheduled = true;
    assert!(row(m.clone()).counts() && !row(m.clone()).extra.scheduled);
    m.out = true;
    assert!(row(m.clone()).counts());
    m.from_scheduled = false;
    assert!(!row(m).counts());
    let line = chats::project(service(S::PinMessage).into(), None);
    assert!(line.unwrap().unwrap().counts());
}

fn added(users: &[i64]) -> S {
    t::MessageActionChatAddUser {
        users: users.to_vec(),
    }
    .into()
}

fn removed(user_id: i64) -> S {
    t::MessageActionChatDeleteUser { user_id }.into()
}

fn timer(period: i32) -> S {
    t::MessageActionSetMessagesTtl {
        period,
        auto_setting_from: None,
    }
    .into()
}

fn titled(title: &str) -> S {
    t::MessageActionChatEditTitle {
        title: title.into(),
    }
    .into()
}

fn video_chat(duration: Option<i32>) -> S {
    let call = t::InputGroupCall {
        id: 1,
        access_hash: 1,
    };
    t::MessageActionGroupCall {
        call: call.into(),
        duration,
    }
    .into()
}

fn invited(users: Vec<i64>) -> S {
    let call = t::InputGroupCall {
        id: 1,
        access_hash: 1,
    };
    t::MessageActionInviteToGroupCall {
        call: call.into(),
        users,
    }
    .into()
}

fn topic(title: &str) -> S {
    t::MessageActionTopicCreate {
        title_missing: false,
        title: title.into(),
        icon_color: 0,
        icon_emoji_id: None,
    }
    .into()
}

fn custom(message: &str) -> S {
    t::MessageActionCustomAction {
        message: message.into(),
    }
    .into()
}

#[test]
fn a_line_from_the_server_and_a_broadcast_have_their_own_words() {
    let long = said(&service(custom(&"я".repeat(100_000))), &Names::default());
    assert!((1..=128).contains(&long.chars().count()));
    for (duration, line) in [
        (None, "Трансляция началась"),
        (Some(9), "Трансляция завершена: 0:09"),
    ] {
        let mut m = service(video_chat(duration));
        m.post = true;
        assert_eq!(said(&m, &Names::default()), line);
    }
}

#[test]
fn a_call_of_several_people_is_not_a_plain_incoming_call() {
    for (out, missed, active, duration, line) in [
        (false, false, false, None, "Приглашение в групповой звонок"),
        (false, false, true, None, "Идёт групповой звонок"),
        (false, true, false, None, "Пропущенный групповой звонок"),
        (true, true, false, None, "Отклонённый групповой звонок"),
        // Only a call which is over has a length.
        (
            false,
            true,
            true,
            Some(65),
            "Входящий групповой звонок 1:05",
        ),
        (
            true,
            false,
            false,
            Some(5),
            "Исходящий групповой звонок 0:05",
        ),
    ] {
        let call = t::MessageActionConferenceCall {
            missed,
            active,
            video: false,
            call_id: 1,
            duration,
            other_participants: None,
        };
        let mut m = service(call.into());
        (m.peer_id, m.out) = (peer(), out);
        assert_eq!(said(&m, &Names::default()), line);
        let shown = chats::project(m.into(), None).unwrap().unwrap();
        assert!(matches!(shown.extra.kind, Kind::Call(_)));
    }
}

pub(super) fn reason(platform: &str, reason: &str) -> e::RestrictionReason {
    t::RestrictionReason {
        platform: platform.into(),
        reason: reason.into(),
        text: "closed".into(),
    }
    .into()
}

#[test]
fn only_a_reason_for_this_program_closes_a_message() {
    let shown = |reasons| {
        let mut m = text(20);
        m.restriction_reason = Some(reasons);
        let plain = actions::text_kind(&m) == TextKind::Plain;
        assert_eq!(plain, row(m.clone()).text == "test");
        row(m).preview()
    };
    for open in [
        vec![reason("ios", "porn")],
        vec![reason("all", "sensitive")],
        vec![reason("ms", "terms"), reason("all", "sensitive")],
    ] {
        assert_eq!(shown(open), "test");
    }
    for closed in [
        vec![],
        vec![reason("all", "terms")],
        vec![reason("all", "sensitive"), reason("all", "terms")],
    ] {
        assert_eq!(shown(closed), "Сообщение недоступно");
    }
}

#[test]
fn a_photograph_is_covered_by_its_author_or_by_the_server() {
    let size = t::PhotoSize {
        r#type: "x".into(),
        w: 800,
        h: 600,
        size: 1000,
    };
    let whole = t::Photo {
        has_stickers: false,
        id: 1,
        access_hash: 2,
        file_reference: vec![3],
        date: 4,
        sizes: vec![size.into()],
        video_sizes: None,
        dc_id: 2,
    };
    let covered = |spoiler, reasons: Vec<e::RestrictionReason>| {
        let mut m = with(photo(None));
        if let Some(e::MessageMedia::Photo(media)) = &mut m.media {
            media.spoiler = spoiler;
            media.photo = Some(whole.clone().into());
        }
        m.restriction_reason = (!reasons.is_empty()).then_some(reasons);
        row(m).extra.picture.unwrap().spoiler
    };
    assert!(!covered(false, vec![]));
    assert!(covered(true, vec![]));
    assert!(covered(false, vec![reason("all", "sensitive")]));
    assert!(!covered(false, vec![reason("ios", "porn")]));
}

#[test]
fn a_caption_has_the_same_limit_as_a_text() {
    let mut m = with(photo(None));
    m.message = "a".repeat(64 * 1024);
    assert_eq!(row(m.clone()).text.len(), 64 * 1024);
    m.message.push('a');
    let shown = row(m.clone());
    assert!(shown.text.is_empty() && shown.preview() == "Фотография");
    m.media = None;
    assert!(row(m).extra.kind == Kind::Unsupported);
}

#[test]
fn a_message_which_is_only_a_link_names_the_page() {
    let shown = |webpage: e::WebPage, text: &str| {
        let mut media = t::MessageMediaWebPage::from_bytes(
            &[
                &[0; 4][..],
                &e::WebPage::Empty(t::WebPageEmpty { id: 1, url: None }).to_bytes(),
            ]
            .concat(),
        )
        .unwrap();
        media.webpage = webpage;
        let mut m = with(media.into());
        m.message = text.into();
        row(m).preview()
    };
    let page = |title: Option<&str>| {
        // Flags, number, address, short address and hash.
        let mut bare = vec![0; 12];
        bare.extend_from_slice(&"https://example.org/news".to_owned().to_bytes());
        bare.extend_from_slice(&"example.org/news".to_owned().to_bytes());
        bare.extend_from_slice(&[0; 4]);
        let mut page = t::WebPage::from_bytes(&bare).unwrap();
        page.title = title.map(Into::into);
        page.into()
    };
    assert_eq!(shown(page(Some("Но\nвости")), ""), "Ссылка: Но вости");
    for title in [None, Some(" ")] {
        assert_eq!(shown(page(title), ""), "Ссылка: https://example.org/news");
    }
    let empty = t::WebPageEmpty { id: 1, url: None };
    assert_eq!(shown(empty.into(), ""), "Ссылка");
    assert_eq!(shown(page(Some("Новости")), "Смотри"), "Смотри");
}

#[test]
fn service_lines_name_only_the_people_of_the_same_answer() {
    let mut names = people(&[(6, "Анна"), (7, "Борис"), (8, "Вера")]);
    let created = t::MessageActionChatCreate {
        title: "Лето".into(),
        users: vec![6],
    };
    let link = t::MessageActionChatJoinedByLink { inviter_id: 7 };
    let migrated = t::MessageActionChatMigrateTo { channel_id: 9 };
    let lines = [
        (
            created.into(),
            "Анна создаёт группу «Лето»",
            "Группа «Лето» создана",
        ),
        (
            titled("Осень"),
            "Анна меняет название группы: «Осень»",
            "Новое название группы: «Осень»",
        ),
        (
            t::MessageActionChatEditPhoto {
                photo: t::PhotoEmpty { id: 1 }.into(),
            }
            .into(),
            "Анна меняет фотографию группы",
            "Новая фотография группы",
        ),
        (
            S::ChatDeletePhoto,
            "Анна удаляет фотографию группы",
            "Фотография группы удалена",
        ),
        (added(&[6]), "Анна теперь в группе", "Новый участник группы"),
        (
            added(&[7, 8]),
            "Анна добавляет в группу: Борис, Вера",
            "Новые участники группы: 2",
        ),
        (
            added(&[7, 99]),
            "Анна добавляет в группу: Борис и ещё 1",
            "Новые участники группы: 2",
        ),
        (
            added(&[99]),
            "Новый участник группы",
            "Новый участник группы",
        ),
        (
            removed(6),
            "Анна больше не в группе",
            "Участник больше не в группе",
        ),
        (
            removed(7),
            "Анна удаляет из группы: Борис",
            "Участник больше не в группе",
        ),
        (
            removed(99),
            "Участник больше не в группе",
            "Участник больше не в группе",
        ),
        (
            link.into(),
            "Анна теперь в группе по ссылке",
            "Новый участник группы по ссылке",
        ),
        (
            S::ChatJoinedByRequest,
            "Анна теперь в группе: заявка принята",
            "Заявка на вступление принята",
        ),
        (
            S::PinMessage,
            "Анна закрепляет сообщение",
            "Сообщение закреплено",
        ),
        (
            timer(7 * 86_400),
            "Анна включает автоудаление сообщений: 1 неделя",
            "Автоудаление сообщений: 1 неделя",
        ),
        (
            timer(0),
            "Анна выключает автоудаление сообщений",
            "Автоудаление сообщений выключено",
        ),
        (
            S::ContactSignUp,
            "Анна теперь в Telegram",
            "Новый контакт в Telegram",
        ),
        (
            migrated.into(),
            "Группа преобразована в супергруппу",
            "Группа преобразована в супергруппу",
        ),
        (
            S::ScreenshotTaken,
            "Анна делает снимок экрана",
            "Сделан снимок экрана",
        ),
        (
            video_chat(None),
            "Анна начинает видеочат",
            "Видеочат начался",
        ),
        (
            video_chat(Some(65)),
            "Анна завершает видеочат: 1:05",
            "Видеочат завершён: 1:05",
        ),
        (
            invited(vec![7]),
            "Анна приглашает в видеочат: Борис",
            "Приглашение в видеочат",
        ),
        (topic("Планы"), "Новая тема «Планы»", "Новая тема «Планы»"),
        (topic(""), "Новая тема", "Новая тема"),
        (custom("Гото\u{202e}во\nещё"), "Готово ещё", "Готово ещё"),
        (custom("\n"), "Служебное сообщение", "Служебное сообщение"),
        (S::Empty, "Служебное сообщение", "Служебное сообщение"),
    ];
    for (action, known, _) in &lines {
        assert_eq!(said(&service(action.clone()), &names), *known);
    }
    // The next answer does not describe them any more.
    names.learn(&[], &[]);
    for (action, _, neutral) in &lines {
        let m = service(action.clone());
        assert_eq!(said(&m, &names), *neutral);
        let shown = chats::project(m.into(), None).unwrap().unwrap();
        assert_eq!(shown.preview(), *neutral);
        assert!(shown.text.is_empty() && shown.text_kind == TextKind::Other);
    }
    // A reduced record names a person again, with the full name known before.
    let e::User::User(mut reduced) = person(6, "А.") else {
        unreachable!()
    };
    reduced.min = true;
    names.learn(&[reduced.into()], &[]);
    assert_eq!(said(&service(added(&[6])), &names), "Анна теперь в группе");
}

#[test]
fn channels_and_anonymous_administrators_are_not_people() {
    let names = people(&[(5, "Свой"), (6, "Анна")]);
    let mut m = service(titled("Новости"));
    m.post = true;
    m.peer_id = t::PeerChannel { channel_id: 42 }.into();
    assert_eq!(said(&m, &names), "Новое название канала: «Новости»");
    let made = t::MessageActionChannelCreate {
        title: "Новости".into(),
    };
    m.action = made.into();
    assert_eq!(said(&m, &names), "Канал «Новости» создан");
    m.post = false;
    m.from_id = Some(m.peer_id.clone());
    m.action = S::PinMessage;
    assert_eq!(said(&m, &names), "Сообщение закреплено");
    // A direct chat does not repeat who wrote.
    m.from_id = None;
    m.peer_id = peer();
    assert_eq!(said(&m, &names), "Анна закрепляет сообщение");
    m.out = true;
    assert_eq!(said(&m, &names), "Свой закрепляет сообщение");
}

#[test]
fn a_timer_is_named_by_its_largest_whole_unit() {
    for (seconds, text) in [
        (1, "1 секунда"),
        (3600, "1 час"),
        (12 * 3600, "12 часов"),
        (86_400, "1 день"),
        (2 * 86_400, "2 дня"),
        (10 * 86_400, "10 дней"),
        (14 * 86_400, "2 недели"),
        (31 * 86_400, "1 месяц"),
        (365 * 86_400, "1 год"),
        (21 * 86_400, "3 недели"),
        (22 * 86_400, "22 дня"),
    ] {
        let line = said(&service(timer(seconds)), &Names::default());
        assert_eq!(line, format!("Автоудаление сообщений: {text}"));
    }
}

#[test]
fn a_call_says_its_direction_result_and_length() {
    use e::PhoneCallDiscardReason as R;
    for (out, video, reason, duration, line) in [
        (
            true,
            false,
            Some(R::Hangup),
            Some(65),
            "Исходящий звонок 1:05",
        ),
        (true, false, Some(R::Missed), None, "Отменённый звонок"),
        (true, false, Some(R::Busy), None, "Исходящий звонок"),
        (false, false, Some(R::Missed), None, "Пропущенный звонок"),
        (false, false, Some(R::Busy), Some(0), "Отклонённый звонок"),
        (false, false, None, Some(3), "Входящий звонок 0:03"),
        (true, true, Some(R::Missed), None, "Отменённый видеозвонок"),
        (
            false,
            true,
            Some(R::Disconnect),
            Some(9),
            "Входящий видеозвонок 0:09",
        ),
    ] {
        let call = t::MessageActionPhoneCall {
            video,
            call_id: 1,
            reason,
            duration,
        };
        let mut m = service(call.into());
        m.peer_id = peer();
        m.out = out;
        assert_eq!(said(&m, &Names::default()), line);
        let shown = chats::project(m.into(), None).unwrap().unwrap();
        assert!(matches!(shown.extra.kind, Kind::Call(_)));
    }
}

fn incoming(updates: Vec<e::Update>, users: Vec<e::User>) -> Input {
    Input::Update(Box::new(UpdatesLike::Updates(e::Updates::Updates(
        t::Updates {
            updates,
            users,
            chats: vec![],
            date: 125,
            seq: 0,
        },
    ))))
}

fn new(message: impl Into<e::Message>, pts: i32) -> e::Update {
    t::UpdateNewMessage {
        message: message.into(),
        pts,
        pts_count: 1,
    }
    .into()
}

fn edit(message: impl Into<e::Message>, pts: i32) -> e::Update {
    t::UpdateEditMessage {
        message: message.into(),
        pts,
        pts_count: 1,
    }
    .into()
}

fn next(events: &mut mpsc::Receiver<Event>) -> Message {
    let Ok(Event::Message(m)) = events.try_recv() else {
        panic!("expected a message")
    };
    m
}

#[tokio::test]
async fn a_live_message_without_text_reaches_the_window() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let mut line = service(S::PinMessage);
    line.peer_id = peer();
    let mut silent = text(33);
    silent.message.clear();
    silent.media = Some(photo(None));
    let mut own = text(34);
    own.out = true;
    own.noforwards = true;
    own.ttl_period = Some(60);
    let packet = vec![new(silent, 11), new(line, 12), new(own, 13)];
    let users = vec![person(6, "Анна")];
    c.process(incoming(packet, users)).await.unwrap();
    let shown = next(&mut events);
    assert!(shown.id == MessageId(33) && shown.preview() == "Фотография" && shown.counts());
    let shown = next(&mut events);
    assert!(shown.id == MessageId(30) && shown.counts());
    assert_eq!(shown.preview(), "Анна закрепляет сообщение");
    let shown = next(&mut events);
    assert!(shown.extra.protected && shown.extra.expires == Some(183) && !shown.counts());
    assert!(events.try_recv().is_err());
    // An edit changes the kind of a row instead of taking the row away.
    let mut m = text(33);
    m.edit_date = Some(130);
    c.process(incoming(vec![edit(m.clone(), 14)], vec![]))
        .await
        .unwrap();
    assert!(next(&mut events).extra.kind == Kind::Text);
    m.message.clear();
    m.media = Some(document(vec![file_name("a.zip")]).into());
    c.process(incoming(vec![edit(m, 15)], vec![]))
        .await
        .unwrap();
    assert_eq!(next(&mut events).preview(), "Файл a.zip");
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn the_strictest_copy_of_a_private_message_decides_for_all() {
    let mut reason = text(33);
    reason.message = "secret".into();
    reason.restriction_reason = Some(vec![]);
    let mut open = text(33);
    open.message = "secret".into();
    open.out = true;
    let mut expiring = text(33);
    expiring.ttl_period = Some(60);
    let mut protected = text(33);
    protected.noforwards = true;
    for strict in [reason, expiring, protected] {
        for strict_first in [false, true] {
            let (a, mut events) = account(Arc::new(TestVault::default()));
            let mut c = authorized_fixture(&a, scripted(vec![])).await;
            let mut copies = [strict.clone(), open.clone()];
            if !strict_first {
                copies.reverse();
            }
            let packet = copies.into_iter().zip(11..).map(|(m, pts)| new(m, pts));
            c.process(incoming(packet.collect(), vec![])).await.unwrap();
            for _ in 0..2 {
                let shown = next(&mut events);
                assert!(shown.text_kind == TextKind::Other);
                assert_eq!(shown.extra.protected, strict.ttl_period.is_none());
                assert_eq!(shown.extra.expires.is_some(), strict.ttl_period.is_some());
                if strict.restriction_reason.is_some() {
                    assert_eq!(
                        (&*shown.preview(), &*shown.text),
                        ("Сообщение недоступно", "")
                    );
                }
            }
            assert!(events.try_recv().is_err());
            // The milder copy is no candidate for an edit either.
            let command = Command::Edit {
                request: 1,
                peer: PEER,
                id: MessageId(33),
                expected: "secret".into(),
                text: "changed".into(),
            };
            assert_eq!(c.command(command).await, Err(Failure::Changed));
        }
    }
}

fn expiring_only() -> t::Message {
    let mut m = text(33);
    m.ttl_period = Some(60);
    m
}

fn page(messages: Vec<e::Message>, users: Vec<e::User>) -> Vec<u8> {
    e::messages::Messages::Messages(t::messages::Messages {
        messages,
        users,
        chats: vec![],
        topics: vec![],
    })
    .to_bytes()
}

#[tokio::test]
async fn a_history_page_shows_every_message_and_the_strictest_duplicate() {
    let mut protected = text(50);
    protected.noforwards = true;
    for strict_first in [false, true] {
        let mut copies: Vec<e::Message> = vec![protected.clone().into(), text(50).into()];
        if !strict_first {
            copies.reverse();
        }
        let mut line = service(S::ContactSignUp);
        line.peer_id = peer();
        line.id = 51;
        copies.push(line.into());
        let empty = t::MessageEmpty {
            id: 49,
            peer_id: Some(peer()),
        };
        copies.push(empty.into());
        copies.extend(kinds().into_iter().zip(20..).map(|((media, _), id)| {
            let mut m = with(media);
            m.id = id;
            m.into()
        }));
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let mut c = authorized_fixture(
            &a,
            scripted(vec![(
                f::messages::GetHistory::CONSTRUCTOR_ID,
                Ok(page(copies, vec![person(6, "Анна")])),
            )]),
        )
        .await;
        c.command(Command::History {
            request: 1,
            peer: PEER,
            before: None,
        })
        .await
        .unwrap();
        let Ok(Event::History { messages, head, .. }) = events.try_recv() else {
            panic!("no deletion may precede the page")
        };
        assert_eq!(head, Some(MessageId(51)));
        let (list, end) = messages.split_at(kinds().len());
        for (shown, (_, line)) in list.iter().zip(kinds()) {
            assert_eq!(shown.preview(), line);
        }
        assert_eq!(end.len(), 2);
        assert!(end[0].text == "test" && end[0].extra.protected);
        assert_eq!(end[1].preview(), "Анна теперь в Telegram");
    }
}

#[tokio::test]
async fn a_protected_message_edited_within_a_gap_is_delivered_as_new() {
    let mut m = text(60);
    m.noforwards = true;
    m.edit_date = Some(8);
    let page = e::updates::Difference::Difference(t::updates::Difference {
        new_messages: vec![m.into()],
        new_encrypted_messages: vec![],
        other_updates: vec![],
        users: vec![],
        chats: vec![],
        state: t::updates::State { pts: 15, ..state() }.into(),
    });
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let rpc = scripted(vec![(
        f::updates::GetDifference::CONSTRUCTOR_ID,
        Ok(page.to_bytes()),
    )]);
    let mut c = authorized_fixture(&a, rpc).await;
    c.process(Input::Update(Box::new(UpdatesLike::ConnectionClosed)))
        .await
        .unwrap();
    c.recover().await.unwrap();
    // The window counts it as unread, although it arrives already edited.
    assert!(
        matches!(events.try_recv(), Ok(Event::RecoveredMessage(m)) if m.extra.protected && m.text == "test")
    );
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn the_chat_list_describes_a_last_message_without_text() {
    let cases: Vec<(e::Message, &str)> = vec![
        (with(photo(None)).into(), "Фотография"),
        (
            with(document(vec![audio(true, None, None)]).into()).into(),
            "Голосовое сообщение 0:12",
        ),
        (service(S::ContactSignUp).into(), "Анна теперь в Telegram"),
        (expiring_only().into(), "test"),
    ];
    let mut page = paging::slice(1..=cases.len() as i32);
    for (i, (mut message, _)) in cases.clone().into_iter().enumerate() {
        let e::Dialog::Dialog(dialog) = &page.dialogs[i] else {
            unreachable!()
        };
        let (peer, id) = (dialog.peer.clone(), dialog.top_message);
        match &mut message {
            e::Message::Message(m) => (m.peer_id, m.id) = (peer, id),
            e::Message::Service(m) => (m.peer_id, m.id) = (peer, id),
            e::Message::Empty(_) => unreachable!(),
        }
        page.messages[i] = message;
    }
    page.users.push(person(6, "Анна"));
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![(
            f::messages::GetDialogs::CONSTRUCTOR_ID,
            Ok(e::messages::Dialogs::Slice(page).to_bytes()),
        )]),
    )
    .await;
    c.command(Command::Dialogs { archived: false })
        .await
        .unwrap();
    let Ok(Event::Dialogs { dialogs, .. }) = events.try_recv() else {
        panic!()
    };
    let shown: Vec<_> = dialogs.iter().map(|d| d.preview.as_str()).collect();
    let expected: Vec<_> = cases.iter().map(|(_, line)| *line).collect();
    assert_eq!(shown, expected);
    // The list hides names and removes an expired line without the row.
    let heads = dialogs.iter().map(|d| &d.head);
    let facts: Vec<_> = heads
        .map(|h| (h.people, h.expires.is_some(), h.counts))
        .collect();
    assert_eq!(
        facts,
        [
            (false, false, true),
            (false, false, true),
            (true, false, true),
            (false, true, true)
        ]
    );
    let e::Message::Message(last) = &cases[3].0 else {
        unreachable!()
    };
    assert_eq!(dialogs[3].head.expires, row(last.clone()).extra.expires);
    assert!(dialogs.iter().all(|d| d.head.id == Some(d.top_message)));
}
