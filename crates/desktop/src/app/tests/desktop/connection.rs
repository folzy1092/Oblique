// SPDX-License-Identifier: GPL-3.0-or-later
//! What the tray tells about the connection, and the number beside it.
use super::*;
use tg::Failure;

/// The count follows the events only after a pause.
fn number(lab: &mut Lab, stand: &Stand) -> u32 {
    thread::sleep(Duration::from_millis(300));
    unseen(lab, Unseen::Hidden);
    stand.look().unread
}

/// A connected account with one unread message, and the window in the tray.
fn away(temp: &tempfile::TempDir) -> (Lab, Stand) {
    let mut lab = lab(temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    for dialog in &mut lab.app.model.dialogs {
        dialog.unread = 0;
        dialog.unread_mark = Some(false);
    }
    lab.app.model.dialogs[3].unread = 7;
    lab.app.desk.count = Default::default();
    write(&mut lab, PeerId(2));
    ripen();
    unseen(&mut lab, Unseen::Hidden);
    assert_eq!(stand.take().len(), 1);
    assert_eq!((stand.look().link, stand.look().unread), (Link::Up, 8));
    (lab, stand)
}

/// What the worker does after a break.
fn worker(lab: &mut Lab, link: tg::Link) {
    lab.app.start.link = Some(link);
}

fn lost(told: &Told) -> bool {
    let words = crate::notification_policy::lost();
    matches!(told, Told::Show(notice) if notice.words == words && notice.popup)
}

#[test]
fn a_break_which_the_worker_repairs_is_only_seen_at_the_icon() {
    // Whether the chats stay on the screen makes no difference here.
    for event in [Update::Auth(Auth::Offline), Update::Repairing] {
        repaired(event);
    }
}

fn repaired(event: Update) {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, stand) = away(&temp);
    let waiting = |demanded| tg::Link::Waiting {
        at: Instant::now() + Duration::from_secs(30),
        left: None,
        demanded,
    };
    worker(&mut lab, waiting(false));
    deliver(&mut lab, event);
    for (error, link) in [
        (Failure::Timeout, waiting(false)),
        (Failure::Offline, tg::Link::Working),
        (Failure::Proxy, waiting(false)),
        // The worker tries again after a broken answer and a full disk too.
        (Failure::Protocol, waiting(false)),
        (
            Failure::Vault(tg::VaultError::Unavailable),
            tg::Link::Working,
        ),
        // The server asks the worker to wait before it does.
        (Failure::FloodWait(30), waiting(true)),
    ] {
        worker(&mut lab, link);
        deliver(&mut lab, Update::Failed(error));
        // The number from before is nearer to the truth than none.
        assert_eq!(number(&mut lab, &stand), 8);
        assert_eq!(stand.look().link, Link::Broken, "{error:?}");
    }
    deliver(&mut lab, Update::Auth(Auth::Authorized));
    unseen(&mut lab, Unseen::Hidden);
    assert_eq!(stand.look().link, Link::Up);
    assert_eq!(stand.take(), []);
}

#[test]
fn the_end_of_the_connection_is_told_once_and_only_to_an_unseen_window() {
    for (error, ends) in [
        (Failure::Revoked, true),
        (Failure::ConflictingSession, true),
        (Failure::Protocol, false),
        (Failure::Stopped, false),
        (Failure::FloodWait(3_000), false),
    ] {
        for watched in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let (mut lab, stand) = away(&temp);
            if watched {
                seen(&mut lab);
            }
            let ctx = lab.ctx.clone();
            match error {
                Failure::Stopped => {
                    lab.app.start.link = None;
                    lab.app.worker_lost(&ctx, error);
                }
                _ => {
                    worker(
                        &mut lab,
                        match ends {
                            true => tg::Link::Refused,
                            false => tg::Link::Idle,
                        },
                    );
                    deliver(&mut lab, Update::Auth(Auth::Offline));
                    deliver(&mut lab, Update::Failed(error));
                }
            }
            if watched {
                seen(&mut lab);
            } else {
                unseen(&mut lab, Unseen::Hidden);
            }
            let look = stand.look();
            assert_eq!((look.link, look.unread), (Link::Lost, 0), "{error:?}");
            // The texts go when the session has been ended from elsewhere.
            let mut told = stand.take();
            let cleared = told.first() == Some(&Told::Clear);
            assert_eq!(cleared, ends, "{error:?}");
            told.retain(|told| *told != Told::Clear);
            assert_eq!(told.len(), usize::from(!watched), "{told:?}");
            assert!(told.iter().all(lost));
            // Nothing more, whatever fails afterwards.
            deliver(&mut lab, Update::Failed(Failure::Offline));
            unseen(&mut lab, Unseen::Hidden);
            assert_eq!(stand.take(), []);
            if !watched && error == Failure::Protocol {
                // It is right only as long as nobody has connected again.
                worker(&mut lab, tg::Link::Working);
                unseen(&mut lab, Unseen::Hidden);
                assert_eq!(stand.look().link, Link::Broken);
                deliver(&mut lab, Update::Auth(Auth::Authorized));
                unseen(&mut lab, Unseen::Hidden);
                assert!(matches!(stand.take()[..], [Told::Remove(_)]));
                assert_eq!(stand.look().link, Link::Up);
                continue;
            }
            // The window itself says what has happened.
            seen(&mut lab);
            let left = stand.take();
            match watched {
                true => assert_eq!(left, []),
                false => assert!(matches!(left[..], [Told::Remove(_)])),
            }
            unseen(&mut lab, Unseen::Hidden);
            assert_eq!(stand.take(), []);
        }
    }
}

#[test]
fn a_connection_which_the_person_has_ended_is_no_news() {
    for command in [Command::Disconnect, Command::Logout] {
        let temp = tempfile::tempdir().unwrap();
        let (mut lab, stand) = away(&temp);
        lab.app.desk.submitted(&command);
        deliver(&mut lab, Update::Auth(Auth::Offline));
        unseen(&mut lab, Unseen::Hidden);
        let look = stand.look();
        assert_eq!((look.link, look.unread), (Link::Idle, 0));
        // Without a sign-out the messages are still unread.
        let expected = match command {
            Command::Logout => vec![Told::Clear],
            _ => vec![],
        };
        assert_eq!(stand.take(), expected);
    }
    // A rejected session cannot be repaired by waiting either.
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, stand) = away(&temp);
    deliver(&mut lab, Update::Auth(Auth::Offline));
    deliver(&mut lab, Update::Auth(Auth::RestoreRejected));
    unseen(&mut lab, Unseen::Hidden);
    assert_eq!(stand.look().link, Link::Lost);
    let told = stand.take();
    assert!(told[0] == Told::Clear && lost(&told[1]) && told.len() == 2);
}

#[test]
fn a_refused_sign_out_is_no_sign_out() {
    for error in [Failure::Pending, Failure::Busy, Failure::FloodWait(9)] {
        let temp = tempfile::tempdir().unwrap();
        let (mut lab, stand) = away(&temp);
        lab.app.desk.submitted(&Command::Logout);
        deliver(&mut lab, Update::Failed(error));
        // Much later the network is away for a moment.
        deliver(&mut lab, Update::Auth(Auth::Offline));
        assert_eq!(number(&mut lab, &stand), 8);
        assert_eq!(stand.look().link, Link::Broken);
        assert_eq!(stand.take(), []);
    }
}

#[test]
fn a_disconnect_which_meets_the_break_is_idle_without_an_alarm() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, stand) = away(&temp);
    lab.app.desk.submitted(&Command::Disconnect);
    // The worker has already given up its attempts when this is read.
    worker(&mut lab, tg::Link::Idle);
    deliver(&mut lab, Update::Repairing);
    unseen(&mut lab, Unseen::Hidden);
    assert_eq!((stand.look().link, stand.take()), (Link::Broken, vec![]));
    deliver(&mut lab, Update::Auth(Auth::Offline));
    unseen(&mut lab, Unseen::Hidden);
    let look = stand.look();
    assert_eq!((look.link, look.unread), (Link::Idle, 0));
    assert_eq!(stand.take(), []);
}

#[test]
fn a_sign_out_cut_off_by_the_break_leaves_the_notifications() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, stand) = away(&temp);
    lab.app.desk.submitted(&Command::Logout);
    assert!(lab.app.desk.signs_out());
    deliver(&mut lab, Update::Repairing);
    assert!(!lab.app.desk.signs_out());
    // Later the worker gives up. The messages are still unread.
    worker(&mut lab, tg::Link::Idle);
    deliver(&mut lab, Update::Auth(Auth::Offline));
    unseen(&mut lab, Unseen::Hidden);
    assert_eq!(stand.look().link, Link::Lost);
    let told = stand.take();
    assert!(told.len() == 1 && lost(&told[0]), "{told:?}");
}

#[test]
fn the_number_does_not_depend_on_the_loaded_pages() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, stand) = away(&temp);
    let people = lab.app.model.dialogs.iter();
    let people = people.filter(|d| !d.archived && !d.pinned && d.group.is_none());
    let mut all: Vec<_> = people.take(60).cloned().collect();
    for dialog in &mut all {
        dialog.unread = 0;
    }
    let read = all[10].peer;
    (all[10].unread, all[50].unread) = (2, 40);
    let mut rest = all.split_off(30);
    // It had 7 messages. Meanwhile 5 have been read, and the chat comes late.
    let late = lab.app.model.dialogs[3].peer;
    rest.push(all.remove(all.iter().position(|d| d.peer == late).unwrap()));
    rest[30].unread = 2;
    deliver(&mut lab, Update::Auth(Auth::Offline));
    deliver(&mut lab, Update::Auth(Auth::Authorized));
    let mut numbers = vec![number(&mut lab, &stand)];
    for (dialogs, more) in [(all, true), (rest, false)] {
        lab.app.model.commands.clear();
        let page = Update::Dialogs {
            archived: false,
            dialogs,
            more,
        };
        deliver(&mut lab, page);
        numbers.push(number(&mut lab, &stand));
    }
    // What a chat had stays until the chat has come again.
    assert_eq!(numbers, [8, 2 + 7, 2 + 40 + 2]);
    let dialogs = &mut lab.app.model.dialogs;
    dialogs.iter_mut().find(|d| d.peer == read).unwrap().unread = 0;
    deliver(&mut lab, Update::Elsewhere(1));
    assert_eq!(number(&mut lab, &stand), 42);
}

#[test]
fn a_hidden_window_reads_the_whole_list() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, _stand) = away(&temp);
    let first = lab.app.model.dialogs[..3].to_vec();
    deliver(&mut lab, Update::Auth(Auth::Offline));
    deliver(&mut lab, Update::Auth(Auth::Authorized));
    lab.app.model.commands.clear();
    let page = Update::Dialogs {
        archived: false,
        dialogs: first,
        more: true,
    };
    deliver(&mut lab, page);
    let delay = |lab: &mut Lab| {
        unseen(lab, Unseen::Hidden);
        let out = lab.draw(vec![]);
        out.viewport_output[&egui::ViewportId::ROOT].repaint_delay
    };
    let start = Instant::now();
    loop {
        let wait = delay(&mut lab);
        if lab.app.model.list_read() {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(20));
        assert!(wait <= Duration::from_secs(2), "{wait:?}");
        thread::sleep(wait);
    }
    // Then there is nothing left which would have to wake it up, once it has
    // given back the photographs of the list.
    thread::sleep(Duration::from_millis(1100));
    assert!(delay(&mut lab) > Duration::from_secs(20));
    lab.app.model.loads.ahead += Duration::from_secs(60);
    delay(&mut lab);
    assert_eq!(delay(&mut lab), Duration::MAX);
}

#[test]
fn the_number_belongs_to_the_account_in_use() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, stand) = profile(&temp);
    lab.app.model.dialogs[0].unread = 23;
    lab.app.desk.count = Default::default();
    lab.draw(vec![]);
    assert!(stand.look().unread >= 23);
    let ctx = lab.ctx.clone();
    lab.app.switch(&ctx, 4);
    wait_for_slot(&mut lab);
    assert_eq!(lab.app.settings.active, 4);
    lab.draw(vec![]);
    let look = stand.look();
    assert_eq!((look.unread, look.link), (0, Link::Idle));
    lab.app.local.take().unwrap().finish();
}

#[test]
fn a_quick_sign_in_does_not_inherit_the_number() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, stand) = profile(&temp);
    lab.app.model.dialogs[0].unread = 23;
    lab.app.desk.count = Default::default();
    lab.draw(vec![]);
    assert!(stand.look().unread >= 23);
    // The other account is connected before anything has been drawn.
    let scope = Scope {
        account: AccountId(4),
        ..lab.app.model.scope
    };
    lab.app.model = Model::new(scope);
    deliver(&mut lab, Update::Auth(Auth::Authorized));
    lab.draw(vec![]);
    let look = stand.look();
    assert_eq!((look.unread, look.link), (0, Link::Up));
    lab.app.local.take().unwrap().finish();
}

#[test]
fn the_word_at_the_icon_promises_nothing_without_a_connection() {
    let temp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&temp).unwrap().join("tray");
    let mut lab = slot_lab(&root, true);
    let stand = Stand::attach_empty(&mut lab);
    lab.draw(vec![]);
    close(&mut lab);
    assert!(lab.app.desk.hidden);
    let text = farewell(Link::Idle, true);
    assert_eq!(stand.take(), [Told::Stays(text)]);
    assert!(lab.app.save());
    lab.app.local.take().unwrap().finish();
    // Nor if Windows does not show the notifications.
    for off in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let (mut lab, stand) = profile(&temp);
        if off {
            lab.app.settings.notices.enabled = false;
        } else {
            stand.0.borrow_mut().obstacle = Some(Obstacle::Off);
        }
        lab.draw(vec![]);
        stand.take();
        close(&mut lab);
        let text = farewell(Link::Up, false);
        assert_eq!(stand.take(), [Told::Stays(text)]);
        assert!(lab.app.save());
        lab.app.local.take().unwrap().finish();
    }
}

#[test]
fn a_second_start_waits_while_the_program_ends() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, stand) = profile(&temp);
    close(&mut lab);
    assert!(!stand.0.borrow().ending);
    stand.send(Signal::Quit);
    lab.draw(vec![]);
    assert_eq!(lab.app.pending, Some(AfterSave::Close));
    // It must hear so before the profile has been written.
    assert!(stand.0.borrow().ending && !stand.ended());
    wait_for_slot(&mut lab);
    lab.draw(vec![]);
    assert!(lab.app.joining && stand.ended());
    lab.app.local.take().unwrap().finish();
}

#[test]
fn the_open_chat_is_back_after_a_break_in_the_tray() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    lab.app.model.open(PEER);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    let dialogs = lab.app.model.dialogs[..10].to_vec();
    unseen(&mut lab, Unseen::Hidden);
    for auth in [Auth::Offline, Auth::Authorized] {
        lab.app.page = lab.app.page.after_auth(auth);
        deliver(&mut lab, Update::Auth(auth));
        unseen(&mut lab, Unseen::Hidden);
    }
    let page = Update::Dialogs {
        archived: false,
        dialogs,
        more: false,
    };
    deliver(&mut lab, page);
    unseen(&mut lab, Unseen::Hidden);
    stand.send(Signal::Come);
    lab.draw(vec![]);
    seen(&mut lab);
    assert_eq!(lab.app.model.primary, Some(PEER));
}

#[test]
fn stopping_the_connection_by_hand_is_no_news_either() {
    let temp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&temp).unwrap().join("stop");
    let (mut lab, _) = super::super::start::stand(&root);
    super::super::start::open(&mut lab, 4);
    let stand = Stand::attach_empty(&mut lab);
    deliver(&mut lab, Update::Auth(Auth::Authorized));
    unseen(&mut lab, Unseen::Hidden);
    assert_eq!(stand.look().link, Link::Up);
    let ctx = lab.ctx.clone();
    lab.app.stop_connection(&ctx);
    wait_for_slot(&mut lab);
    unseen(&mut lab, Unseen::Hidden);
    assert!(lab.app.client.is_none());
    assert_eq!((stand.look().link, stand.take()), (Link::Idle, vec![]));
    lab.app.local.take().unwrap().finish();
}

/// Nobody touches a window in the tray, so its profile locks as any other.
#[test]
fn a_profile_in_the_tray_locks_by_itself() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, stand) = profile(&temp);
    lab.app.settings.auto_lock = 60;
    write(&mut lab, PeerId(2));
    ripen();
    unseen(&mut lab, Unseen::Hidden);
    assert_eq!(stand.take().len(), 1);
    lab.app.idle.passed = [Duration::from_secs(60); 2];
    unseen(&mut lab, Unseen::Hidden);
    wait_for_slot(&mut lab);
    unseen(&mut lab, Unseen::Hidden);
    assert!(lab.app.local.is_none() && lab.app.desk.hidden);
    let told = stand.take();
    assert!(!told.is_empty() && told.iter().all(|told| *told == Told::Clear));
    assert!(!stand.look().unlocked);
}
