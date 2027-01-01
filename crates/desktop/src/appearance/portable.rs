// SPDX-License-Identifier: GPL-3.0-or-later
//! Map only portable, typed controls. Never serialize Settings, even briefly.
//! It also holds the account roster, local checkpoints and proxy address.
use crate::{profile::Settings, theme::DoubleClick};
use oblique_migration::{Display, Error, Profile, Scheme};

fn gesture(action: DoubleClick) -> i32 {
    match action {
        DoubleClick::Reply => 0,
        DoubleClick::Reaction => 1,
        DoubleClick::Edit => 2,
        DoubleClick::Copy => 3,
        DoubleClick::Forward => 4,
        DoubleClick::Disabled => 5,
    }
}

impl Settings {
    pub fn appearance_profile(&self, prior: Option<&Profile>) -> Result<Profile, Error> {
        let legacy = prior.is_some_and(|profile| !profile.uses_native_defaults());
        let mut out = prior
            .map(|profile| profile.preferences().clone())
            .unwrap_or_default();
        let t = self.theme;
        let wp = self.wallpaper;
        for (key, bit, _) in crate::streamer::SWITCHES {
            out.set_switch(key, t.streamer.switch(bit))?;
        }
        let (glass, md3, base) = t.style_flags();
        for (key, enabled) in [
            ("maw_glass", glass),
            ("md3", md3),
            ("maw_base_md3", base),
            ("maw_glass_border", t.glass_border),
            ("maw_glass_unified_bg", t.unified_background),
            ("maw_anim_enabled", t.animations),
            ("maw_anim_hover", t.motion),
            ("maw_avatar_rotate", t.spin),
            ("maw_hide_chatlist_avatars", t.hide_avatars),
            ("hide_all_chats", t.hide_all_chats),
            ("name_accent", t.name_accent),
            ("disable_number_rounding", t.disable_number_rounding),
            ("time_with_seconds", t.seconds),
            ("chars_counter", t.chars_counter),
            ("edited_icon", t.edited_icon),
            ("remove_message_tail", t.remove_message_tail),
            ("maw_quick_bar_show_names", t.quick_names),
            ("maw_rail_compact", t.compact_rail),
            ("md3_rounded_selection", t.rounded_selection),
            ("md3_expressive", t.md3_spring),
            ("maw_quick_bar_enabled", self.quick),
            ("exd_paste_guard", self.paste_guard),
            ("exd_shot_background", t.shot.background),
            ("exd_shot_hide_date", t.shot.hide_date),
            ("maw_opt_static_md3e", wp.still()),
            ("maw_opt_pause_bg", wp.pause()),
            ("maw_opt_lite_glass", wp.lite()),
        ] {
            out.set_switch(key, enabled)?;
        }
        for (key, value) in [
            ("maw_glass_bubble_opacity", t.opacity.into()),
            ("maw_glass_radius", t.radius.max(8).into()),
            ("maw_glass_opacity", t.panel_opacity.into()),
            ("maw_anim_intensity", t.intensity.into()),
            ("maw_anim_speed", t.speed.into()),
            ("maw_anim_fps", t.animation_fps.into()),
            ("maw_avatar_shape", t.shape.into()),
            ("avatar_corners", t.avatar_corners.into()),
            ("folder_counter", t.loud_folders.into()),
            ("double_click_incoming", gesture(t.double_click_incoming)),
            ("double_click_outgoing", gesture(t.double_click_outgoing)),
            ("maw_studio_bg_style", wp.style().into()),
            ("maw_studio_bg_fps", wp.fps() as i32),
            ("maw_studio_bg_res", wp.resolution() as i32),
            ("exd_shot_theme", t.shot.theme.into()),
            ("streamer_capture", t.streamer.capture_mode().into()),
        ] {
            out.set_number(key, value)?;
        }
        out.set_accent(t.accent)?;
        let (hide_archive, player_index) = t.navigation.write(&mut out, legacy)?;
        let display = Display {
            compact: self.compact,
            profile: self.profile,
            scheme: match t.night {
                None => Scheme::System,
                Some(true) => Scheme::Dark,
                Some(false) => Scheme::Light,
            },
            player_index,
            hide_archive,
            small_radius: (t.radius < 8).then_some(t.radius),
        };
        let snapshot = Profile::display_snapshot(out, display)?;
        // Fail closed if an old vault contains an unrepresentable value.
        let mut check = Settings::default();
        check.restore_import(Some(&snapshot));
        // Settings saved before the contact page kept that button as unknown.
        // Reading it back as a real one loses nothing.
        if !t.navigation.lists_contacts() {
            check.theme.navigation.forget_contacts();
        }
        if self.appearance_differs(&check) {
            return Err(Error::InvalidSetting);
        }
        Ok(snapshot)
    }

    pub fn appearance_differs(&self, check: &Self) -> bool {
        check.theme != self.theme
            || check.wallpaper != self.wallpaper
            || check.quick != self.quick
            || check.paste_guard != self.paste_guard
            || check.compact != self.compact
            || check.profile != self.profile
    }

    pub(super) fn apply_display(&mut self, extra: Display) {
        self.compact = extra.compact;
        self.profile = extra.profile;
        self.theme.night = match extra.scheme {
            Scheme::System => None,
            Scheme::Light => Some(false),
            Scheme::Dark => Some(true),
        };
        self.theme.navigation.apply_display(extra);
        if let Some(radius) = extra.small_radius {
            self.theme.radius = radius;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{profile::Local, theme::Mode};
    use oblique_migration::{
        AuthStatus, export_settings_if, export_settings_to, preview_preset, reopen, rollback_if,
    };
    use std::{fs, sync::atomic::AtomicBool};
    use zeroize::Zeroizing;

    #[test]
    fn every_native_style_and_radius_survives_without_an_import_history() {
        let mut source = Settings::default();
        let original = source.appearance_profile(None).unwrap();
        assert_eq!(original.preferences().explicit_keys().count(), 63);
        for (mode, night, radius) in [
            (Mode::Classic, None, 3),
            (Mode::Base, Some(true), 7),
            (Mode::Expressive, Some(false), 8),
            (Mode::Glass, Some(true), 28),
        ] {
            source.theme.select_mode(mode);
            source.theme.night = night;
            source.theme.radius = radius;
            source.theme.accent = [0, 126, 255];
            source.theme.double_click_incoming = DoubleClick::Reaction;
            source.theme.double_click_outgoing = DoubleClick::Forward;
            let snapshot = source.appearance_profile(None).unwrap();
            let mut restored = Settings::default();
            restored.restore_import(Some(&snapshot));
            assert!(source.theme == restored.theme);
            assert_eq!(
                snapshot.display().unwrap().small_radius,
                (radius < 8).then_some(radius)
            );
            assert_eq!(
                source.appearance_profile(Some(&snapshot)).unwrap(),
                snapshot
            );
        }
        source.theme.radius = 2;
        assert_eq!(source.appearance_profile(None), Err(Error::InvalidSetting));
    }

    #[test]
    fn native_display_round_trip_keeps_dormant_shortcuts_and_never_serializes_the_roster() {
        let tmp = tempfile::tempdir().unwrap();
        let path = crate::lab_dir(&tmp).unwrap().join("sample.mawpreset");
        fs::write(
            &path,
            br#"{"format":"mawgram-preset-v1","settings":{
            "maw_rail_items":"contacts,search,saved,chats,calls",
            "maw_rail_bottom_items":"archive,plugins,settings",
            "maw_rail_nav_pos":2,"maw_glass_blur":17,
            "maw_glass":true,"md3":false,"maw_base_md3":true,
            "maw_video_bg_path":"private-example","maw_anim_speed":95}}"#,
        )
        .unwrap();
        let prior = preview_preset(&path).unwrap();
        let mut source = Settings::default();
        source.restore_import(Some(prior.profile()));
        source.theme.speed = 168;
        let export = || source.appearance_profile(Some(prior.profile())).unwrap();
        let before = export();
        assert_eq!(before.integer("maw_glass_blur"), Some(17));
        assert_eq!(before.integer("maw_anim_speed"), Some(168));
        assert_eq!(
            before.preferences().rail_items(false).collect::<Vec<_>>(),
            ["contacts", "search", "saved", "chats", "calls"]
        );
        assert_eq!(
            before.preferences().rail_items(true).collect::<Vec<_>>(),
            ["archive", "plugins", "settings"]
        );
        assert_eq!(before.summary().auth, AuthStatus::Unsupported);
        assert_eq!(before.active(), None);
        assert!(before.slots().is_empty() && before.presets().is_empty());
        let bytes = before.export_settings().unwrap();
        source.active = 7;
        source.slots = vec![6, 4, 7, 1, 5, 3, 2];
        source.proxy = Some("192.0.2.27:1000".parse().unwrap());
        source.use_ipv6 = !source.use_ipv6;
        assert_eq!(
            bytes,
            source
                .appearance_profile(Some(prior.profile()))
                .unwrap()
                .export_settings()
                .unwrap()
        );
        let text = String::from_utf8(bytes).unwrap();
        assert!(!text.contains("private-example"));
        assert!(!text.contains("192.0.2."));
    }

    #[test]
    fn exporting_after_a_full_import_keeps_shortcuts_that_were_only_defaults() {
        use oblique_migration::{MawGramVersion, preview_mawgram};
        let tmp = tempfile::tempdir().unwrap();
        let folder = crate::lab_dir(&tmp).unwrap().join("tdata");
        fs::create_dir(&folder).unwrap();
        // MawGram writes only changed values, so its default list is absent.
        fs::write(folder.join("extera.json"), br#"{"maw_rail_nav_pos":1}"#).unwrap();
        let plan = preview_mawgram(&folder, MawGramVersion::V0_7_0).unwrap();
        let prior = plan.profile();
        assert!(!prior.preferences().contains_explicit("maw_rail_items"));
        let mut source = Settings::default();
        source.restore_import(Some(prior));
        let rail = |profile: &Profile, bottom| {
            let list = profile.preferences().rail_items(bottom);
            list.map(str::to_owned).collect::<Vec<_>>()
        };
        let first = source.appearance_profile(Some(prior)).unwrap();
        assert_eq!(
            rail(&first, false),
            ["chats", "contacts", "calls", "saved", "plugins", "settings"]
        );
        assert!(rail(&first, true).is_empty());
        assert_eq!(source.appearance_profile(Some(&first)).unwrap(), first);
        // A profile that never came from MawGram names only its own buttons.
        let native = Settings::default().appearance_profile(None).unwrap();
        assert_eq!(rail(&native, false), ["chats", "contacts", "archive"]);
        assert_eq!(rail(&native, true), ["settings"]);
        assert_eq!(
            Settings::default().appearance_profile(Some(&native)),
            Ok(native)
        );
    }

    #[test]
    fn undo_returns_snapshot_options_only_if_the_import_changed_them() {
        use crate::chats::shot::Prefs;
        let tmp = tempfile::tempdir().unwrap();
        let path = crate::lab_dir(&tmp).unwrap().join("sparse.mawpreset");
        let plan = |field: &str| {
            let text = format!(r#"{{"format":"mawgram-preset-v1","settings":{{{field}}}}}"#);
            fs::write(&path, text).unwrap();
            preview_preset(&path).unwrap().review_against(None).unwrap()
        };
        let before = Prefs {
            theme: 1,
            ..Default::default()
        };
        let later = Prefs {
            theme: 4,
            background: false,
            hide_date: true,
        };
        let radius = plan(r#""maw_glass_radius":12"#);
        let theme = plan(r#""exd_shot_theme":3"#);
        let background = plan(r#""exd_shot_background":false"#);
        let date = plan(r#""exd_shot_hide_date":true"#);
        let both = plan(r#""exd_shot_theme":3,"exd_shot_hide_date":true"#);
        // The same value as before the import is not a change either.
        let same = plan(r#""exd_shot_theme":1,"exd_shot_background":true"#);
        for (plan, old_record, expected) in [
            (&radius, false, later),
            (&radius, true, later),
            (&same, false, later),
            (&theme, false, Prefs { theme: 1, ..later }),
            (
                &background,
                false,
                Prefs {
                    background: true,
                    ..later
                },
            ),
            (
                &date,
                false,
                Prefs {
                    hide_date: false,
                    ..later
                },
            ),
            (
                &both,
                false,
                Prefs {
                    background: false,
                    ..before
                },
            ),
        ] {
            let mut active = Settings::default();
            active.theme.shot = before;
            let sparse = plan.sparse_overrides();
            assert!(active.apply_change(None, Some(plan.profile()), false, sparse, true));
            // The next choice is made in the snapshot window.
            active.theme.shot = later;
            let mut stored = serde_json::to_value(&active).unwrap();
            let step = &mut stored["import_undo"][0];
            assert_eq!(step.get("restore_shot").is_some(), expected != later);
            if old_record {
                step["theme"].as_object_mut().unwrap().remove("shot");
            }
            let mut active: Settings = serde_json::from_value(stored).unwrap();
            let shown = active.undo_result().unwrap().theme.shot;
            assert!(active.apply_change(Some(plan.profile()), None, true, None, true));
            assert!(active.theme.shot == expected && shown == expected);
            assert_eq!(active.theme.radius, Settings::default().theme.radius);
        }
    }

    #[test]
    fn undo_before_the_first_vault_follows_the_journal_for_snapshot_options() {
        use crate::chats::shot::Prefs;
        let tmp = tempfile::tempdir().unwrap();
        let path = crate::lab_dir(&tmp).unwrap().join("sparse.mawpreset");
        let text = r#"{"format":"mawgram-preset-v1","settings":{"exd_shot_theme":3}}"#;
        fs::write(&path, text).unwrap();
        let plan = preview_preset(&path).unwrap().review_against(None).unwrap();
        let profile = plan.profile();
        for replay in [false, true] {
            let mut active = Settings::default();
            if replay {
                active.restore_import(Some(profile));
                let mut history = [Ok(profile.clone())].into_iter();
                active.prepare_first_undo(&mut history).unwrap();
            } else {
                let sparse = plan.sparse_overrides();
                assert!(active.apply_change(None, Some(profile), false, sparse, false));
            }
            assert_eq!(active.theme.shot.theme, 3);
            // A choice made after the import is kept, both when the journal is
            // replayed and when the change was applied directly.
            active.theme.shot.background = false;
            let kept = Prefs {
                background: false,
                ..Default::default()
            };
            assert!(active.undo_result().unwrap().theme.shot == kept);
            assert!(active.apply_change(Some(profile), None, true, None, false));
            assert!(active.theme.shot == kept);
        }
        // A cold start knows only the restored selection.
        let mut active = Settings::default();
        let other = Settings::default().appearance_profile(None).unwrap();
        assert!(active.apply_change(Some(&other), Some(profile), true, None, false));
        assert_eq!(active.theme.shot.theme, 3);
        assert!(active.apply_change(Some(profile), None, true, None, false));
        assert!(active.theme.shot.is_default());
    }

    #[test]
    fn sparse_background_and_motion_choices_change_only_themselves() {
        let tmp = tempfile::tempdir().unwrap();
        let path = crate::lab_dir(&tmp).unwrap().join("sparse.mawpreset");
        let mut settings = Settings {
            wallpaper: oblique_wallpaper::Settings::from_legacy(4, 45, 1280),
            ..Default::default()
        };
        settings.wallpaper.set_still(true);
        for (field, pause, lite, spring) in [
            (r#""maw_opt_pause_bg":false"#, false, false, true),
            (r#""maw_opt_lite_glass":true"#, false, true, true),
            (r#""md3_expressive":false"#, false, true, false),
            (r#""maw_studio_bg_fps":24"#, false, true, false),
        ] {
            let text = format!(r#"{{"format":"mawgram-preset-v1","settings":{{{field}}}}}"#);
            fs::write(&path, text).unwrap();
            let plan = preview_preset(&path).unwrap();
            settings.overlay(plan.sparse_overrides().unwrap());
            let wp = settings.wallpaper;
            assert_eq!(
                (wp.pause(), wp.lite(), settings.theme.md3_spring),
                (pause, lite, spring),
                "{field}"
            );
            assert!(wp.still() && wp.style() == 4 && wp.resolution() == 1280);
        }
        assert_eq!(settings.wallpaper.fps(), 24);
    }

    #[test]
    fn seven_slots_keep_their_local_order_and_active_choice_through_cancel_import_restart_and_undo()
    {
        let tmp = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&tmp).unwrap();
        let vault = root.join("vault");
        let dest = vault.join("import");
        let file = root.join("sample.obliquepreset");
        let open = |create| {
            Local::unlock(
                &vault,
                Zeroizing::new("fixture display restart".into()),
                create,
                Settings {
                    slots: vec![5, 2, 3, 1, 7, 4, 6],
                    active: 4,
                    ..Default::default()
                },
                Default::default(),
            )
            .unwrap()
        };
        let mut edited = Settings {
            compact: true,
            profile: false,
            quick: false,
            paste_guard: false,
            wallpaper: oblique_wallpaper::Settings::from_legacy(6, 120, 1920),
            ..Default::default()
        };
        edited.wallpaper.set_still(true);
        edited.wallpaper.set_pause(false);
        edited.wallpaper.set_lite(true);
        edited.theme.md3_spring = false;
        edited.theme.night = Some(false);
        edited.theme.set_style_flags(true, false, true);
        edited.theme.radius = 5;
        edited.theme.remove_message_tail = true;
        let snapshot = edited.appearance_profile(None).unwrap();
        assert_eq!(snapshot.bool("remove_message_tail"), Some(true));
        assert_eq!(snapshot.bool("maw_opt_pause_bg"), Some(false));
        assert_eq!(snapshot.bool("maw_opt_lite_glass"), Some(true));
        assert_eq!(snapshot.bool("md3_expressive"), Some(false));
        assert_eq!(
            export_settings_if(&snapshot, &file, || false),
            Err(Error::Cancelled)
        );
        assert!(!file.exists());
        export_settings_to(&snapshot, &file).unwrap();
        let (local, mut active) = open(true);
        let original = serde_json::to_vec(&active).unwrap();
        let plan = preview_preset(&file).unwrap().review_against(None).unwrap();
        assert_eq!(plan.profile(), &snapshot);
        assert_eq!(
            plan.commit(&dest, &AtomicBool::new(true)),
            Err(Error::Cancelled)
        );
        assert!(reopen(&dest).unwrap().is_none());
        let ok = AtomicBool::new(false);
        let published = plan.commit(&dest, &ok).unwrap();
        assert!(active.apply_change(None, Some(&published), false, None, true));
        local.settings(&active).unwrap();
        local.finish();
        let (local, mut restored) = open(false);
        assert_eq!(restored.slots, [5, 2, 3, 1, 7, 4, 6]);
        assert_eq!(restored.active, 4);
        assert!(restored.theme == edited.theme && restored.compact && !restored.profile);
        assert!(!restored.quick && !restored.paste_guard);
        assert_eq!(restored.wallpaper, edited.wallpaper);
        let current = reopen(&dest).unwrap().unwrap();
        assert_eq!(current, snapshot);
        assert_eq!(rollback_if(&dest, &current, &ok).unwrap(), None);
        assert!(restored.apply_change(Some(&current), None, true, None, true));
        local.settings(&restored).unwrap();
        local.finish();
        let (local, final_state) = open(false);
        assert_eq!(serde_json::to_vec(&final_state).unwrap(), original);
        assert!(reopen(&dest).unwrap().is_none());
        local.finish();
    }
}
