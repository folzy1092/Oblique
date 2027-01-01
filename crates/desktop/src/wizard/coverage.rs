// SPDX-License-Identifier: GPL-3.0-or-later
//! Count explicit, schema-checked overrides. A binding is not a promise that
//! the current mode shows it or that its value differs from the default.
use crate::theme::DoubleClick;
use eframe::egui;
use oblique_migration::Preferences;

fn bound(key: &str) -> bool {
    matches!(
        key,
        "maw_glass"
            | "md3"
            | "maw_base_md3"
            | "maw_accent_color"
            | "maw_rail_compact"
            | "maw_quick_bar_enabled"
            | "maw_quick_bar_show_names"
            | "maw_hide_chatlist_avatars"
            | "maw_avatar_shape"
            | "avatar_corners"
            | "name_accent"
            | "disable_number_rounding"
            | "folder_counter"
            | "hide_all_chats"
            | "maw_avatar_rotate"
            | "maw_glass_radius"
            | "maw_glass_bubble_opacity"
            | "maw_glass_opacity"
            | "maw_opt_static_md3e"
            | "maw_opt_pause_bg"
            | "maw_opt_lite_glass"
            | "maw_anim_hover"
            | "md3_expressive"
            | "md3_rounded_selection"
            | "maw_studio_bg_style"
            | "maw_studio_bg_fps"
            | "maw_studio_bg_res"
            | "time_with_seconds"
            | "chars_counter"
            | "edited_icon"
            | "remove_message_tail"
            | "maw_anim_enabled"
            | "maw_anim_intensity"
            | "maw_anim_speed"
            | "maw_anim_fps"
            | "maw_glass_border"
            | "maw_glass_unified_bg"
            | "maw_rail_items"
            | "maw_rail_bottom_items"
            | "maw_rail_nav_pos"
            | "maw_rail_show_theme"
            | "double_click_incoming"
            | "double_click_outgoing"
            | "exd_paste_guard"
            | "exd_shot_background"
            | "exd_shot_hide_date"
            | "exd_shot_theme"
            | "streamer_capture"
    ) || crate::streamer::SWITCHES
        .iter()
        .any(|(name, ..)| *name == key)
}

fn supported(set: &Preferences, key: &str) -> bool {
    match key {
        "double_click_incoming" | "double_click_outgoing" => {
            DoubleClick::from_legacy(set.integer(key).unwrap_or(5))
                .available(key == "double_click_outgoing")
        }
        _ => bound(key),
    }
}

pub(super) fn explain(ui: &mut egui::Ui, set: &Preferences) {
    let (used, stored): (Vec<_>, Vec<_>) = set.explicit_keys().partition(|key| supported(set, key));
    ui.label(format!(
        "Параметров с поддержкой в интерфейсе — {}. Только сохранение — {}.",
        used.len(),
        stored.len()
    ));
    ui.weak("Учтены явные значения этого набора, включая совпадения с исходными настройками. Часть эффектов зависит от режима оформления. На боковой панели видны только доступные команды.");
    for (title, keys) in [
        ("С поддержкой в Oblique", used),
        ("Сохранены без применения", stored),
    ] {
        if !keys.is_empty() {
            ui.collapsing(title, |ui| {
                super::saved_values(ui, set, keys);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_matches_the_reviewed_inventory_for_every_typed_key() {
        let mut count = 0;
        for row in include_str!("../../../../MIGRATION_MATRIX.tsv")
            .lines()
            .skip(1)
        {
            let fields: Vec<_> = row.split('\t').collect();
            if fields[17] != "map" || !fields[0].starts_with("CFG.") {
                continue;
            }
            let reason = fields[18];
            assert_eq!(
                bound(fields[1]),
                !(reason.contains("typed data only") || reason.contains("inert only")),
                "{}",
                fields[1]
            );
            count += 1;
        }
        assert_eq!(count, Preferences::supported_keys().len());
        assert_eq!(
            Preferences::supported_keys().filter(|k| bound(k)).count(),
            63
        );
    }
}
