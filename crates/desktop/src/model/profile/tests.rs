// SPDX-License-Identifier: GPL-3.0-or-later
use super::fixture::{person, room};
use super::*;
use crate::model;
use oblique_telegram::{AccountId, Event, GroupDetails, GroupInfo, GroupKind, Scope};

const SCOPE: Scope = Scope {
    account: AccountId(2),
    generation: 3,
};
const HERE: PeerId = PeerId(1);
const THERE: PeerId = PeerId(2);

fn model() -> Model {
    let mut m = Model::new(SCOPE);
    model::fixture::load(&mut m, 5, 3);
    m.commands.clear();
    m
}

/// Draw the details until the pause before a request is over.
fn stay(m: &mut Model, peer: PeerId) {
    stay_from(m, peer, 0.);
}

fn stay_from(m: &mut Model, peer: PeerId, start: f64) {
    for now in [start, start + PAUSE] {
        m.open_profile(peer, now);
    }
}

/// The one queued request and the ticket which keeps it alive.
fn asked(m: &mut Model, expected: PeerId) -> (u64, std::sync::Weak<()>) {
    let mut commands = std::mem::take(&mut m.commands);
    let [
        Command::Profile {
            request,
            peer,
            ticket,
        },
    ] = &mut commands[..]
    else {
        panic!("expected one request for details")
    };
    assert_eq!(*peer, expected);
    (*request, ticket.clone())
}

fn answer(peer: PeerId, request: u64, result: Result<Profile, Failure>) -> Event {
    Event::Profile {
        request,
        peer,
        result: result.map(Box::new),
    }
}

fn error(m: &Model, peer: PeerId) -> Option<Failure> {
    m.profile.details(peer).unwrap().error()
}

fn ready(m: &Model, peer: PeerId) -> bool {
    m.profile.details(peer).is_some_and(|d| d.data().is_some())
}

#[test]
fn drawing_many_frames_asks_once_and_a_refresh_keeps_the_old_answer_until_the_new() {
    let mut m = model();
    for _ in 0..5 {
        stay(&mut m, HERE);
    }
    let (first, _) = asked(&mut m, HERE);
    // Impatient presses do not pile up either.
    m.request_profile(HERE);
    assert!(m.commands.is_empty());
    m.ingest(SCOPE, answer(HERE, first, Ok(person(HERE))));
    assert!(ready(&m, HERE));
    stay(&mut m, HERE);
    assert!(m.commands.is_empty());

    m.request_profile(HERE);
    let (second, _) = asked(&mut m, HERE);
    assert!(second > first);
    assert!(ready(&m, HERE) && m.profile.details(HERE).unwrap().loading());
    // A refusal withdraws what was known, and nobody repeats it alone.
    m.ingest(SCOPE, answer(HERE, second, Err(Failure::Denied)));
    assert!(!ready(&m, HERE));
    assert_eq!(error(&m, HERE), Some(Failure::Denied));
    stay(&mut m, HERE);
    assert!(m.commands.is_empty());
    m.request_profile(HERE);
    asked(&mut m, HERE);
    assert_eq!(error(&m, HERE), None);
}

#[test]
fn only_the_matching_answer_is_accepted() {
    let mut m = model();
    stay(&mut m, HERE);
    let (old, ticket) = asked(&mut m, HERE);
    stay(&mut m, THERE);
    assert!(ticket.upgrade().is_none(), "the first request is recalled");
    assert!(m.commands.is_empty(), "it may still be in the queue");
    m.ingest(SCOPE, answer(HERE, old, Ok(person(HERE))));
    assert!(!ready(&m, THERE) && m.profile.details(HERE).is_none());
    stay(&mut m, THERE);
    let (new, ticket) = asked(&mut m, THERE);
    for event in [
        answer(HERE, old, Ok(person(HERE))),
        answer(THERE, old, Ok(person(THERE))),
        answer(HERE, new, Ok(person(HERE))),
        answer(HERE, new, Err(Failure::Denied)),
    ] {
        m.ingest(SCOPE, event);
        assert!(m.profile.details(THERE).unwrap().loading());
        assert!(!ready(&m, THERE) && m.profile.details(HERE).is_none());
    }
    for other in [
        Scope {
            generation: 4,
            ..SCOPE
        },
        Scope {
            account: AccountId(1),
            ..SCOPE
        },
    ] {
        m.ingest(other, answer(THERE, new, Ok(person(THERE))));
        assert!(!ready(&m, THERE));
    }
    assert!(ticket.upgrade().is_some());
    // An answer which names somebody else inside is not believed.
    m.ingest(SCOPE, answer(THERE, new, Ok(person(HERE))));
    assert_eq!(error(&m, THERE), Some(Failure::Unsupported));
    m.ingest(SCOPE, answer(THERE, new, Ok(person(THERE))));
    assert!(!ready(&m, THERE), "a request is answered once");
}

#[test]
fn losing_the_session_forgets_details_presence_and_the_request() {
    for auth in [Auth::Offline, Auth::Login, Auth::RestoreRejected] {
        let mut m = model();
        let presence = |p| Event::Presence(vec![(HERE, p)]);
        m.ingest(SCOPE, presence(Presence::Recently));
        assert!(m.profile.presence(HERE) == Some(Presence::Recently));
        stay(&mut m, HERE);
        let (request, _) = asked(&mut m, HERE);
        m.ingest(SCOPE, answer(HERE, request, Ok(person(HERE))));
        m.request_profile(HERE);
        let (request, ticket) = asked(&mut m, HERE);

        m.ingest(SCOPE, Event::Auth(auth));
        assert!(m.profile.details(HERE).is_none() && ticket.upgrade().is_none());
        assert!(m.profile.presence(HERE).is_none());
        m.ingest(SCOPE, presence(Presence::Recently));
        assert!(m.profile.presence(HERE).is_none());
        stay(&mut m, HERE);
        assert!(m.commands.is_empty(), "nothing is asked without a session");

        m.ingest(SCOPE, Event::Auth(Auth::Authorized));
        m.commands.clear();
        stay(&mut m, HERE);
        let (next, _) = asked(&mut m, HERE);
        assert!(next > request);
        m.ingest(SCOPE, answer(HERE, request, Ok(person(HERE))));
        assert!(!ready(&m, HERE));
    }
}

#[test]
fn a_failure_which_ends_the_connection_is_still_explained() {
    let mut m = model();
    stay(&mut m, HERE);
    let (request, _) = asked(&mut m, HERE);
    m.ingest(SCOPE, answer(HERE, request, Err(Failure::Timeout)));
    assert_eq!(m.notice, None, "a refusal belongs to the details alone");
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    m.ingest(SCOPE, answer(HERE, request, Err(Failure::Offline)));
    assert_eq!(
        m.notice,
        Some(crate::errors::network(Failure::Offline).to_owned())
    );
}

#[test]
fn revoked_access_hides_the_answer_without_asking_the_server() {
    let mut m = model();
    let index = m.indices[&HERE];
    m.dialogs[index].group = Some(GroupInfo::Partial.into());
    stay(&mut m, HERE);
    let (request, _) = asked(&mut m, HERE);
    let channel = Room {
        broadcast: true,
        members: Some(3),
        online: None,
    };
    m.ingest(SCOPE, answer(HERE, request, Ok(room(HERE, channel))));
    assert!(ready(&m, HERE));
    let groups = vec![(HERE, GroupInfo::Unavailable.into())];
    m.ingest(SCOPE, Event::Groups(groups));
    stay(&mut m, HERE);
    assert!(!ready(&m, HERE) && m.commands.is_empty());
    assert_eq!(error(&m, HERE), Some(Failure::UnknownPeer));
}

#[test]
fn details_are_dropped_as_soon_as_nobody_looks_at_them() {
    let opener = eframe::egui::Id::unique("opener");
    // The side panel, then the window over a chat, then neither.
    for (docked, window, primary, kept) in [
        (true, None, Some(HERE), true),
        (true, None, Some(THERE), false),
        (true, None, None, false),
        (false, None, Some(HERE), false),
        (false, Some(HERE), Some(THERE), true),
        (true, Some(THERE), Some(HERE), false),
    ] {
        let mut m = model();
        stay(&mut m, HERE);
        let (_, ticket) = asked(&mut m, HERE);
        m.primary = primary;
        m.details = window.map(|peer| (peer, opener));
        m.settle_profile(docked, PAUSE);
        assert_eq!(m.profile.details(HERE).is_some(), kept);
        assert_eq!(ticket.upgrade().is_some(), kept);
    }
}

#[test]
fn chats_which_are_only_passed_by_are_not_asked_about() {
    let mut m = model();
    let frame = 1. / 60.;
    let mut now = 0.;
    for step in 0..200 {
        // The held arrow key repeats about 30 times a second.
        m.open_profile(PeerId(1 + step / 2 % 5), now);
        now += frame;
    }
    assert!(m.commands.is_empty());
    // The last chat stays, and is asked about after the promised time.
    let wait = m.open_profile(PeerId(5), now).unwrap();
    assert!(wait > 0.3 && wait <= PAUSE);
    assert!(m.profile.details(PeerId(5)).unwrap().loading());
    assert!(m.open_profile(PeerId(5), now + wait - frame).is_some());
    assert!(m.commands.is_empty());
    assert_eq!(m.open_profile(PeerId(5), now + wait), None);
    asked(&mut m, PeerId(5));
}

#[test]
fn a_busy_worker_never_gets_a_second_request() {
    let mut m = model();
    let mut now = 0.;
    let mut visit = |m: &mut Model, peer| {
        m.open_profile(PeerId(peer), now);
        now += PAUSE;
        m.open_profile(PeerId(peer), now);
    };
    visit(&mut m, 1);
    let (first, ticket) = asked(&mut m, PeerId(1));
    for step in 0..40 {
        visit(&mut m, 2 + step % 4);
        m.request_profile(PeerId(2 + step % 4));
    }
    assert!(m.commands.is_empty() && ticket.upgrade().is_none());
    // The worker has got to it and found that nobody needs it.
    m.ingest(SCOPE, answer(PeerId(1), first, Err(Failure::Stale)));
    assert_eq!(error(&m, PeerId(5)), None);
    visit(&mut m, 5);
    let (last, _) = asked(&mut m, PeerId(5));
    m.ingest(SCOPE, answer(PeerId(5), last, Ok(person(PeerId(5)))));
    assert!(ready(&m, PeerId(5)));
}

#[test]
fn a_quick_return_shows_the_same_answer_and_then_it_is_forgotten() {
    for result in [Ok(()), Err(Failure::Denied)] {
        let mut m = model();
        m.primary = Some(HERE);
        stay(&mut m, HERE);
        let (request, _) = asked(&mut m, HERE);
        let told = result.map(|()| person(HERE));
        m.ingest(SCOPE, answer(HERE, request, told));
        m.open_profile(HERE, 1.);
        let same = |m: &Model| {
            let details = m.profile.details(HERE).unwrap();
            details.data().is_some() == result.is_ok() && details.error() == result.err()
        };
        // Going to and fro, with the panel on all the time.
        for (now, peer) in [(2., THERE), (3., HERE), (3.1, THERE), (5.9, HERE)] {
            m.primary = Some(peer);
            m.settle_profile(true, now);
            m.open_profile(peer, now);
            assert!(m.commands.is_empty());
            assert!(peer == THERE || same(&m));
        }
        // It stays while it is open, however long that takes.
        m.settle_profile(true, 60.);
        m.open_profile(HERE, 60.);
        assert!(same(&m) && m.commands.is_empty());
        m.primary = Some(THERE);
        assert_eq!(m.settle_profile(true, 61.), None);
        assert!(m.profile.recent.is_empty());
        m.primary = Some(HERE);
        m.open_profile(HERE, 61.);
        m.open_profile(HERE, 62.);
        asked(&mut m, HERE);
    }
}

#[test]
fn a_recent_answer_leaves_memory_in_time() {
    let mut m = model();
    m.primary = Some(HERE);
    let recent = |m: &mut Model, start: f64| {
        stay_from(m, HERE, start);
        let (request, _) = asked(m, HERE);
        m.ingest(SCOPE, answer(HERE, request, Ok(person(HERE))));
        m.open_profile(HERE, start + 1.);
        m.profile.close();
        assert!(!m.profile.recent.is_empty());
    };
    recent(&mut m, 0.);
    assert_eq!(m.settle_profile(true, 2.), Some(REUSE - 1.));
    assert_eq!(m.settle_profile(true, 1. + REUSE), None);
    assert!(m.profile.recent.is_empty());
    recent(&mut m, 20.);
    m.profile.forget();
    assert!(m.profile.recent.is_empty());
    // Access was lost while another chat was open.
    recent(&mut m, 40.);
    let index = m.indices[&HERE];
    m.dialogs[index].group = Some(GroupInfo::Unavailable.into());
    m.open_profile(HERE, 42.);
    assert!(m.profile.recent.is_empty() && !ready(&m, HERE));
}

#[test]
fn the_newest_size_wins_and_a_missing_one_changes_nothing() {
    let group = |members| {
        Arc::new(GroupInfo::Active(GroupDetails {
            kind: GroupKind::Supergroup,
            community: false,
            members,
            role: None,
            protected: false,
            admin: Box::new([]),
            personal: None,
            defaults: None,
        }))
    };
    let size = |m: &Model| match m.dialog(HERE).unwrap().group.as_deref() {
        Some(GroupInfo::Active(info)) => info.members,
        _ => panic!("expected a group"),
    };
    let mut m = model();
    let index = m.indices[&HERE];
    m.dialogs[index].group = Some(group(Some(114)));
    let mut old = 0;
    for (answered, live, expected) in [
        (Some(120), Some(125), [120, 125]),
        (Some(110), None, [110, 110]),
        (None, Some(9), [110, 9]),
        (None, None, [9, 9]),
    ] {
        stay(&mut m, HERE);
        m.request_profile(HERE);
        let (request, _) = asked(&mut m, HERE);
        let told = |members| {
            let broadcast = false;
            Ok(room(
                HERE,
                Room {
                    broadcast,
                    members,
                    online: None,
                },
            ))
        };
        m.ingest(SCOPE, answer(HERE, request, told(answered)));
        assert_eq!(size(&m), Some(expected[0]));
        m.ingest(SCOPE, Event::Groups(vec![(HERE, group(live))]));
        assert_eq!(size(&m), Some(expected[1]));
        // An answer which nobody waits for proves nothing.
        m.ingest(SCOPE, answer(HERE, old, told(Some(7))));
        m.ingest(SCOPE, answer(HERE, request, told(Some(7))));
        assert_eq!(size(&m), Some(expected[1]));
        old = request;
    }
}

/// The answers come after the chats have been left again.
#[test]
fn going_to_and_fro_with_a_slow_server_does_not_repeat_the_requests() {
    let mut m = model();
    let mut asked = vec![];
    let mut now = 0.;
    for visit in 0..20 {
        let peer = [HERE, THERE][visit % 2];
        for _ in 0..14 {
            m.open_profile(peer, now);
            now += 0.05;
        }
        for command in std::mem::take(&mut m.commands) {
            let Command::Profile { request, peer, .. } = command else {
                panic!("expected only requests for details")
            };
            asked.push((peer, now));
            // The worker is free again as soon as the chat is left.
            m.profile.close();
            m.ingest(SCOPE, answer(peer, request, Err(Failure::Stale)));
        }
    }
    for peer in [HERE, THERE] {
        let times: Vec<_> = asked.iter().filter(|a| a.0 == peer).map(|a| a.1).collect();
        assert!(times.len() >= 2 && times.is_sorted_by(|a, b| b - a > REUSE - 0.8));
    }
    // A new connection may ask at once.
    m.ingest(SCOPE, Event::Auth(Auth::Offline));
    m.ingest(SCOPE, Event::Auth(Auth::Authorized));
    m.commands.clear();
    stay_from(&mut m, HERE, now);
    self::asked(&mut m, HERE);
}

/// "5 minutes ago" must not become 4, whatever this computer's clock says.
#[cfg(feature = "lab")]
#[test]
fn the_visits_on_the_stand_follow_its_own_clock() {
    let mut m = model();
    m.clock.set(1_700_000_000, std::time::Instant::now());
    stand::load(&mut m);
    let Some(Presence::LastSeen { at }) = m.profile.presence(THERE) else {
        panic!("no visit")
    };
    let passed = m.clock.now().unwrap().as_secs() as i64 - i64::from(at);
    assert!((300..330).contains(&passed), "{passed}");
}
