// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use tg::{Event as Telegram, PeerId, profile::Presence};

const HERE: PeerId = PeerId(1);

fn stand(temp: &tempfile::TempDir) -> Lab {
    let mut lab = Lab::new(crate::lab_dir(temp).unwrap().join("profile"), true);
    lab.app.model.notice = None;
    lab.draw(vec![]);
    lab.draw(vec![]);
    lab
}

fn has(out: &egui::FullOutput, label: &str) -> bool {
    out.shapes
        .iter()
        .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == label))
}

#[test]
fn the_stand_answers_for_people_groups_channels_and_a_refusal() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp);
    for (id, expected) in [
        (1, ["@stand_studio", "в сети"]),
        (2, ["+70000000002", "был(а) 5 минут назад"]),
        (6, ["Описание", "1204 пользователя в месяц"]),
        (-3, ["Участники", "24 участника"]),
        (-1_000_000_000_007, ["Подписчики", "1204 подписчика"]),
        (10, ["Повторить", "поддержка"]),
    ] {
        lab.app.model.open(PeerId(id));
        lab.draw(vec![]);
        lab.draw(vec![]);
        let out = lab.draw(vec![]);
        for label in expected {
            assert!(has(&out, label), "{label} in chat {id}");
        }
    }
    assert!(lab.app.client.is_none() && lab.app.model.commands.is_empty());
}

#[test]
fn switching_and_locking_leave_nothing_for_the_next_account() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = stand(&temp);
    let old = lab.app.model.scope;
    assert!(
        lab.app
            .model
            .profile
            .details(HERE)
            .unwrap()
            .data()
            .is_some()
    );
    lab.app.model.request_profile(HERE);
    let Some(Command::Profile {
        request, ticket, ..
    }) = lab.app.model.commands.first()
    else {
        panic!("expected a request")
    };
    let (request, ticket) = (*request, ticket.clone());
    lab.app.reset_slot(2);
    assert!(ticket.upgrade().is_none());
    assert!(lab.app.model.profile.details(HERE).is_none());
    assert!(lab.app.model.profile.presence(HERE).is_none());
    // The previous account's answers may still be on the way.
    for event in [
        Telegram::Profile {
            request,
            peer: HERE,
            result: crate::model::profile::stand::answer(HERE),
        },
        Telegram::Presence(vec![(HERE, Presence::Recently)]),
    ] {
        lab.app.model.ingest(old, event);
    }
    assert!(lab.app.model.profile.details(HERE).is_none());
    assert!(lab.app.model.profile.presence(HERE).is_none());

    let mut lab = stand(&tempfile::tempdir().unwrap());
    lab.app.model.request_profile(HERE);
    let Some(Command::Profile { ticket, .. }) = lab.app.model.commands.first() else {
        panic!("expected a request")
    };
    let ticket = ticket.clone();
    // Hidden from the first moment, even if saving takes a while.
    lab.app.lock(&lab.ctx);
    assert!(ticket.upgrade().is_none());
    assert!(lab.app.model.profile.details(HERE).is_none());
    lab.app.lock_saved(&lab.ctx);
    assert!(lab.app.model.profile.presence(HERE).is_none());
}
