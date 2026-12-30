// SPDX-License-Identifier: GPL-3.0-or-later
use super::fixture::{person, room};
use super::*;
use crate::model;
use oblique_telegram::{AccountId, Event, GroupInfo, Scope};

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
        m.open_profile(HERE);
    }
    let (first, _) = asked(&mut m, HERE);
    // Impatient presses do not pile up either.
    m.request_profile(HERE);
    assert!(m.commands.is_empty());
    m.ingest(SCOPE, answer(HERE, first, Ok(person(HERE))));
    assert!(ready(&m, HERE));
    m.open_profile(HERE);
    assert!(m.commands.is_empty());

    m.request_profile(HERE);
    let (second, _) = asked(&mut m, HERE);
    assert!(second > first);
    assert!(ready(&m, HERE) && m.profile.details(HERE).unwrap().loading());
    // A refusal withdraws what was known, and nobody repeats it alone.
    m.ingest(SCOPE, answer(HERE, second, Err(Failure::Denied)));
    assert!(!ready(&m, HERE));
    assert_eq!(error(&m, HERE), Some(Failure::Denied));
    m.open_profile(HERE);
    assert!(m.commands.is_empty());
    m.request_profile(HERE);
    asked(&mut m, HERE);
    assert_eq!(error(&m, HERE), None);
}

#[test]
fn only_the_matching_answer_is_accepted() {
    let mut m = model();
    m.open_profile(HERE);
    let (old, ticket) = asked(&mut m, HERE);
    m.open_profile(THERE);
    assert!(ticket.upgrade().is_none(), "the first request is recalled");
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
        m.open_profile(HERE);
        let (request, _) = asked(&mut m, HERE);
        m.ingest(SCOPE, answer(HERE, request, Ok(person(HERE))));
        m.request_profile(HERE);
        let (request, ticket) = asked(&mut m, HERE);

        m.ingest(SCOPE, Event::Auth(auth));
        assert!(m.profile.details(HERE).is_none() && ticket.upgrade().is_none());
        assert!(m.profile.presence(HERE).is_none());
        m.ingest(SCOPE, presence(Presence::Recently));
        assert!(m.profile.presence(HERE).is_none());
        m.open_profile(HERE);
        assert!(m.commands.is_empty(), "nothing is asked without a session");

        m.ingest(SCOPE, Event::Auth(Auth::Authorized));
        m.commands.clear();
        m.open_profile(HERE);
        let (next, _) = asked(&mut m, HERE);
        assert!(next > request);
        m.ingest(SCOPE, answer(HERE, request, Ok(person(HERE))));
        assert!(!ready(&m, HERE));
    }
}

#[test]
fn a_failure_which_ends_the_connection_is_still_explained() {
    let mut m = model();
    m.open_profile(HERE);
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
    m.open_profile(HERE);
    let (request, _) = asked(&mut m, HERE);
    let channel = Room {
        broadcast: true,
        members: Some(3),
        online: None,
    };
    m.ingest(SCOPE, answer(HERE, request, Ok(room(HERE, channel))));
    assert_eq!(m.profile.room(HERE).unwrap().members, Some(3));
    let groups = vec![(HERE, GroupInfo::Unavailable.into())];
    m.ingest(SCOPE, Event::Groups(groups));
    m.open_profile(HERE);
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
        m.open_profile(HERE);
        let (_, ticket) = asked(&mut m, HERE);
        m.primary = primary;
        m.details = window.map(|peer| (peer, opener));
        m.settle_profile(docked);
        assert_eq!(m.profile.details(HERE).is_some(), kept);
        assert_eq!(ticket.upgrade().is_some(), kept);
    }
}
