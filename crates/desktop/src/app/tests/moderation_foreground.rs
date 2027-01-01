// SPDX-License-Identifier: GPL-3.0-or-later
//! Native UI/visibility contract, entirely synthetic and never connected.
use super::*;

#[test]
fn actual_two_panes_never_publish_behind_member_modal_or_its_closing_frame() {
    let dir = tempfile::tempdir().unwrap();
    let mut lab = slot_lab(
        &crate::lab_dir(&dir).unwrap().join("moderation-frame"),
        true,
    );
    let scope = lab.app.model.scope;
    let mut client = Telegram::with_profile(
        scope,
        lab.app.local.as_ref().unwrap().store.clone(),
        tg::Credentials::new(1, "0".repeat(32)).unwrap(),
        Network::default(),
        Arc::new(|| {}),
    )
    .unwrap();
    let start = Instant::now();
    loop {
        if matches!(client.poll().unwrap(), Some(tg::Event::Auth(Auth::Offline))) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::yield_now();
    }
    lab.app.client = Some(client);
    crate::model::fixture::load(&mut lab.app.model, 3, 5);
    lab.app.model.offline_fixture = false;
    lab.app
        .model
        .ingest(scope, tg::Event::Owner(tg::PeerId(99)));
    lab.app.go(Page::Chats);
    let primary = lab.app.model.primary.unwrap();
    let peer = tg::PeerId(-42);
    let mut dialogs = std::mem::take(&mut lab.app.model.dialogs);
    dialogs[1].peer = peer;
    dialogs[1].group = Some(
        tg::GroupInfo::Active(tg::GroupDetails {
            kind: tg::GroupKind::Group,
            members: Some(2),
            role: Some(tg::GroupRole::Owner),
            protected: false,
            admin: Box::new([]),
            personal: None,
            defaults: None,
            community: false,
        })
        .into(),
    );
    lab.app.model.indices.clear();
    lab.app.model.filtered.clear();
    lab.app.model.ingest(
        scope,
        tg::Event::Dialogs {
            archived: false,
            dialogs,
            more: false,
        },
    );
    lab.viewport = vec2(1650., 960.);
    lab.app.model.split_pick = true;
    lab.app.model.open(peer);
    crate::model::fixture::populate(&mut lab.app.model, peer, 5);
    for p in [primary, peer] {
        lab.app.model.timelines.get_mut(&p).unwrap().passive = true;
    }
    lab.app.model.commands.clear();
    lab.app.model.notice = None;
    lab.draw(vec![]);
    assert_eq!(
        lab.app.client.as_ref().unwrap().shown(),
        [Some(primary), Some(peer)]
    );
    let read_through = |m: &Model| [primary, peer].map(|p| m.dialog(p).unwrap().read_inbox_max_id);
    let before = read_through(&lab.app.model);
    lab.app.model.details = Some((peer, egui::Id::unique("synthetic details")));
    assert!(
        chats::moderation::available(&lab.app.model, peer, lab.app.settings.theme.streamer),
        "fixture available: offline={} away={} sync={} copy={} waits={} primary={:?} secondary={:?}",
        lab.app.model.offline_fixture,
        lab.app.model.away,
        lab.app.model.sync_delayed,
        chats::may_copy(&lab.app.model, peer),
        lab.app.model.waits(peer).is_some(),
        lab.app.model.primary,
        lab.app.model.secondary
    );
    let mut visible = false;
    let mut labels = Vec::new();
    for _ in 0..4 {
        let out = lab.draw(vec![]);
        labels = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        if labels.iter().any(|label| label == "Участники") {
            visible = true;
            break;
        }
    }
    assert!(
        visible,
        "details present={} labels={labels:?}",
        lab.app.model.details.is_some()
    );
    lab.click("Участники");
    for _ in 0..4 {
        lab.draw(vec![]);
        let c = lab.app.client.as_ref().unwrap();
        assert_eq!(c.shown(), [None; 2]);
        assert!(c.shown_reaction().is_none());
        let target = c.shown_moderation().expect("scoped foreground roster");
        assert_eq!(target.scope, scope);
        assert_eq!(target.peer, peer);
        assert!(target.secondary);
        assert_eq!(read_through(&lab.app.model), before);
        for p in [primary, peer] {
            assert!(lab.app.model.timelines[&p].passive);
            assert!(lab.app.model.typing.remaining(p, Instant::now()).is_none());
        }
    }
    // Even an already-active underlying timeline cannot create automatic
    // receipts while the modal owns the window. Pictures are also absent.
    lab.app.model.timelines.get_mut(&primary).unwrap().passive = false;
    for _ in 0..2 {
        lab.draw(vec![]);
        assert_eq!(read_through(&lab.app.model), before);
        assert!(lab.app.on_screen(&lab.ctx).1.is_empty());
    }
    lab.draw_input(RawInput {
        focused: false,
        ..Default::default()
    });
    let c = lab.app.client.as_ref().unwrap();
    assert!(c.shown_moderation().is_none());
    assert!(c.shown_reaction().is_none());
    assert_eq!(c.shown(), [None; 2]);
    assert!(lab.app.model.moderation.is_none());
    lab.app.client.take().unwrap().shutdown().unwrap();
    lab.app.local.take().unwrap().finish();
}
