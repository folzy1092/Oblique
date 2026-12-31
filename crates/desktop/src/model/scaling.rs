use super::*;
use oblique_telegram::AccountId;

fn model(account: u64) -> Model {
    Model::new(Scope {
        account: AccountId(account),
        generation: 1,
    })
}

fn message(peer: PeerId, id: i32) -> Message {
    Message {
        byline: Default::default(),
        peer,
        id: MessageId(id),
        text: if id % 257 == 0 {
            "🌍".repeat(1024)
        } else {
            format!("Сообщение {id} مرحبا 👋")
        },
        document: None,
        date: 1_800_000_000 + id,
        outgoing: id % 4 == 0,
        text_kind: oblique_telegram::TextKind::Plain,
        edited: false,
        extra: Default::default(),
    }
}

#[test]
fn edited_search_matches_full_scan_after_unicode_changes_pages_and_live_events() {
    let mut m = model(1);
    fixture::load(&mut m, 30, 1);
    m.dialogs[1].title = "ΟΣΑ".into();
    m.dialogs[2].title = "İstanbul 👋".into();
    fn edit(m: &mut Model, text: &str) {
        m.filter = text.into();
        m.edit_filter();
        let q = text.trim().to_lowercase();
        let expected: Vec<_> = m
            .dialogs
            .iter()
            .enumerate()
            .filter_map(|(i, d)| {
                (d.archived == m.archived
                    && (d.title.to_lowercase().contains(&q)
                        || d.preview.to_lowercase().contains(&q)))
                .then_some(i)
            })
            .collect();
        assert_eq!(m.filtered, expected, "query={text:?}");
    }
    for query in [
        " ΟΣ",
        " ΟΣΑ ",
        "",
        "İ",
        "İs",
        "👋",
        "👋 ",
        "ф",
        "ФО",
        "фоток",
    ] {
        edit(&mut m, query);
    }
    let peer = PeerId(4);
    let mut row = message(peer, 2);
    row.text = "Фотоклуб".into();
    m.ingest(m.scope, Event::Message(row));
    edit(&mut m, "ФОТОКЛ");
    assert_eq!(m.filtered.len(), 2);
    m.ingest(m.scope, Event::DialogPinned { peer, pinned: true });
    edit(&mut m, "ФОТОКЛУ");
    m.ingest(
        m.scope,
        Event::Deleted {
            peer: Some(peer),
            ids: vec![MessageId(2)],
        },
    );
    edit(&mut m, "фотоклуб");
    assert_eq!(m.filtered.len(), 1);
    m.select_folder(true);
    edit(&mut m, "фотоклуб ");
    let mut new = m.dialogs[1].clone();
    new.peer = PeerId(31);
    new.title = "Фотоклуб 🌙".into();
    new.archived = true;
    new.pinned = false;
    m.ingest(
        m.scope,
        Event::Dialogs {
            archived: true,
            dialogs: vec![new],
            more: false,
        },
    );
    edit(&mut m, "фотоклуб 🌙");
    assert_eq!(m.filtered, [30]);
    edit(&mut m, "");
}

#[test]
fn overlapping_pages_and_live_rows_keep_the_anchor_and_read_interval() {
    let peer = PeerId(1);
    let mut m = model(1);
    fixture::load(&mut m, 2, 0);
    let t = m.timelines.get_mut(&peer).unwrap();
    let row = |id| message(peer, id);
    t.page(peer, vec![row(7), row(5), row(8), row(6)]);
    t.anchor = Some((MessageId(6), 3.5));
    t.heights.prepare(480., t.rows.len());
    t.heights.measure(1, 180.);
    t.page(peer, vec![row(2), message(PeerId(2), 4), row(1)]);
    assert!(t.restore);
    assert_eq!(t.heights.top(4) - t.heights.top(3), 180.);
    t.restore = false;
    t.upsert(row(9));
    assert!(!t.restore);
    let mut edit = row(5);
    edit.edited = true;
    t.page(peer, vec![edit.clone(), row(4), row(3), row(5), row(2)]);
    assert!(t.restore);
    assert_eq!(t.anchor, Some((MessageId(6), 3.5)));
    assert!(t.rows.iter().map(|r| r.id.0).eq(1..=9));
    assert!(t.rows[4] == edit);
    let d = &mut m.dialogs[m.indices[&peer]];
    d.unread = 7;
    d.top_message = MessageId(9);
    m.inbox(peer, MessageId(6), None);
    assert_eq!(m.dialog(peer).unwrap().unread, 2);
}

#[test]
fn scoped_and_peerless_deletes_preserve_channels_and_title_matches() {
    let mut m = model(1);
    fixture::load(&mut m, 3, 100);
    let (one, two, channel) = (PeerId(1), PeerId(2), PeerId(-1_000_000_000_042));
    let i = m.indices.remove(&PeerId(3)).unwrap();
    m.dialogs[i].peer = channel;
    m.indices.insert(channel, i);
    for peer in [two, channel] {
        m.open(peer);
        fixture::populate(&mut m, peer, 100);
        m.dialogs[m.indices[&peer]].preview = "Студия".into();
    }
    for (&peer, t) in &mut m.timelines {
        t.results = t.rows.iter().rev().take(3).cloned().collect();
        m.replies.insert(peer, MessageId(2));
    }
    m.filter = " СТУДИЯ ".into();
    m.refilter();
    assert_eq!(m.filtered, [0, 1, 2]);
    m.change = crate::actions::Change::new(
        m.scope,
        &m.timelines[&one].rows[1],
        crate::actions::Operation::Edit,
    );
    assert!(m.change.is_some());
    let delete = |peer| Event::Deleted {
        peer,
        ids: [100, 3, 2, 100, 102].map(MessageId).into(),
    };
    m.ingest(model(2).scope, delete(None));
    m.ingest(m.scope, delete(Some(two)));
    assert!(m.change.is_some());
    assert_eq!(m.filtered, [0, 2]);
    assert!(!m.replies.contains_key(&two));
    assert_eq!(m.timelines[&two].results.len(), 2);
    m.ingest(m.scope, delete(None));
    assert!(m.change.is_none());
    assert_eq!(m.filtered, [0, 2]);
    // The last message which is left does not match the filter.
    let last = m.timelines[&one].rows.back().unwrap().preview();
    assert_eq!(m.dialog(one).unwrap().preview, last);
    assert!(!m.dialog(channel).unwrap().preview.is_empty());
    assert_eq!(m.replies.len(), 1);
    assert_eq!(m.replies[&channel], MessageId(2));
    assert_eq!(m.timelines[&channel].rows.len(), 100);
    assert_eq!(m.timelines[&channel].results.len(), 3);
    assert!(!m.timelines[&channel].restore);
    for peer in [one, two] {
        let t = &m.timelines[&peer];
        assert!(t.restore);
        assert!(
            t.rows
                .iter()
                .map(|r| r.id.0)
                .eq([1].into_iter().chain(4..100))
        );
    }
    m.ingest(m.scope, delete(Some(channel)));
    assert_eq!(m.filtered, [0]);
    assert!(m.replies.is_empty());
}

// This exercises the old prepend branch next to the current model. Count
// structural work and retained row slots, independent of clocks and OS paging.
#[test]
#[ignore = "seven large synthetic histories, including the quadratic reference"]
fn seven_accounts_paged_history() {
    const PAGE: usize = 50;
    const N: usize = 100_000;
    let peer = PeerId(1);
    let mut accounts = Vec::new();
    let (mut prepends, mut old_moves, mut growths, mut rows_at_growth) = (0, 0, 0, 0);
    let (mut old_before, mut new_before) = (0, 0);
    let (mut old_after, mut new_after) = (0, 0);
    for account in 1..=7 {
        let mut m = model(account);
        fixture::load(&mut m, 10_000, 0);
        let mut reference = Vec::new();
        for page in (0..N / PAGE).rev() {
            let messages: Vec<_> = (1..=PAGE)
                .map(|i| message(peer, (page * PAGE + i) as i32))
                .collect();
            let previous = reference.len();
            let capacity = m.timelines[&peer].rows.capacity();
            let mut incoming = messages.clone();
            if previous != 0 {
                prepends += 1;
                old_moves += previous;
                incoming.append(&mut reference);
            }
            reference = incoming;
            let next = (page > 0).then_some(messages[0].id);
            fixture::history(&mut m, peer, next, messages);
            let rows = &m.timelines[&peer].rows;
            if previous != 0 && rows.capacity() != capacity {
                growths += 1;
                rows_at_growth += previous;
            }
            assert_eq!(rows.len(), reference.len());
            assert!(rows.front() == reference.first());
        }
        old_before += reference.capacity();
        new_before += m.timelines[&peer].rows.capacity();
        let live = message(peer, N as i32 + 1);
        reference.push(live.clone());
        m.ingest(m.scope, Event::Message(live));
        let rows = &m.timelines[&peer].rows;
        assert!(rows.iter().eq(&reference));
        assert_eq!(m.dialogs.len(), 10_000);
        old_after += reference.capacity();
        new_after += rows.capacity();
        accounts.push(m);
    }
    let slot = size_of::<Message>();
    println!(
        "models={} page={PAGE} prepends={prepends} old_rows_copied={old_moves} queue_growths={growths} rows_at_growth={rows_at_growth}",
        accounts.len()
    );
    println!(
        "slot_bytes={slot} before_live_bytes=({}, {}) after_live_bytes=({}, {})",
        old_before * slot,
        new_before * slot,
        old_after * slot,
        new_after * slot
    );
    assert!(rows_at_growth < old_moves);
    assert!(new_after < old_after);
    for m in &mut accounts {
        let ids = (1..=10_000).rev().map(|i| MessageId(i * 10)).collect();
        m.ingest(
            m.scope,
            Event::Deleted {
                peer: Some(peer),
                ids,
            },
        );
        let expected = (1..=N as i32 + 1).filter(|i| i % 10 != 0);
        assert!(m.timelines[&peer].rows.iter().map(|r| r.id.0).eq(expected));
    }
}
