// SPDX-License-Identifier: GPL-3.0-or-later
//! The small photographs of people and chats: what the window hears of them,
//! and how one is loaded.
use super::*;
use crate::Picture;

const HISTORY: u32 = f::messages::GetHistory::CONSTRUCTOR_ID;

type News = Vec<(PeerId, Option<Arc<Picture>>)>;

fn person(id: i64, photo: i64, change: impl FnOnce(&mut t::User)) -> e::User {
    let e::User::User(mut person) = user(id, false) else {
        unreachable!()
    };
    person.photo = Some(match photo {
        0 => e::UserProfilePhoto::Empty,
        id => t::UserProfilePhoto {
            has_video: false,
            personal: false,
            photo_id: id,
            stripped_thumb: Some(vec![1, 40, 40, 9]),
            dc_id: 2,
        }
        .into(),
    });
    change(&mut person);
    person.into()
}

fn channel(photo: e::ChatPhoto) -> e::Chat {
    let mut bare = vec![0; 8];
    bare.extend_from_slice(&74i64.to_le_bytes());
    bare.extend_from_slice(&"Канал".to_owned().to_bytes());
    bare.extend_from_slice(&photo.to_bytes());
    bare.extend_from_slice(&1i32.to_le_bytes());
    let mut channel = t::Channel::from_bytes(&bare).unwrap();
    channel.access_hash = Some(740);
    channel.broadcast = true;
    channel.into()
}

fn sign(photo_id: i64, dc_id: i32) -> e::ChatPhoto {
    let photo = t::ChatPhoto {
        has_video: false,
        photo_id,
        stripped_thumb: None,
        dc_id,
    };
    photo.into()
}

/// Each request for a history brings the next ones of these people.
fn telling(answers: Vec<(Vec<e::User>, Vec<e::Chat>)>) -> impl Fn(&[u8]) -> Answer {
    let answers = RefCell::new(answers.into_iter());
    move |call| {
        if method(call) != HISTORY {
            return (10, good(call, 1000));
        }
        let (users, chats) = answers.borrow_mut().next().unwrap();
        let rows = t::messages::Messages {
            messages: vec![text(3).into()],
            topics: vec![],
            chats,
            users,
        };
        (0, Ok(e::messages::Messages::Messages(rows).to_bytes()))
    }
}

impl Window {
    /// What is said about them until the history has come.
    async fn news(&mut self) -> News {
        self.submit(Command::History {
            request: 1,
            peer: PeerId(6),
            before: None,
        });
        let (mut news, mut done) = (Vec::new(), false);
        loop {
            // The answer and the news can come in either order.
            let next = tokio::time::timeout(Duration::from_secs(1), self.events.recv());
            match next.await {
                Ok(Some(Event::Faces(faces))) => news.extend(faces),
                Ok(Some(Event::History { .. })) => done = true,
                Ok(Some(_)) => (),
                Ok(None) => panic!("the worker stopped"),
                Err(_) => break,
            }
        }
        assert!(done);
        news
    }
}

fn numbers(news: &News) -> Vec<(i64, i64)> {
    let number = |face: &Option<Arc<Picture>>| face.as_ref().map_or(0, |face| face.id().0);
    news.iter().map(|(p, face)| (p.0, number(face))).collect()
}

#[tokio::test(start_paused = true)]
async fn the_window_hears_of_a_photograph_once_and_of_each_change() {
    let min = |applies| {
        move |user: &mut t::User| {
            user.min = true;
            user.apply_min_photo = applies;
        }
    };
    let whole = |applies| move |user: &mut t::User| user.apply_min_photo = applies;
    let gone = |user: &mut t::User| user.deleted = true;
    let of = |user: e::User| (vec![user], vec![]);
    let steps = [
        // Nobody has a photograph at first, and nothing is said about it.
        (of(person(6, 0, whole(true))), vec![]),
        (of(person(6, 11, whole(true))), vec![(6, 11)]),
        (of(person(6, 11, whole(true))), vec![]),
        // A reduced record counts only for people who allow it.
        (of(person(6, 12, min(false))), vec![(6, 12)]),
        (of(person(6, 13, whole(false))), vec![(6, 13)]),
        (of(person(6, 14, min(true))), vec![]),
        (of(person(6, 0, min(true))), vec![]),
        (of(person(6, 15, whole(false))), vec![(6, 15)]),
        (of(person(6, 15, gone)), vec![(6, 0)]),
        // A stranger, and a channel together with a person.
        (of(person(8, 21, min(false))), vec![(8, 21)]),
        (
            (vec![person(8, 22, min(false))], vec![channel(sign(31, 2))]),
            vec![(8, 22), (CHANNEL.0, 31)],
        ),
        (
            (vec![], vec![channel(e::ChatPhoto::Empty)]),
            vec![(CHANNEL.0, 0)],
        ),
    ];
    let (answers, expected): (Vec<_>, Vec<_>) = steps.into_iter().unzip();
    let ui = async move |w: &mut Window| {
        for (step, expected) in expected.into_iter().enumerate() {
            assert_eq!(numbers(&w.news().await), expected, "step {step}");
        }
    };
    run(telling(answers), ui).await;
}

pub(super) fn face(peer: PeerId, photo: i64, dc: i32) -> WantedPicture {
    named(peer, Picture::face((peer, None), photo, dc, None).unwrap())
}

fn named(peer: PeerId, picture: Arc<Picture>) -> WantedPicture {
    assert!(picture.is_face());
    let file = picture.file((60, 60)).unwrap();
    assert!(file.is_face());
    WantedPicture {
        peer,
        message: MessageId(0),
        picture,
        file,
        answers: 0,
    }
}

fn place(call: &GetFile) -> (e::InputPeer, i64, bool) {
    match &call.location {
        e::InputFileLocation::InputPeerPhotoFileLocation(l) => (l.peer.clone(), l.photo_id, l.big),
        _ => panic!("not the photograph of a person"),
    }
}

#[tokio::test(start_paused = true)]
async fn it_is_asked_for_by_its_owner_and_ends_with_a_short_part() {
    let ui = async move |w: &mut Window| {
        w.want(&[face(PeerId(6), 1000, 2)]);
        assert!(*w.picture().await.1.ok().unwrap() == *jpeg(1000));
        let person = t::InputPeerUser {
            user_id: 6,
            access_hash: 0,
        };
        let files = w.files();
        assert_eq!(files.len(), 1);
        assert!(place(&files[0]) == (person.into(), 1000, false));
        // A file which fills its parts ends with an empty one.
        w.want(&[face(CHANNEL, 2 * PART as i64, 2)]);
        assert!(*w.picture().await.1.ok().unwrap() == *jpeg(2 * PART));
        let channel = t::InputPeerChannel {
            channel_id: 74,
            access_hash: 740,
        };
        let files = w.files();
        let last = files.last().unwrap();
        assert!(place(last) == (channel.into(), 2 * PART as i64, false));
        assert_eq!(last.offset, 2 * PART as i64);
        // Nobody needs so large a one, so it is no small photograph.
        w.want(&[face(PeerId(6), 1024 * 1024, 2)]);
        assert_eq!(w.picture().await.1.err(), Some(PictureFailure::Gone));
        // A picture of a message has its length from the beginning.
        w.want(&[want(9, 2000)]);
        assert_eq!(w.picture().await.1.err(), Some(PictureFailure::Gone));
    };
    // The number of the photograph says how long its file is.
    let answer = |call: &[u8]| {
        let request = GetFile::from_boxed_bytes(call).unwrap();
        let size = match &request.location {
            e::InputFileLocation::InputPeerPhotoFileLocation(l) => l.photo_id as usize,
            _ => 1000,
        };
        (50, good(call, size))
    };
    run(answer, ui).await;
}

#[tokio::test(start_paused = true)]
async fn an_unknown_owner_and_an_unknown_data_centre_are_never_asked_for() {
    let ui = async move |w: &mut Window| {
        for (want, failure) in [
            (face(PeerId(6), 1, 77), PictureFailure::Elsewhere(900)),
            (face(PeerId(6), 2, 0), PictureFailure::Elsewhere(900)),
            (face(PeerId(777), 3, 2), PictureFailure::Gone),
        ] {
            w.want(&[want]);
            assert_eq!(w.picture().await.1.err(), Some(failure));
        }
        assert!(w.files().is_empty());
        // There is no message which could give a new reference.
        w.want(&[face(PeerId(6), 4, 2)]);
        assert_eq!(w.picture().await.1.err(), Some(PictureFailure::Gone));
        assert_eq!(w.files().len(), 1);
        assert_eq!(w.count(Messages::CONSTRUCTOR_ID), 0);
    };
    let refusal = || Err(RpcFailure::File(FileRefusal::Expired));
    run(move |_| (10, refusal()), ui).await;
}

/// The session does not know them, and must not learn them from this list.
#[tokio::test(start_paused = true)]
async fn a_contact_without_a_chat_is_asked_for_by_the_list_itself() {
    let ui = async move |w: &mut Window| {
        w.submit(Command::Contacts { request: 1 });
        let mut news = Vec::new();
        while news.is_empty() {
            if let Event::Faces(faces) = w.events.recv().await.unwrap() {
                news = faces;
            }
        }
        assert_eq!(numbers(&news), [(777, 1000), (778, 1001)]);
        for (peer, picture) in news {
            w.want(&[named(peer, picture.unwrap())]);
            assert!(w.picture().await.1.is_ok());
        }
        let asked: Vec<_> = w.files().iter().map(place).collect();
        let owner = |user_id, access_hash| {
            let peer = t::InputPeerUser {
                user_id,
                access_hash,
            };
            peer.into()
        };
        assert!(
            asked
                == [
                    (owner(777, 4242), 1000, false),
                    (owner(778, 4343), 1001, false)
                ]
        );
    };
    let answer = |call: &[u8]| {
        if method(call) != f::contacts::GetContacts::CONSTRUCTOR_ID {
            return (10, good(call, 1000));
        }
        let hash = |hash| move |user: &mut t::User| user.access_hash = Some(hash);
        let contact = |user_id| {
            let contact = t::Contact {
                user_id,
                mutual: false,
            };
            contact.into()
        };
        let list = t::contacts::Contacts {
            contacts: vec![contact(777), contact(778)],
            saved_count: 2,
            users: vec![person(777, 1000, hash(4242)), person(778, 1001, hash(4343))],
        };
        (0, Ok(e::contacts::Contacts::Contacts(list).to_bytes()))
    };
    run(answer, ui).await;
}

#[tokio::test(start_paused = true)]
async fn the_details_of_a_channel_bring_its_changed_photograph() {
    let ui = async move |w: &mut Window| {
        let ticket = Arc::new(());
        w.submit(Command::Profile {
            request: 3,
            peer: CHANNEL,
            ticket: Arc::downgrade(&ticket),
        });
        let (mut news, mut told) = (vec![], false);
        while news.is_empty() || !told {
            match w.events.recv().await.unwrap() {
                Event::Faces(faces) => news.extend(numbers(&faces)),
                Event::Profile { result, .. } => told = result.is_ok(),
                _ => (),
            }
        }
        assert_eq!(news, [(CHANNEL.0, 51)]);
    };
    let answer = |call: &[u8]| {
        assert_eq!(method(call), f::channels::GetFullChannel::CONSTRUCTOR_ID);
        let reply = e::messages::ChatFull::Full(t::messages::ChatFull {
            full_chat: super::super::profile::about_channel(74).into(),
            chats: vec![channel(sign(51, 2))],
            users: vec![],
        });
        (0, Ok(reply.to_bytes()))
    };
    run(answer, ui).await;
}
