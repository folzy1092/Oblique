// SPDX-License-Identifier: GPL-3.0-or-later
use crate::{
    avatar, chats,
    model::{Model, fixture},
    profile::{Local, Settings},
};
use eframe::egui::{Context, Pos2, RawInput, Rect, Shape, vec2};
use oblique_telegram::{AccountId, PeerId, Scope};

#[test]
fn list_preferences_reopen_old_settings_preserve_sparse_choices_and_undo() {
    let temp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&temp).unwrap();
    let open = |create| {
        Local::unlock(
            &root.join("ui"),
            zeroize::Zeroizing::new("synthetic list preferences".into()),
            create,
            Settings::default(),
            Context::default(),
        )
        .unwrap()
    };
    let (writer, mut settings) = open(true);
    let old = serde_json::to_value(&settings).unwrap();
    for key in ["name_accent", "disable_number_rounding", "avatar_corners"] {
        assert!(old["theme"].get(key).is_none());
    }
    let original = settings.theme;
    assert_eq!(original.avatar_corners, 28);
    assert!(!original.name_accent && !original.disable_number_rounding);
    settings.theme.name_accent = true;
    settings.theme.shape = 0;
    settings.theme.avatar_corners = 15;
    let manual = settings.theme;
    let file = root.join("list.mawpreset");
    std::fs::write(
        &file,
        br#"{"format":"mawgram-preset-v1","settings":{"disable_number_rounding":true}}"#,
    )
    .unwrap();
    let plan = oblique_migration::preview_preset(&file).unwrap();
    assert!(settings.apply_change(
        None,
        Some(plan.profile()),
        false,
        plan.sparse_overrides(),
        true
    ));
    assert!(settings.theme.name_accent && settings.theme.disable_number_rounding);
    assert_eq!(settings.theme.avatar_corners, 15);
    writer.settings(&settings).unwrap();
    writer.finish();
    let (reader, mut reopened) = open(false);
    assert!(settings.theme == reopened.theme);
    let snapshot = reopened.appearance_profile(None).unwrap();
    assert_eq!(snapshot.integer("avatar_corners"), Some(15));
    assert_eq!(snapshot.bool("name_accent"), Some(true));
    assert_eq!(snapshot.bool("disable_number_rounding"), Some(true));
    let mut restored = Settings::default();
    restored.restore_import(Some(&snapshot));
    assert!(settings.theme == restored.theme);
    assert!(reopened.finish_undo(None));
    assert!(reopened.theme == manual);
    reader.finish();
}

#[test]
fn list_preferences_keep_long_unread_counts_inside_the_badge_and_color_both_titles() {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 1,
    });
    fixture::load(&mut m, 2, 4);
    m.timelines.get_mut(&PeerId(1)).unwrap().passive = true;
    m.dialogs[0].unread = u32::MAX;
    let ctx = Context::default();
    let mut s = Settings {
        quick: false,
        profile: false,
        ..Default::default()
    };
    s.theme.shape = 0;
    let mut pin_request = None;
    for enabled in [false, true, false] {
        s.theme.disable_number_rounding = enabled;
        s.theme.name_accent = enabled;
        s.theme.avatar_corners = if enabled { 0 } else { avatar::MAX_CORNERS };
        let p = s.theme.palette(false);
        let frame = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(910., 640.))),
                ..Default::default()
            },
            |ui| {
                p.apply(ui);
                chats::render(ui, &mut m, &mut s, p, &mut Default::default());
            },
        );
        let mut titles = 0;
        let mut avatars = 0;
        let mut counter = None;
        let label = if enabled { "4294967295" } else { "999+" };
        for shape in &frame.shapes {
            match &shape.shape {
                Shape::Text(t) if t.galley.text() == m.dialogs[0].title => {
                    assert_eq!(t.galley.job.sections[0].format.color, p.chat_name);
                    titles += 1;
                }
                Shape::Text(t) if t.galley.text() == label => {
                    let bounds = t.visual_bounding_rect();
                    assert!(shape.clip_rect.contains_rect(bounds));
                    counter = Some(bounds);
                }
                Shape::Mesh(mesh) if enabled && mesh.vertices.len() == 9 => avatars += 1,
                Shape::Circle(circle) if !enabled && circle.radius > 24. => avatars += 1,
                _ => {}
            }
        }
        assert_eq!(titles, 2);
        assert_eq!(avatars, 2);
        let bounds = counter.unwrap();
        assert!(
            frame
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, Shape::Rect(r)
            if r.fill == p.primary && r.rect.contains_rect(bounds)))
        );
        // The visible primary pane now requests its read-only pinned bar
        // once. Changing list appearance must not create another request or
        // queue any other operation, especially a read receipt.
        let [
            oblique_telegram::Command::ReadPins {
                scope,
                pane: 0,
                request,
                peer: PeerId(1),
                ticket,
            },
        ] = m.commands.as_slice()
        else {
            panic!("expected only the current pane's automatic pin lookup");
        };
        assert_eq!(*scope, m.scope);
        assert!(*request > 0);
        assert_eq!(ticket.strong_count(), 1);
        assert_eq!(*pin_request.get_or_insert(*request), *request);
        frame.drop_without_applying_deltas();
    }
}
