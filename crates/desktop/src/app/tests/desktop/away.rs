// SPDX-License-Identifier: GPL-3.0-or-later
//! What the person is told when they are not at the computer, or were away
//! from the network.
use super::*;
use tg::{
    Failure,
    dialog_mute::{DialogMute, MuteSetting, UnixTime},
};

fn quiet(lab: &mut Lab) {
    for dialog in &mut lab.app.model.dialogs {
        dialog.unread = 0;
        dialog.unread_mark = Some(false);
    }
    lab.app.desk.count = Default::default();
}

fn number(lab: &mut Lab, stand: &Stand) -> u32 {
    thread::sleep(Duration::from_millis(300));
    unseen(lab, Unseen::Hidden);
    unseen(lab, Unseen::Hidden);
    stand.look().unread
}

fn page(dialogs: Vec<tg::Dialog>, more: bool) -> Update {
    Update::Dialogs {
        archived: false,
        dialogs,
        more,
    }
}

/// The person has gone to the kitchen, or has locked Windows with the window in
/// front. The reference then neither reads nor stays silent
/// (`MainWindow::markingAsRead`, `Updates::isIdle`).
#[test]
fn a_chat_left_open_calls_when_nobody_is_there() {
    for lock in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = lab(&temp);
        lab.app.model.open(PEER);
        lab.app.model.timelines.get_mut(&PEER).unwrap().passive = false;
        seen(&mut lab);
        let stand = Stand::attach(&mut lab);
        quiet(&mut lab);
        if lock {
            stand.send(Signal::Locked(true));
        } else {
            lab.app.idle.leave();
        }
        seen(&mut lab);
        let id = write(&mut lab, PEER);
        lab.app.model.dialogs[0].unread = 1;
        ripen();
        seen(&mut lab);
        let read = |lab: &Lab| lab.app.model.dialog(PEER).unwrap().read_inbox_max_id;
        let told = stand.take();
        let [Told::Show(notice)] = &told[..] else {
            panic!("{told:?}");
        };
        // Others can read the lock screen.
        let name = &lab.app.model.dialog(PEER).unwrap().title;
        assert_eq!(notice.words.title == *name, !lock);
        assert!(read(&lab).0 < id.0, "the sender sees that it has been read");
        if lock {
            stand.send(Signal::Locked(false));
        }
        // The first movement reads it and takes the call away.
        lab.draw(vec![Event::PointerMoved(Pos2::new(300., 300.))]);
        seen(&mut lab);
        assert_eq!(read(&lab), id);
        assert!(matches!(stand.take()[..], [.., Told::Remove(_)]));
    }
}

/// Everything was read on the phone while this computer had no network. The
/// list is long, or a later page is refused.
#[test]
fn the_number_falls_when_everything_has_been_read_elsewhere() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    quiet(&mut lab);
    lab.app.model.dialogs[1].unread = 8;
    let before = number(&mut lab, &stand);
    let mut all = lab.app.model.dialogs[..60].to_vec();
    all.iter_mut().for_each(|dialog| dialog.unread = 0);
    let second = all.split_off(50);
    deliver(&mut lab, Update::Auth(Auth::Offline));
    deliver(&mut lab, Update::Auth(Auth::Authorized));
    deliver(&mut lab, page(all, true));
    let first = number(&mut lab, &stand);
    let mut later = vec![];
    for _ in 0..3 {
        deliver(
            &mut lab,
            Update::DialogsFailed {
                archived: false,
                error: Failure::Server,
            },
        );
        later.push(number(&mut lab, &stand));
    }
    // One new message, which is the only unread one.
    write(&mut lab, PeerId(2));
    ripen();
    let one = number(&mut lab, &stand);
    deliver(&mut lab, page(second, false));
    let end = number(&mut lab, &stand);
    assert_eq!((before, first, later), (8, 0, vec![0; 3]));
    assert_eq!((one, end), (1, 1));
}

/// The other side forbids to save anything from the chat after the
/// notification has quoted it.
#[test]
fn a_chat_closed_for_sharing_takes_its_text_back() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    let peer = PeerId(2);
    write(&mut lab, peer);
    ripen();
    unseen(&mut lab, Unseen::Hidden);
    let shown = stand.take();
    assert!(matches!(&shown[..], [Told::Show(notice)] if notice.popup));
    deliver(&mut lab, Update::Sharing(vec![(peer, true)]));
    unseen(&mut lab, Unseen::Hidden);
    let told = stand.take();
    let [Told::Show(notice)] = &told[..] else {
        panic!("the text stays in the list of Windows: {told:?}");
    };
    assert!(!notice.popup && !notice.sound);
    assert_eq!(notice.words.text, "Новое сообщение");
}

/// The mute setting of a chat ends while the window is hidden and idle.
#[test]
fn the_end_of_a_mute_setting_changes_the_number() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    lab.app.settings.notices.count_muted = false;
    quiet(&mut lab);
    let now = server_time(&lab.app.model).seconds();
    let until = UnixTime::new(now + 2).unwrap();
    lab.app.model.dialogs[1].unread = 5;
    lab.app.model.dialogs[1].mute = DialogMute::Explicit(MuteSetting::Until(until));
    lab.app.desk.hidden = true;
    assert_eq!(number(&mut lab, &stand), 0);
    // Nothing else happens, so the window has to wake up by itself.
    let out = lab.draw(vec![]);
    let next = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    assert!(next <= Duration::from_secs(3), "{next:?}");
    thread::sleep(next.max(Duration::from_millis(2500)));
    lab.draw(vec![]);
    assert_eq!(stand.look().unread, 5);
}

/// Two breaks. After the first a summary stands for two messages. During the
/// second the person reads one of them on the phone, and a third person writes.
#[test]
fn a_second_break_calls_although_the_numbers_are_the_same() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    let mut dialogs = lab.app.model.dialogs[..10].to_vec();
    let mut turns = vec![];
    for writers in [vec![1, 2], vec![3]] {
        if writers.len() == 1 {
            dialogs[2].read_inbox_max_id = dialogs[2].top_message;
            dialogs[2].unread = 0;
        }
        deliver(&mut lab, Update::Auth(Auth::Offline));
        unseen(&mut lab, Unseen::Hidden);
        deliver(&mut lab, Update::Auth(Auth::Authorized));
        lab.app.model.commands.clear();
        // The difference comes before the list, which takes a while.
        for at in writers {
            let dialog = &mut dialogs[at];
            dialog.top_message.0 += 1;
            dialog.unread += 1;
            let message = tg::Message {
                peer: dialog.peer,
                ..marked(MISSED, row(dialog.top_message.0))
            };
            deliver(&mut lab, Update::Message(message));
        }
        unseen(&mut lab, Unseen::Hidden);
        thread::sleep(Duration::from_millis(1100));
        unseen(&mut lab, Unseen::Hidden);
        deliver(&mut lab, page(dialogs.clone(), false));
        for _ in 0..3 {
            unseen(&mut lab, Unseen::Hidden);
            thread::sleep(Duration::from_millis(400));
        }
        turns.push(stand.take());
    }
    let calls = |t: &Told| matches!(t, Told::Show(n) if n.popup);
    assert!(turns[1].iter().any(calls), "the second break calls nobody");
}

/// The account in use shall change, but the choice cannot be written: the disk
/// is full. The old worker has been ended by then.
#[test]
fn a_failed_change_of_the_account_is_seen_at_the_icon() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, stand) = profile(&temp);
    lab.app.start.link = None;
    deliver(&mut lab, Update::Sharing(vec![(PeerId(2), true)]));
    thread::sleep(Duration::from_millis(300));
    lab.draw(vec![]);
    let mut settings = lab.app.settings.clone();
    settings.active = 4;
    let selection = profile::Selection {
        settings,
        drafts: Default::default(),
        view: Default::default(),
    };
    let ctx = lab.ctx.clone();
    lab.app
        .finish_switch(&ctx, Box::new(selection), || Err(Failure::Stopped));
    wait_for_slot(&mut lab);
    thread::sleep(Duration::from_millis(300));
    lab.draw(vec![]);
    lab.draw(vec![]);
    let look = stand.look();
    stand.take();
    close(&mut lab);
    lab.app.local.take().unwrap().finish();
    assert!(look.link != Link::Up && look.unread == 0);
}

/// Win+L with three notifications in the list, and unlocking later.
#[test]
fn unlocking_windows_keeps_the_order_of_the_notifications() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    let peers = [3, 1, 2].map(|at: usize| lab.app.model.dialogs[at].peer);
    let start = i32::try_from(server_time(&lab.app.model).seconds()).unwrap();
    for (peer, date) in peers.into_iter().zip(start..) {
        let message = tg::Message {
            peer,
            date,
            ..incoming(next_id(&lab, peer))
        };
        deliver(&mut lab, Update::Message(message));
        ripen();
        unseen(&mut lab, Unseen::Hidden);
    }
    let shown = |told: Vec<Told>| -> Vec<Notice> {
        let shown = told.into_iter().filter_map(|told| match told {
            Told::Show(notice) => Some(notice),
            _ => None,
        });
        shown.collect()
    };
    stand.take();
    stand.send(Signal::Locked(true));
    unseen(&mut lab, Unseen::Hidden);
    let locked = shown(stand.take());
    let bare = |n: &Notice| n.words.title == "Oblique" && !n.popup;
    assert!(locked.iter().all(bare) && locked.len() == 3);
    stand.send(Signal::Locked(false));
    unseen(&mut lab, Unseen::Hidden);
    let dates: Vec<_> = shown(stand.take()).iter().map(|n| n.date).collect();
    assert_eq!(dates, [0, 1, 2].map(|more| Some(start + more)));
}

/// After a sleep both can come together.
#[test]
fn a_lock_of_the_system_ends_the_search_even_if_it_is_over_at_once() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    lab.app.model.global_search.open();
    lab.draw(vec![]);
    assert!(lab.app.model.global_search.is_open());
    stand.send(Signal::Locked(true));
    stand.send(Signal::Locked(false));
    lab.draw(vec![]);
    assert!(!lab.app.model.global_search.is_open());
}

/// A chat marked as unread whose mute setting ends.
#[test]
fn a_chat_marked_as_unread_counts_when_its_mute_ends() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    lab.app.settings.notices.count_muted = false;
    quiet(&mut lab);
    let now = server_time(&lab.app.model).seconds();
    let until = UnixTime::new(now + 2).unwrap();
    lab.app.model.dialogs[1].unread_mark = Some(true);
    lab.app.model.dialogs[1].mute = DialogMute::Explicit(MuteSetting::Until(until));
    lab.app.desk.hidden = true;
    assert_eq!(number(&mut lab, &stand), 0);
    let out = lab.draw(vec![]);
    let next = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    assert!(next <= Duration::from_secs(3), "{next:?}");
    thread::sleep(Duration::from_millis(2500));
    lab.draw(vec![]);
    assert_eq!(stand.look().unread, 1);
}

/// After a break the first page is there. The person leaves one of its chats,
/// and a later page is refused.
#[test]
fn a_chat_left_before_the_list_is_complete_is_not_counted() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    quiet(&mut lab);
    lab.app.model.dialogs[1].unread = 8;
    let peer = lab.app.model.dialogs[1].peer;
    assert_eq!(number(&mut lab, &stand), 8);
    let mut first = lab.app.model.dialogs[..50].to_vec();
    deliver(&mut lab, Update::Auth(Auth::Offline));
    deliver(&mut lab, Update::Auth(Auth::Authorized));
    first[1].unread = 3;
    deliver(&mut lab, page(first, true));
    assert_eq!(number(&mut lab, &stand), 3);
    let result = Ok(true);
    let gone = Update::ChatRemoved {
        request: 1,
        peer,
        result,
    };
    deliver(&mut lab, gone);
    lab.app.model.forget_chat(peer);
    assert!(lab.app.model.dialog(peer).is_none());
    assert_eq!(number(&mut lab, &stand), 0);
}

/// Alt+Tab brings the window to the front, and no key reaches it.
#[test]
fn a_new_focus_alone_reads_the_open_chat() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    lab.app.model.open(PEER);
    lab.app.model.timelines.get_mut(&PEER).unwrap().passive = false;
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    quiet(&mut lab);
    lab.app.idle.leave();
    unfocused(&mut lab);
    let id = write(&mut lab, PEER);
    lab.app.model.dialogs[0].unread = 1;
    ripen();
    unfocused(&mut lab);
    lab.draw(vec![Event::WindowFocused(true)]);
    seen(&mut lab);
    assert_eq!(lab.app.model.dialog(PEER).unwrap().read_inbox_max_id, id);
    assert!(matches!(stand.take()[..], [.., Told::Remove(_)]));
}

/// Nobody is there, and the only unread messages of the open chat are gone.
#[test]
fn missing_messages_are_not_read_while_nobody_is_there() {
    for away in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = lab(&temp);
        lab.app.model.open(PEER);
        lab.app.model.timelines.get_mut(&PEER).unwrap().passive = false;
        seen(&mut lab);
        let _stand = Stand::attach(&mut lab);
        quiet(&mut lab);
        if away {
            lab.app.idle.leave();
        }
        lab.app.model.timelines.get_mut(&PEER).unwrap().end = true;
        let top = lab.app.model.dialogs[0].top_message;
        lab.app.model.dialogs[0].read_inbox_max_id = top;
        lab.app.model.dialogs[0].unread = 1;
        seen(&mut lab);
        assert_eq!(lab.app.model.dialogs[0].unread, u32::from(away));
    }
}

/// Mute settings which have ended or end at the same second cost no frames.
#[test]
fn ended_mute_settings_do_not_keep_the_window_awake() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    quiet(&mut lab);
    let now = server_time(&lab.app.model).seconds();
    for (at, dialog) in lab.app.model.dialogs.iter_mut().enumerate() {
        let until = UnixTime::new(now + [-5, 0, 1, 1_000_000][at % 4]).unwrap();
        dialog.unread = 1;
        dialog.mute = DialogMute::Explicit(MuteSetting::Until(until));
    }
    lab.app.desk.hidden = true;
    number(&mut lab, &stand);
    thread::sleep(Duration::from_millis(1200));
    let mut soon = 0;
    for _ in 0..20 {
        let out = lab.draw(vec![]);
        let next = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        soon += u32::from(next < Duration::from_millis(500));
        thread::sleep(Duration::from_millis(60));
    }
    assert!(soon <= 5);
}

/// A chat was closed for sharing and its notification took the text back. Then
/// the worker is lost, and the person connects again by hand. The next worker
/// does not tell about the chat until it is opened.
#[test]
fn a_closed_chat_stays_without_text_after_a_new_connection() {
    let first = closed_chat(false);
    // Here the text has never been shown at all.
    let second = closed_chat(true);
    assert!(!first && !second, "the text is back: {first} {second}");
}

fn closed_chat(from_the_start: bool) -> bool {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    let peer = PeerId(2);
    if from_the_start {
        deliver(&mut lab, Update::Sharing(vec![(peer, true)]));
    }
    let id = write(&mut lab, peer);
    ripen();
    unseen(&mut lab, Unseen::Hidden);
    deliver(&mut lab, Update::Sharing(vec![(peer, true)]));
    unseen(&mut lab, Unseen::Hidden);
    // Until here it may have been shown.
    stand.take();
    let mut dialogs = lab.app.model.dialogs[..10].to_vec();
    let mine = dialogs.iter_mut().find(|d| d.peer == peer).unwrap();
    (mine.top_message, mine.unread) = (id, 1);
    let ctx = lab.ctx.clone();
    lab.app.worker_lost(&ctx, Failure::Stopped);
    unseen(&mut lab, Unseen::Hidden);
    deliver(&mut lab, Update::Auth(Auth::Authorized));
    deliver(&mut lab, page(dialogs, false));
    unseen(&mut lab, Unseen::Hidden);
    unseen(&mut lab, Unseen::Hidden);
    let mut told = stand.take().into_iter();
    told.any(|told| matches!(told, Told::Show(n) if n.words.text.contains("Проверка")))
}

/// The connection breaks again while the list is still being read.
#[test]
fn a_second_break_in_the_middle_of_the_list_counts_no_chat_twice() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    quiet(&mut lab);
    lab.app.model.dialogs[1].unread = 8;
    lab.app.model.dialogs[55].unread = 4;
    let mut numbers = vec![number(&mut lab, &stand)];
    let mut first = lab.app.model.dialogs[..50].to_vec();
    first[1].unread = 3;
    for _ in 0..2 {
        deliver(&mut lab, Update::Auth(Auth::Offline));
        numbers.push(number(&mut lab, &stand));
        deliver(&mut lab, Update::Auth(Auth::Authorized));
        deliver(&mut lab, page(first.clone(), true));
        numbers.push(number(&mut lab, &stand));
    }
    assert_eq!(numbers, [12, 12, 7, 7, 7]);
}

/// The person has read or thrown away the notification of a chat which is
/// closed for sharing. After a new connection somebody writes there again.
#[test]
fn a_closed_chat_keeps_its_words_after_a_new_connection() {
    let mut texts = vec![];
    for new_connection in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = lab(&temp);
        seen(&mut lab);
        let stand = Stand::attach(&mut lab);
        let peer = PeerId(2);
        deliver(&mut lab, Update::Sharing(vec![(peer, true)]));
        let id = write(&mut lab, peer);
        ripen();
        unseen(&mut lab, Unseen::Hidden);
        let told = stand.take();
        let Some(Told::Show(first)) = told.into_iter().find(|t| matches!(t, Told::Show(_))) else {
            panic!("nothing shown");
        };
        texts.push(first.words.text.clone());
        stand.send(Signal::Dismissed(first.key, first.turn));
        unseen(&mut lab, Unseen::Hidden);
        if new_connection {
            let mut dialogs = lab.app.model.dialogs[..10].to_vec();
            let mine = dialogs.iter_mut().find(|d| d.peer == peer).unwrap();
            (mine.top_message, mine.unread) = (id, 1);
            let ctx = lab.ctx.clone();
            lab.app.worker_lost(&ctx, Failure::Stopped);
            unseen(&mut lab, Unseen::Hidden);
            deliver(&mut lab, Update::Auth(Auth::Authorized));
            deliver(&mut lab, page(dialogs, false));
            unseen(&mut lab, Unseen::Hidden);
        }
        write(&mut lab, peer);
        ripen();
        unseen(&mut lab, Unseen::Hidden);
        for told in stand.take() {
            if let Told::Show(notice) = told {
                texts.push(format!("{new_connection}: {}", notice.words.text));
            }
        }
    }
    assert!(texts.iter().all(|t| !t.contains("Проверка")), "{texts:?}");
}
