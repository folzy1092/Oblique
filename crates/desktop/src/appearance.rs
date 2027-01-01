// SPDX-License-Identifier: GPL-3.0-or-later
//! Overlay sparse MawGram presets on the actual active appearance. Keep the
//! previous native choices with the encrypted preferences, never the export.
#[cfg(test)]
mod list;
mod portable;
use crate::{chats::shot::Changes, profile::Settings, streamer, theme::Theme, wizard};
use oblique_migration::{Preferences, Profile};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    before: Option<[u8; 32]>,
    after: [u8; 32],
    theme: Theme,
    wallpaper: oblique_wallpaper::Settings,
    quick: bool,
    // Existing checkpoints predate native layout imports. They must not
    // revert choices the corresponding operation could not have changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    layout: Option<[bool; 2]>,
    #[serde(default = "crate::paste_guard::default_enabled")]
    paste_guard: bool,
    // The import left the light or dark choice as it was, which is always so
    // for a MawGram preset. Its undo must not take back a theme selected by
    // hand after it. Older records omit this.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    keep_night: bool,
    // The snapshot options that the import changed: theme, background and
    // date. Its undo leaves the others alone, and all of them for records
    // older than the options themselves.
    #[serde(default, skip_serializing_if = "Changes::is_empty")]
    restore_shot: Changes,
    // The same for streamer mode. Undoing an unrelated import must never
    // reveal chats that were hidden by hand after it.
    #[serde(default, skip_serializing_if = "streamer::Changes::is_empty")]
    restore_streamer: streamer::Changes,
}

/// The choices whose undo depends on what the import changed.
type Kept = (Option<bool>, crate::chats::shot::Prefs, streamer::Streamer);

fn kept(theme: &Theme) -> Kept {
    (theme.night, theme.shot, theme.streamer)
}

impl Checkpoint {
    fn record(&mut self, before: Kept, after: Kept) {
        self.keep_night = before.0 == after.0;
        self.restore_shot = before.1.changes(after.1);
        self.restore_streamer = before.2.changes(after.2);
    }
}

impl Settings {
    fn checkpoint(&self, before: Option<[u8; 32]>, after: [u8; 32]) -> Checkpoint {
        Checkpoint {
            before,
            after,
            theme: self.theme,
            wallpaper: self.wallpaper,
            quick: self.quick,
            layout: Some([self.compact, self.profile]),
            paste_guard: self.paste_guard,
            keep_night: false,
            restore_shot: Changes::default(),
            restore_streamer: Default::default(),
        }
    }

    /// Before the first vault exists the reviewed journal is the only durable
    /// history. Reduce each snapshot to its effective appearance on the worker
    /// that creates the vault. Never reconstruct an existing vault this way.
    pub fn prepare_first_undo(
        &mut self,
        history: &mut dyn Iterator<Item = Result<Profile, oblique_migration::Error>>,
    ) -> Result<(), oblique_migration::Error> {
        let mut undo = Vec::new();
        let mut next = None;
        for profile in history {
            let profile = profile?;
            let id = profile.selection_digest()?;
            let mut prior = Settings::default();
            prior.restore_import(Some(&profile));
            let current = kept(&prior.theme);
            if let Some((after, display, sparse, selected)) = next {
                let mut step = prior.first_checkpoint(Some(id), after, display, sparse);
                step.record(current, selected);
                undo.push(step);
            }
            let sparse = profile.inherits_display();
            next = Some((id, profile.display(), sparse, current));
        }
        if let Some((after, display, _, selected)) = next {
            let initial = Settings::default();
            let mut step = initial.first_checkpoint(None, after, display, false);
            step.record(kept(&initial.theme), selected);
            undo.push(step);
        }
        undo.reverse();
        self.import_undo = undo;
        Ok(())
    }

    fn first_checkpoint(
        &self,
        before: Option<[u8; 32]>,
        after: [u8; 32],
        display: Option<oblique_migration::Display>,
        sparse: bool,
    ) -> Checkpoint {
        let mut result = self.checkpoint(before, after);
        let layout = (self.compact, self.profile);
        let unchanged = match display {
            // A sparse preset can inherit v3 display metadata without
            // selecting either layout control. Keep subsequent manual edits.
            Some(d) => sparse && before.is_some() && layout == (d.compact, d.profile),
            None => {
                let defaults = Settings::default();
                layout == (defaults.compact, defaults.profile)
            }
        };
        if unchanged {
            result.layout = None;
        }
        result
    }

    pub fn applied_selection(&self) -> Option<[u8; 32]> {
        self.import_undo.last().map(|step| step.after)
    }

    pub fn undo_layout(&self) -> Option<[bool; 2]> {
        self.import_undo.last().and_then(|step| step.layout)
    }

    pub fn undo_effects(&self) -> Option<(Theme, bool)> {
        self.undo_result()
            .map(|result| (result.theme, result.paste_guard))
    }

    /// What the last checkpoint would leave on screen. For review only.
    pub fn undo_result(&self) -> Option<Settings> {
        let mut result = Settings {
            theme: self.theme,
            wallpaper: self.wallpaper,
            compact: self.compact,
            quick: self.quick,
            profile: self.profile,
            paste_guard: self.paste_guard,
            ..Default::default()
        };
        result.restore_checkpoint(self.import_undo.last()?);
        Some(result)
    }

    /// The theme that a manual choice after the import keeps through its undo.
    pub fn undo_keeps_night(&self) -> Option<Option<bool>> {
        self.import_undo
            .last()
            .filter(|step| step.keep_night && step.theme.night != self.theme.night)
            .map(|_| self.theme.night)
    }

    fn restore_checkpoint(&mut self, step: &Checkpoint) {
        let (night, shot, streamer) = kept(&self.theme);
        self.theme = step.theme;
        self.theme.streamer = streamer.with(step.restore_streamer, step.theme.streamer);
        if step.keep_night {
            self.theme.night = night;
        }
        self.theme.shot = shot.with(step.restore_shot, step.theme.shot);
        self.wallpaper = step.wallpaper;
        self.quick = step.quick;
        if let Some([compact, profile]) = step.layout {
            self.compact = compact;
            self.profile = profile;
        }
        self.paste_guard = step.paste_guard;
    }

    pub fn can_finish_undo(&self, selected: Option<[u8; 32]>) -> bool {
        self.import_undo
            .last()
            .is_some_and(|step| step.before == selected && Some(step.after) != selected)
    }

    pub fn finish_undo(&mut self, selected: Option<[u8; 32]>) -> bool {
        if self.can_finish_undo(selected)
            && let Some(step) = self.import_undo.pop()
        {
            self.restore_checkpoint(&step);
            return true;
        }
        false
    }

    /// An existing encrypted vault is authoritative. An interruption can leave
    /// its last applied selection behind the separately published journal.
    /// Never synthesize a previous appearance from defaults for such a vault.
    pub fn apply_change(
        &mut self,
        previous: Option<&Profile>,
        current: Option<&Profile>,
        undo: bool,
        sparse: Option<&Preferences>,
        unlocked: bool,
    ) -> bool {
        let id = |p: &Profile| p.selection_digest().ok();
        let mut before = previous.and_then(id);
        let after = current.and_then(id);
        if previous == current {
            if !unlocked || undo || self.applied_selection() == after {
                return true;
            }
            // Explicit retry after a missed publication. Remember the real
            // baseline once, even though the journal doesn't need a new entry.
            before = self.applied_selection();
        }
        if undo {
            if self.applied_selection() == before && self.finish_undo(after) {
                return true;
            }
            if unlocked {
                return false;
            }
            // Before vault creation the journal is the sole source of truth.
            self.import_undo.clear();
            if let Some(after) = after {
                // A cold restart knew only the latest selection. Keep the
                // restored one paired until the first vault worker replays it.
                let mut step = Settings::default().checkpoint(None, after);
                step.restore_shot = Changes::ALL;
                step.restore_streamer = streamer::Changes::ALL;
                self.import_undo.push(step);
            }
        } else if let Some(after) = after {
            // An unapplied publication can sit between two matching changes.
            // Preserve the older encrypted checkpoints until their own undo.
            if self.import_undo.len() == 1024 {
                self.import_undo.remove(0);
            }
            let display = current.and_then(Profile::display);
            let mut step = if unlocked {
                self.checkpoint(before, after)
            } else {
                self.first_checkpoint(before, after, display, sparse.is_some())
            };
            if unlocked && (sparse.is_some() || display.is_none()) {
                step.layout = None;
            }
            self.import_undo.push(step);
        }
        let prior = kept(&self.theme);
        self.preview_change(current, sparse, unlocked);
        if !undo
            && after.is_some()
            && let Some(step) = self.import_undo.last_mut()
        {
            step.record(prior, kept(&self.theme));
            step.keep_night &= unlocked;
        }
        true
    }

    pub fn preview_change(
        &mut self,
        current: Option<&Profile>,
        sparse: Option<&Preferences>,
        unlocked: bool,
    ) {
        // Sparse changes can depend on each other. Before first unlock replay
        // the merged set, which is exactly what survives a process restart.
        if unlocked && let Some(patch) = sparse {
            self.overlay(patch);
        } else {
            if !unlocked {
                // Before a vault exists only the current selection survives a
                // restart. Older files do not provide native layout choices.
                let defaults = Settings::default();
                self.compact = defaults.compact;
                self.profile = defaults.profile;
            }
            self.restore_import(current);
        }
    }

    pub fn restore_import(&mut self, current: Option<&Profile>) {
        self.theme = Theme::default();
        self.wallpaper = Default::default();
        self.quick = true;
        self.paste_guard = crate::paste_guard::imported(current);
        if let Some(profile) = current {
            if profile.uses_native_defaults() {
                self.overlay(profile.preferences());
                if let Some(extra) = profile.display() {
                    self.apply_display(extra);
                }
            } else {
                self.theme = wizard::imported(profile);
                self.wallpaper = wizard::wallpaper(profile.preferences());
                self.quick = profile.bool("maw_quick_bar_enabled").unwrap_or(true);
            }
        }
    }

    pub fn overlay(&mut self, set: &Preferences) {
        let has = |key| set.contains_explicit(key);
        let flag = |key, prior| {
            if has(key) {
                set.bool(key).unwrap_or(prior)
            } else {
                prior
            }
        };
        let t = &mut self.theme;
        let next = wizard::from_preferences(set);
        let (glass, md3, base) = t.style_flags();
        t.set_style_flags(
            flag("maw_glass", glass),
            flag("md3", md3),
            flag("maw_base_md3", base),
        );
        if has("maw_accent_color") {
            t.accent = next.accent;
        }
        if has("maw_glass_bubble_opacity") {
            t.opacity = next.opacity;
        }
        if has("maw_glass_radius") {
            t.radius = next.radius;
        }
        if has("maw_glass_opacity") {
            t.panel_opacity = next.panel_opacity;
        }
        t.glass_border = flag("maw_glass_border", t.glass_border);
        t.unified_background = flag("maw_glass_unified_bg", t.unified_background);
        t.animations = flag("maw_anim_enabled", t.animations);
        t.motion = flag("maw_anim_hover", t.motion);
        t.md3_spring = flag("md3_expressive", t.md3_spring);
        if has("maw_anim_intensity") {
            t.intensity = next.intensity;
        }
        if has("maw_anim_fps") {
            t.animation_fps = next.animation_fps;
        }
        if has("maw_anim_speed") {
            t.speed = next.speed;
        }
        if has("maw_avatar_shape") {
            t.shape = next.shape;
        }
        if has("avatar_corners") {
            t.avatar_corners = next.avatar_corners;
        }
        t.name_accent = flag("name_accent", t.name_accent);
        t.disable_number_rounding = flag("disable_number_rounding", t.disable_number_rounding);
        if has("folder_counter") {
            t.loud_folders = next.loud_folders;
        }
        t.hide_all_chats = flag("hide_all_chats", t.hide_all_chats);
        t.spin = flag("maw_avatar_rotate", t.spin);
        t.hide_avatars = flag("maw_hide_chatlist_avatars", t.hide_avatars);
        t.seconds = flag("time_with_seconds", t.seconds);
        t.chars_counter = flag("chars_counter", t.chars_counter);
        t.edited_icon = flag("edited_icon", t.edited_icon);
        t.remove_message_tail = flag("remove_message_tail", t.remove_message_tail);
        if has("double_click_incoming") {
            t.double_click_incoming = next.double_click_incoming;
        }
        if has("double_click_outgoing") {
            t.double_click_outgoing = next.double_click_outgoing;
        }
        t.quick_names = flag("maw_quick_bar_show_names", t.quick_names);
        t.navigation.read(set, true);
        t.compact_rail = flag("maw_rail_compact", t.compact_rail);
        t.rounded_selection = flag("md3_rounded_selection", t.rounded_selection);
        t.shot.background = flag("exd_shot_background", t.shot.background);
        t.shot.hide_date = flag("exd_shot_hide_date", t.shot.hide_date);
        if has("exd_shot_theme") {
            t.shot.theme = next.shot.theme;
        }
        t.streamer = streamer::Streamer::read(set, Some(t.streamer));
        self.quick = flag("maw_quick_bar_enabled", self.quick);
        self.paste_guard = flag("exd_paste_guard", self.paste_guard);
        let old = self.wallpaper;
        let wp = wizard::wallpaper(set);
        self.wallpaper = oblique_wallpaper::Settings::from_legacy(
            if has("maw_studio_bg_style") {
                wp.style()
            } else {
                old.style()
            }
            .into(),
            if has("maw_studio_bg_fps") {
                wp.fps()
            } else {
                old.fps()
            }
            .into(),
            if has("maw_studio_bg_res") {
                wp.resolution()
            } else {
                old.resolution()
            }
            .into(),
        );
        let still = flag("maw_opt_static_md3e", old.still());
        self.wallpaper.set_still(still);
        let pause = flag("maw_opt_pause_bg", old.pause());
        self.wallpaper.set_pause(pause);
        let lite = flag("maw_opt_lite_glass", old.lite());
        self.wallpaper.set_lite(lite);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{DoubleClick, Mode};
    use oblique_migration::{preview_preset, reopen, rollback};
    use std::{fs, sync::atomic::AtomicBool};

    #[test]
    fn portable_native_base_replaces_prior_appearance_across_vault_restart_and_undo() {
        use crate::profile::Local;
        use oblique_migration::{MawGramVersion, export_settings_to, preview_mawgram, rollback_if};
        use zeroize::Zeroizing;

        let temp = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&temp).unwrap();
        let vault = root.join("vault");
        let dest = vault.join("import");
        let cancel = AtomicBool::new(false);
        let open = |create| {
            Local::unlock(
                &vault,
                Zeroizing::new("synthetic portable appearance".into()),
                create,
                Settings {
                    slots: vec![1, 4, 2, 7, 6, 5, 3],
                    active: 7,
                    ..Default::default()
                },
                Default::default(),
            )
            .unwrap()
        };
        let (mut local, mut active) = open(true);
        let folder = root.join("tdata");
        fs::create_dir(&folder).unwrap();
        fs::write(
            folder.join("extera.json"),
            br##"{"maw_glass":false,"maw_base_md3":true,"maw_accent_color":"#865311",
                "maw_studio_bg_style":5,"maw_studio_bg_fps":24,"double_click_incoming":5,
                "double_click_outgoing":5,"chars_counter":false,"exd_paste_guard":false,
                "remove_message_tail":true}"##,
        )
        .unwrap();
        let prior = preview_mawgram(&folder, MawGramVersion::V0_7_0)
            .unwrap()
            .review_against(None)
            .unwrap()
            .commit(&dest, &cancel)
            .unwrap();
        assert!(active.apply_change(None, Some(&prior), false, None, true));
        assert!(active.theme.remove_message_tail);
        active.theme.night = Some(true);
        local.settings(&active).unwrap();
        let original = serde_json::to_vec(&active).unwrap();
        let input = root.join("sample.mawpreset");
        for (name, flags, style) in [
            ("radius", r#"{"maw_glass_radius":12}"#, (false, true, false)),
            (
                "classic",
                r#"{"md3":false,"maw_base_md3":true}"#,
                (false, false, true),
            ),
            (
                "glass",
                r#"{"maw_glass":true,"md3":false,"maw_base_md3":true,
                "maw_studio_bg_style":3,"maw_opt_static_md3e":true,"double_click_incoming":3,
                "double_click_outgoing":2,"chars_counter":false,"exd_paste_guard":false}"#,
                (true, false, true),
            ),
        ] {
            fs::write(
                &input,
                format!(r#"{{"format":"mawgram-preset-v1","settings":{flags}}}"#),
            )
            .unwrap();
            let source = preview_preset(&input)
                .unwrap()
                .review_against(None)
                .unwrap();
            let mut expected = Settings::default();
            expected.preview_change(Some(source.profile()), source.sparse_overrides(), true);
            assert_eq!(expected.theme.style_flags(), style);
            if name == "glass" {
                assert_eq!(expected.theme.double_click_incoming, DoubleClick::Copy);
                assert_eq!(expected.theme.double_click_outgoing, DoubleClick::Edit);
                assert_eq!(expected.wallpaper.style(), 3);
                assert!(expected.wallpaper.still());
                assert!(!expected.theme.chars_counter && !expected.paste_guard);
            } else {
                assert_eq!(expected.wallpaper.style(), 0);
                assert!(expected.theme.chars_counter && expected.paste_guard);
            }
            let check = |s: &Settings| {
                assert_eq!(s.theme.style_flags(), style, "{name}");
                assert!(s.theme == expected.theme, "{name}");
                assert_eq!(s.wallpaper, expected.wallpaper, "{name}");
                assert_eq!(s.quick, expected.quick, "{name}");
                assert_eq!(s.paste_guard, expected.paste_guard, "{name}");
            };
            let file = root.join(format!("{name}.obliquepreset"));
            export_settings_to(source.profile(), &file).unwrap();
            let plan = preview_preset(&file)
                .unwrap()
                .review_against(Some(&prior))
                .unwrap();
            assert!(plan.profile().uses_native_defaults());
            assert!(plan.sparse_overrides().is_none());
            assert!(plan.profile().preferences() == source.profile().preferences());
            let mut preview = active.clone();
            preview.preview_change(Some(plan.profile()), plan.sparse_overrides(), true);
            check(&preview);
            let current = plan.commit(&dest, &cancel).unwrap();
            assert!(active.apply_change(
                Some(&prior),
                Some(&current),
                false,
                plan.sparse_overrides(),
                true
            ));
            check(&active);
            local.settings(&active).unwrap();
            local.finish();
            (local, active) = open(false);
            check(&active);
            assert_eq!(active.active, 7);
            assert_eq!(active.slots, [1, 4, 2, 7, 6, 5, 3]);
            let selected = reopen(&dest).unwrap().unwrap();
            let mut first_run = Settings::default();
            first_run.restore_import(Some(&selected));
            check(&first_run);
            let previous = rollback_if(&dest, &selected, &cancel).unwrap();
            assert_eq!(previous.as_ref(), Some(&prior));
            assert!(active.apply_change(Some(&selected), previous.as_ref(), true, None, true));
            assert_eq!(serde_json::to_vec(&active).unwrap(), original);
            local.settings(&active).unwrap();
        }
        local.finish();
        let (local, restored) = open(false);
        assert_eq!(serde_json::to_vec(&restored).unwrap(), original);
        local.finish();
    }

    #[test]
    fn double_click_choices_survive_import_sparse_overrides_restart_and_undo() {
        use DoubleClick::{Copy, Disabled, Edit, Forward, Reaction, Reply};

        let temp = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&temp).unwrap();
        let dest = root.join("selection");
        let input = root.join("gestures.mawpreset");
        let mut active = Settings::default();
        active.theme.double_click_outgoing = Disabled;
        let original = serde_json::to_vec(&active).unwrap();
        let choices = |t: Theme| (t.double_click_incoming, t.double_click_outgoing);
        let mut previous = None;
        let mut expected_undo = Vec::new();
        for (flags, expected) in [
            (r#"{"double_click_incoming":3}"#, (Copy, Disabled)),
            (r#"{"double_click_outgoing":2}"#, (Copy, Edit)),
            (
                r#"{"double_click_incoming":1,"double_click_outgoing":4}"#,
                (Reaction, Forward),
            ),
            (
                r#"{"double_click_incoming":0,"double_click_outgoing":5}"#,
                (Reply, Disabled),
            ),
        ] {
            fs::write(
                &input,
                format!(r#"{{"format":"mawgram-preset-v1","settings":{flags}}}"#),
            )
            .unwrap();
            let plan = preview_preset(&input)
                .unwrap()
                .review_against(previous.as_ref())
                .unwrap();
            let current = plan.commit(&dest, &AtomicBool::new(false)).unwrap();
            expected_undo.push(choices(active.theme));
            let mut preview = active.clone();
            preview.preview_change(Some(&current), plan.sparse_overrides(), true);
            assert_eq!(choices(preview.theme), expected);
            assert!(active.apply_change(
                previous.as_ref(),
                Some(&current),
                false,
                plan.sparse_overrides(),
                true
            ));
            active = serde_json::from_slice(&serde_json::to_vec(&active).unwrap()).unwrap();
            assert_eq!(choices(active.theme), expected);
            previous = reopen(&dest).unwrap();
            let mut cold = Settings::default();
            cold.restore_import(previous.as_ref());
            let imported = choices(wizard::imported(&current));
            assert_eq!(choices(cold.theme), imported);
            // The journal has no access to the vault's pre-existing local choice.
            assert_eq!(
                imported,
                if expected_undo.len() == 1 {
                    (Copy, Reply)
                } else {
                    expected
                }
            );
        }
        for expected in expected_undo.into_iter().rev() {
            let prior = rollback(&dest).unwrap();
            assert_eq!(choices(active.undo_effects().unwrap().0), expected);
            assert!(active.apply_change(previous.as_ref(), prior.as_ref(), true, None, true));
            assert_eq!(choices(active.theme), expected);
            previous = prior;
        }
        assert_eq!(serde_json::to_vec(&active).unwrap(), original);
    }

    #[test]
    fn wallpaper_follows_the_mode_without_discarding_the_saved_effect() {
        let temp = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&temp).unwrap();
        let source = root.join("wallpaper.mawpreset");
        let dst = root.join("selection");
        let mut prefs = Settings::default();
        let mut previous = None;
        for (options, visible) in [
            (r#"{"maw_glass":true,"maw_studio_bg_style":3}"#, true),
            (r#"{"maw_glass_unified_bg":false}"#, false),
            (
                r#"{"maw_glass":false,"md3":true,"maw_base_md3":false}"#,
                true,
            ),
            (r#"{"maw_base_md3":true}"#, false),
            (r#"{"md3":false,"maw_glass_unified_bg":true}"#, false),
            (r#"{"maw_glass":true}"#, true),
        ] {
            let data = format!(r#"{{"format":"mawgram-preset-v1","settings":{options}}}"#);
            fs::write(&source, &data).unwrap();
            let plan = preview_preset(&source)
                .unwrap()
                .review_against(previous.as_ref())
                .unwrap();
            let current = plan.commit(&dst, &AtomicBool::new(false)).unwrap();
            assert!(prefs.apply_change(
                previous.as_ref(),
                Some(&current),
                false,
                plan.sparse_overrides(),
                true
            ));
            prefs = serde_json::from_slice(&serde_json::to_vec(&prefs).unwrap()).unwrap();
            assert_eq!(prefs.theme.atmospheric_background(), visible);
            assert_eq!(wizard::imported(&current).atmospheric_background(), visible);
            assert_eq!(prefs.wallpaper.style(), 3);
            previous = Some(current);
        }
        for visible in [false, false, true, false, true] {
            let prior = rollback(&dst).unwrap();
            assert!(prefs.apply_change(previous.as_ref(), prior.as_ref(), true, None, true));
            assert_eq!(prefs.theme.atmospheric_background(), visible);
            assert_eq!(prefs.wallpaper.style(), 3);
            previous = prior;
        }
    }

    #[test]
    fn motion_choices_survive_sparse_changes_restart_and_undo_independently() {
        let temp = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&temp).unwrap();
        let dest = root.join("selection");
        let input = root.join("motion.mawpreset");
        let mut settings = Settings::default();
        let original = serde_json::to_vec(&settings).unwrap();
        let mut previous = None;
        for (step, flags) in [
            r#"{"maw_glass":true,"maw_glass_border":true,"maw_anim_hover":false,"maw_avatar_rotate":true,"maw_studio_bg_style":1,"maw_anim_intensity":1,"maw_anim_speed":155,"maw_anim_fps":180}"#,
            r#"{"maw_anim_enabled":false,"maw_anim_hover":true}"#,
            r#"{"maw_anim_enabled":true,"maw_opt_static_md3e":true}"#,
        ]
        .into_iter()
        .enumerate()
        {
            let source = format!(r#"{{"format":"mawgram-preset-v1","settings":{flags}}}"#);
            fs::write(&input, &source).unwrap();
            let plan = preview_preset(&input)
                .unwrap()
                .review_against(previous.as_ref())
                .unwrap();
            let current = plan.commit(&dest, &AtomicBool::new(false)).unwrap();
            let mut preview = settings.clone();
            preview.preview_change(Some(&current), plan.sparse_overrides(), true);
            assert!(settings.apply_change(
                previous.as_ref(),
                Some(&current),
                false,
                plan.sparse_overrides(),
                true
            ));
            assert_eq!(fs::read_to_string(&input).unwrap(), source);
            assert!(settings.theme == preview.theme);
            let full = wizard::imported(&current);
            assert_eq!(full.animations, settings.theme.animations);
            assert_eq!(full.motion, settings.theme.motion);
            for theme in [full, settings.theme] {
                assert_eq!((theme.speed, theme.intensity), (155, 1));
                assert!(theme.glass_border);
                let p = theme.palette(false);
                assert_eq!(p.motion, step != 1);
                assert_eq!(theme.animation_fps, 180);
                assert_eq!(p.rotation, (step != 1).then_some(crate::theme::Cadence(180)));
                assert_eq!(p.hover.is_some(), step == 2);
            }
            assert!(settings.wallpaper.is_active());
            assert_eq!(settings.wallpaper.still(), step == 2);
            previous = Some(current);
        }
        let mut settings: Settings =
            serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        let mut current = reopen(&dest).unwrap();
        for (enabled, hover) in [(false, true), (true, false), (true, true)] {
            let prior = rollback(&dest).unwrap();
            assert!(settings.apply_change(current.as_ref(), prior.as_ref(), true, None, true));
            assert_eq!(
                (settings.theme.animations, settings.theme.motion),
                (enabled, hover)
            );
            assert!(!settings.wallpaper.still());
            current = prior;
        }
        assert_eq!(serde_json::to_vec(&settings).unwrap(), original);
    }

    #[test]
    fn sparse_composer_choices_and_undo_warning_follow_the_encrypted_checkpoint() {
        let temp = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&temp).unwrap();
        let dest = root.join("selection");
        let input = root.join("sample.mawpreset");
        let mut settings = Settings {
            paste_guard: false,
            ..Default::default()
        };
        settings.theme.mode = Mode::Classic;
        settings.theme.chars_counter = true;
        settings.theme.edited_icon = false;
        let original = serde_json::to_vec(&settings).unwrap();
        assert!(settings.undo_effects().is_none());
        let mut previous = None;
        for (flags, expected) in [
            (
                r#"{"chars_counter":false,"exd_paste_guard":true,"remove_message_tail":true}"#,
                (false, false),
            ),
            (r#"{"edited_icon":true}"#, (false, true)),
        ] {
            fs::write(
                &input,
                format!(r#"{{"format":"mawgram-preset-v1","settings":{flags}}}"#),
            )
            .unwrap();
            let plan = preview_preset(&input)
                .unwrap()
                .review_against(previous.as_ref())
                .unwrap();
            let current = plan.commit(&dest, &AtomicBool::new(false)).unwrap();
            assert!(settings.apply_change(
                previous.as_ref(),
                Some(&current),
                false,
                plan.sparse_overrides(),
                true
            ));
            assert_eq!(
                (settings.theme.chars_counter, settings.theme.edited_icon),
                expected
            );
            assert!(settings.paste_guard && settings.theme.remove_message_tail);
            previous = Some(current);
        }
        let mut settings: Settings =
            serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        let mut current = reopen(&dest).unwrap();
        for guard in [true, false] {
            assert_eq!(
                settings
                    .undo_effects()
                    .map(|(theme, guard)| (theme.mode, guard)),
                Some((Mode::Classic, guard))
            );
            let prior = rollback(&dest).unwrap();
            assert!(settings.apply_change(current.as_ref(), prior.as_ref(), true, None, true));
            assert_eq!(settings.paste_guard, guard);
            assert_eq!(settings.theme.remove_message_tail, guard);
            current = prior;
        }
        assert_eq!(serde_json::to_vec(&settings).unwrap(), original);
    }

    #[test]
    fn new_import_after_a_missed_publication_keeps_the_older_undo_checkpoint() {
        let temp = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&temp).unwrap();
        let dest = root.join("selection");
        let input = root.join("sample.mawpreset");
        let commit = |previous: Option<&Profile>, flags: &str| {
            fs::write(
                &input,
                format!(r#"{{"format":"mawgram-preset-v1","settings":{flags}}}"#),
            )
            .unwrap();
            let plan = preview_preset(&input)
                .unwrap()
                .review_against(previous)
                .unwrap();
            let profile = plan.commit(&dest, &AtomicBool::new(false)).unwrap();
            (profile, plan.sparse_overrides().cloned())
        };
        let mut settings = Settings::default();
        settings.theme.night = Some(true);
        let original = serde_json::to_vec(&settings).unwrap();
        let (first, patch) = commit(None, r#"{"exd_paste_guard":false}"#);
        assert!(settings.apply_change(None, Some(&first), false, patch.as_ref(), true));
        assert!(!settings.paste_guard);
        let (missed, _) = commit(Some(&first), r#"{"maw_avatar_shape":2}"#);
        // A different preset is approved before the interrupted import is resolved.
        let (third, patch) = commit(Some(&missed), r#"{"maw_glass_radius":19}"#);
        assert!(settings.apply_change(Some(&missed), Some(&third), false, patch.as_ref(), true));
        for current in [&third, &missed, &first] {
            let previous = rollback(&dest).unwrap();
            settings.apply_change(Some(current), previous.as_ref(), true, None, true);
        }
        assert!(reopen(&dest).unwrap().is_none());
        assert!(
            settings.paste_guard,
            "earlier native send warnings were lost"
        );
        assert_eq!(serde_json::to_vec(&settings).unwrap(), original);
    }

    #[test]
    fn every_masked_theme_flag_survives_native_reopen_unmask_and_undo() {
        let temp = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&temp).unwrap();
        let input = root.join("layers.mawpreset");
        let preview = |flags: serde_json::Value, previous: Option<&Profile>| {
            let preset = serde_json::json!({"format":"mawgram-preset-v1", "settings": flags});
            fs::write(&input, preset.to_string()).unwrap();
            preview_preset(&input)
                .unwrap()
                .review_against(previous)
                .unwrap()
        };
        for bits in 0..8 {
            let glass = bits & 1 != 0;
            let md3 = bits & 2 != 0;
            let base = bits & 4 != 0;
            let all = serde_json::json!({"maw_glass":glass,"md3":md3,"maw_base_md3":base});
            let plan = preview(all, None);
            let mut initial = Settings::default();
            assert!(initial.apply_change(
                None,
                Some(plan.profile()),
                false,
                plan.sparse_overrides(),
                true
            ));
            let checkpoint = serde_json::to_vec(&initial).unwrap();
            assert_eq!(initial.theme.style_flags(), (glass, md3, base));
            assert_eq!(
                wizard::imported(plan.profile()).style_flags(),
                (glass, md3, base)
            );
            for key in ["md3", "maw_glass", "maw_base_md3"] {
                for value in [false, true] {
                    let second = preview(serde_json::json!({(key):value}), Some(plan.profile()));
                    let mut active: Settings = serde_json::from_slice(&checkpoint).unwrap();
                    let expected = wizard::imported(second.profile());
                    let mut before = active.clone();
                    before.preview_change(Some(second.profile()), second.sparse_overrides(), true);
                    assert_eq!(before.theme.style_flags(), expected.style_flags());
                    assert!(active.apply_change(
                        Some(plan.profile()),
                        Some(second.profile()),
                        false,
                        second.sparse_overrides(),
                        true
                    ));
                    assert!(active.theme == before.theme);
                    assert_eq!(active.theme.mode, expected.mode);
                    assert_eq!(
                        active.theme.atmospheric_background(),
                        expected.atmospheric_background()
                    );
                    if second.profile() != plan.profile() {
                        assert!(active.apply_change(
                            Some(second.profile()),
                            Some(plan.profile()),
                            true,
                            None,
                            true
                        ));
                    }
                    assert_eq!(serde_json::to_vec(&active).unwrap(), checkpoint);
                }
            }
            for mode in Mode::ALL {
                let mut choice = initial.theme;
                choice.select_mode(mode);
                assert_eq!(
                    choice.style_flags(),
                    (
                        mode == Mode::Glass,
                        mode != Mode::Classic,
                        mode == Mode::Base
                    )
                );
                // MawGram's picker writes both with the style, so a profile
                // imported from its Telegram style gets them back here.
                let md3 = mode != Mode::Classic;
                assert_eq!((choice.md3_spring, choice.rounded_selection), (md3, md3));
            }
        }
    }

    #[test]
    fn first_run_replays_dependent_sparse_flags_after_restart() {
        let temp = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&temp).unwrap();
        let dest = root.join("selection");
        let input = root.join("sample.mawpreset");
        let mut in_memory = Settings::default();
        let mut previous = None;
        for flags in [
            r#"{"md3":false,"maw_glass":true,"maw_opt_static_md3e":true}"#,
            r#"{"maw_glass":false,"maw_opt_static_md3e":false}"#,
        ] {
            fs::write(
                &input,
                format!(r#"{{"format":"mawgram-preset-v1","settings":{flags}}}"#),
            )
            .unwrap();
            let plan = preview_preset(&input)
                .unwrap()
                .review_against(previous.as_ref())
                .unwrap();
            let current = plan.commit(&dest, &AtomicBool::new(false)).unwrap();
            in_memory.apply_change(
                previous.as_ref(),
                Some(&current),
                false,
                plan.sparse_overrides(),
                false,
            );
            previous = Some(current);
        }
        let mut after_restart = Settings::default();
        after_restart.restore_import(reopen(&dest).unwrap().as_ref());
        assert_eq!(
            (in_memory.theme.mode, in_memory.theme.motion),
            (after_restart.theme.mode, after_restart.theme.motion),
        );
    }

    #[test]
    fn restore_native_choices_across_sparse_preset_restart_retry_and_undo() {
        let temp = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&temp).unwrap();
        let dest = root.join("selection");
        let input = root.join("colors.mawpreset");
        fs::write(
            &input,
            br##"{"format":"mawgram-preset-v1","settings":{"maw_accent_color":"#BF7334"}}"##,
        )
        .unwrap();
        let mut settings = Settings::default();
        settings.theme.mode = Mode::Classic;
        settings.theme.night = Some(true);
        settings.theme.opacity = 77;
        settings.theme.shape = 6;
        settings.wallpaper = oblique_wallpaper::Settings::from_legacy(5, 24, 720);
        let original = serde_json::to_vec(&settings).unwrap();
        let plan = preview_preset(&input)
            .unwrap()
            .review_against(None)
            .unwrap();
        let sparse = plan.sparse_overrides().cloned().unwrap();
        let current = plan.commit(&dest, &AtomicBool::new(false)).unwrap();
        let mut retry = settings.clone();
        assert!(retry.apply_change(Some(&current), Some(&current), false, Some(&sparse), true));
        assert_eq!(retry.theme.accent, [191, 115, 52]);
        assert_eq!(retry.import_undo.len(), 1);
        assert!(retry.apply_change(Some(&current), None, true, None, true));
        assert_eq!(serde_json::to_vec(&retry).unwrap(), original);
        settings.apply_change(None, Some(&current), false, Some(&sparse), true);
        assert_eq!(settings.theme.accent, [191, 115, 52]);
        assert_eq!(settings.theme.mode, Mode::Classic);
        assert_eq!(settings.theme.shape, 6);
        assert_eq!(settings.theme.opacity, 77);
        assert!(settings.quick);
        assert_eq!(settings.theme.night, Some(true));
        assert_eq!(settings.wallpaper.style(), 5);
        settings.theme.shape = 7;
        let mut restored: Settings =
            serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        let selected = reopen(&dest).unwrap().unwrap();
        restored.apply_change(Some(&current), Some(&selected), false, Some(&sparse), true);
        assert_eq!(restored.theme.shape, 7);
        assert_eq!(restored.import_undo.len(), 1);
        let previous = rollback(&dest).unwrap();
        restored.apply_change(Some(&selected), previous.as_ref(), true, None, true);
        assert_eq!(serde_json::to_vec(&restored).unwrap(), original);
    }

    #[test]
    fn undo_keeps_a_theme_picked_after_a_preset_that_could_not_change_it() {
        let temp = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&temp).unwrap();
        let input = root.join("accent.mawpreset");
        let dst = root.join("import");
        let run = AtomicBool::new(false);
        fs::write(
            &input,
            r##"{"format":"mawgram-preset-v1","settings":{"maw_accent_color":"#865311"}}"##,
        )
        .unwrap();
        let plan = preview_preset(&input)
            .unwrap()
            .review_against(None)
            .unwrap();
        let now = plan.commit(&dst, &run).unwrap();
        for first_vault in [false, true] {
            let mut s = Settings::default();
            if first_vault {
                s.restore_import(Some(&now));
                s.prepare_first_undo(&mut [Ok(now.clone())].into_iter())
                    .unwrap();
            } else {
                assert!(s.apply_change(None, Some(&now), false, plan.sparse_overrides(), true));
            }
            s.theme.night = Some(true);
            let mut s: Settings = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
            let reviewed = s.undo_result().unwrap();
            assert!(s.apply_change(Some(&now), None, true, None, true));
            assert!(!reviewed.appearance_differs(&s));
            assert_eq!(s.theme.night, Some(true));
            assert_eq!(s.theme.accent, Theme::default().accent);
        }

        // A full v3 snapshot does choose the theme, so its undo restores it.
        let mut dark = Settings::default();
        dark.theme.night = Some(true);
        let file = root.join("dark.obliquepreset");
        oblique_migration::export_settings_to(&dark.appearance_profile(None).unwrap(), &file)
            .unwrap();
        let plan = preview_preset(&file)
            .unwrap()
            .review_against(Some(&now))
            .unwrap();
        let full = plan.commit(&dst, &run).unwrap();
        let mut s = Settings::default();
        s.theme.night = Some(false);
        assert!(s.apply_change(Some(&now), Some(&full), false, None, true));
        assert_eq!(s.theme.night, Some(true));
        assert!(s.apply_change(Some(&full), Some(&now), true, None, true));
        assert_eq!(s.theme.night, Some(false));
    }
}
