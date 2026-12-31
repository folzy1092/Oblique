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
    begin(&mut m, PeerId(1), MessageId(6));
    m
}

fn night() -> Palette {
    crate::theme::Theme::default().palette(true)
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
        show(ui.ctx(), m, false, &mut Prefs::default(), night());
    })
}

#[test]
fn shaped_russian_text_wraps_and_missing_glyphs_are_rejected() {
    let ctx = Context::default();
    ctx.run_ui(Default::default(), |ui| {
        let mut raster = raster::Raster::new(ui.ctx(), []);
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
fn text_in_fonts_found_for_the_chat_reaches_the_image_with_its_colors() {
    let mut m = model();
    m.shot = None;
    let row = &mut m.timelines.get_mut(&PeerId(1)).unwrap().rows[5];
    (row.text, row.outgoing) = ("Спасибо ❤️ 500 ₽".into(), false);
    begin(&mut m, PeerId(1), MessageId(6));
    let ctx = Context::default();
    raster::tests::provide(&ctx, &[("ruble", "₽", false), ("heart", "❤", true)]);
    let look = Look::new(night());
    let shot = m.shot.as_ref().unwrap();
    let image = shot.image(&ctx, &m, Prefs::default(), look).unwrap();
    let [r, g, b, a] = raster::tests::TINT;
    let bubble = night().incoming.fill;
    let heart = bubble.blend(Color32::from_rgba_unmultiplied(r, g, b, a));
    let near = |p: &&Color32| (0..4).all(|i| p[i].abs_diff(heart[i]) <= 2);
    assert!(image.pixels().iter().filter(near).count() > 100);
}

#[test]
fn tall_snapshot_exceeding_device_limit_is_never_uploaded() {
    let mut m = model();
    m.shot = None;
    m.timelines.get_mut(&PeerId(1)).unwrap().rows[5].text = "тест\n".repeat(220);
    begin(&mut m, PeerId(1), MessageId(6));
    checked(&mut m, 2, Ok(()));
    let input = egui::RawInput {
        focused: true,
        max_texture_side: Some(4096),
        ..Default::default()
    };
    Context::default()
        .run_ui(input, |ui| {
            show(ui.ctx(), &mut m, false, &mut Prefs::default(), night());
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
                        show(ui.ctx(), &mut m, false, &mut Prefs::default(), night());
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
    use crate::message_shot::Theme::{Dark, Light};
    let current = Look::new(night()).palette;
    let fixed = [Light, Dark].map(core::Palette::of);
    assert!(!fixed.contains(&current));
    let chosen = |theme| {
        Prefs {
            theme,
            ..Default::default()
        }
        .options(current)
        .palette
    };
    // exd_message_shot.cpp::CollectThemes puts the current theme before
    // window_themes_embedded.cpp::EmbeddedThemes: classic, day, tinted, night.
    assert_eq!(
        [0, 1, 2, 3, 4].map(chosen),
        [current, fixed[0], fixed[0], fixed[1], fixed[1]]
    );
    let choice = Prefs {
        theme: 3,
        background: false,
        hide_date: true,
    };
    let options = choice.options(current);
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
            |ui| saved = show(ui.ctx(), m, false, prefs, night()),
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
            let image = shot.image(ui.ctx(), m, prefs, Look::new(night())).unwrap();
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
    begin(&mut m, PeerId(1), MessageId(6));
    checked(&mut m, 3, Ok(()));
    run(&mut m, &mut prefs, vec![]);
    assert!(!run(&mut m, &mut prefs, vec![]).0 && !prefs.background);
}

#[test]
fn stored_themes_have_distinct_labels_and_an_unknown_one_becomes_the_default() {
    let read = |theme: u8| {
        let text = format!(r#"{{"theme":{theme},"background":false}}"#);
        serde_json::from_str::<Prefs>(&text).unwrap()
    };
    let labels: std::collections::BTreeSet<_> = (0..=4).map(|n| read(n).theme_label()).collect();
    assert_eq!(labels.len(), 5);
    assert_eq!([0, 4, 5, 255].map(|n| read(n).theme), [0, 4, 0, 0]);
    assert!(!read(9).background);
}

#[test]
fn the_current_look_reaches_the_image_and_stays_until_the_shot_closes() {
    use crate::theme::{Mode, Theme};
    let ctx = Context::default();
    let mut m = model();
    m.shot = None;
    let rows = &mut m.timelines.get_mut(&PeerId(1)).unwrap().rows;
    rows[5].edited = true;
    begin(&mut m, PeerId(1), MessageId(6));
    checked(&mut m, 2, Ok(()));
    let render = |m: &Model, prefs: Prefs, look: Look| {
        let mut result = None;
        ctx.run_ui(Default::default(), |ui| {
            let shot = m.shot.as_ref().unwrap();
            result = Some(shot.image(ui.ctx(), m, prefs, look).unwrap());
        })
        .drop_without_applying_deltas();
        result.unwrap()
    };
    let prefs = Prefs::default();
    let mut seen = Vec::new();
    for mode in Mode::ALL {
        for dark in [false, true] {
            let theme = Theme {
                mode,
                accent: [200, 40, 90],
                opacity: 20,
                panel_opacity: 15,
                ..Default::default()
            };
            let p = theme.palette(dark);
            let look = Look::new(p);
            let core::Palette {
                background,
                incoming,
                outgoing,
                day,
            } = look.palette;
            // A transparent snapshot must not depend on what is behind it.
            for color in [background, incoming.fill, outgoing.fill, day.fill] {
                assert_eq!(color[3], 255, "{mode:?} {dark}");
            }
            let image = render(&m, prefs, look);
            assert_eq!(image.pixels()[0], p.surface);
            let fill = if m.shot.as_ref().unwrap().rows[0].outgoing {
                p.outgoing.fill
            } else {
                p.incoming.fill
            };
            assert!(image.pixels().contains(&p.surface.blend(fill)));
            seen.push(image);
        }
    }
    seen.dedup();
    assert!(seen.len() > 2);

    let look = Look::new(night());
    let usual = render(&m, prefs, look);
    for changed in [
        Look {
            seconds: true,
            ..look
        },
        Look {
            pencil: false,
            ..look
        },
    ] {
        let image = render(&m, prefs, changed);
        assert!(image != usual);
        // The time and the edit mark are hidden together.
        let hidden = Prefs {
            hide_date: true,
            ..prefs
        };
        assert!(render(&m, hidden, changed) == render(&m, hidden, look));
    }

    // Day and night can switch while the preview is open. Its copy stays.
    let mut day = Prefs::default();
    for dark in [true, false] {
        let p = Theme::default().palette(dark);
        ctx.run_ui(
            egui::RawInput {
                focused: true,
                ..Default::default()
            },
            |ui| {
                show(ui.ctx(), &mut m, false, &mut day, p);
            },
        )
        .drop_without_applying_deltas();
        let kept = m.shot.as_ref().unwrap().look.unwrap();
        assert_eq!(kept.palette, Look::new(night()).palette);
    }
}
