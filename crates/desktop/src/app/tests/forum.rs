// SPDX-License-Identifier: GPL-3.0-or-later
//! Native forum regressions recovered from #39/#59; no real Telegram account.
#![cfg(feature = "lab")]
use super::*;

fn visible(out: &egui::FullOutput, label: &str) -> bool {
    out.shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t)
            if t.galley.text() == label && s.clip_rect.contains(crate::text_layout_bounds(t).center())))
}
// Unlike the generic fixture helper, a modal control may have a
// galley outside its actual clip rectangle. Scroll before clicking it.
fn reveal(lab: &mut Lab, label: &str, down: bool) {
    for _ in 0..12 {
        let out = lab.draw(vec![]);
        if visible(&out, label) {
            return;
        }
        lab.draw(vec![
            Event::PointerMoved(Pos2::new(lab.viewport.x / 2., lab.viewport.y / 2.)),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0., if down { -200. } else { 200. }),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: Default::default(),
            },
        ]);
    }
    panic!("clipped or absent modal label: {label}");
}
fn click_visible(lab: &mut Lab, label: &str, down: bool) {
    reveal(lab, label, down);
    let out = lab.draw(vec![]);
    let pos = out
        .shapes
        .iter()
        .find_map(|s| {
            let Shape::Text(t) = &s.shape else {
                return None;
            };
            let pos = crate::text_layout_bounds(t).center();
            (t.galley.text() == label && s.clip_rect.contains(pos)).then_some(pos)
        })
        .expect("visible modal control");
    let button = |pressed| Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Default::default(),
    };
    lab.draw(vec![Event::PointerMoved(pos), button(true)]);
    lab.draw(vec![button(false)]);
    lab.draw(vec![]);
}

#[test]
fn deferred_account_change_revokes_topic_lease_before_the_save_barrier() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&temp).unwrap().join("forum-defer"), false);
    for action in [AfterSave::Switch(2), AfterSave::Add(3)] {
        let lease = chats::forum_topics::lab::pending_for_test(&mut lab.app.model);
        lab.app.save_error = true; // Leave the old model in place to observe revocation.
        lab.app.defer(action);
        assert!(lease.upgrade().is_none());
    }
}

#[test]
fn forum_lab_runs_through_the_real_details_modal_without_a_connection() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&temp).unwrap().join("forum-ui"), false);
    lab.app.model.offline_fixture = true;
    lab.app.model.auth = Auth::Authorized;
    lab.app.page = Page::Chats;
    lab.viewport = vec2(540., 800.);
    lab.click("Тестовый форум");
    click_visible(&mut lab, "Показать темы форума", true);
    click_visible(&mut lab, "Следующая страница", true);
    click_visible(&mut lab, "Архив тем · Закрыта", true);
    let out = lab.draw(vec![]);
    assert!(
        out.shapes
            .iter()
            .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text()=="Выбранная тема"))
    );
    assert!(lab.app.client.is_none() && lab.app.model.commands.is_empty());
}

#[test]
fn forum_history_lab_opens_only_the_selected_topic_in_native_modal() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(
        crate::lab_dir(&temp).unwrap().join("forum-history-ui"),
        false,
    );
    lab.app.model.offline_fixture = true;
    lab.app.model.auth = Auth::Authorized;
    lab.app.page = Page::Chats;
    lab.viewport = vec2(740., 800.);
    lab.click("Тестовый форум");
    let text = "Синтетическое сообщение выбранной темы";
    let archived = "Синтетическое сообщение архивной темы";
    let expect_revealed = |lab: &mut Lab, label: &str| {
        for _ in 0..8 {
            if visible(&lab.draw(vec![]), label) {
                return;
            }
        }
        panic!("initial accepted history page was not automatically revealed: {label}");
    };
    click_visible(&mut lab, "Показать темы форума", true);
    click_visible(&mut lab, "Вопросы", true);
    let before = lab.draw(vec![]);
    assert!(!visible(&before, text));
    assert!(lab.app.model.forum_history.fixture_rows().is_empty());
    click_visible(&mut lab, "Открыть историю темы", true);
    assert_eq!(lab.app.model.forum_history.fixture_rows().len(), 1);
    assert_eq!(lab.app.model.forum_history.fixture_rows()[0].text, text);
    // Verify actual paint within the scroll viewport, not just row state.
    expect_revealed(&mut lab, text);
    let after = lab.draw(vec![]);
    assert!(visible(&after, text));
    assert!(!visible(&after, archived));
    // At the original height the header and the body can both fit. Use a
    // genuinely constrained viewport for the no-repeat check and send a
    // real wheel event even if the header is already visible.
    lab.viewport = vec2(740., 480.);
    lab.draw(vec![]);
    // First establish the body is visible in this same smaller viewport.
    // The initial automatic reveal was already proven without wheel input.
    reveal(&mut lab, text, true);
    assert!(visible(&lab.draw(vec![]), text));
    let mut scrolled_away = false;
    for _ in 0..12 {
        lab.draw(vec![
            Event::PointerMoved(Pos2::new(lab.viewport.x / 2., lab.viewport.y / 2.)),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0., 200.),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: Default::default(),
            },
        ]);
        let top = lab.draw(vec![]);
        if visible(&top, "По последним данным Telegram") && !visible(&top, text) {
            scrolled_away = true;
            break;
        }
    }
    assert!(
        scrolled_away,
        "manual scroll must actually leave history out of view"
    );
    for _ in 0..4 {
        let top = lab.draw(vec![]);
        assert!(visible(&top, "По последним данным Telegram"));
        assert!(!visible(&top, text));
    }
    lab.viewport = vec2(740., 800.);
    click_visible(&mut lab, "Закрыть историю", true);
    assert!(lab.app.model.forum_history.fixture_rows().is_empty());
    assert!(!visible(&lab.draw(vec![]), text));
    click_visible(&mut lab, "Следующая страница", false);
    click_visible(&mut lab, "Архив тем · Закрыта", true);
    assert!(lab.app.model.forum_history.fixture_rows().is_empty());
    click_visible(&mut lab, "Открыть историю темы", true);
    assert_eq!(lab.app.model.forum_history.fixture_rows().len(), 1);
    assert_eq!(lab.app.model.forum_history.fixture_rows()[0].text, archived);
    expect_revealed(&mut lab, archived);
    let reopened = lab.draw(vec![]);
    assert!(visible(&reopened, archived));
    assert!(!visible(&reopened, text));
    click_visible(&mut lab, "Закрыть историю", false);
    assert!(lab.app.model.forum_history.fixture_rows().is_empty());
    assert!(lab.app.client.is_none() && lab.app.model.commands.is_empty());
}

#[test]
fn actual_streamer_policy_revokes_forum_history_before_ingress_and_paint() {
    use crate::streamer::{SWITCHES, Streamer};
    let temp = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&temp).unwrap().join("forum-streamer"), false);
    lab.ctx.enable_accesskit();
    lab.app.page = Page::Chats;
    lab.viewport = vec2(740., 800.);
    let bit = |key| SWITCHES.iter().find(|(k, _, _)| *k == key).unwrap().1;
    let mode = bit("streamer_mode");
    let everywhere = bit("streamer_everywhere");
    let name = bit("streamer_groups_name");
    let text = bit("streamer_groups_text");
    let avatar = bit("streamer_groups_avatar");
    let secrets = ["Вопросы", "Синтетическое сообщение выбранной темы"];
    // Establish the actually interactive modal before injecting the pending
    // reply. egui's first modal sizing pass is intentionally disabled; an
    // artificial lease opened before that pass correctly gets revoked.
    lab.app.model.offline_fixture = true;
    lab.app.model.auth = Auth::Authorized;
    lab.click("Тестовый форум");
    lab.draw(vec![]);
    lab.draw(vec![]);
    for (bits, hidden) in [
        (0, false),
        (mode | name | text, false),
        (mode | everywhere | avatar, false),
        (mode | everywhere | name, true),
        (mode | everywhere | text, true),
        (mode | bit("streamer_full"), true),
    ] {
        lab.app.settings.theme.streamer = Streamer::from(0);
        let pending = chats::forum_topics::lab::history_for_test(&mut lab.app.model);
        let key = pending.key;
        let page =
            chats::forum_topics::lab::reply_history(&lab.app.model, key, &pending.ticket).unwrap();
        let result =
            chats::forum_topics::lab::reply_history(&lab.app.model, key, &pending.ticket).unwrap();
        let scope = lab.app.model.scope;
        lab.app.settings.theme.streamer = Streamer::from(bits);
        // Apply the actual production pre-ingress gate with normal focused input.
        lab.ctx
            .run_ui(
                RawInput {
                    focused: true,
                    ..Default::default()
                },
                |_| lab.app.poll(&lab.ctx),
            )
            .drop_without_applying_deltas();
        assert_eq!(pending.ticket.upgrade().is_none(), hidden);
        lab.app.model.ingest(
            scope,
            tg::Event::ForumHistory {
                key,
                result: Ok(page),
            },
        );
        assert_eq!(
            lab.app.model.forum_history.fixture_rows().is_empty(),
            hidden
        );
        let mut out = lab.draw(vec![]);
        if !hidden {
            // A page already loaded while allowed must disappear upon a
            // subsequent effective hide as well, not merely pending RPCs.
            assert_eq!(lab.app.model.forum_history.fixture_rows().len(), 1);
            lab.app.settings.theme.streamer = Streamer::from(mode | everywhere | text);
            out = lab.draw(vec![]);
            assert!(lab.app.model.forum_history.fixture_rows().is_empty());
        }
        for secret in secrets {
            assert!(
                !out.shapes.iter().any(
                    |s| matches!(&s.shape, Shape::Text(t) if t.galley.text().contains(secret))
                )
            );
            let tree = out
                .platform_output
                .accesskit_update
                .as_ref()
                .expect("accessibility tree");
            assert!(
                !tree
                    .nodes
                    .iter()
                    .any(|(_, node)| node.label().is_some_and(|s| s.contains(secret)))
            );
        }
        lab.app.settings.theme.streamer = Streamer::from(0);
        lab.app.model.ingest(
            scope,
            tg::Event::ForumHistory {
                key,
                result: Ok(result),
            },
        );
        assert!(lab.app.model.forum_history.fixture_rows().is_empty());
        lab.draw(vec![]);
        assert!(lab.app.model.forum_history.fixture_rows().is_empty());
        assert!(lab.app.client.is_none() && lab.app.model.commands.is_empty());
        chats::forum_topics::close(&mut lab.app.model);
    }
}

#[test]
fn photo_open_revokes_docked_forum_before_ingress_and_command_drain() {
    use oblique_telegram::{Extra, Message, MessageId, Picture, PictureFile};

    let temp = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&temp).unwrap().join("forum-photo"), false);
    lab.app.model.offline_fixture = true;
    lab.app.model.auth = Auth::Authorized;
    lab.app.page = Page::Chats;
    lab.app.settings.profile = true;
    lab.app.settings.photos_by_hand = true;
    lab.viewport = vec2(1600., 950.);
    chats::forum_topics::lab::open(&mut lab.app.model, egui::Id::unique("forum-photo"));
    lab.app.model.details = None;
    let peer = lab.app.model.primary.unwrap();
    let id = MessageId(208);
    let file = PictureFile::lab(b'x', 640, 480, 1);
    let picture = Picture::lab_with_files(9001, (640, 480), &[], false, &[file]);
    let photo = picture.id();
    let scope = lab.app.model.scope;
    lab.app.model.ingest(
        scope,
        tg::Event::Message(Message {
            document: None,
            peer,
            id,
            text: "Synthetic forum photo".into(),
            date: 1_800_000_045,
            outgoing: false,
            text_kind: tg::TextKind::Other,
            edited: false,
            byline: Default::default(),
            extra: Extra {
                kind: tg::Kind::Photo,
                picture: Some(picture),
                ..Default::default()
            },
        }),
    );
    lab.app.model.commands.clear();
    // Use the current real renderer, as the photo-viewer Lab does. A
    // successful answer alone does not prove a decoded texture is drawn.
    let started = Instant::now();
    let at = loop {
        let out = lab.draw(vec![]);
        if let Some(pos) = out.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == "Загрузить" => {
                let pos = crate::text_layout_bounds(t).center();
                s.clip_rect.contains(pos).then_some(pos)
            }
            _ => None,
        }) {
            break pos;
        }
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "photo button absent"
        );
        thread::sleep(Duration::from_millis(5));
    };
    lab.click("Загрузить");
    lab.app.model.loads.ahead = Duration::from_secs(2);
    let started = Instant::now();
    loop {
        let out = lab.draw(vec![]);
        let texture_present = lab
            .ctx
            .tessellate(out.shapes, out.pixels_per_point)
            .iter()
            .any(|p| {
                let egui::epaint::Primitive::Mesh(mesh) = &p.primitive else {
                    return false;
                };
                mesh.texture_id != egui::TextureId::default()
                    && p.clip_rect.contains(at)
                    && Rect::from_points(&mesh.vertices.iter().map(|v| v.pos).collect::<Vec<_>>())
                        .contains(at)
            });
        if texture_present && lab.app.model.loads.answered() > 0 {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "photo not ready"
        );
        thread::sleep(Duration::from_millis(5));
    }
    assert!(!lab.app.photo_viewer.is_open());

    // A real dock, not a blocking information modal. The pending RPC is
    // synthetic, but passes through the actual App and model admission gates.
    let pending = chats::forum_topics::lab::dock_history_for_test(&mut lab.app.model);
    let key = pending.key;
    let mut late = Some(
        chats::forum_topics::lab::reply_history(&lab.app.model, key, &pending.ticket).unwrap(),
    );
    lab.draw(vec![]);
    assert_eq!(pending.ticket.strong_count(), 1);
    assert!(lab.app.model.forum_history.fixture_rows().is_empty());

    let mut frame = eframe::Frame::_new_kittest();
    let ctx = lab.ctx.clone();
    let mut checked_opening_pass = false;
    let output = ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, lab.viewport)),
            ..Default::default()
        },
        |ui| {
            lab.app.logic(ui.ctx(), &mut frame);
            if ui.ctx().current_pass_index() == 0 {
                // Both the queued command and a later reply must lose the
                // same lease when the photo is opened. Use the existing
                // one-frame intent entry point of the actual photo renderer.
                let model = &mut lab.app.model;
                model.commands.push(Command::ForumHistory {
                    key,
                    ticket: pending.ticket.clone(),
                });
                crate::photo_viewer_integration::offer(
                    ui.ctx(),
                    crate::photo_viewer_integration::Intent {
                        scope,
                        panes: [model.primary, model.secondary],
                        history_epoch: model.timelines[&peer].history_epoch,
                        peer,
                        message: id,
                        photo,
                        opener: egui::Id::unique("forum-photo-opener"),
                    },
                );
            }
            lab.app.ui(ui, &mut frame);
            if ui.ctx().current_pass_index() == 0 {
                assert!(
                    lab.app.photo_viewer.is_open(),
                    "photo did not open on this pass"
                );
                assert_eq!(
                    pending.ticket.strong_count(),
                    0,
                    "opening pass must revoke before the next poll"
                );
                assert!(lab.app.model.forum_history.fixture_rows().is_empty());
                assert!(lab.app.model.commands.iter().all(|command| !matches!(
                    command,
                    Command::ForumTopics { .. } | Command::ForumHistory { .. }
                )));
                lab.app.model.ingest(
                    scope,
                    tg::Event::ForumHistory {
                        key,
                        result: Ok(late.take().unwrap()),
                    },
                );
                assert!(lab.app.model.forum_history.fixture_rows().is_empty());
                checked_opening_pass = true;
            }
        },
    );
    drop(output);
    assert!(checked_opening_pass);

    let out = lab.draw(vec![]);
    assert!(lab.app.photo_viewer.is_open());
    assert!(lab.app.model.forum_history.fixture_rows().is_empty());
    assert!(!out.shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t)
        if t.galley.text().contains("Синтетическое сообщение выбранной темы"))));
    // Even a reconstructed dock lease cannot survive a pre-ingress poll
    // while the actual photo session is still open.
    let covered = chats::forum_topics::lab::dock_history_for_test(&mut lab.app.model);
    let covered_page =
        chats::forum_topics::lab::reply_history(&lab.app.model, covered.key, &covered.ticket)
            .unwrap();
    assert_eq!(covered.ticket.strong_count(), 1);
    ctx.run_ui(RawInput::default(), |_| lab.app.poll(&ctx))
        .drop_without_applying_deltas();
    assert_eq!(covered.ticket.strong_count(), 0);
    lab.app.model.ingest(
        scope,
        tg::Event::ForumHistory {
            key: covered.key,
            result: Ok(covered_page),
        },
    );
    assert!(lab.app.model.forum_history.fixture_rows().is_empty());
    assert!(lab.app.client.is_none());
}
