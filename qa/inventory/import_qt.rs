// SPDX-License-Identifier: GPL-3.0-or-later
//! This probe runs inside the private namespace prepared by legacy_probe.py.
use oblique_migration::{
    AuthStatus, MawGramVersion, Style, preview_mawgram, preview_preset, reopen, rollback,
};
use std::{fs, path::Path, sync::atomic::AtomicBool};

fn main() {
    let expected = [
        Style::GlassMd3e,
        Style::Md3e,
        Style::BaseMd3,
        Style::Telegram,
    ];
    for (index, style) in expected.into_iter().enumerate() {
        let root = Path::new("/qt").join(index.to_string());
        let data = root.join("tdata");
        let config = data.join("extera.json");
        let preset = data.join("exd_presets.json");
        let before = (fs::read(&config).unwrap(), fs::read(&preset).unwrap());
        let plan = preview_mawgram(&data, MawGramVersion::V0_7_0).unwrap();
        assert_eq!(plan.summary().auth, AuthStatus::Unsupported);
        assert_eq!(plan.summary().accounts, 0);
        assert!(plan.summary().skipped > 0);
        assert!(plan.summary().skipped_by_class.unwrap().other > 0);
        let p = plan.profile();
        assert_eq!(p.style(), style);
        assert_eq!(p.accent(), [0x99, 0x66, 0x33]);
        assert_eq!(p.integer("maw_anim_fps"), Some(180));
        assert_eq!(p.integer("maw_avatar_shape"), Some(8));
        assert_eq!(p.bool("cat_notify"), Some(true));
        assert_eq!(p.integer("exd_shot_theme"), Some(2));
        assert_eq!(p.bool("maw_quick_bar_enabled"), Some(true));
        assert_eq!(p.bool("fixture_unknown_switch"), None);
        assert_eq!(p.presets().len(), 1);
        assert_eq!(p.presets()[0].style(), style);
        let shared = preview_preset(&root.join("synthetic.mawpreset")).unwrap();
        assert_eq!(shared.profile().style(), style);
        assert_eq!(shared.profile().integer("maw_anim_fps"), Some(180));
        let dest = Path::new("/tmp").join(format!("oblique-{index}"));
        plan.commit(&dest, &AtomicBool::new(false)).unwrap();
        assert!(reopen(&dest).unwrap().as_ref() == Some(p));
        // MawGram's exported preset omits preferences outside AllowedRules.
        // ApplySafe leaves those overrides and the saved collection alone.
        assert!(
            !shared
                .profile()
                .preferences()
                .contains_explicit("cat_notify")
        );
        let overlay = shared.review_against(Some(p)).unwrap();
        assert!(overlay.summary().retained > 0);
        assert_eq!(overlay.profile().bool("cat_notify"), Some(true));
        assert_eq!(overlay.profile().integer("exd_shot_theme"), Some(2));
        assert_eq!(overlay.profile().presets().len(), 1);
        overlay.commit(&dest, &AtomicBool::new(false)).unwrap();
        assert!(reopen(&dest).unwrap().as_ref() == Some(overlay.profile()));
        assert!(rollback(&dest).unwrap().as_ref() == Some(p));
        assert!(rollback(&dest).unwrap().is_none());
        assert!(reopen(&dest).unwrap().is_none());
        let after = (fs::read(&config).unwrap(), fs::read(&preset).unwrap());
        assert!(before == after);
    }
    println!(
        "Qt source → Rust: four styles, sparse JSON, local and portable presets, reopen and rollback passed"
    );
}
