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
