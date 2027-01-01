// SPDX-License-Identifier: GPL-3.0-or-later
//! The chats on the screen while the worker repairs the connection.
use super::*;
use crate::streamer::{EVERYWHERE, MODE};
use tg::{MessageId, PeerId};

mod line;
mod repair;

const CHAT: PeerId = PeerId(2);

fn stand(temp: &tempfile::TempDir) -> Lab {
    let mut lab = Lab::new(crate::lab_dir(temp).unwrap().join("held"), true);
    // The mouse and the keyboard work in an active window only.
    seen(&mut lab, vec![]);
    lab.app.model.open(CHAT);
    seen(&mut lab, vec![]);
    lab
}

fn seen(lab: &mut Lab, events: Vec<Event>) -> Vec<String> {
    let out = lab.draw_input(RawInput {
        focused: true,
        events,
        ..Default::default()
    });
    let texts = out.shapes.iter().filter_map(|s| match &s.shape {
        Shape::Text(t) => Some(t.galley.text().to_owned()),
        _ => None,
    });
    texts.collect()
}

/// One of every kind. A vote needs a poll which Telegram has shown.
fn commands(lab: &mut Lab) -> Vec<Command> {
    let m = &mut lab.app.model;
    let (scope, peer, id) = (m.scope, CHAT, MessageId(5));
    let ticket = m.folders.book.begin(scope).unwrap();
    let row = m.timelines[&peer].rows[0].clone();
    let weak = std::sync::Weak::new;
    let (request, expected) = (9_000, String::new);
    vec![
        Command::Resume,
        Command::Reauthorize,
        Command::LoginQr,
        Command::RequestCode("+70000000000".into()),
        Command::SubmitCode("00000".into()),
        Command::SubmitPassword("synthetic".into()),
        Command::Dialogs { archived: false },
        Command::FolderPage { archived: false },
        Command::Folders { ticket },
        Command::FolderChats {
            ticket,
            peers: vec![peer],
        },
        Command::NotifyDefaults,
        Command::Contacts { request },
        Command::Profile {
            request,
            peer,
            ticket: weak(),
        },
        Command::Person {
            request,
            ask: tg::people_search::Ask::Card(peer),
        },
        Command::PeerDialog { request, peer },
        Command::CreateGroup {
            request,
            scope,
            people: vec![peer],
            title: "Поход".into(),
            ticket: weak(),
        },
        Command::CreateChannel {
            request,
            scope,
            title: "Поход".into(),
            about: String::new(),
            ticket: weak(),
        },
        Command::InviteToGroup {
            request,
            scope,
            group: PeerId(-3),
            people: vec![peer],
            history: false,
            ticket: weak(),
        },
        Command::History {
            peer,
            request,
            before: None,
        },
        Command::Search {
            peer,
            request,
            before: None,
            query: "чай".into(),
        },
        Command::SearchContext {
            peer,
            request,
            around: id,
        },
        Command::StartGlobalSearch {
            scope,
            search: 1,
            request,
            query: "чай".into(),
            include_archive: false,
            ticket: weak(),
        },
        Command::OpenPoll {
            request,
            scope,
            peer,
            id,
            ticket: weak(),
        },
        Command::Download {
            request,
            document: tg::Document::lab_png(peer, id, 10),
            ticket: weak(),
        },
        Command::Forward {
            request,
            source: peer,
            rows: vec![row.seen()],
            destination: peer,
            options: Default::default(),
            ticket: weak(),
        },
        Command::CopyMessageLink {
            request,
            peer,
            id,
            ticket: weak(),
        },
        Command::CheckShot {
            request,
            rows: vec![row],
            ticket: weak(),
        },
        Command::Send {
            request,
            peer,
            text: "Привет".into(),
            reply_to: None,
            options: Default::default(),
            draft: None,
        },
        Command::CheckEdit {
            request,
            peer,
            id,
            expected: expected(),
            ticket: weak(),
        },
        Command::Edit {
            request,
            peer,
            id,
            expected: expected(),
            text: "Привет".into(),
        },
        Command::CheckDeletion {
            request,
            peer,
            ids: [id].into(),
            ticket: weak(),
        },
        Command::DeleteMessages {
            request,
            peer,
            others: true,
            ticket: weak(),
        },
        Command::PinDialog { peer, pinned: true },
        Command::Mute {
            request,
            peer,
            change: tg::MuteChange::Forever,
        },
        Command::MarkUnread {
            request,
            peer,
            unread: true,
        },
        Command::RemoveChat {
            request,
            peer,
            removal: tg::ChatRemoval::Delete,
            ticket: weak(),
        },
        Command::Archive {
            peer,
            archived: true,
        },
        Command::Retry(1),
        Command::Abort(1),
        Command::RetryForward(1),
        Command::Read {
            request,
            peer,
            through: id,
        },
        Command::Typing(peer),
        Command::Logout,
    ]
}

#[test]
fn nothing_but_the_connection_reaches_the_worker_while_chats_are_held() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp);
    let commands = commands(&mut lab);
    let shown = lab.app.model.dialogs.clone();
    lab.app.model.hold();
    let before = lab.app.start.let_through;
    for (i, command) in commands.into_iter().enumerate() {
        lab.app.submit(command);
        assert_eq!(lab.app.start.let_through, before, "command {i}");
    }
    // Each is answered like one which the worker has refused, and nothing
    // waits for the next connection.
    let m = &lab.app.model;
    assert!(m.commands.is_empty() && m.muting.is_empty() && m.held.is_some());
    assert!(m.dialogs == shown);
    for (i, command) in [Command::Connect, Command::Disconnect, Command::CancelLogin]
        .into_iter()
        .enumerate()
    {
        lab.app.submit(command);
        assert_eq!(lab.app.start.let_through, before + i + 1);
    }
}

#[test]
fn no_photograph_and_no_visit_is_wanted_while_chats_are_held() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp);
    let t = lab.app.model.timelines.get_mut(&CHAT).unwrap();
    let row = t.rows.back_mut().unwrap();
    row.extra.kind = tg::Kind::Photo;
    let file = tg::PictureFile::lab(b'x', 800, 600, 10_000);
    let picture = tg::Picture::lab_with_files(5, (800, 600), &[], false, &[file]);
    row.extra.picture = Some(picture);
    // Otherwise the stand answers at once, as it has done for the faces.
    lab.app.startup.lab = false;
    lab.app.model.loads = Default::default();
    let ctx = lab.ctx.clone();
    // Only what somebody looks at for a moment is loaded.
    let mut wanted = |change: Option<tg::Event>| {
        if let Some(event) = change {
            lab.app.model.ingest(lab.app.model.scope, event);
        }
        for _ in 0..20 {
            seen(&mut lab, vec![]);
            thread::sleep(Duration::from_millis(20));
        }
        let (drawn, pictures) = lab.app.on_screen(&ctx);
        let faces = pictures.iter().filter(|p| p.file.is_face()).count();
        (drawn, pictures.len() - faces, faces > 0)
    };
    assert_eq!(wanted(None), ([Some(CHAT), None], 1, true));
    assert_eq!(wanted(Some(tg::Event::Repairing)), ([None; 2], 0, false));
    // The address of a photograph may be too old, that of a face never is.
    let back = tg::Event::Auth(tg::Auth::Authorized);
    assert_eq!(wanted(Some(back)), ([None; 2], 0, true));
    // It is on the screen all the same.
    assert_eq!(lab.app.model.drawn, [Some(CHAT), None]);
}

#[test]
fn enter_without_a_connection_keeps_the_text_and_adds_no_line() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp);
    let ctx = lab.ctx.clone();
    lab.app.model.update_composer(&ctx, CHAT, "Привет".into());
    let editor = crate::chat_keys::composer_id(lab.app.model.scope, CHAT);
    ctx.memory_mut(|mem| mem.request_focus(editor));
    lab.app.model.hold();
    seen(&mut lab, vec![]);
    let enter = |pressed| Event::Key {
        key: egui::Key::Enter,
        physical_key: Some(egui::Key::Enter),
        pressed,
        repeat: false,
        modifiers: Default::default(),
    };
    seen(&mut lab, vec![enter(true)]);
    seen(&mut lab, vec![enter(false)]);
    let answer = "Не отправлено: нет соединения. Текст остался в поле.";
    assert!(seen(&mut lab, vec![]).iter().any(|text| text == answer));
    seen(&mut lab, vec![Event::Text("!".into())]);
    let m = &lab.app.model;
    // The editor still has the focus, and the key was not taken for a line.
    assert_eq!(m.composer(CHAT).replace('!', ""), "Привет");
    assert_eq!(m.composer(CHAT).len(), "Привет!".len());
    assert!(m.send_requested.is_empty() && m.pending.is_empty());
}

#[test]
fn held_chats_are_drawn_like_live_ones_and_the_mode_for_streamers_hides_them() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp);
    lab.app.model.notice = None;
    // Some lines beside the chat are about what Telegram could do now.
    lab.app.settings.profile = false;
    // Compare the same ordinary history layout before and after the break.
    // Dismiss the optional pin header as a user would; its separate repair
    // test verifies that the header itself is revoked and restored safely.
    use crate::chats::pinned_bar::{self, Pane};
    seen(&mut lab, vec![]);
    let key = pinned_bar::current_key(
        &lab.app.model,
        lab.app.settings.theme.streamer,
        Pane::Primary,
        true,
    )
    .unwrap();
    assert!(lab.app.model.pinned_bars.panel_visible(key));
    let at = lab
        .ctx
        .data_mut(|d| d.get_temp::<egui::Pos2>(pinned_bar::toolbar_test_id(Pane::Primary)))
        .unwrap();
    for pressed in [true, false] {
        seen(
            &mut lab,
            vec![
                Event::PointerMoved(at),
                Event::PointerButton {
                    pos: at,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
        );
    }
    seen(&mut lab, vec![]);
    assert!(!lab.app.model.pinned_bars.is_open(Pane::Primary));
    let title = lab.app.model.dialog(CHAT).unwrap().title.clone();
    let row = lab.app.model.timelines[&CHAT].rows.back().unwrap();
    let text = row.text.clone();
    let shows = |texts: &[String]| [&title, &text].map(|part| texts.contains(part));
    let live = seen(&mut lab, vec![]);
    assert_eq!(shows(&live), [true; 2]);
    lab.app.model.hold();
    seen(&mut lab, vec![]);
    let held = seen(&mut lab, vec![]);
    assert_eq!(lab.app.page, Page::Chats);
    // Only nobody is told to be online any more.
    let visit = |text: &&String| !text.starts_with("был(а)");
    let live: Vec<_> = live.iter().filter(visit).collect();
    assert_eq!(live, held.iter().collect::<Vec<_>>());
    let bits = u32::from(crate::streamer::Streamer::default());
    lab.app.settings.theme.streamer = (bits | MODE | EVERYWHERE).into();
    seen(&mut lab, vec![]);
    let hidden = seen(&mut lab, vec![]);
    assert_eq!(shows(&hidden), [false; 2]);
}

#[test]
fn the_menu_of_a_message_waits_for_the_connection() {
    let place = |out: &egui::FullOutput, label: &str| {
        out.shapes.iter().rev().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == label => {
                Some(crate::text_layout_bounds(t).center())
            }
            _ => None,
        })
    };
    let press = |lab: &mut Lab, pos, button| {
        let event = |pressed| Event::PointerButton {
            pos,
            pressed,
            button,
            modifiers: Default::default(),
        };
        seen(lab, vec![Event::PointerMoved(pos), event(true)]);
        seen(lab, vec![event(false)]);
        lab.draw_input(RawInput {
            focused: true,
            ..Default::default()
        })
    };
    for held in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut lab = stand(&temp);
        let row = lab.app.model.timelines[&CHAT].rows.back().unwrap();
        let text = row.text.clone();
        if held {
            lab.app.model.hold();
        }
        let out = lab.draw(vec![]);
        let pos = place(&out, &text).unwrap();
        let menu = press(&mut lab, pos, PointerButton::Secondary);
        // Whatever is only about this window is offered as before.
        let copy = place(&menu, "Копировать").is_some();
        assert!(copy && place(&menu, "Ответить").is_some());
        let forward = place(&menu, "Переслать…").unwrap();
        press(&mut lab, forward, PointerButton::Primary);
        assert_eq!(lab.app.model.forward.is_none(), held);
    }
}
