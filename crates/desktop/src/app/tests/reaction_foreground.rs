// SPDX-License-Identifier: GPL-3.0-or-later
//! Full App::logic/ui and real Telegram visibility handle; never connects.
//! The complementary scripted actor test executes actual inspection and send.
use super::*;

fn position(lab: &mut Lab, label: &str) -> Pos2 {
    for _ in 0..8 {
        if let Some(pos) = lab.draw(vec![]).shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == label => {
                let p = crate::text_layout_bounds(t).center();
                s.clip_rect.contains(p).then_some(p)
            }
            _ => None,
        }) {
            return pos;
        }
    }
    panic!("missing visible label: {label}");
}

fn click(lab: &mut Lab, p: Pos2, button: PointerButton) {
    let edge = |pressed| Event::PointerButton {
        pos: p,
        pressed,
        button,
        modifiers: Default::default(),
    };
    lab.draw(vec![Event::PointerMoved(p), edge(true)]);
    lab.draw(vec![edge(false)]);
}

#[test]
fn reaction_modal_keeps_only_its_foreground_row_across_actual_app_frames() {
    let dir = tempfile::tempdir().unwrap();
    let mut lab = slot_lab(&crate::lab_dir(&dir).unwrap().join("reaction-frame"), true);
    // Offline synthetic worker only: drain its initial Offline before
    // installing the generated fixture UI. No Connect or live credentials.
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
    lab.app.startup.lab = true;
    crate::model::fixture::load(&mut lab.app.model, 3, 5);
    lab.app
        .model
        .ingest(scope, tg::Event::Owner(tg::PeerId(99)));
    lab.app.go(Page::Chats);
    lab.app.model.notice = None;
    let primary = lab.app.model.primary.unwrap();
    let peer = tg::PeerId(2);
    lab.viewport = vec2(1650., 960.);
    lab.app.model.split_pick = true;
    lab.app.model.open(peer);
    crate::model::fixture::populate(&mut lab.app.model, peer, 5);
    lab.app.model.timelines.get_mut(&primary).unwrap().passive = true;
    let timeline = lab.app.model.timelines.get_mut(&peer).unwrap();
    timeline.passive = true;
    let row = timeline.rows.back_mut().unwrap();
    row.text = "Foreground reaction fixture".into();
    let id = row.id;
    lab.app.model.commands.clear();
    let p = position(&mut lab, "Foreground reaction fixture");
    assert_eq!(
        lab.app.client.as_ref().unwrap().shown(),
        [Some(primary), Some(peer)]
    );
    let read_through = |m: &Model| [primary, peer].map(|p| m.dialog(p).unwrap().read_inbox_max_id);
    let before = read_through(&lab.app.model);
    click(&mut lab, p, PointerButton::Secondary);
    let menu = position(&mut lab, "Реакция…");
    click(&mut lab, menu, PointerButton::Primary);
    for _ in 0..4 {
        lab.draw(vec![]);
        let c = lab.app.client.as_ref().unwrap();
        assert_eq!(c.shown(), [None; 2]);
        assert_eq!(c.shown_reaction(), Some((scope, peer, id)));
        assert!(
            lab.app
                .model
                .typing
                .remaining(peer, Instant::now())
                .is_none()
        );
        assert_eq!(read_through(&lab.app.model), before);
        for p in [primary, peer] {
            assert!(lab.app.model.timelines[&p].passive);
        }
    }
    lab.draw_input(RawInput {
        focused: false,
        ..Default::default()
    });
    assert!(lab.app.client.as_ref().unwrap().shown_reaction().is_none());
    assert!(!lab.app.model.reaction_picker.is_open());
    lab.app.client.take().unwrap().shutdown().unwrap();
    lab.app.local.take().unwrap().finish();
}
