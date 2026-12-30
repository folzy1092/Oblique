// SPDX-License-Identifier: GPL-3.0-or-later
//! Second-pass probes for PR #21. Synthetic data only. Every test states the
//! wanted behaviour, so a failure is a defect.
use super::*;
use crate::model::fixture;
use eframe::egui::{Context, Event as Input, Key, Modifiers, Pos2, RawInput, Rect, Shape, vec2};
use oblique_telegram::{AccountId, Command, Event, Failure, SendOptions, TextKind};

const A: PeerId = PeerId(1);

fn model() -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(2),
        generation: 3,
    });
    fixture::load(&mut m, 3, 5);
    #[cfg(feature = "lab")]
    {
        m.offline_fixture = false;
    }
    m.commands.clear();
    m
}

fn row(id: i32) -> Message {
    Message {
        peer: A,
        id: MessageId(id),
        text: format!("text {id}"),
        outgoing: false,
        text_kind: TextKind::Plain,
        edited: false,
        date: id,
        document: None,
    }
}

/// What the desktop receives when the socket drops and the worker reconnects.
fn blip(m: &mut Model) {
    let dialogs: Vec<_> = m.dialogs.clone();
    m.ingest(m.scope, Event::Auth(Auth::Offline));
    m.ingest(m.scope, Event::Failed(Failure::Offline));
    m.ingest(m.scope, Event::Auth(Auth::Authorized));
    m.ingest(
        m.scope,
        Event::Dialogs {
            archived: false,
            dialogs,
            more: false,
        },
    );
    let request = m.timelines[&A].history_request;
    m.ingest(
        m.scope,
        Event::History {
            peer: A,
            request,
            next: None,
            messages: (1..=5).map(row).collect(),
        },
    );
    m.commands.clear();
}

fn draw(ctx: &Context, m: &mut Model, events: Vec<Input>) -> Vec<String> {
    let mut settings = crate::profile::Settings::default();
    let mut out = ctx.run_ui(
        RawInput {
            focused: true,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200., 700.))),
            events,
            ..Default::default()
        },
        |ui| {
            let p = settings.theme.palette(false);
            crate::chats::render(ui, m, &mut settings, p, &mut Default::default());
        },
    );
    out.textures_delta.clear();
    out.shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Text(t) => Some(t.galley.text().to_owned()),
            _ => None,
        })
        .collect()
}

fn sent(m: &Model) -> Vec<(String, Option<i32>, SendOptions)> {
    m.commands
        .iter()
        .filter_map(|c| match c {
            Command::Send {
                text,
                reply_to,
                options,
                ..
            } => Some((text.clone(), reply_to.map(|id| id.0), *options)),
            _ => None,
        })
        .collect()
}

fn composed() -> (Context, Model, SendOptions) {
    let ctx = Context::default();
    let mut m = model();
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i32
        + 86_400;
    let options = SendOptions {
        silent: true,
        no_webpage: false,
        schedule_date: Some(at),
    };
    m.update_composer(&ctx, A, "С днём рождения!".into());
    m.set_send_options(A, options);
    m.replies.insert(A, MessageId(3));
    draw(&ctx, &mut m, vec![]);
    m.capture_view();
    (ctx, m, options)
}

fn press_send(ctx: &Context, m: &mut Model) -> Vec<String> {
    let id = crate::chat_keys::composer_id(m.scope, A);
    ctx.memory_mut(|v| v.request_focus(id));
    draw(ctx, m, vec![]);
    let labels = draw(ctx, m, vec![]);
    let command = Modifiers::CTRL | Modifiers::COMMAND;
    let key = |key, modifiers, pressed| Input::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat: false,
        modifiers,
    };
    ctx.set_os(eframe::egui::os::OperatingSystem::Windows);
    draw(
        ctx,
        m,
        vec![
            key(Key::ControlLeft, Modifiers::NONE, true),
            Input::ModifiersChanged(command),
            key(Key::Enter, command, true),
            key(Key::Enter, command, false),
            key(Key::ControlLeft, command, false),
            Input::ModifiersChanged(Modifiers::NONE),
        ],
    );
    labels
}

/// Control: without a reconnect the message is scheduled, silent and a reply.
#[test]
fn s0_scheduled_reply_is_sent_as_composed() {
    let (ctx, mut m, options) = composed();
    press_send(&ctx, &mut m);
    assert_eq!(sent(&m), [("С днём рождения!".into(), Some(3), options)]);
}

/// A short network loss. The draft and the open chat come back by themselves.
#[test]
fn s1_reconnect_must_not_turn_a_scheduled_reply_into_an_immediate_message() {
    let (ctx, mut m, options) = composed();
    blip(&mut m);
    println!(
        "after reconnect: open {:?}, draft {:?}, reply {:?}, options {:?}, notice {:?}",
        m.primary,
        m.composer(A),
        m.replies.get(&A),
        m.send_options(A),
        m.notice
    );
    let labels = press_send(&ctx, &mut m);
    println!("shown: {labels:?}");
    println!("sent: {:?}", sent(&m));
    // Either nothing is sent until the user confirms, or it is as composed.
    for item in sent(&m) {
        assert_eq!(item, ("С днём рождения!".into(), Some(3), options));
    }
}

/// Retry exists only inside the open chat, and a chat opens only from a
/// dialog row. That row also gives the worker the recipient's reference.
#[test]
fn s2_retry_is_not_offered_before_the_dialog_is_loaded() {
    let ctx = Context::default();
    let mut m = model();
    let dialogs = m.dialogs.clone();
    m.capture_view();
    m.ingest(m.scope, Event::Auth(Auth::Offline));
    m.ingest(m.scope, Event::Auth(Auth::Authorized));
    m.ingest(
        m.scope,
        Event::Pending {
            options: Default::default(),
            request: None,
            peer: A,
            random_id: 9,
            text: "queued".into(),
        },
    );
    m.open(A);
    draw(&ctx, &mut m, vec![]);
    let before = draw(&ctx, &mut m, vec![]);
    m.ingest(
        m.scope,
        Event::Dialogs {
            archived: false,
            dialogs,
            more: false,
        },
    );
    draw(&ctx, &mut m, vec![]);
    let after = draw(&ctx, &mut m, vec![]);
    let retry = |v: &[String]| v.iter().any(|s| s == "Повторить");
    println!(
        "retry offered before {}, after {}",
        retry(&before),
        retry(&after)
    );
    assert!(!retry(&before) && retry(&after));
}

/// The next ordinary message repairs a missed receipt.
#[test]
fn s3_missed_receipt_is_repaired_by_the_next_message() {
    let ctx = Context::default();
    let mut m = model();
    let i = m.indices[&A];
    m.dialogs[i].unread = 0;
    m.dialogs[i].read_inbox_max_id = MessageId(5);
    m.timelines.get_mut(&A).unwrap().passive = false;
    m.pending.push(Pending {
        options: Default::default(),
        request: None,
        peer: A,
        id: 70,
        text: "ours".into(),
    });
    m.ingest(
        m.scope,
        Event::Sent {
            peer: A,
            random_id: 70,
            id: MessageId(7),
        },
    );
    m.ingest(m.scope, Event::Message(row(6)));
    let reads = |m: &Model| -> Vec<i32> {
        m.commands
            .iter()
            .filter_map(|c| match c {
                Command::Read { through, .. } => Some(through.0),
                _ => None,
            })
            .collect()
    };
    for _ in 0..3 {
        draw(&ctx, &mut m, vec![]);
    }
    println!(
        "crossed: reads {:?}, list preview {:?}, top {}",
        reads(&m),
        m.dialog(A).unwrap().preview,
        m.dialog(A).unwrap().top_message.0
    );
    assert!(reads(&m).is_empty());
    m.ingest(m.scope, Event::Message(row(8)));
    for _ in 0..3 {
        draw(&ctx, &mut m, vec![]);
    }
    println!("next message: reads {:?}", reads(&m));
    assert_eq!(reads(&m), [8]);
}

/// The user has loaded several older pages and reads one of them.
#[test]
fn s4_reconnect_keeps_the_reading_position() {
    let ctx = Context::default();
    let mut m = model();
    m.timelines.insert(A, Timeline::default());
    m.request_history(A);
    for from in [451, 401, 351, 301, 251] {
        let request = m.timelines[&A].history_request;
        let messages = (from..from + 50).map(row).collect();
        m.ingest(
            m.scope,
            Event::History {
                peer: A,
                request,
                next: Some(MessageId(from)),
                messages,
            },
        );
        m.request_history(A);
    }
    let request = m.timelines[&A].history_request;
    m.ingest(
        m.scope,
        Event::HistoryFailed {
            peer: A,
            request,
            error: Failure::Busy,
        },
    );
    let t = m.timelines.get_mut(&A).unwrap();
    t.anchor = Some((MessageId(300), 0.));
    t.restore = true;
    for _ in 0..3 {
        draw(&ctx, &mut m, vec![]);
    }
    let before = m.timelines[&A].anchor;
    m.capture_view();
    let dialogs = m.dialogs.clone();
    m.ingest(m.scope, Event::Auth(Auth::Offline));
    m.ingest(m.scope, Event::Auth(Auth::Authorized));
    m.ingest(
        m.scope,
        Event::Dialogs {
            archived: false,
            dialogs,
            more: false,
        },
    );
    for _ in 0..3 {
        draw(&ctx, &mut m, vec![]);
    }
    let request = m.timelines[&A].history_request;
    m.ingest(
        m.scope,
        Event::History {
            peer: A,
            request,
            next: Some(MessageId(451)),
            messages: (451..501).map(row).collect(),
        },
    );
    m.commands.clear();
    for _ in 0..3 {
        draw(&ctx, &mut m, vec![]);
        m.capture_view();
    }
    let after = m.timelines[&A].anchor;
    println!("anchor before {before:?}, after {after:?}");
    let asks = m
        .commands
        .iter()
        .any(|c| matches!(c, Command::History { .. }));
    assert!(after == before || asks);
}

/// Text that looks like a secret stays in memory. A network loss is not a lock.
#[test]
fn s6_deleting_the_only_unread_message_clears_the_counter() {
    let ctx = Context::default();
    let mut m = model();
    let i = m.indices[&A];
    m.dialogs[i].unread = 0;
    m.dialogs[i].read_inbox_max_id = MessageId(5);
    m.dialogs[i].top_message = MessageId(5);
    m.open(PeerId(2));
    m.commands.clear();
    m.ingest(m.scope, Event::Message(row(6)));
    assert_eq!(m.dialog(A).unwrap().unread, 1);
    m.ingest(
        m.scope,
        Event::Deleted {
            peer: None,
            ids: vec![MessageId(6)],
        },
    );
    let closed = m.dialog(A).unwrap().unread;
    m.open(A);
    m.timelines.get_mut(&A).unwrap().passive = false;
    for _ in 0..4 {
        draw(&ctx, &mut m, vec![]);
    }
    let reads = m
        .commands
        .iter()
        .filter(|c| matches!(c, Command::Read { .. }))
        .count();
    println!(
        "unread after deletion {closed}, after opening {}, read commands {reads}, badge {:?}",
        m.dialog(A).unwrap().unread,
        unread_label(m.dialog(A).unwrap(), false)
    );
    assert_eq!(m.dialog(A).unwrap().unread, 0);
}
