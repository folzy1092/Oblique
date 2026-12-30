// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::{
    message_shot::{TextRasterizer, TextRole},
    model::fixture,
};
use oblique_telegram::{AccountId, Auth, Command, Event};

fn model() -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(2),
        generation: 3,
    });
    fixture::load(&mut m, 3, 10);
    begin(&mut m, PeerId(1), MessageId(6), true);
    m
}

fn frame(ctx: &Context, m: &mut Model) -> egui::FullOutput {
    let input = egui::RawInput {
        focused: true,
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(420., 480.),
        )),
        ..Default::default()
    };
    ctx.run_ui(input, |ui| {
        show(ui.ctx(), m, false, &mut Prefs::default());
    })
}

#[test]
fn shaped_russian_text_wraps_and_missing_glyphs_are_rejected() {
    let ctx = Context::default();
    ctx.run_ui(Default::default(), |ui| {
        let mut raster = raster::Raster::new(ui.ctx());
        let mask = raster
            .rasterize("Встреча в пятницу\nКофе в 10:00", TextRole::Body, 115, 600)
            .unwrap();
        assert!(mask.width <= 115 && mask.height > 45 && mask.coverage.iter().any(|a| *a > 100));
        assert!(raster.rasterize("Текст", TextRole::Body, 300, 1).is_err());
        assert!(
            raster
                .rasterize("x\u{10ffff}", TextRole::Body, 300, 100)
                .is_err()
        );
    })
    .drop_without_applying_deltas();
}

#[test]
fn copy_requires_its_own_check_and_renders_again() {
    let mut m = model();
    let ctx = Context::default();
    assert!(matches!(
        m.commands.pop(),
        Some(Command::CheckShot { request: 1, .. })
    ));
    checked(&mut m, 2, Ok(()));
    assert!(matches!(
        m.shot.as_ref().unwrap().stage,
        Stage::Checking { .. }
    ));
    checked(&mut m, 1, Ok(()));
    frame(&ctx, &mut m).drop_without_applying_deltas();
    let mut shot = m.shot.take().unwrap();
    assert!(matches!(shot.stage, Stage::Preview(_)));
    let previous = shot.previous(&m).unwrap().clone();
    shot.rows.insert(0, previous);
    shot.stage = checking(&mut m, &shot.rows, true);
    m.shot = Some(shot);
    checked(&mut m, 1, Ok(()));
    let copied = |f: &egui::FullOutput| {
        f.platform_output
            .commands
            .iter()
            .any(|c| matches!(c, egui::OutputCommand::CopyImage(_)))
    };
    let f = frame(&ctx, &mut m);
    assert!(!copied(&f));
    f.drop_without_applying_deltas();
    checked(&mut m, 2, Ok(()));
    let f = frame(&ctx, &mut m);
    assert!(copied(&f));
    assert!(m.shot.is_none());
    f.drop_without_applying_deltas();
    let f = frame(&ctx, &mut m);
    assert!(!copied(&f));
    f.drop_without_applying_deltas();
}

#[test]
fn tall_snapshot_exceeding_device_limit_is_never_uploaded() {
    let mut m = model();
    m.shot = None;
    m.timelines.get_mut(&PeerId(1)).unwrap().rows[5].text = "тест\n".repeat(220);
    begin(&mut m, PeerId(1), MessageId(6), true);
    checked(&mut m, 2, Ok(()));
    let input = egui::RawInput {
        focused: true,
        max_texture_side: Some(4096),
        ..Default::default()
    };
    Context::default()
        .run_ui(input, |ui| {
            show(ui.ctx(), &mut m, false, &mut Prefs::default());
        })
        .drop_without_applying_deltas();
    assert!(m.shot.is_none() && m.error);
    assert!(m.notice.as_deref().unwrap().contains("слишком большой"));
}

#[test]
fn change_deletion_lost_focus_and_lock_revoke_the_ticket() {
    for case in 0..7 {
        let mut m = model();
        let Some(Command::CheckShot { ref ticket, .. }) = m.commands.pop() else {
            panic!()
        };
        assert_eq!(ticket.strong_count(), 1);
        let mut row = m.shot.as_ref().unwrap().rows[0].clone();
        match case {
            0 => m.ingest(m.scope, Event::Auth(Auth::Offline)),
            1 => m.ingest(
                m.scope,
                Event::Deleted {
                    peer: Some(row.peer),
                    ids: vec![row.id],
                },
            ),
            2 => {
                row.text.push('!');
                m.ingest(m.scope, Event::Message(row))
            }
            3 => {
                row.text_kind = TextKind::Other;
                m.ingest(m.scope, Event::Message(row))
            }
            4 => checked(&mut m, 1, Err(Failure::Denied)),
            5 => {
                m.scope.generation += 1;
                revoke(&mut m)
            }
            _ => {
                let ctx = Context::default();
                ctx.run_ui(
                    egui::RawInput {
                        focused: false,
                        ..Default::default()
                    },
                    |ui| {
                        show(ui.ctx(), &mut m, false, &mut Prefs::default());
                    },
                )
                .drop_without_applying_deltas();
            }
        }
        assert!(m.shot.is_none(), "{case}");
        assert_eq!(ticket.strong_count(), 0);
        checked(&mut m, 1, Ok(()));
        assert!(m.shot.is_none());
    }
}

#[test]
fn legacy_theme_numbers_choose_a_palette_and_survive_other_changes() {
    let dark = |theme, app| {
        Prefs {
            theme,
            ..Default::default()
        }
        .options(app)
        .theme
            == core::Theme::Dark
    };
    // exd_message_shot.cpp::CollectThemes puts the current theme before
    // window_themes_embedded.cpp::EmbeddedThemes: classic, day, tinted, night.
    assert!(!dark(0, false) && dark(0, true));
    for app in [false, true] {
        assert_eq!(
            [1, 2, 3, 4].map(|n| dark(n, app)),
            [false, false, true, true]
        );
    }
    let choice = Prefs {
        theme: 3,
        background: false,
        hide_date: true,
    };
    let options = choice.options(false);
    assert!(options.transparent && options.hide_timestamps && options.hide_names);
    let bytes = serde_json::to_vec(&choice).unwrap();
    assert!(serde_json::from_slice::<Prefs>(&bytes).unwrap() == choice);
}

#[test]
fn a_saved_choice_changes_the_image_and_a_new_one_requires_another_check() {
    use egui::accesskit::{Action, ActionRequest, NodeId, TreeId};
    let ctx = Context::default();
    ctx.enable_accesskit();
    let run = |m: &mut Model, prefs: &mut Prefs, events| {
        let mut saved = false;
        let output = ctx.run_ui(
            egui::RawInput {
                focused: true,
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(420., 640.),
                )),
                ..Default::default()
            },
            |ui| saved = show(ui.ctx(), m, false, prefs),
        );
        let nodes = output
            .platform_output
            .accesskit_update
            .as_ref()
            .map(|u| u.nodes.clone())
            .unwrap_or_default();
        output.drop_without_applying_deltas();
        (saved, nodes)
    };
    let node = |nodes: &[(NodeId, egui::accesskit::Node)], label: &str| {
        nodes
            .iter()
            .find(|(_, n)| n.label() == Some(label))
            .unwrap_or_else(|| panic!("{label}"))
            .0
    };
    let click = |target| {
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: target,
            data: None,
        })]
    };
    let mut m = model();
    let mut prefs = Prefs::default();
    checked(&mut m, 1, Ok(()));
    run(&mut m, &mut prefs, vec![]);
    let (saved, nodes) = run(&mut m, &mut prefs, vec![]);
    assert!(!saved);

    // The transparent corner proves that the stored choice reached the image.
    let corner = |m: &Model, prefs: Prefs| {
        let shot = m.shot.as_ref().unwrap();
        let mut alpha = 0;
        ctx.run_ui(Default::default(), |ui| {
            let image = shot.image(ui.ctx(), m, prefs.options(true)).unwrap();
            alpha = image.pixels()[0].a();
        })
        .drop_without_applying_deltas();
        alpha
    };
    assert_eq!(corner(&m, prefs), 255);

    let requests = m.commands.len();
    let (saved, _) = run(&mut m, &mut prefs, click(node(&nodes, "Прозрачный фон")));
    assert!(saved && !prefs.background && prefs.theme == 0 && !prefs.hide_date);
    assert!(matches!(
        m.shot.as_ref().unwrap().stage,
        Stage::Checking { copy: false, .. }
    ));
    assert_eq!(m.commands.len(), requests + 1);
    assert_eq!(corner(&m, prefs), 0);

    // The next snapshot starts with the same choice.
    m.shot = None;
    begin(&mut m, PeerId(1), MessageId(6), true);
    checked(&mut m, 3, Ok(()));
    run(&mut m, &mut prefs, vec![]);
    assert!(!run(&mut m, &mut prefs, vec![]).0 && !prefs.background);
}
