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
    ctx.run_ui(input, |ui| show(ui.ctx(), m, false))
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
        .run_ui(input, |ui| show(ui.ctx(), &mut m, false))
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
                    |ui| show(ui.ctx(), &mut m, false),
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
