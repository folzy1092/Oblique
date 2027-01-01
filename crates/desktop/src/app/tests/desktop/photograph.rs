// SPDX-License-Identifier: GPL-3.0-or-later
//! What goes on while an open photograph covers the chats.
use super::*;

/// With one photograph at the end of the first chat, which is open in the
/// large view if `open`.
fn with_photograph(temp: &tempfile::TempDir, open: bool) -> Lab {
    let mut lab = lab(temp);
    lab.app.settings.profile = false;
    lab.app.model.open(PEER);
    seen(&mut lab);
    let file = tg::PictureFile::lab(b'x', 800, 600, 1000);
    let picture = tg::Picture::lab_with_files(1, (800, 600), &[], false, &[file]);
    let mut message = incoming(next_id(&lab, PEER));
    (message.text, message.text_kind) = (String::new(), tg::TextKind::Other);
    (message.extra.kind, message.extra.picture) = (tg::Kind::Photo, Some(picture));
    tell(&mut lab, Update::Message(message));
    lab.app.model.loads.ahead = Duration::from_secs(2);
    let start = Instant::now();
    let at = loop {
        let out = lab.draw(vec![]);
        let photo = lab
            .ctx
            .tex_manager()
            .read()
            .allocated()
            .find_map(|(id, meta)| {
                // The small ones of people have the same name.
                (meta.name == "photo" && meta.resolution[0] > 300).then_some(*id)
            });
        let place = out.shapes.iter().find_map(|s| match &s.shape {
            Shape::Rect(r) if Some(r.fill_texture_id()) == photo => {
                Some(r.rect.intersect(s.clip_rect).center())
            }
            _ => None,
        });
        if let Some(at) = place {
            break at;
        }
        assert!(start.elapsed() < Duration::from_secs(60));
        thread::sleep(Duration::from_millis(5));
    };
    if open {
        for _ in 0..40 {
            lab.draw(vec![]);
        }
        let button = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        lab.draw(vec![Event::PointerMoved(at), button(true)]);
        lab.draw(vec![button(false)]);
        lab.draw(vec![]);
    }
    assert_eq!(lab.app.photo_viewer.is_open(), open);
    lab
}

#[test]
fn a_new_person_calls_while_a_photograph_is_open() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = with_photograph(&temp, true);
    let stand = Stand::attach(&mut lab);
    // The stand describes this person when it is asked.
    let anna = PeerId(900_001);
    let message = tg::Message {
        peer: anna,
        ..incoming(50)
    };
    deliver(&mut lab, Update::Message(message));
    ripen();
    for _ in 0..5 {
        lab.draw(vec![]);
    }
    assert!(lab.app.photo_viewer.is_open());
    assert!(lab.app.model.dialog(anna).is_some());
    let told = stand.take();
    assert!(matches!(told[..], [Told::Show(_)]), "{told:?}");
}

#[test]
fn a_chat_under_a_photograph_is_neither_read_nor_typed_in() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = with_photograph(&temp, true);
    lab.app.model.timelines.get_mut(&PEER).unwrap().passive = false;
    lab.app.model.dialogs[0].unread = 0;
    let through = MessageId(next_id(&lab, PEER));
    tell(&mut lab, Update::Message(incoming(through.0)));
    let left = |lab: &Lab| lab.app.model.dialog(PEER).unwrap().unread;
    assert_eq!(left(&lab), 1);
    let waiting = [
        Command::Read {
            peer: PEER,
            request: 1,
            through,
        },
        Command::Typing(PEER),
    ];
    lab.app.model.commands.extend(waiting);
    for _ in 0..3 {
        lab.draw(vec![]);
    }
    assert!(lab.app.photo_viewer.is_open());
    assert_eq!((left(&lab), lab.app.model.drawn), (1, [None; 2]));
    let commands = &lab.app.model.commands;
    assert!(matches!(commands[..], [Command::Read { .. }]));
    lab.app.model.commands.clear();
    // It is read once it can be seen again.
    for pressed in [true, false] {
        lab.draw_input(RawInput {
            focused: true,
            events: vec![Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Default::default(),
            }],
            ..Default::default()
        });
    }
    seen(&mut lab);
    assert!(!lab.app.photo_viewer.is_open());
    assert_eq!(left(&lab), 0);
}

#[test]
fn a_pressed_notification_opens_its_chat_over_a_photograph() {
    for peer in [PeerId(2), PEER] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = with_photograph(&temp, true);
        let _stand = Stand::attach(&mut lab);
        let scope = lab.app.model.scope;
        lab.app.desk.wanted = Some((scope, peer, Instant::now()));
        for _ in 0..3 {
            lab.draw(vec![]);
        }
        assert!(!lab.app.photo_viewer.is_open());
        assert_eq!(lab.app.model.primary, Some(peer));
        assert_eq!(lab.app.model.drawn, [Some(peer), None]);
    }
}

#[test]
fn a_draft_is_saved_while_a_photograph_is_open() {
    let temp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&temp).unwrap().join("draft");
    // First, because a passphrase can take longer than a texture stays.
    let local = slot_lab(&root, true).app.local.take();
    let mut lab = with_photograph(&temp, true);
    lab.app.local = local;
    // A failed send gives its text back to the composer.
    lab.app.model.draft_changed = true;
    lab.app.save_at = None;
    lab.draw(vec![]);
    assert!(lab.app.photo_viewer.is_open());
    assert!(lab.app.save_at.is_some());
    lab.app.local.take().unwrap().finish();
}

#[test]
fn a_lock_which_closes_a_photograph_lets_nothing_out() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = with_photograph(&temp, true);
    lab.app.model.commands.push(Command::NotifyDefaults);
    lab.app.shield = Some(AfterSave::Lock);
    for _ in 0..3 {
        lab.draw(vec![]);
        assert!(!lab.app.photo_viewer.is_open());
        assert_eq!(lab.app.model.commands.len(), 1);
    }
}
