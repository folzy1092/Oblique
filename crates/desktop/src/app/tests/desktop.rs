//! OB-NOTIFY-01: what goes on while nobody looks at the window.
use super::*;
use crate::desktop_shell::Shell;
use crate::notices::Notice;
use std::{cell::RefCell, rc::Rc};
use tg::{Event as Update, MessageId, PeerId};

const PEER: PeerId = PeerId(1);

/// Both ways to have no picture. eframe calls only `logic` for the first.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Unseen {
    Minimized,
    Hidden,
}
const UNSEEN: [Unseen; 2] = [Unseen::Minimized, Unseen::Hidden];

fn lab(temp: &tempfile::TempDir) -> Lab {
    Lab::new(crate::lab_dir(temp).unwrap().join("desktop"), true)
}

fn tell(lab: &mut Lab, event: Update) {
    let scope = lab.app.model.scope;
    lab.app.model.ingest(scope, event);
}

fn incoming(id: i32) -> tg::Message {
    tg::Message {
        peer: PEER,
        id: MessageId(id),
        text: "Проверка".into(),
        text_kind: tg::TextKind::Plain,
        outgoing: false,
        date: id,
        edited: false,
        document: None,
        byline: Default::default(),
    }
}

/// The input of a focused window, so that only the picture is missing.
fn unseen(lab: &mut Lab, how: Unseen) {
    let mut raw = RawInput {
        focused: true,
        ..Default::default()
    };
    if how == Unseen::Hidden {
        lab.app.desk.hidden = true;
        lab.draw_input(raw);
        return;
    }
    let root = raw.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
    root.minimized = Some(true);
    let (ctx, app) = (lab.ctx.clone(), &mut lab.app);
    let mut frame = eframe::Frame::_new_kittest();
    let _ = ctx.run_logic(&raw, |ctx| app.logic(ctx, &mut frame));
}

fn seen(lab: &mut Lab) {
    lab.app.desk.hidden = false;
    for _ in 0..3 {
        lab.draw_input(RawInput {
            focused: true,
            ..Default::default()
        });
    }
}

#[test]
fn an_unseen_window_loads_its_chats_after_a_reconnect() {
    for how in UNSEEN {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = lab(&temp);
        seen(&mut lab);
        let mut dialog = lab.app.model.dialog(PEER).unwrap().clone();
        dialog.mute = tg::dialog_mute::DialogMute::Inherit;
        tell(&mut lab, Update::Auth(Auth::Offline));
        tell(&mut lab, Update::Auth(Auth::Authorized));
        assert!(!lab.app.model.commands.is_empty());
        unseen(&mut lab, how);
        assert!(lab.app.model.commands.is_empty(), "{how:?}");
        let page = Update::Dialogs {
            archived: false,
            dialogs: vec![dialog],
            more: false,
        };
        tell(&mut lab, page);
        unseen(&mut lab, how);
        // The stand has answered what the chats inherit.
        let dialog = lab.app.model.dialog(PEER).unwrap();
        assert!(lab.app.model.mute_default(dialog).is_some(), "{how:?}");
    }
}

#[test]
fn an_unseen_window_neither_reads_nor_types() {
    for how in UNSEEN {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = lab(&temp);
        lab.app.settings.profile = false;
        lab.app.model.open(PEER);
        seen(&mut lab);
        let last = lab.app.model.dialog(PEER).unwrap().top_message.0;
        lab.app.model.timelines.get_mut(&PEER).unwrap().passive = false;
        lab.app.model.dialogs[0].unread = 0;
        tell(&mut lab, Update::Message(incoming(last + 1)));
        let left = |lab: &Lab| lab.app.model.dialog(PEER).unwrap().unread;
        assert_eq!(left(&lab), 1);
        // These were asked for in the last picture, but have not left.
        let (request, through) = (1, MessageId(last + 1));
        let waiting = [
            Command::Read {
                peer: PEER,
                request,
                through,
            },
            Command::Typing(PEER),
        ];
        lab.app.model.commands.extend(waiting);
        for _ in 0..3 {
            unseen(&mut lab, how);
        }
        assert_eq!(left(&lab), 1, "{how:?}");
        let commands = &lab.app.model.commands;
        assert!(matches!(commands[..], [Command::Read { .. }]), "{how:?}");
        lab.app.model.commands.clear();
        // The same chat in the same place is read once it can be seen.
        seen(&mut lab);
        assert_eq!(left(&lab), 0, "{how:?}");
    }
}

#[test]
fn an_unseen_window_leaves_the_cover_of_a_lock_alone() {
    for how in UNSEEN {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = lab(&temp);
        seen(&mut lab);
        lab.app.model.commands.push(Command::NotifyDefaults);
        lab.app.shield = Some(AfterSave::Lock);
        unseen(&mut lab, how);
        assert_eq!(lab.app.model.commands.len(), 1, "{how:?}");
    }
}

#[test]
fn a_draft_is_saved_without_a_picture() {
    let temp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&temp).unwrap().join("draft");
    let mut lab = slot_lab(&root, true);
    // A failed send gives its text back to the composer.
    lab.app.model.draft_changed = true;
    lab.app.save_at = None;
    unseen(&mut lab, Unseen::Minimized);
    assert!(lab.app.save_at.is_some());
    lab.app.local.take().unwrap().finish();
}

#[test]
fn a_hidden_window_draws_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    assert_ne!(lab.app.model.drawn, [None; 2]);
    lab.app.desk.hidden = true;
    let out = lab.draw(vec![]);
    let texts = out
        .shapes
        .iter()
        .filter(|s| matches!(s.shape, Shape::Text(_)));
    assert_eq!(texts.count(), 0);
    assert_eq!(lab.app.model.drawn, [None; 2]);
}

#[derive(Clone, Debug, PartialEq)]
enum Told {
    Show(Notice),
    Remove(u64),
    Clear,
}

/// The desktop of a computer without Windows.
#[derive(Clone, Default)]
struct Stand(Rc<RefCell<Vec<Told>>>);

impl Shell for Stand {
    fn show(&mut self, notice: Notice) {
        self.0.borrow_mut().push(Told::Show(notice));
    }
    fn remove(&mut self, key: u64) {
        self.0.borrow_mut().push(Told::Remove(key));
    }
    fn clear(&mut self) {
        self.0.borrow_mut().push(Told::Clear);
    }
}

impl Stand {
    fn attach(lab: &mut Lab) -> Self {
        let stand = Self::default();
        lab.app.desk.shell = Some(Box::new(stand.clone()));
        // Most chats of the stand do not know whether they are muted.
        use tg::dialog_mute::{DialogMute, MuteSetting};
        for dialog in &mut lab.app.model.dialogs[..10] {
            dialog.mute = DialogMute::Explicit(MuteSetting::Audible);
        }
        stand
    }
    fn take(&self) -> Vec<Told> {
        self.0.take()
    }
    /// Title and text of the only notification.
    fn only(&self) -> (String, String) {
        match &self.take()[..] {
            [Told::Show(notice)] => (notice.words.title.clone(), notice.words.text.clone()),
            other => panic!("{other:?}"),
        }
    }
}

fn deliver(lab: &mut Lab, event: Update) {
    lab.app.desk.deliver(&mut lab.app.model, event);
}

fn next_id(lab: &Lab, peer: PeerId) -> i32 {
    lab.app.model.dialog(peer).unwrap().top_message.0 + 1
}

fn write(lab: &mut Lab, peer: PeerId) -> MessageId {
    let id = next_id(lab, peer);
    let message = tg::Message {
        peer,
        ..incoming(id)
    };
    deliver(lab, Update::Message(message));
    MessageId(id)
}

fn unfocused(lab: &mut Lab) -> egui::FullOutput {
    lab.draw_input(RawInput {
        focused: false,
        ..Default::default()
    })
}

/// Longer than a message has to ripen.
fn ripen() {
    thread::sleep(Duration::from_millis(120));
}

#[test]
fn an_unseen_window_calls_the_person() {
    for how in UNSEEN {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = lab(&temp);
        seen(&mut lab);
        let stand = Stand::attach(&mut lab);
        // Even from the chat which was on the screen.
        write(&mut lab, PEER);
        ripen();
        unseen(&mut lab, how);
        let title = lab.app.model.dialog(PEER).unwrap().title.clone();
        assert_eq!(stand.only(), (title, "Проверка".into()), "{how:?}");
        unseen(&mut lab, how);
        assert_eq!(stand.take(), []);
    }
}

#[test]
fn only_the_chat_in_front_of_the_person_is_quiet() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    lab.app.model.open(PEER);
    lab.app.model.timelines.get_mut(&PEER).unwrap().passive = false;
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    write(&mut lab, PEER);
    ripen();
    seen(&mut lab);
    assert_eq!(stand.take(), []);
    // The same picture behind another program.
    write(&mut lab, PEER);
    ripen();
    let out = unfocused(&mut lab);
    let commands = &out.viewport_output[&egui::ViewportId::ROOT].commands;
    let flash = egui::UserAttentionType::Informational;
    assert!(commands.contains(&egui::ViewportCommand::RequestUserAttention(flash)));
    let shown = match &stand.take()[..] {
        [Told::Show(notice)] => notice.key,
        other => panic!("{other:?}"),
    };
    // Looking at it reads it, and another chat does not hide a call.
    seen(&mut lab);
    assert_eq!(stand.take(), [Told::Remove(shown)]);
    write(&mut lab, PeerId(2));
    ripen();
    seen(&mut lab);
    assert_eq!(stand.take().len(), 1);
}

#[test]
fn another_version_of_an_old_message_is_not_new() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    let peer = PeerId(2);
    let id = write(&mut lab, peer);
    lab.app.desk.notices = Default::default();
    let again = |edited, text: &str| {
        Update::Message(tg::Message {
            peer,
            edited,
            text: text.into(),
            ..incoming(id.0)
        })
    };
    // Telegram leaves the mark out when only buttons or reactions change.
    deliver(&mut lab, again(false, "Проверка"));
    deliver(&mut lab, again(true, "Другой текст"));
    ripen();
    unfocused(&mut lab);
    assert_eq!(stand.take(), []);
    // My own messages from another device do not call either.
    let mine = tg::Message {
        peer,
        outgoing: true,
        ..incoming(id.0 + 1)
    };
    deliver(&mut lab, Update::Message(mine));
    ripen();
    unfocused(&mut lab);
    assert_eq!(stand.take(), []);
}

#[test]
fn a_new_person_is_asked_for_and_named() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    let peer = PeerId(900_001);
    let now = jiff::Timestamp::now().as_second() as i32;
    let from = |id, date| {
        Update::Message(tg::Message {
            peer,
            date,
            ..incoming(id)
        })
    };
    // An old message whose reactions have changed looks the same otherwise.
    deliver(&mut lab, from(40, now - 1000));
    ripen();
    unfocused(&mut lab);
    assert!(lab.app.model.dialog(peer).is_none());
    deliver(&mut lab, from(50, now));
    ripen();
    unfocused(&mut lab);
    unfocused(&mut lab);
    let expected = ("Анна Синтетическая".to_owned(), "Проверка".to_owned());
    assert_eq!(stand.only(), expected);
}

#[test]
fn a_reconnect_gives_one_summary() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    write(&mut lab, PeerId(2));
    ripen();
    unfocused(&mut lab);
    assert_eq!(stand.take().len(), 1);
    // The stand mutes groups, and here only people write.
    let people = lab.app.model.dialogs.iter().filter(|d| d.group.is_none());
    let mut dialogs: Vec<_> = people.take(3).cloned().collect();
    for dialog in &mut dialogs {
        dialog.mute = tg::dialog_mute::DialogMute::Inherit;
    }
    // A lost connection does not take back what is still unread.
    deliver(&mut lab, Update::Auth(Auth::Offline));
    unfocused(&mut lab);
    assert_eq!(stand.take(), []);
    deliver(&mut lab, Update::Auth(Auth::Authorized));
    for dialog in &dialogs {
        let message = tg::Message {
            peer: dialog.peer,
            ..incoming(dialog.top_message.0 + 10)
        };
        deliver(&mut lab, Update::RecoveredMessage(message));
    }
    let page = Update::Dialogs {
        archived: false,
        dialogs,
        more: false,
    };
    deliver(&mut lab, page);
    unfocused(&mut lab);
    thread::sleep(Duration::from_millis(1100));
    unfocused(&mut lab);
    let text = "Новых сообщений: 3, чатов: 3";
    assert_eq!(stand.only(), ("Oblique".into(), text.into()));
}

#[test]
fn a_lock_and_the_end_of_the_session_take_notifications_back() {
    for sign_out in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = lab(&temp);
        seen(&mut lab);
        let stand = Stand::attach(&mut lab);
        write(&mut lab, PeerId(2));
        ripen();
        unfocused(&mut lab);
        assert_eq!(stand.take().len(), 1);
        if sign_out {
            lab.app.desk.submitted(&Command::Logout);
            deliver(&mut lab, Update::Auth(Auth::Offline));
        } else {
            lab.app.shield = Some(AfterSave::Lock);
        }
        unfocused(&mut lab);
        assert_eq!(stand.take(), [Told::Clear]);
        // Nothing calls behind the cover.
        if !sign_out {
            write(&mut lab, PeerId(2));
            ripen();
            unfocused(&mut lab);
            assert_eq!(stand.take(), []);
        }
    }
}

#[test]
fn a_protected_group_and_streamer_mode_are_not_quoted() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    let peer = PeerId(4);
    let index = lab.app.model.indices[&peer];
    let details = tg::GroupDetails {
        kind: tg::GroupKind::Group,
        members: None,
        role: None,
        protected: true,
        admin: Box::new([]),
        personal: None,
        defaults: None,
        community: false,
    };
    let dialog = &mut lab.app.model.dialogs[index];
    dialog.group = Some(tg::GroupInfo::Active(details).into());
    let title = dialog.title.clone();
    write(&mut lab, peer);
    ripen();
    unfocused(&mut lab);
    assert_eq!(stand.only(), (title, "Новое сообщение".into()));
    lab.app
        .settings
        .theme
        .streamer
        .set(crate::streamer::MODE, true);
    unfocused(&mut lab);
    assert_eq!(stand.only(), ("Oblique".into(), "Новое сообщение".into()));
}
