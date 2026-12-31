use super::*;
use crate::model::fixture::history;
use oblique_telegram::{AccountId, Auth, Command, Dialog, Event, Scope};

fn model() -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 3,
    });
    m.auth = Auth::Authorized;
    m.drafts_ready = true;
    let dialogs = (1..=15)
        .map(|id| Dialog {
            head: Default::default(),
            unread_mark: None,
            mute: oblique_telegram::dialog_mute::DialogMute::Unknown,
            group: None,
            peer: PeerId(id),
            title: format!("Chat {id}"),
            preview: String::new(),
            top_message: MessageId(1024),
            read_inbox_max_id: MessageId(0),
            unread: 0,
            archived: false,
            pinned: false,
        })
        .collect();
    m.ingest(
        m.scope,
        Event::Dialogs {
            archived: false,
            dialogs,
            more: false,
        },
    );
    m
}

fn row(peer: PeerId, id: i32, bytes: usize) -> Message {
    let mut text = String::with_capacity(bytes);
    text.push_str("Я🌕");
    Message {
        byline: Default::default(),
        peer,
        id: MessageId(id),
        text,
        outgoing: false,
        text_kind: oblique_telegram::TextKind::Plain,
        edited: false,
        date: id,
        document: None,
        extra: Default::default(),
    }
}

fn load(m: &mut Model, peer: PeerId, count: i32, bytes: usize) {
    m.open(peer);
    m.commands.clear();
    let messages = (1..=count).map(|id| row(peer, id, bytes)).collect();
    history(m, peer, None, messages);
}

fn check_bytes(t: &Timeline) {
    assert_eq!(
        t.text_bytes,
        t.rows.iter().map(|m| m.text.capacity()).sum::<usize>()
    );
}

#[test]
fn closing_a_large_chat_keeps_its_anchor_markers_search_and_original_paging_order() {
    let peer = PeerId(1);
    let mut m = model();
    load(&mut m, peer, 1024, 16 * 1024);
    let t = m.timelines.get_mut(&peer).unwrap();
    t.anchor = Some((MessageId(950), 160.5));
    t.end = true;
    t.query = "Я".into();
    t.results.push(row(peer, 980, 10));
    t.heights.prepare(450., t.rows.len());
    t.heights.measure(10, 107.);
    t.heights.measure(949, 327.);
    m.drafts.insert(peer.0, "draft".into());
    m.replies.insert(peer, MessageId(967));
    m.capture_view();
    assert!(m.timelines[&peer].history_bytes() > INACTIVE_BYTES);

    // Closing the only pane can otherwise leave the entire cache idle.
    m.primary = None;
    m.capture_view();
    let t = m.timelines.get_mut(&peer).unwrap();
    t.heights.prepare(450., t.rows.len());
    check_bytes(t);
    assert!(t.history_bytes() < INACTIVE_BYTES / 8);
    assert_eq!(t.anchor, Some((MessageId(950), 160.5)));
    assert_eq!(t.heights.top(2) - t.heights.top(1), 327.);
    assert_eq!(t.heights.row(t.heights.top(1) + 160.5), 1);
    assert!(t.restore && !t.end);
    assert!(t.rows.iter().map(|r| r.id.0).eq(949..=1024));
    assert_eq!(t.query, "Я");
    assert_eq!(t.results[0].id, MessageId(980));
    assert_eq!(m.composer(peer), "draft");
    assert_eq!(m.replies[&peer], MessageId(967));
    let mut edit = row(peer, 93, 20);
    edit.edited = true;
    m.ingest(m.scope, Event::Message(edit.clone()));
    m.open(peer);
    assert!(m.commands.is_empty());
    assert_eq!(m.timelines[&peer].rows[0].id, MessageId(949));
    let mut messages: Vec<_> = (1..=948).map(|id| row(peer, id, 16)).collect();
    messages[92] = edit;
    history(&mut m, peer, None, messages);
    let t = m.timelines.get_mut(&peer).unwrap();
    t.heights.prepare(450., t.rows.len());
    assert_eq!(t.heights.row(t.heights.top(949) + 160.5), 949);
    check_bytes(t);
    assert!(t.rows.iter().map(|r| r.id.0).eq(1..=1024));
    assert!(t.rows[92].edited);
}

#[test]
fn early_edits_and_deleted_boundary_cannot_redirect_the_history_cursor() {
    let peer = PeerId(1);
    let mut m = model();
    m.open(peer);
    m.ingest(m.scope, Event::Message(row(peer, 20, 64)));
    m.ingest(m.scope, Event::Message(row(peer, 151, 64)));
    assert_eq!(m.timelines[&peer].before, None);
    history(
        &mut m,
        peer,
        Some(MessageId(101)),
        (101..=150).map(|id| row(peer, id, 20)).collect(),
    );
    let t = &m.timelines[&peer];
    assert!(t.rows.iter().map(|m| m.id.0).eq(101..=151));
    check_bytes(t);
    m.ingest(
        m.scope,
        Event::Deleted {
            peer: Some(peer),
            ids: vec![MessageId(101)],
        },
    );
    let t = &m.timelines[&peer];
    assert_eq!(t.rows[0].id, MessageId(102));
    assert_eq!(t.before, Some(MessageId(101)));
    check_bytes(t);
}

#[test]
fn old_live_updates_cannot_skip_an_unloaded_page_before_the_first_trim() {
    let peer = PeerId(1);
    let mut m = model();
    m.open(peer);
    history(
        &mut m,
        peer,
        Some(MessageId(101)),
        (101..=150).map(|id| row(peer, id, 20)).collect(),
    );
    let mut edit = row(peer, 20, 64);
    edit.edited = true;
    m.ingest(m.scope, Event::Message(edit));
    m.ingest(m.scope, Event::Message(row(peer, 19, 64)));
    let mut loaded = row(peer, 101, 64);
    loaded.edited = true;
    m.ingest(m.scope, Event::Message(loaded));
    let t = &m.timelines[&peer];
    assert!(!t.end && t.rows[0].edited);
    assert!(t.rows.iter().map(|m| m.id.0).eq(101..=150));
    check_bytes(t);

    history(
        &mut m,
        peer,
        Some(MessageId(51)),
        (51..=100).map(|id| row(peer, id, 20)).collect(),
    );
    let t = &m.timelines[&peer];
    assert!(t.rows.iter().map(|m| m.id.0).eq(51..=150));
    check_bytes(t);
}

#[test]
fn prefix_retains_jump_targets_and_does_not_fill_gaps_with_search_hits() {
    let peer = PeerId(1);
    let mut t = Timeline::default();
    t.page(peer, (100..=500).map(|id| row(peer, id, 20)).collect());
    t.anchor = Some((MessageId(475), 0.));
    t.results = [20, 312, 227].map(|id| row(peer, id, 20)).into();
    t.trim_prefix(None, Some(MessageId(128)));
    assert!(t.rows.iter().map(|r| r.id.0).eq(127..=500));
    t.trim_prefix(None, None);
    assert!(t.rows.iter().map(|r| r.id.0).eq(226..=500));
    assert_eq!(t.results.len(), 3);
    check_bytes(&t);
}

#[test]
fn a_loaded_page_discards_only_contradicted_search_text() {
    let peer = PeerId(1);
    let mut t = Timeline::default();
    t.page(peer, (101..=150).map(|id| row(peer, id, 20)).collect());
    let mut stale = row(peer, 75, 20);
    stale.text = "old revision".into();
    t.results = vec![stale, row(peer, 74, 20), row(peer, 30, 20)];
    t.page(peer, (51..=100).map(|id| row(peer, id, 20)).collect());
    assert!(t.results.iter().map(|m| m.id.0).eq([74, 30]));
    assert!(t.rows.iter().map(|m| m.id.0).eq(51..=150));
    check_bytes(&t);
}

#[test]
fn pending_reads_sends_and_both_panes_survive_pressure() {
    let mut m = model();
    let [a, b, c] = [1, 2, 3].map(PeerId);
    load(&mut m, a, 500, 20);
    let d = &mut m.dialogs[m.indices[&a]];
    d.unread = 500;
    d.top_message = MessageId(500);
    m.request_read(a, MessageId(200), false);
    m.drafts.insert(a.0, "draft".into());
    m.request_send(a);
    load(&mut m, b, 200, 32);
    m.split_pick = true;
    load(&mut m, c, 250, 32);
    m.trim_histories(0);
    assert_eq!(m.timelines[&a].rows.len(), 500);
    m.ingest(
        m.scope,
        Event::Read {
            peer: a,
            request: 1,
            through: MessageId(200),
        },
    );
    assert_eq!(m.dialog(a).unwrap().unread, 300);
    m.trim_histories(0);
    assert_eq!(m.timelines[&a].rows.len(), 500);
    m.ingest(
        m.scope,
        Event::Pending {
            reply_to: None,
            options: Default::default(),
            peer: a,
            request: Some(2),
            random_id: 77,
            text: "draft".into(),
        },
    );
    m.trim_histories(0);
    assert_eq!(m.timelines[&a].rows[0].id, MessageId(200));
    m.ingest(
        m.scope,
        Event::Sent {
            peer: a,
            random_id: 77,
            id: MessageId(501),
        },
    );
    assert_eq!(m.timelines[&a].rows.back().unwrap().text, "draft");
    assert_eq!(m.timelines[&b].rows.len(), 200);
    assert_eq!(m.timelines[&c].rows.len(), 250);
}

#[test]
fn failed_action_keeps_the_older_page_attached_during_cache_pressure() {
    let peer = PeerId(1);
    let mut m = model();
    m.open(peer);
    m.commands.clear();
    history(
        &mut m,
        peer,
        Some(MessageId(451)),
        (451..=500).map(|id| row(peer, id, 20)).collect(),
    );
    m.request_history(peer);
    let Some(Command::History {
        request,
        before: Some(MessageId(451)),
        ..
    }) = m.commands.pop()
    else {
        panic!()
    };
    m.ingest(m.scope, Event::Failed(oblique_telegram::Failure::Denied));
    for id in 2..=15 {
        load(&mut m, PeerId(id), 2, 20);
    }
    assert!(m.timelines[&peer].loading);
    m.open(peer);
    assert!(m.commands.is_empty());
    m.ingest(
        m.scope,
        Event::History {
            peer,
            request,
            head: None,
            next: Some(MessageId(401)),
            messages: (401..=450).map(|id| row(peer, id, 20)).collect(),
        },
    );
    m.ingest(m.scope, Event::Message(row(peer, 501, 20)));
    assert!(
        m.timelines[&peer]
            .rows
            .iter()
            .map(|row| row.id.0)
            .eq(401..=501)
    );
}

#[test]
fn count_limit_uses_recency_and_protects_outstanding_search_and_history() {
    let mut m = model();
    for id in 1..=12 {
        load(&mut m, PeerId(id), 2, 12);
    }
    m.timelines.get_mut(&PeerId(1)).unwrap().finding = true;
    m.timelines.get_mut(&PeerId(2)).unwrap().loading = true;
    m.open(PeerId(3));
    m.open(PeerId(12));
    let old = PeerId(4);
    m.drafts.insert(old.0, "keep".into());
    m.replies.insert(old, MessageId(1));
    m.open(PeerId(13));
    assert_eq!(m.timelines.len(), MAX_TIMELINES);
    assert!(!m.timelines.contains_key(&PeerId(5)));
    assert_eq!(m.timelines[&old].rows[0].id, MessageId(1));
    assert!(m.timelines[&PeerId(1)].finding && m.timelines[&PeerId(2)].loading);
    assert_eq!(m.composer(old), "keep");
    assert_eq!(m.replies[&old], MessageId(1));
    m.ingest(
        m.scope,
        Event::Deleted {
            peer: None,
            ids: vec![MessageId(1)],
        },
    );
    assert!(!m.replies.contains_key(&old));
    m.open(PeerId(5));
    assert!(!m.timelines.contains_key(&old));
    assert_eq!(m.composer(old), "keep");
    m.commands.clear();
    m.open(old);
    assert!(
        matches!(m.commands.as_slice(), [Command::History { peer, before: None, .. }] if *peer == old)
    );
}

#[test]
fn deleting_retained_replies_and_hits_keeps_the_surviving_tall_anchor() {
    let peer = PeerId(1);
    let mut m = model();
    load(&mut m, peer, 300, 20);
    let d = &mut m.dialogs[m.indices[&peer]];
    d.read_inbox_max_id = MessageId(200);
    d.top_message = MessageId(300);
    d.unread = 100;
    let t = m.timelines.get_mut(&peer).unwrap();
    t.anchor = Some((MessageId(250), 160.5));
    t.heights.prepare(450., t.rows.len());
    t.heights.measure(249, 327.);
    t.results.push(row(peer, 226, 20));
    m.replies.insert(peer, MessageId(211));
    m.primary = None;
    m.trim_histories(0);
    assert_eq!(m.timelines[&peer].rows[0].id, MessageId(200));

    let delete = |ids: [i32; 2]| Event::Deleted {
        peer: Some(peer),
        ids: ids.map(MessageId).into(),
    };
    m.ingest(m.scope, delete([226, 211]));
    assert!(!m.replies.contains_key(&peer));
    let t = m.timelines.get_mut(&peer).unwrap();
    assert!(t.results.is_empty() && t.restore);
    assert_eq!(t.anchor, Some((MessageId(250), 160.5)));
    assert_eq!(t.rows[48].id, MessageId(250));
    t.heights.prepare(450., t.rows.len());
    assert_eq!(t.heights.row(t.heights.top(48) + 160.5), 48);
    check_bytes(t);

    m.ingest(m.scope, delete([250, 251]));
    let t = &m.timelines[&peer];
    assert_eq!(t.anchor, Some((MessageId(252), 0.)));
    assert_eq!(t.rows[0].id, MessageId(200));
    check_bytes(t);
}

#[test]
fn row_allocation_accounting_survives_overlaps_deletions_and_disconnect() {
    let mut m = model();
    let peer = PeerId(1);
    load(&mut m, peer, 8192, 22);
    let t = m.timelines.get_mut(&peer).unwrap();
    t.page(
        peer,
        vec![row(peer, 24, 500), row(peer, 21, 128), row(peer, 24, 4)],
    );
    t.upsert(row(peer, 4, 512));
    t.upsert(row(peer, 8194, 1024));
    t.upsert(row(peer, 8193, 4096));
    check_bytes(t);
    let capacity = t.rows.capacity();
    let ids = (101..=8194).map(MessageId).collect();
    m.ingest(
        m.scope,
        Event::Deleted {
            peer: Some(peer),
            ids,
        },
    );
    let t = &m.timelines[&peer];
    check_bytes(t);
    assert_eq!(t.rows.len(), 100);
    assert!(t.rows.capacity() < capacity);
    m.ingest(m.scope, Event::Auth(Auth::Offline));
    assert_eq!(m.dialogs.capacity(), 0);
    assert_eq!(m.filtered.capacity(), 0);
    assert_eq!(m.indices.capacity(), 0);
    assert_eq!(m.timelines.capacity(), 0);
    assert_eq!(m.timeline_order.capacity(), 0);
}
