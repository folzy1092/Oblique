use super::*;
const USER: u32 = f::users::GetFullUser::CONSTRUCTOR_ID;
const ROWS: u32 = f::messages::GetMessages::CONSTRUCTOR_ID;

fn selection(request: u64, ticket: &Arc<()>) -> Command {
    Command::CheckShot {
        request,
        rows: [11, 12]
            .map(|id| chats::project(text(id).into(), None).unwrap().unwrap())
            .into(),
        ticket: Arc::downgrade(ticket),
    }
}

#[tokio::test(start_paused = true)]
async fn a_slow_check_is_refused_and_never_ends_the_session() {
    for (seconds, passes) in [(5, true), (7, false)] {
        let consent = Arc::new(());
        let ticket = Arc::downgrade(&consent);
        let seen = documents::slow_server(Duration::from_secs(seconds), text(11), 0, |row| {
            Command::CheckShot {
                request: 7,
                rows: vec![row.clone()],
                ticket,
            }
        })
        .await;
        match seen.as_slice() {
            [
                Event::ShotChecked { request: 7, result },
                Event::History { .. },
            ] => {
                assert_eq!(*result, if passes { Ok(()) } else { Err(Failure::Slow) });
            }
            _ => panic!("{seconds} s: {} events", seen.len()),
        }
    }
}

#[tokio::test(start_paused = true)]
async fn only_silence_counts_as_a_broken_connection() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let raw = batch(vec![text(11), text(12)]);
    let answer = move |call: Vec<u8>| match u32::from_le_bytes(call[..4].try_into().unwrap()) {
        USER => Ok(documents::full(false)),
        ROWS => Ok(raw.clone()),
        _ => panic!("unexpected RPC"),
    };
    let mut c = authorized_fixture(&a, Box::new(answer)).await;
    let consent = Arc::new(());
    for (seconds, expected) in [
        (5, Ok(())),
        (7, Err(Failure::Slow)),
        (13, Err(Failure::Timeout)),
    ] {
        c.wire.delay = Duration::from_secs(seconds);
        assert_eq!(c.command(selection(1, &consent)).await, expected);
    }
}

pub(super) fn batch(rows: Vec<t::Message>) -> Vec<u8> {
    e::messages::Messages::Messages(t::messages::Messages {
        messages: rows.into_iter().map(Into::into).collect(),
        chats: vec![],
        topics: vec![],
        users: vec![],
    })
    .to_bytes()
}

#[tokio::test]
async fn preview_cannot_authorize_copy_after_restrictions_change() {
    let (a, mut events) = account(Arc::new(TestVault::default()));
    let mut c = authorized_fixture(
        &a,
        scripted(vec![
            (USER, Ok(documents::full(false))),
            (ROWS, Ok(batch(vec![text(12), text(11)]))),
            (USER, Ok(documents::full(true))),
        ]),
    )
    .await;
    let ticket = Arc::new(());
    c.command(selection(1, &ticket)).await.unwrap();
    assert!(matches!(
        events.try_recv(),
        Ok(Event::ShotChecked {
            request: 1,
            result: Ok(())
        })
    ));
    assert_eq!(c.command(selection(2, &ticket)).await, Err(Failure::Denied));
    // The window hears why, and closes the whole chat.
    assert!(matches!(events.try_recv(), Ok(Event::Sharing(news)) if news == [(PeerId(6), true)]));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn entire_selection_is_required_and_cancellation_prevents_retrieval() {
    let (a, _events) = account(Arc::new(TestVault::default()));
    let ticket = Arc::new(());
    let mut c = authorized_fixture(&a, scripted(vec![])).await;
    let cancelled = selection(1, &Arc::new(()));
    assert_eq!(c.command(cancelled).await, Err(Failure::Stale));
    let mut invalid = selection(2, &ticket);
    if let Command::CheckShot { rows, .. } = &mut invalid {
        rows[1].peer = PeerId(7);
    }
    assert_eq!(c.command(invalid).await, Err(Failure::Input));
    drop(c);
    for i in 0..8 {
        let mut row = text(12);
        match i {
            0 => row.noforwards = true,
            1 => row.ttl_period = Some(60),
            2 => row.peer_id = t::PeerUser { user_id: 7 }.into(),
            3 => row.message = "changed".into(),
            4 => row.out = true,
            5 => row.id = 11,
            6 => row.from_id = Some(t::PeerUser { user_id: 7 }.into()),
            _ => (),
        }
        let rows = if i == 7 {
            vec![text(11)]
        } else {
            vec![text(11), row]
        };
        let mut c = authorized_fixture(
            &a,
            scripted(vec![
                (USER, Ok(documents::full(false))),
                (ROWS, Ok(batch(rows))),
            ]),
        )
        .await;
        assert_eq!(
            c.command(selection(3, &ticket)).await,
            Err(Failure::Changed)
        );
    }
}
