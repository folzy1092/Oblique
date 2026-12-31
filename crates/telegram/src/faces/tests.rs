// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::authors::tests::person as named;
use grammers_client::tl::{Deserializable, Serializable};

fn person(id: i64, photo: i64) -> e::User {
    let e::User::User(mut user) = named(id, "Анна", "") else {
        unreachable!()
    };
    user.photo = (photo != 0).then(|| {
        t::UserProfilePhoto {
            has_video: false,
            personal: false,
            photo_id: photo,
            stripped_thumb: None,
            dc_id: 2,
        }
        .into()
    });
    user.into()
}

fn reduced(id: i64, photo: i64, change: impl FnOnce(&mut t::User)) -> e::User {
    let e::User::User(mut user) = person(id, photo) else {
        unreachable!()
    };
    user.min = true;
    change(&mut user);
    user.into()
}

/// The worker, and the copy of its window.
#[derive(Default)]
struct Both {
    facts: Facts,
    loaded: Loaded,
    window: HashMap<PeerId, Arc<Picture>>,
}

impl Both {
    fn tell(&mut self, event: Option<Event>) -> Vec<(i64, i64)> {
        let Some(Event::Faces(news)) = event else {
            return vec![];
        };
        let mut told = Vec::new();
        for (peer, face) in news {
            told.push((peer.0, face.as_ref().map_or(0, |face| face.id().0)));
            match face {
                Some(face) => self.window.insert(peer, face),
                None => Some(self.window.remove(&peer).expect("only what it has")),
            };
        }
        told
    }

    fn learn(&mut self, users: &[e::User]) -> Vec<(i64, i64)> {
        self.facts.learn(users, &[]);
        let event = self.loaded.answer(&self.facts);
        self.tell(event)
    }

    fn crowd(&mut self, ids: std::ops::Range<i64>) {
        let crowd: Vec<_> = ids.map(|id| person(id, id)).collect();
        for page in crowd.chunks(200) {
            self.learn(page);
        }
    }
}

#[test]
fn a_crowd_pushes_out_neither_the_chats_nor_the_contacts() {
    let mut both = Both::default();
    // A page is described before its chats are listed, or after it.
    both.learn(&[person(1, 1), person(2, 2)]);
    both.facts.list([PeerId(1), PeerId(3)]);
    both.learn(&[person(3, 3)]);
    both.crowd(1000..1000 + STRANGERS as i64 - 1);
    assert_eq!(both.window.len(), STRANGERS + 2);
    // This one is described again, so others have been away for longer.
    assert!(both.learn(&[person(1000, 1000)]).is_empty());
    both.crowd(500_000..500_001);
    assert_eq!(both.window.len(), STRANGERS / 4 * 3 + 2);
    let shown = |id| both.window.contains_key(&PeerId(id));
    assert!([1, 3, 1000, 500_000].into_iter().all(shown));
    assert!([2, 1001, 1002].into_iter().all(|id| !shown(id)));
    // Whoever has been forgotten is told anew.
    assert_eq!(both.learn(&[person(1001, 1001)]), [(1001, 1001)]);
    assert_eq!(both.learn(&[person(1001, 1001)]), []);
    both.crowd(1_000_000..1_050_000);
    assert!(both.window.len() <= STRANGERS + 2);
    let memory = both.loaded.0.borrow();
    assert_eq!(memory.known.len(), both.window.len());
    assert_eq!(memory.strangers + 2, memory.known.len());
}

#[test]
fn ten_thousand_chats_keep_their_photographs() {
    let mut both = Both::default();
    let chats: Vec<_> = (1..=10_000).map(|id| person(id, id)).collect();
    for page in chats.chunks(100) {
        both.facts.list(page.iter().map(|user| PeerId(user.id())));
        both.learn(page);
    }
    both.crowd(100_000..120_000);
    let shown = |id: i64| both.window.contains_key(&PeerId(id));
    assert!((1..=10_000).all(shown));
    // Nobody has to say it again after a new connection.
    assert!(both.learn(&chats[..200]).is_empty());
}

#[test]
fn a_deleted_account_has_none_also_in_a_reduced_record() {
    let mut both = Both::default();
    // This person does not let a reduced record change the photograph.
    assert_eq!(both.learn(&[person(6, 11)]), [(6, 11)]);
    assert_eq!(both.learn(&[reduced(6, 12, |_| ())]), []);
    assert_eq!(both.learn(&[reduced(6, 0, |u| u.deleted = true)]), [(6, 0)]);
    assert_eq!(both.learn(&[person(6, 11)]), [(6, 11)]);
    assert_eq!(both.learn(&[t::UserEmpty { id: 6 }.into()]), [(6, 0)]);
}

#[test]
fn communities_have_photographs_too() {
    let photo = t::ChatPhoto {
        has_video: false,
        photo_id: 41,
        stripped_thumb: None,
        dc_id: 2,
    };
    let mut bare = vec![0; 8];
    bare.extend_from_slice(&9i64.to_le_bytes());
    bare.extend_from_slice(&"Соседи".to_owned().to_bytes());
    bare.extend_from_slice(&e::ChatPhoto::from(photo).to_bytes());
    bare.extend_from_slice(&5i32.to_le_bytes());
    let community = t::Community::from_bytes(&bare).unwrap();
    let closed = t::CommunityForbidden {
        id: 9,
        access_hash: None,
        title: "Соседи".into(),
    };
    let mut both = Both::default();
    both.facts.learn(&[], &[community.into()]);
    let event = both.loaded.answer(&both.facts);
    assert_eq!(both.tell(event), [(-1_000_000_000_009, 41)]);
    both.facts.learn(&[], &[closed.into()]);
    let event = both.loaded.answer(&both.facts);
    assert_eq!(both.tell(event), [(-1_000_000_000_009, 0)]);
}

#[test]
fn a_sign_out_takes_all_of_them_back() {
    let mut both = Both::default();
    both.learn(&[person(1, 11), person(2, 0), person(3, 13)]);
    let event = both.loaded.sign_out();
    let mut told = both.tell(event);
    told.sort();
    assert_eq!(told, [(1, 0), (3, 0)]);
    assert!(both.window.is_empty() && both.loaded.sign_out().is_none());
    // Whoever signs in next begins anew.
    assert_eq!(both.learn(&[person(1, 11)]), [(1, 11)]);
}
