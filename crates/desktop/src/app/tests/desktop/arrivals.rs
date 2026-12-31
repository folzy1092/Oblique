// SPDX-License-Identifier: GPL-3.0-or-later
//! Which messages reach the person, and how: from the event of the worker to
//! what the system shows.
use super::*;
use tg::dialog_mute::{DialogMute, MuteSetting};

/// Behind the first page of the list. The stand describes only the person.
const ANNA: PeerId = PeerId(900_001);
const GROUPS: [PeerId; 2] = [PeerId(-900_001), PeerId(-1_000_000_900_001)];

fn from(peer: PeerId, id: i32, news: News) -> Update {
    Update::Message(tg::Message {
        peer,
        ..marked(news, row(id))
    })
}

fn page(dialogs: Vec<tg::Dialog>) -> Update {
    Update::Dialogs {
        archived: false,
        dialogs,
        more: false,
    }
}

/// The break of a connection and what the server tells after it.
fn reconnect(lab: &mut Lab, dialogs: Vec<tg::Dialog>, rows: Vec<Update>, page_first: bool) {
    deliver(lab, Update::Auth(Auth::Offline));
    unseen(lab, Unseen::Hidden);
    deliver(lab, Update::Auth(Auth::Authorized));
    // It has been sent, and the page below is the answer.
    lab.app.model.commands.clear();
    let mut events = vec![page(dialogs)];
    events.splice(if page_first { 1..1 } else { 0..0 }, rows);
    for event in events {
        deliver(lab, event);
    }
    unseen(lab, Unseen::Hidden);
    thread::sleep(Duration::from_millis(1100));
    unseen(lab, Unseen::Hidden);
}

/// Somebody has written while the program was not connected.
fn write_in(dialogs: &mut [tg::Dialog], at: usize) -> (PeerId, i32) {
    let dialog = &mut dialogs[at];
    dialog.top_message.0 += 1;
    dialog.unread += 1;
    (dialog.peer, dialog.top_message.0)
}

fn clock(lab: &Lab) -> i32 {
    server_time(&lab.app.model).seconds() as i32
}

fn calls(told: &[Told]) -> Vec<&str> {
    let shown = told.iter().filter_map(|told| match told {
        Told::Show(notice) if notice.popup => Some(notice.words.text.as_str()),
        _ => None,
    });
    shown.collect()
}

#[test]
fn a_new_person_is_asked_for_and_named() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    // An edit, or my own message from another device: asked for, but no call.
    deliver(
        &mut lab,
        Update::Message(tg::Message {
            peer: ANNA,
            ..row(49)
        }),
    );
    assert!(lab.app.model.dialog(ANNA).is_none());
    // The second one comes while the first is being looked up.
    for id in [50, 51] {
        deliver(&mut lab, from(ANNA, id, News::default()));
    }
    ripen();
    unfocused(&mut lab);
    unfocused(&mut lab);
    match &stand.take()[..] {
        [Told::Show(notice)] => {
            assert_eq!(notice.words.title, "Анна Синтетическая");
            let two = Some("Новых сообщений: 2".into());
            assert_eq!(notice.words.more, two);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_chat_which_cannot_be_looked_up_calls_without_a_name() {
    for (groups, expected) in [
        (MuteSetting::Audible, vec!["Новое сообщение"; 2]),
        (MuteSetting::Forever, vec![]),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = lab(&temp);
        seen(&mut lab);
        let stand = Stand::attach(&mut lab);
        let defaults = tg::NotifyDefaults {
            users: Some(MuteSetting::Audible),
            groups: Some(groups),
            channels: Some(groups),
            owner: Some(PeerId(900_000)),
        };
        deliver(&mut lab, Update::NotifyDefaults(defaults));
        for peer in GROUPS {
            deliver(&mut lab, from(peer, 50, News::default()));
        }
        ripen();
        for _ in 0..3 {
            unfocused(&mut lab);
        }
        let told = stand.take();
        assert_eq!(calls(&told), expected, "{groups:?}");
        for told in told {
            let Told::Show(notice) = told else { panic!() };
            assert_eq!(notice.words.title, "Oblique");
        }
    }
}

#[test]
fn a_message_which_the_page_counts_already_calls_too() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    let mut dialogs = lab.app.model.dialogs[..10].to_vec();
    let (peer, id) = write_in(&mut dialogs, 1);
    let unread = dialogs[1].unread;
    // The answer with the list has overtaken the message.
    reconnect(&mut lab, dialogs, vec![], true);
    deliver(&mut lab, from(peer, id, News::default()));
    ripen();
    unfocused(&mut lab);
    assert_eq!(calls(&stand.take()), ["Проверка"]);
    assert_eq!(lab.app.model.dialog(peer).unwrap().unread, unread);
}

#[test]
fn what_was_missed_gives_one_summary_after_each_break() {
    for page_first in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = lab(&temp);
        seen(&mut lab);
        let stand = Stand::attach(&mut lab);
        let mut dialogs = lab.app.model.dialogs[..10].to_vec();
        let rows: Vec<_> = (1..4)
            .map(|at| {
                let (peer, id) = write_in(&mut dialogs, at);
                // Hours ago, and perhaps corrected since then.
                let message = tg::Message {
                    peer,
                    edited: at == 2,
                    ..marked(MISSED, row(id))
                };
                match message.edited {
                    true => Update::RecoveredMessage(message),
                    false => Update::Message(message),
                }
            })
            .collect();
        reconnect(&mut lab, dialogs.clone(), rows, page_first);
        let told = stand.take();
        assert_eq!(calls(&told), ["Новых сообщений: 3, чатов: 3"]);
        assert_eq!(told.len(), 1);
        // The summary is still unread when the computer sleeps again.
        let (peer, id) = write_in(&mut dialogs, 5);
        let rows = vec![from(peer, id, MISSED)];
        reconnect(&mut lab, dialogs, rows, page_first);
        assert_eq!(calls(&stand.take()), ["Новых сообщений: 4, чатов: 4"]);
    }
}

#[test]
fn a_missed_message_of_a_chat_behind_the_page_is_named_too() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    let dialogs = lab.app.model.dialogs[..10].to_vec();
    reconnect(&mut lab, dialogs, vec![from(ANNA, 50, MISSED)], false);
    for _ in 0..3 {
        unseen(&mut lab, Unseen::Hidden);
    }
    let expected = ("Анна Синтетическая".into(), "Проверка".into());
    assert_eq!(stand.only(), expected);
}

#[test]
fn a_break_neither_takes_back_nor_repeats_what_was_told() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    let mut dialogs = lab.app.model.dialogs[..10].to_vec();
    let (first, second) = (write_in(&mut dialogs, 1), write_in(&mut dialogs, 2));
    let mut notices = vec![];
    for (peer, id) in [first, second] {
        deliver(&mut lab, from(peer, id, News::default()));
        ripen();
        unfocused(&mut lab);
        match &stand.take()[..] {
            [Told::Show(notice)] => notices.push(notice.clone()),
            other => panic!("{other:?}"),
        }
    }
    // One is still in the list of the system, the other was thrown away.
    stand.send(Signal::Dismissed(notices[1].key, notices[1].turn));
    unfocused(&mut lab);
    // Telegram repeats what this program had not acknowledged yet.
    let rows = [first, second].map(|(peer, id)| from(peer, id, MISSED));
    reconnect(&mut lab, dialogs, rows.into(), false);
    assert_eq!(stand.take(), []);
}

#[test]
fn a_talk_on_the_phone_does_not_ring_here() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    let stand = Stand::attach(&mut lab);
    unseen(&mut lab, Unseen::Hidden);
    let now = clock(&lab);
    deliver(&mut lab, Update::Elsewhere(now + 60));
    let peer = PeerId(2);
    let through = write(&mut lab, peer);
    thread::sleep(Duration::from_millis(1100));
    unseen(&mut lab, Unseen::Hidden);
    assert_eq!(stand.take(), []);
    // The hidden window wakes up when the time is over.
    let out = lab.draw(vec![]);
    let delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    assert!(delay <= Duration::from_secs(30), "{delay:?}");
    // It has been read there in the meantime.
    let read = Update::Inbox {
        peer,
        through,
        unread: 0,
    };
    deliver(&mut lab, read);
    unseen(&mut lab, Unseen::Hidden);
    let time = tg::dialog_mute::UnixTime::new(1).unwrap();
    let due = lab.app.desk.notices.due(Instant::now(), time);
    assert_eq!((stand.take(), due), (vec![], None));
    // Whoever sits in front of this window is not kept waiting.
    seen(&mut lab);
    write(&mut lab, PeerId(4));
    thread::sleep(Duration::from_millis(1600));
    seen(&mut lab);
    assert_eq!(calls(&stand.take()), ["Проверка"]);
}

#[test]
fn a_message_or_a_chat_without_sound_is_shown_silently() {
    use tg::Whose;
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    let (peer, other) = (PeerId(2), PeerId(4));
    let sound = |lab: &mut Lab, peer, silent| {
        let news = News {
            silent,
            ..News::default()
        };
        let id = next_id(lab, peer);
        deliver(lab, from(peer, id, news));
        ripen();
        // A second one in the same chat would not ring so soon either.
        thread::sleep(Duration::from_millis(500));
        let out = unfocused(lab);
        let flash =
            egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational);
        let [Told::Show(notice)] = &stand.take()[..] else {
            panic!()
        };
        assert!(notice.popup);
        assert_eq!(commands(&out).contains(&flash), notice.sound);
        notice.sound
    };
    let choose = |lab: &mut Lab, whose, sound| deliver(lab, Update::Sounds(vec![(whose, sound)]));
    for dialog in &mut lab.app.model.dialogs {
        dialog.group = None;
    }
    assert!(sound(&mut lab, peer, false));
    assert!(!sound(&mut lab, peer, true));
    choose(&mut lab, Whose::Chat(peer), Some(false));
    assert!(!sound(&mut lab, peer, false) && sound(&mut lab, other, false));
    choose(&mut lab, Whose::People, Some(false));
    assert!(!sound(&mut lab, other, false));
    choose(&mut lab, Whose::Chat(peer), Some(true));
    assert!(sound(&mut lab, peer, false), "its own choice goes first");
    choose(&mut lab, Whose::Chat(peer), None);
    assert!(!sound(&mut lab, peer, false));
    choose(&mut lab, Whose::People, None);
    assert!(sound(&mut lab, peer, false));
}

#[test]
fn an_answer_to_me_calls_from_a_muted_group() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    let (group, loud, muted) = (PeerId(4), PeerId(2), PeerId(8));
    let forever = DialogMute::Explicit(MuteSetting::Forever);
    for peer in [group, muted] {
        let mute = forever;
        deliver(&mut lab, Update::DialogMute { peer, mute });
    }
    for (author, expected) in [(None, 0), (Some(muted), 0), (Some(loud), 1)] {
        let news = News {
            mention: author,
            ..News::default()
        };
        let id = next_id(&lab, group);
        deliver(&mut lab, from(group, id, news));
        ripen();
        unfocused(&mut lab);
        assert_eq!(stand.take().len(), expected, "{author:?}");
    }
}

#[test]
fn nothing_of_a_disappearing_message_stays_in_the_list_of_the_system() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    let peer = PeerId(2);
    let id = next_id(&lab, peer);
    let mut message = tg::Message {
        peer,
        ..incoming(id)
    };
    let now = clock(&lab);
    message.extra.expires = Some(now + 2);
    deliver(&mut lab, Update::Message(message));
    ripen();
    let out = unfocused(&mut lab);
    let shown = match &stand.take()[..] {
        [Told::Show(notice)] => {
            assert!((1..=2).contains(&notice.expires.unwrap()));
            notice.key
        }
        other => panic!("{other:?}"),
    };
    // The hidden window wakes up for it.
    let delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    assert!(delay <= Duration::from_secs(2), "{delay:?}");
    thread::sleep(Duration::from_millis(2100));
    unfocused(&mut lab);
    assert_eq!(stand.take(), [Told::Remove(shown)]);
}
