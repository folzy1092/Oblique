//! OB-NOTIFY-01: what goes on while nobody looks at the window.
use super::super::desktop::server_time;
use super::*;
use crate::desktop_shell::{Autostart, Link, Look, Obstacle, Shell, Signal, farewell};
use crate::notices::Notice;
use crate::notification_policy::{Choices, Level};
use std::{cell::RefCell, rc::Rc};
use tg::{Event as Update, MessageId, News, PeerId};

mod arrivals;
mod away;
mod connection;
mod photograph;

const PEER: PeerId = PeerId(1);

/// Both ways to have no picture. eframe calls only `logic` for the first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Unseen {
    Minimized,
    Hidden,
}
pub(super) const UNSEEN: [Unseen; 2] = [Unseen::Minimized, Unseen::Hidden];

fn lab(temp: &tempfile::TempDir) -> Lab {
    Lab::new(crate::lab_dir(temp).unwrap().join("desktop"), true)
}

fn tell(lab: &mut Lab, event: Update) {
    let scope = lab.app.model.scope;
    lab.app.model.ingest(scope, event);
}

/// A row as a history or an edit brings it.
fn row(id: i32) -> tg::Message {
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
        extra: Default::default(),
    }
}

/// The same as somebody has just written it.
fn marked(news: News, mut message: tg::Message) -> tg::Message {
    message.extra.delivery = tg::Delivery::new(news);
    message
}

fn incoming(id: i32) -> tg::Message {
    marked(News::default(), row(id))
}

const MISSED: News = News {
    missed: true,
    silent: false,
    mention: None,
};

/// The input of a focused window, so that only the picture is missing.
pub(super) fn unseen(lab: &mut Lab, how: Unseen) {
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

pub(super) fn seen(lab: &mut Lab) {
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
fn an_unseen_window_loads_no_photographs() {
    for how in UNSEEN {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = lab(&temp);
        lab.app.model.open(PEER);
        // The small ones of the list have been seen for longer.
        lab.app.model.faces.clear();
        seen(&mut lab);
        let mut message = incoming(next_id(&lab, PEER));
        let file = tg::PictureFile::lab(b'x', 800, 600, 1000);
        let picture = tg::Picture::lab_with_files(1, (800, 600), &[], false, &[file]);
        message.extra.picture = Some(picture);
        tell(&mut lab, Update::Message(message));
        // It has been seen, but not for long enough. The list needs a frame to
        // move to the new row.
        while lab.app.model.loads.drawn() == 0 {
            lab.draw(vec![]);
        }
        assert_eq!(lab.app.model.loads.answered(), 0);
        lab.app.model.loads.ahead += Duration::from_secs(1);
        for _ in 0..3 {
            unseen(&mut lab, how);
        }
        assert_eq!(lab.app.model.loads.answered(), 0, "{how:?}");
        // A new look begins when the window comes back.
        seen(&mut lab);
        lab.app.model.loads.ahead += Duration::from_secs(1);
        seen(&mut lab);
        assert_eq!(lab.app.model.loads.answered(), 1, "{how:?}");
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
        assert_eq!(lab.app.model.drawn, [Some(PEER), None]);
        for _ in 0..3 {
            unseen(&mut lab, how);
        }
        // Nobody on the screen, so nobody's visits have to be told.
        assert_eq!(lab.app.model.drawn, [None; 2], "{how:?}");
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
    Stays(String),
}

/// The desktop of a computer without Windows.
#[derive(Clone, Default)]
struct Stand(Rc<RefCell<Desktop>>);

#[derive(Default)]
struct Desktop {
    told: Vec<Told>,
    look: Look,
    signals: Vec<Signal>,
    no_tray: bool,
    /// A second start would wait.
    ending: bool,
    ended: bool,
    obstacle: Option<Obstacle>,
    autostart: Option<Autostart>,
    refused: bool,
}

struct Line(Stand);

impl Shell for Line {
    fn tray(&self) -> bool {
        !self.0.0.borrow().no_tray
    }
    fn show(&mut self, notice: Notice) {
        self.0.push(Told::Show(notice));
    }
    fn remove(&mut self, key: u64) {
        self.0.push(Told::Remove(key));
    }
    fn clear(&mut self) {
        self.0.push(Told::Clear);
    }
    fn look(&mut self, look: &Look) {
        self.0.0.borrow_mut().look = look.clone();
    }
    fn stays(&mut self, text: &str) {
        self.0.push(Told::Stays(text.into()));
    }
    fn ending(&mut self, on: bool) {
        self.0.0.borrow_mut().ending = on;
    }
    fn signals(&mut self) -> Vec<Signal> {
        std::mem::take(&mut self.0.0.borrow_mut().signals)
    }
    fn obstacle(&self) -> Option<Obstacle> {
        self.0.0.borrow().obstacle
    }
    fn autostart(&mut self) -> Option<Autostart> {
        self.0.0.borrow().autostart
    }
    fn set_autostart(&mut self, on: bool) -> bool {
        let mut desktop = self.0.0.borrow_mut();
        if !desktop.refused {
            desktop.autostart = Some(if on { Autostart::On } else { Autostart::Off });
        }
        !desktop.refused
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        self.0.0.borrow_mut().ended = true;
    }
}

impl Stand {
    fn attach_empty(lab: &mut Lab) -> Self {
        let stand = Self::default();
        lab.app.desk.shell = Some(Box::new(Line(stand.clone())));
        // The worker repairs a break by itself, if a test says nothing else.
        lab.app.start.link = Some(tg::Link::Working);
        stand
    }
    fn attach(lab: &mut Lab) -> Self {
        let stand = Self::attach_empty(lab);
        // Most chats of the stand do not know whether they are muted.
        use tg::dialog_mute::{DialogMute, MuteSetting};
        for dialog in &mut lab.app.model.dialogs[..10] {
            dialog.mute = DialogMute::Explicit(MuteSetting::Audible);
        }
        stand
    }
    fn push(&self, told: Told) {
        self.0.borrow_mut().told.push(told);
    }
    fn take(&self) -> Vec<Told> {
        std::mem::take(&mut self.0.borrow_mut().told)
    }
    fn send(&self, signal: Signal) {
        self.0.borrow_mut().signals.push(signal);
    }
    fn look(&self) -> Look {
        self.0.borrow().look.clone()
    }
    fn ended(&self) -> bool {
        self.0.borrow().ended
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
    let flash = egui::UserAttentionType::Informational;
    assert!(commands(&out).contains(&egui::ViewportCommand::RequestUserAttention(flash)));
    let shown = match &stand.take()[..] {
        [Told::Show(notice)] => notice.key,
        other => panic!("{other:?}"),
    };
    // Looking at it reads it, and another chat does not hide a call.
    seen(&mut lab);
    assert_eq!(stand.take(), [Told::Remove(shown)]);
    write(&mut lab, PeerId(2));
    ripen();
    let focused = || RawInput {
        focused: true,
        ..Default::default()
    };
    let out = lab.draw_input(focused());
    assert_eq!(stand.take().len(), 1);
    // The button of a window in front has no reason to flash.
    let flash = egui::ViewportCommand::RequestUserAttention(flash);
    assert!(!commands(&out).contains(&flash));
    // Further up in the same chat the new message is out of sight.
    write(&mut lab, PEER);
    ripen();
    let timeline = lab.app.model.timelines.get_mut(&PEER).unwrap();
    timeline.at_bottom = false;
    lab.draw_input(focused());
    assert!(matches!(stand.take()[..], [Told::Show(_)]));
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
            ..row(id.0)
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
        ..row(id.0 + 1)
    };
    deliver(&mut lab, Update::Message(mine));
    ripen();
    unfocused(&mut lab);
    assert_eq!(stand.take(), []);
}

#[test]
fn a_deleted_message_which_comes_again_does_not_call() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    let peer = PeerId(2);
    let id = write(&mut lab, peer);
    let deletion = Update::Deleted {
        peer: Some(peer),
        ids: vec![id],
    };
    deliver(&mut lab, deletion);
    // The answer to an older request still contains it.
    let again = tg::Message {
        peer,
        ..incoming(id.0)
    };
    deliver(&mut lab, Update::RecoveredMessage(again));
    thread::sleep(Duration::from_millis(1100));
    unfocused(&mut lab);
    unfocused(&mut lab);
    assert_eq!(stand.take(), []);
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

fn commands(out: &egui::FullOutput) -> &[egui::ViewportCommand] {
    &out.viewport_output[&egui::ViewportId::ROOT].commands
}

/// The close button, Alt+F4, or another program which ends this one.
fn close(lab: &mut Lab) -> Vec<egui::ViewportCommand> {
    let mut raw = RawInput::default();
    let root = raw.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
    root.events.push(egui::ViewportEvent::Close);
    commands(&lab.draw_input(raw)).to_vec()
}

const UP: [egui::ViewportCommand; 3] = [
    egui::ViewportCommand::Visible(true),
    egui::ViewportCommand::Minimized(false),
    egui::ViewportCommand::Focus,
];

/// An open profile, as after a real unlock.
fn profile(temp: &tempfile::TempDir) -> (Lab, Stand) {
    let root = crate::lab_dir(temp).unwrap().join("tray");
    let mut lab = slot_lab(&root, true);
    let scope = lab.app.model.scope;
    lab.app
        .model
        .ingest(scope, Update::Auth(tg::Auth::Authorized));
    crate::model::fixture::load(&mut lab.app.model, 12, 5);
    let stand = Stand::attach(&mut lab);
    lab.draw(vec![]);
    (lab, stand)
}

#[test]
fn closing_leaves_the_program_in_the_tray_and_says_so_once() {
    use egui::ViewportCommand::{CancelClose, Visible};
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, stand) = profile(&temp);
    for first in [true, false] {
        lab.app.defer(AfterSave::ConfirmProfile);
        wait_for_slot(&mut lab);
        assert!(lab.app.save_at.is_none());
        let sent = close(&mut lab);
        assert!(sent.contains(&CancelClose) && sent.contains(&Visible(false)));
        assert!(lab.app.desk.hidden && lab.app.local.is_some());
        assert!(lab.app.pending.is_none() && !lab.app.joining);
        assert!(lab.app.settings.notices.tray_told);
        assert_eq!(lab.app.save_at.is_some(), first);
        let text = Told::Stays(farewell(Link::Up, true));
        let told = if first { vec![text] } else { vec![] };
        assert_eq!(stand.take(), told);
        assert!(stand.look().unseen);
        // The program was started again.
        stand.send(Signal::Come);
        let out = lab.draw(vec![]);
        assert!(UP.iter().all(|up| commands(&out).contains(up)));
        assert!(!lab.app.desk.hidden && !stand.look().unseen);
    }
    assert!(lab.app.save());
    lab.app.local.take().unwrap().finish();
}

#[test]
fn closing_ends_the_program_when_the_tray_is_not_wanted_or_not_there() {
    for case in 0..4 {
        let temp = tempfile::tempdir().unwrap();
        let (mut lab, stand) = profile(&temp);
        match case {
            0 => {
                lab.app.settings.notices.to_tray = false;
                lab.draw(vec![]);
            }
            1 => stand.0.borrow_mut().no_tray = true,
            // The installer or the Task Manager closes a hidden window.
            2 => {
                close(&mut lab);
            }
            _ => lab.app.desk.to_tray = None,
        }
        close(&mut lab);
        assert!(lab.app.pending == Some(AfterSave::Close), "{case}");
        wait_for_slot(&mut lab);
        assert!(lab.app.joining, "{case}");
        lab.draw(vec![]);
        // The icon and the notifications have gone before the window does.
        assert!(stand.ended(), "{case}");
        lab.app.local.take().unwrap().finish();
    }
}

#[test]
fn a_program_which_was_never_unlocked_closes_at_once() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&temp).unwrap().join("new"), false);
    lab.app.startup.lab = false;
    let stand = Stand::attach_empty(&mut lab);
    lab.draw(vec![]);
    assert!(!stand.look().unlocked);
    let sent = close(&mut lab);
    assert!(!sent.contains(&egui::ViewportCommand::CancelClose));
    assert!(!lab.app.desk.hidden);
}

#[test]
fn quitting_from_the_tray_saves_like_the_close_button() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, stand) = profile(&temp);
    close(&mut lab);
    lab.app.settings.compact ^= true;
    let compact = lab.app.settings.compact;
    stand.send(Signal::Quit);
    lab.draw(vec![]);
    // A fast disk has saved before the same frame looks again.
    assert!(lab.app.pending == Some(AfterSave::Close) || lab.app.joining);
    wait_for_slot(&mut lab);
    assert!(lab.app.joining);
    let saved = saved_slot(&lab);
    assert_eq!(saved.compact, compact);
    assert!(saved.notices.tray_told);
    lab.app.local.take().unwrap().finish();
}

#[test]
fn a_failed_save_brings_the_hidden_window_back() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    Stand::attach(&mut lab);
    lab.app.desk.hidden = true;
    lab.app.shield = Some(AfterSave::Close);
    let out = lab.draw(vec![]);
    assert!(UP.iter().all(|up| commands(&out).contains(up)));
    assert!(!lab.app.desk.hidden);
}

#[test]
fn a_locked_program_stays_in_the_tray_and_tells_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, stand) = profile(&temp);
    lab.app.model.dialogs[0].unread = 3;
    lab.app.desk.count = Default::default();
    lab.draw(vec![]);
    assert!(stand.look().unread >= 3 && stand.look().unlocked);
    lab.app.lock(&lab.ctx.clone());
    wait_for_slot(&mut lab);
    lab.draw(vec![]);
    assert!(lab.app.local.is_none());
    let look = stand.look();
    assert_eq!((look.unread, look.unlocked), (0, false));
    // The choices of the profile are out of reach now, their menu is not.
    let choices = lab.app.settings.notices;
    stand.send(Signal::Notices);
    stand.send(Signal::Streamer);
    lab.draw(vec![]);
    assert_eq!(lab.app.settings.notices, choices);
    assert!(!lab.app.settings.theme.streamer.on());
    let sent = close(&mut lab);
    assert!(sent.contains(&egui::ViewportCommand::CancelClose));
    assert!(lab.app.desk.hidden);
    let told = stand.take();
    assert!(!told.iter().any(|told| matches!(told, Told::Stays(_))));
}

#[test]
fn the_menu_switches_notifications_and_streamer_mode() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    write(&mut lab, PeerId(2));
    ripen();
    unfocused(&mut lab);
    assert_eq!(stand.take().len(), 1);
    assert!(stand.look().notices && !stand.look().streamer);
    stand.send(Signal::Notices);
    stand.send(Signal::Streamer);
    unfocused(&mut lab);
    assert_eq!(stand.take(), [Told::Clear]);
    assert!(!stand.look().notices && stand.look().streamer);
    stand.send(Signal::Notices);
    stand.send(Signal::Streamer);
    unfocused(&mut lab);
    assert!(stand.look().notices && !stand.look().streamer);
}

#[test]
fn the_icon_hides_only_the_window_in_front() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    // The press itself has taken the focus away, so only the shell knows.
    let mut press = |front| {
        stand.send(Signal::Icon { front });
        unfocused(&mut lab);
        lab.app.desk.hidden
    };
    assert!(!press(false), "behind another window it comes up first");
    assert!(press(true));
    assert!(!press(true), "a window in the tray is not in front");
}

#[test]
fn a_pressed_notification_opens_its_chat() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    // The history of the stand is older than its chat list.
    let mut ids = next_id(&lab, PeerId(2))..;
    let mut shown = |lab: &mut Lab| {
        let message = tg::Message {
            peer: PeerId(2),
            ..incoming(ids.next().unwrap())
        };
        deliver(lab, Update::Message(message));
        ripen();
        unfocused(lab);
        match &stand.take()[..] {
            [Told::Show(notice)] => (notice.key, notice.turn),
            other => panic!("{other:?}"),
        }
    };
    let (key, turn) = shown(&mut lab);
    lab.app.go(Page::Settings);
    lab.app.desk.hidden = true;
    stand.send(Signal::Pressed(key, turn));
    let out = lab.draw(vec![]);
    assert!(UP.iter().all(|up| commands(&out).contains(up)));
    assert_eq!(lab.app.page, Page::Chats);
    assert_eq!(lab.app.model.primary, Some(PeerId(2)));
    // Thrown away, it opens nothing. Nor does one of another account.
    lab.app.model.open(PEER);
    let (key, turn) = shown(&mut lab);
    stand.send(Signal::Dismissed(key, turn));
    unfocused(&mut lab);
    stand.send(Signal::Pressed(key, turn));
    unfocused(&mut lab);
    assert_eq!(lab.app.model.primary, Some(PEER));
    let (key, turn) = shown(&mut lab);
    stand.send(Signal::Pressed(key, turn));
    lab.app.shield = Some(AfterSave::Lock);
    unfocused(&mut lab);
    lab.app.shield = None;
    unfocused(&mut lab);
    assert_eq!(lab.app.model.primary, Some(PEER));
}

#[test]
fn a_pressed_notification_waits_for_an_open_question_and_for_the_list() {
    use crate::actions::{Change, Operation};
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    lab.app.model.open(PEER);
    seen(&mut lab);
    Stand::attach(&mut lab);
    let scope = lab.app.model.scope;
    let mut rows = lab.app.model.timelines[&PEER].rows.iter();
    let change = rows.find_map(|row| Change::new(scope, row, Operation::Edit));
    lab.app.model.change = change;
    lab.app.desk.wanted = Some((scope, PeerId(2), Instant::now()));
    unfocused(&mut lab);
    assert!(lab.app.model.change.is_some());
    assert_eq!(lab.app.model.primary, Some(PEER));
    lab.app.model.change = None;
    unfocused(&mut lab);
    unfocused(&mut lab);
    assert_eq!(lab.app.model.primary, Some(PeerId(2)));
    // After a reconnect the list can still be on its way.
    let peer = PeerId(900_001);
    lab.app.desk.wanted = Some((scope, peer, Instant::now()));
    unfocused(&mut lab);
    assert_ne!(lab.app.model.primary, Some(peer));
    let message = tg::Message {
        peer,
        ..incoming(50)
    };
    deliver(&mut lab, Update::Message(message));
    for _ in 0..3 {
        unfocused(&mut lab);
    }
    assert_eq!(lab.app.model.primary, Some(peer));
}

#[test]
fn the_number_follows_the_chats_and_the_choice() {
    use tg::dialog_mute::{DialogMute, MuteSetting};
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    for dialog in &mut lab.app.model.dialogs {
        dialog.unread = 0;
        dialog.unread_mark = Some(false);
        dialog.mute = DialogMute::Unknown;
    }
    let dialogs = &mut lab.app.model.dialogs;
    dialogs[0].unread = 4;
    dialogs[1].unread_mark = Some(true);
    dialogs[2].unread = 10;
    dialogs[2].mute = DialogMute::Explicit(MuteSetting::Forever);
    dialogs[3].unread = 100;
    dialogs[3].archived = true;
    let time = tg::dialog_mute::UnixTime::new(1).unwrap();
    let count = |lab: &Lab, muted| lab.app.model.unread_total(time, muted);
    assert_eq!(count(&lab, true), (15, false));
    assert_eq!(count(&lab, false), (5, false));
    lab.app.model.dialogs[0].unread = 0;
    lab.app.model.dialogs[1].unread_mark = Some(false);
    assert_eq!(count(&lab, true), (10, true));
    assert_eq!(count(&lab, false), (0, false));
    let stand = Stand::attach_empty(&mut lab);
    unfocused(&mut lab);
    assert_eq!((stand.look().unread, stand.look().muted), (10, true));
    lab.app.settings.notices.count_muted = false;
    unfocused(&mut lab);
    assert_eq!(stand.look().unread, 0);
}

#[test]
fn the_stand_brings_every_kind_of_notification() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    seen(&mut lab);
    let stand = Stand::attach(&mut lab);
    let mut told = vec![];
    for _ in 0..4 {
        lab.app.desk.stand.1 = Some(Instant::now());
        unfocused(&mut lab);
        thread::sleep(Duration::from_millis(1100));
        unfocused(&mut lab);
        told.push(stand.take());
    }
    let text = |told: &Told| match told {
        Told::Show(notice) => notice.words.text.clone(),
        other => format!("{other:?}"),
    };
    assert_eq!(text(&told[0][0]), "Синтетическое сообщение");
    assert_eq!(text(&told[1][0]), "И <третье> & последнее");
    assert_eq!(text(&told[2][0]), "Новых сообщений: 3, чатов: 3");
    assert!(told[3].iter().all(|told| matches!(told, Told::Remove(_))));
    assert_eq!(told[3].len(), 2);
}

fn settings_texts(lab: &mut Lab) -> Vec<String> {
    lab.app.go(Page::Settings);
    lab.viewport = vec2(1000., 4000.);
    lab.draw(vec![]);
    let out = lab.draw(vec![]);
    let texts = out.shapes.iter().filter_map(|shape| match &shape.shape {
        Shape::Text(text) => Some(text.galley.text().to_owned()),
        _ => None,
    });
    texts.collect()
}

#[test]
fn every_choice_can_be_made_in_the_settings_and_is_saved() {
    let temp = tempfile::tempdir().unwrap();
    let (mut lab, stand) = profile(&temp);
    stand.0.borrow_mut().autostart = Some(Autostart::Off);
    let start = lab.app.settings.notices;
    assert!(start.enabled && start.sound && start.count_muted && start.to_tray);
    assert_eq!(start.level, Level::Full);
    settings_texts(&mut lab);
    for label in [
        "Только имя",
        "Со звуком",
        "Учитывать чаты без уведомлений в числе на панели задач",
        "При закрытии окна оставаться в трее",
        "Уведомлять о новых сообщениях",
    ] {
        lab.click(label);
    }
    let chosen = Choices {
        enabled: false,
        level: Level::Name,
        sound: false,
        count_muted: false,
        to_tray: false,
        tray_told: false,
    };
    assert_eq!(lab.app.settings.notices, chosen);
    // What a notification contains can be chosen only if there are any.
    lab.click("Ни имени, ни текста");
    assert_eq!(lab.app.settings.notices, chosen);
    lab.click("Запускать вместе с Windows");
    assert_eq!(stand.0.borrow().autostart, Some(Autostart::On));
    // The choices are saved without any further word. A slow machine has done
    // that already.
    while lab.app.save_at.is_some() {
        std::thread::sleep(Duration::from_millis(20));
        lab.draw(vec![]);
    }
    let store = lab.app.local.as_ref().unwrap().store.clone();
    lab.app.local.take().unwrap().finish();
    let saved = store.read(oblique_store::Record::Preferences);
    let saved: Settings = serde_json::from_slice(&saved.unwrap().unwrap()).unwrap();
    assert_eq!(saved.notices, chosen);
}

#[test]
fn the_settings_say_what_windows_does_not_allow() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = lab(&temp);
    let any = |texts: &[String], part: &str| texts.iter().any(|text| text.contains(part));
    // Nothing here can call the person, so there is nothing to choose.
    let texts = settings_texts(&mut lab);
    assert!(!any(&texts, "Уведомлять") && !any(&texts, "Запускать вместе"));
    let stand = Stand::attach_empty(&mut lab);
    let texts = settings_texts(&mut lab);
    assert!(any(&texts, "Уведомлять") && !any(&texts, "Запускать вместе"));
    assert!(!any(&texts, "параметрах Windows") && !any(&texts, "ярлык"));
    for (obstacle, part) in [
        (Obstacle::Off, "параметрах Windows"),
        (Obstacle::NoShortcut, "ярлык"),
    ] {
        stand.0.borrow_mut().obstacle = Some(obstacle);
        assert!(any(&settings_texts(&mut lab), part));
    }
    stand.0.borrow_mut().autostart = Some(Autostart::Blocked);
    assert!(any(&settings_texts(&mut lab), "Диспетчере задач"));
    lab.click("Запускать вместе с Windows");
    assert_eq!(stand.0.borrow().autostart, Some(Autostart::Blocked));
    stand.0.borrow_mut().autostart = Some(Autostart::Off);
    stand.0.borrow_mut().refused = true;
    lab.click("Запускать вместе с Windows");
    assert_eq!(stand.0.borrow().autostart, Some(Autostart::Off));
    let notice = lab.app.model.notice.as_deref().unwrap_or_default();
    assert!(notice.contains("автозапуск"), "{notice}");
}
