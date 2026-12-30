//! Synthetic reproductions for the independent state review. Expected
//! behaviour is asserted, so a failing test is a reproduced defect.
use super::*;
use eframe::egui::Context;
use oblique_telegram::{AccountId, Command, Event, SendOptions};

const A: PeerId = PeerId(1);

fn model() -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(2),
        generation: 3,
    });
    fixture::load(&mut m, 3, 0);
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
        text: "x".into(),
        outgoing: false,
        text_kind: oblique_telegram::TextKind::Plain,
        edited: false,
        date: id,
        document: None,
    }
}

fn history(m: &mut Model, ids: std::ops::RangeInclusive<i32>) {
    let messages = ids.map(row).collect();
    m.ingest(m.scope, Event::History { peer: A, messages });
}

fn pending(m: &mut Model, request: u64, text: &str, options: SendOptions) {
    m.ingest(
        m.scope,
        Event::Pending {
            options,
            request: Some(request),
            peer: A,
            random_id: 70 + request as i64,
            text: text.into(),
        },
    );
}

/// The transport reports a page of 50 stickers as `messages: []`.
#[test]
fn c1_media_only_page_must_not_end_history() {
    let mut m = model();
    m.timelines.get_mut(&A).unwrap().loading = true;
    history(&mut m, 451..=500);
    assert!(!m.timelines[&A].end);
    m.timelines.get_mut(&A).unwrap().loading = true;
    m.ingest(
        m.scope,
        Event::History {
            peer: A,
            messages: vec![],
        },
    );
    assert!(
        !m.timelines[&A].end,
        "1..=400 can no longer be requested, before={:?}",
        m.timelines[&A].before
    );
}

#[test]
fn c2_type_ahead_must_not_resend_the_previous_text() {
    let ctx = Context::default();
    let mut m = model();
    m.update_composer(&ctx, A, "Привет".into());
    m.request_send(A);
    // The editor still shows the submitted text, so a keystroke appends.
    m.update_composer(&ctx, A, "Привет Как дела".into());
    pending(&mut m, 1, "Привет", SendOptions::default());
    m.request_send(A);
    let sent: Vec<_> = m
        .commands
        .iter()
        .filter_map(|c| match c {
            Command::Send { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(sent, ["Привет", " Как дела"]);
}

#[test]
fn c2_next_message_must_not_inherit_reply_and_schedule() {
    let ctx = Context::default();
    let mut m = model();
    let date = i32::try_from(jiff::Timestamp::now().as_second() + 3600).unwrap();
    let options = SendOptions {
        silent: true,
        no_webpage: false,
        schedule_date: Some(date),
    };
    m.update_composer(&ctx, A, "первое".into());
    m.replies.insert(A, MessageId(3));
    m.set_send_options(A, options);
    m.request_send(A);
    m.update_composer(&ctx, A, "второе".into());
    pending(&mut m, 1, "первое", options);
    m.request_send(A);
    let Some(Command::Send {
        text,
        reply_to,
        options,
        ..
    }) = m.commands.last()
    else {
        panic!()
    };
    assert_eq!(text, "второе");
    assert_eq!((*reply_to, *options), (None, SendOptions::default()));
}

/// An error for another action releases a loading timeline to eviction.
#[test]
fn c3_failed_action_and_late_page_must_not_leave_a_gap() {
    let mut m = Model::new(Scope {
        account: AccountId(2),
        generation: 3,
    });
    fixture::load(&mut m, 20, 0);
    #[cfg(feature = "lab")]
    {
        m.offline_fixture = false;
    }
    history(&mut m, 451..=500);
    // The user requests 401..=450.
    m.timelines.get_mut(&A).unwrap().loading = true;
    m.ingest(m.scope, Event::Failed(oblique_telegram::Failure::Denied));
    // Visit other chats until this timeline is evicted, then return.
    for id in 2..=15 {
        m.open(PeerId(id));
    }
    assert!(!m.timelines.contains_key(&A));
    m.open(A);
    // Replies arrive in request order: older page first, then latest.
    history(&mut m, 401..=450);
    m.ingest(m.scope, Event::Message(row(511)));
    history(&mut m, 461..=510);
    let ids: Vec<_> = m.timelines[&A].rows.iter().map(|r| r.id.0).collect();
    assert!(
        ids.windows(2).all(|w| w[1] == w[0] + 1),
        "gap: {:?}",
        ids.windows(2).find(|w| w[1] != w[0] + 1)
    );
}

#[test]
fn c5_measure_folder_updates() {
    let mut m = Model::new(Scope {
        account: AccountId(2),
        generation: 3,
    });
    let n = 10_000;
    fixture::load(&mut m, n, 0);
    let start = std::time::Instant::now();
    for i in 0..64 {
        m.ingest(
            m.scope,
            Event::Archived {
                peer: PeerId(100 + i),
                archived: true,
            },
        );
    }
    println!("64 archive events, {n} dialogs: {:?}", start.elapsed());
}
