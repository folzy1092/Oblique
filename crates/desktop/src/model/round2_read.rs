// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::model::fixture;
use oblique_telegram::{AccountId, Command, Event, Scope, TextKind};
fn row(peer: PeerId, id: i32, text: String) -> Message {
    Message {
        peer,
        id: MessageId(id),
        text,
        outgoing: false,
        text_kind: TextKind::Plain,
        edited: false,
        date: id,
        document: None,
    }
}

fn draw(m: &mut Model) {
    use eframe::egui::{Context, Pos2, RawInput, Rect, vec2};
    let ctx = Context::default();
    let mut settings = crate::profile::Settings::default();
    for _ in 0..3 {
        let mut out = ctx.run_ui(
            RawInput {
                focused: true,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200., 700.))),
                ..Default::default()
            },
            |ui| {
                let p = settings.theme.palette(false);
                crate::chats::render(ui, m, &mut settings, p, &mut Default::default());
            },
        );
        out.textures_delta.clear();
    }
}

fn reads(m: &Model) -> Vec<i32> {
    m.commands
        .iter()
        .filter_map(|c| match c {
            Command::Read { through, .. } => Some(through.0),
            _ => None,
        })
        .collect()
}

fn chat() -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 3,
    });
    fixture::load(&mut m, 3, 5);
    #[cfg(feature = "lab")]
    {
        m.offline_fixture = false;
    }
    let i = m.indices[&PeerId(1)];
    m.dialogs[i].unread = 0;
    m.dialogs[i].read_inbox_max_id = MessageId(5);
    m.dialogs[i].top_message = MessageId(5);
    m.timelines.get_mut(&PeerId(1)).unwrap().passive = false;
    m.commands.clear();
    m
}

/// The peer writes 6 while our own message becomes 7. The worker reports our
/// acknowledgement first because it was waiting for that reply.
#[test]
fn h5_message_that_crosses_our_own_send_is_marked_read() {
    let mut m = chat();
    m.pending.push(super::Pending {
        options: Default::default(),
        request: None,
        peer: PeerId(1),
        id: 70,
        text: "ours".into(),
    });
    m.ingest(
        m.scope,
        Event::Sent {
            peer: PeerId(1),
            random_id: 70,
            id: MessageId(7),
        },
    );
    m.ingest(m.scope, Event::Message(row(PeerId(1), 6, "theirs".into())));
    draw(&mut m);
    println!(
        "rows {:?}, unread {}, read commands {:?}",
        m.timelines[&PeerId(1)]
            .rows
            .iter()
            .map(|r| r.id.0)
            .collect::<Vec<_>>(),
        m.dialog(PeerId(1)).unwrap().unread,
        reads(&m)
    );
    assert_eq!(reads(&m), [6]);
}

/// getDifference returns the current state, so a message that was edited
/// before we fetched it is new and edited at the same time.
#[test]
fn h6_new_message_that_was_already_edited_is_marked_read() {
    let mut m = chat();
    let mut message = row(PeerId(1), 6, "theirs, corrected".into());
    message.edited = true;
    m.ingest(m.scope, Event::Message(message));
    draw(&mut m);
    println!(
        "unread {}, read commands {:?}",
        m.dialog(PeerId(1)).unwrap().unread,
        reads(&m)
    );
    assert_eq!(reads(&m), [6]);
}

/// Control: an ordinary new message.
#[test]
fn h7_ordinary_new_message_is_marked_read() {
    let mut m = chat();
    m.ingest(m.scope, Event::Message(row(PeerId(1), 6, "theirs".into())));
    draw(&mut m);
    assert_eq!(reads(&m), [6]);
}
