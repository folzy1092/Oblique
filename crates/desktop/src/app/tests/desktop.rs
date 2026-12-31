//! OB-NOTIFY-01: what goes on while nobody looks at the window.
use super::*;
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
