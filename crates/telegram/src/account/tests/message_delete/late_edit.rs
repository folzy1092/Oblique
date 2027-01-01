// SPDX-License-Identifier: GPL-3.0-or-later
//! An edit from before a deletion can wait on the socket until the answer to the
//! deletion has been told. A message which is gone must not come back with it.
use super::confirmed::{affected, delete, deletion, finished, gone};
use super::reaction_counts::incoming;
use super::*;

const OTHER_CHANNEL: PeerId = PeerId(-1_000_000_000_098);

/// Somebody else has edited this message, and it mentions this account.
fn edit(peer: PeerId, id: i32, pts: i32) -> Input {
    let mut message = own(peer, id);
    message.out = false;
    message.mentioned = true;
    message.media_unread = true;
    message.edit_date = Some(SERVER);
    message.peer_id = match peer {
        OTHER_CHANNEL => t::PeerChannel { channel_id: 98 }.into(),
        peer => peer_of(peer),
    };
    let message = message.into();
    let pts_count = 1;
    let update = if matches!(peer, CHANNEL | OTHER_CHANNEL) {
        t::UpdateEditChannelMessage {
            message,
            pts,
            pts_count,
        }
        .into()
    } else {
        t::UpdateEditMessage {
            message,
            pts,
            pts_count,
        }
        .into()
    };
    incoming(6, vec![update])
}

/// What Grammers makes of the answer, behind everything older on the socket.
fn copy(peer: PeerId, pts: i32) -> Input {
    let affected = t::messages::AffectedMessages { pts, pts_count: 1 };
    Input::Update(Box::new(if peer == CHANNEL {
        UpdatesLike::AffectedChannelMessages {
            affected,
            channel_id: 99,
            message_ids: vec![43],
        }
    } else {
        UpdatesLike::AffectedMessages(affected)
    }))
}

/// The messages which the window would show now.
fn shown(events: &mut mpsc::Receiver<Event>) -> Vec<(PeerId, i32)> {
    let told = drain(events);
    let rows = told.iter().filter_map(|event| match event {
        Event::Message(m) => Some((m.peer, m.id.0)),
        _ => None,
    });
    rows.collect()
}

fn positions(c: &mut Connected<'_>) {
    c.boxes.try_set_channel_state(99, 5);
    c.boxes.try_set_channel_state(98, 5);
}

fn pts(c: &Connected<'_>, peer: PeerId) -> i32 {
    let state = c.boxes.session_state();
    if peer == CHANNEL {
        let mut channels = state.channels.iter();
        channels.find(|channel| channel.id == 99).unwrap().pts
    } else {
        state.pts
    }
}

#[tokio::test]
async fn a_late_edit_does_not_bring_a_deleted_message_back() {
    for (peer, start) in [(PERSON, 10), (GROUP, 10), (CHANNEL, 5)] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let script = vec![
            config(),
            found(peer, all(peer, [43])),
            affected(peer, start + 2, 1),
        ];
        let (script, _, ticket) = recorded(script, usize::MAX);
        let mut c = connected(&a, script).await;
        positions(&mut c);
        c.folders_requested = true;
        c.folder_metadata.page(vec![DialogMetadata {
            peer,
            kind: Kind::Unknown,
            has_unread_mention: Some(false),
            activity: Some((50, 123)),
        }]);
        let known = c.folder_metadata.snapshot();
        c.command(check(peer, &[43], &ticket)).await.unwrap();
        c.command(delete(peer, false, &ticket)).await.unwrap();
        let mut told = drain(&mut events);
        assert_eq!(finished(&mut told, peer), deletion(1, 0));
        assert_eq!(gone(&told, peer), [43]);

        c.process(edit(peer, 43, start + 1)).await.unwrap();
        c.process(copy(peer, start + 2)).await.unwrap();
        assert!(events.try_recv().is_err());
        assert!(c.folder_metadata.snapshot() == known);
        // It still counts, or the next update would look like a gap.
        assert_eq!(pts(&c, peer), start + 2);
        c.process(edit(peer, 44, start + 3)).await.unwrap();
        assert_eq!(shown(&mut events), [(peer, 44)]);
    }
}

/// Channels count their messages on their own, so the number alone says nothing.
#[tokio::test]
async fn the_same_number_in_another_chat_is_still_edited() {
    for (peer, others) in [
        (PERSON, [CHANNEL, OTHER_CHANNEL]),
        (CHANNEL, [PERSON, OTHER_CHANNEL]),
        (CHANNEL, [GROUP, OTHER_CHANNEL]),
    ] {
        let (a, mut events) = account(Arc::new(TestVault::default()));
        let script = vec![config(), found(peer, vec![empty(43)])];
        let (script, _, ticket) = recorded(script, usize::MAX);
        let mut c = connected(&a, script).await;
        positions(&mut c);
        // It is enough that a question has found it gone.
        let result = c.command(check(peer, &[43], &ticket)).await;
        assert_eq!(result, Err(Failure::Changed));
        assert_eq!(gone(&drain(&mut events), peer), [43]);
        for other in others {
            let start = if matches!(other, PERSON | GROUP) {
                10
            } else {
                5
            };
            c.process(edit(other, 43, start + 1)).await.unwrap();
            assert_eq!(shown(&mut events), [(other, 43)]);
        }
    }
}

#[tokio::test]
async fn only_the_last_thousand_messages_are_remembered() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let parts = (0..11).map(|part| part * 100 + 1..=part * 100 + 100);
    let answers = parts
        .clone()
        .map(|ids| found(PERSON, ids.map(empty).collect()));
    let script = std::iter::once(config()).chain(answers).collect();
    let (script, _, ticket) = recorded(script, usize::MAX);
    let mut c = connected(&a, script).await;
    for ids in parts {
        let ids: Vec<_> = ids.collect();
        let result = c.command(check(PERSON, &ids, &ticket)).await;
        assert_eq!(result, Err(Failure::Changed));
        assert_eq!(gone(&drain(&mut events), PERSON), ids);
    }
    for (pts, id, back) in [(11, 100, true), (12, 101, false), (13, 1100, false)] {
        c.process(edit(PERSON, id, pts)).await.unwrap();
        assert_eq!(!shown(&mut events).is_empty(), back, "{id}");
    }
}

#[tokio::test]
async fn another_account_knows_nothing_about_these_messages() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let script = vec![config(), found(PERSON, vec![empty(43)])];
    let (script, _, ticket) = recorded(script, usize::MAX);
    let mut c = connected(&a, script).await;
    let result = c.command(check(PERSON, &[43], &ticket)).await;
    assert_eq!(result, Err(Failure::Changed));
    c.transition(Auth::Login).await.unwrap();
    c.transition(Auth::Authorized).await.unwrap();
    drain(&mut events);
    c.process(edit(PERSON, 43, 11)).await.unwrap();
    assert_eq!(shown(&mut events), [(PERSON, 43)]);
}
