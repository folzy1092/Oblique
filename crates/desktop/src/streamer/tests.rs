// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use crate::{
    chats,
    model::{Model, fixture},
    profile::Settings,
};
use eframe::egui::{Context, RawInput, Shape};
use oblique_telegram::{AccountId, MessageId, Scope};

mod screen;

const PEER: PeerId = PeerId(1);

fn with(bits: u32) -> Streamer {
    let mut mode = Streamer::default();
    mode.set(bits, true);
    mode
}

#[test]
fn defaults_match_the_original_and_unknown_bits_never_survive() {
    let set = Preferences::default();
    for (key, bit, _) in SWITCHES {
        assert_eq!(
            Streamer::default().switch(bit),
            set.bool(key).unwrap(),
            "{key}"
        );
    }
    assert_eq!(set.integer("streamer_capture"), Some(0));
    assert_eq!(Streamer::read(&set, None), Streamer::default());
    // Every switch has its own bit, and together with capture they fill ALL.
    let bits = SWITCHES.iter().fold(CAPTURE, |sum, (_, bit, _)| {
        assert!(bit.is_power_of_two() && sum & bit == 0);
        sum | bit
    });
    assert_eq!(bits, ALL);
    assert_eq!(u32::from(Streamer::from(u32::MAX)) & !ALL, 0);
    assert_eq!(Streamer::from(u32::MAX).capture_mode(), 2);
}

#[test]
fn the_list_follows_the_mode_and_other_places_need_everywhere_or_full() {
    let off = Streamer::default();
    assert_eq!(off.list(PEER, None), Hide::default());
    let list_only = with(MODE);
    assert!(list_only.list(PEER, None).all());
    assert_eq!(list_only.elsewhere(PEER, None), Hide::default());
    assert!(!list_only.authors());
    let wide = with(MODE | EVERYWHERE);
    assert!(wide.elsewhere(PEER, None).all() && wide.authors());
    // The other two switches do nothing while the mode is off.
    let idle = with(FULL | EVERYWHERE);
    assert_eq!(idle.elsewhere(PEER, None), Hide::default());
    assert!(!idle.authors() && !idle.captured());

    // Full hides everything, whatever the separate choices say.
    let mut full = with(MODE | FULL);
    full.set(PRIVATE | BOTS | GROUPS | CHANNELS, false);
    for peer in [PEER, PeerId(-100)] {
        assert!(full.list(peer, None).all() && full.elsewhere(peer, None).all());
    }
    assert!(full.authors());
}

#[test]
fn an_uncertain_kind_of_chat_is_hidden_when_either_kind_is() {
    let mut mode = with(MODE);
    mode.set(PRIVATE, false);
    assert!(mode.list(PEER, None).all());
    mode.set(BOTS, false);
    assert_eq!(mode.list(PEER, None), Hide::default());
    // Channels hide only the text by default, groups hide everything.
    for info in [GroupInfo::Partial, GroupInfo::Left, GroupInfo::Unavailable] {
        assert!(mode.list(PeerId(-7), Some(&info)).all());
    }
    let known = |kind| {
        GroupInfo::Active(oblique_telegram::GroupDetails {
            kind,
            members: None,
            role: None,
            protected: false,
            admin: Box::new([]),
            personal: None,
            defaults: None,
            community: false,
        })
    };
    assert!(mode.list(PeerId(-7), Some(&known(GroupKind::Group))).all());
    let channel = mode.list(PeerId(-7), Some(&known(GroupKind::Broadcast)));
    assert!(channel.text && !channel.name && !channel.avatar);
    mode.set(GROUPS, false);
    let group = mode.list(PeerId(-7), Some(&known(GroupKind::Supergroup)));
    assert_eq!(group, Hide::default());
    assert_eq!(
        mode.list(PeerId(-7), None),
        Hide {
            text: true,
            ..Default::default()
        }
    );
}

#[test]
fn a_warning_appears_only_when_something_hidden_becomes_visible() {
    let off = Streamer::default();
    let on = with(MODE);
    assert!(!off.reveals(on) && on.reveals(off));
    assert!(!on.reveals(with(MODE | EVERYWHERE)));
    assert!(with(MODE | EVERYWHERE).reveals(on));
    // Full already covers the separate switches.
    assert!(!with(MODE | EVERYWHERE).reveals(with(MODE | FULL)));
    let mut captured = on;
    captured.set_capture_mode(1);
    assert!(captured.reveals(on) && !on.reveals(captured));
    let mut stronger = on;
    stronger.set_capture_mode(2);
    assert!(!captured.reveals(stronger));
}

#[test]
fn undo_restores_only_the_choices_that_the_import_changed() {
    let before = Streamer::default();
    let mut after = before;
    after.set(CHANNELS & NAMES, true);
    after.set_capture_mode(1);
    let changed = before.changes(after);
    assert_eq!(changed, Changes(CHANNELS & NAMES | CAPTURE));
    // The user turned the mode on after the import.
    let mut now = after;
    now.set(MODE, true);
    let undone = now.with(changed, before);
    assert!(undone.on() && !undone.switch(CHANNELS & NAMES));
    assert_eq!(undone.capture_mode(), 0);
    assert!(before.changes(before).is_empty());
}

fn synthetic() -> Model {
    let mut m = Model::new(Scope {
        account: AccountId(1),
        generation: 1,
    });
    fixture::load(&mut m, 3, 4);
    for (i, d) in m.dialogs.iter_mut().enumerate() {
        d.title = format!("Имя-секрет-{i}");
        d.preview = format!("Превью-секрет-{i}");
    }
    let t = m.timelines.get_mut(&PEER).unwrap();
    t.passive = true;
    for row in &mut t.rows {
        row.text = format!("Текст-секрет\nвторая строка {}", row.id.0);
    }
    m
}

/// Everything readable in one frame: painted text and accessibility labels.
fn readable(m: &mut Model, s: &mut Settings) -> (Vec<String>, usize) {
    let ctx = Context::default();
    ctx.enable_accesskit();
    let p = s.theme.palette(false);
    let mut text = Vec::new();
    let mut bars = 0;
    for _ in 0..2 {
        text.clear();
        bars = 0;
        let frame = ctx.run_ui(
            RawInput {
                focused: true,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1180., 760.))),
                ..Default::default()
            },
            |ui| {
                p.apply(ui);
                chats::render(ui, m, s, p, &mut Default::default());
            },
        );
        for shape in &frame.shapes {
            match &shape.shape {
                Shape::Text(t) => text.push(t.galley.text().to_owned()),
                Shape::Rect(r) if r.rect.height() == 10. => bars += 1,
                _ => {}
            }
        }
        let tree = frame.platform_output.accesskit_update.as_ref().unwrap();
        for (_, node) in &tree.nodes {
            text.extend(node.label().map(str::to_owned));
            text.extend(node.value().map(str::to_owned));
            text.extend(node.description().map(str::to_owned));
        }
        frame.drop_without_applying_deltas();
    }
    (text, bars)
}

#[test]
fn hidden_names_previews_and_messages_reach_neither_the_paint_nor_the_accessibility_tree() {
    let mut m = synthetic();
    let mut s = Settings {
        quick: true,
        profile: true,
        ..Default::default()
    };
    let has = |text: &[String], part: &str| text.iter().any(|line| line.contains(part));

    let (text, bars) = readable(&mut m, &mut s);
    for part in ["Имя-секрет", "Превью-секрет", "Текст-секрет"] {
        assert!(has(&text, part), "{part}");
    }
    assert_eq!(bars, 0);

    // The mode alone hides the list. The open chat keeps its title and text.
    s.theme.streamer.set(MODE, true);
    let (text, bars) = readable(&mut m, &mut s);
    assert!(!has(&text, "Превью-секрет") && has(&text, "Текст-секрет"));
    assert!(!has(&text, "Имя-секрет-1") && has(&text, "Имя-секрет-0"));
    assert!(bars >= 6);

    for bit in [EVERYWHERE, FULL] {
        let mut s = s.clone();
        s.theme.streamer.set(bit, true);
        let (text, _) = readable(&mut m, &mut s);
        assert!(!has(&text, "секрет"), "{text:?}");
        assert!(has(&text, HIDDEN) && has(&text, "Скрытое сообщение"));
    }
    assert!(!asked(&m));
}

/// The details ask for the list of contacts by themselves, and nothing else.
fn asked(m: &Model) -> bool {
    use oblique_telegram::Command::{Contacts, Profile};
    let automatic = |command: &_| matches!(command, Contacts { .. } | Profile { .. });
    !m.commands.iter().all(automatic)
}

#[test]
fn hiding_text_keeps_the_size_and_position_of_every_message() {
    let mut m = synthetic();
    let mut s = Settings::default();
    readable(&mut m, &mut s);
    let measure = |m: &Model| {
        let t = &m.timelines[&PEER];
        (0..=t.rows.len())
            .map(|i| t.heights.top(i))
            .collect::<Vec<_>>()
    };
    let before = measure(&m);
    s.theme.streamer.set(MODE | FULL, true);
    readable(&mut m, &mut s);
    assert_eq!(measure(&m), before);
    assert!(
        m.timelines[&PEER]
            .rows
            .iter()
            .any(|row| row.id == MessageId(1))
    );
}

#[test]
fn the_secret_confirmation_hides_the_name_of_its_chat() {
    let ctx = Context::default();
    let mut m = synthetic();
    m.update_composer(&ctx, PEER, "pin=0000".into());
    m.request_send(PEER);
    for (bits, hidden) in [(0, false), (MODE | FULL, true)] {
        let mut s = Settings::default();
        s.theme.streamer.set(bits, true);
        let p = s.theme.palette(false);
        let mut text = Vec::new();
        for _ in 0..2 {
            let input = RawInput {
                focused: true,
                ..Default::default()
            };
            let frame = ctx.run_ui(input, |ui| crate::paste_guard::confirm(ui, &mut m, true, p));
            text = frame
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    Shape::Text(t) => Some(t.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
            frame.drop_without_applying_deltas();
        }
        let title = text.iter().find(|line| line.contains("Аккаунт №1"));
        let title = title.expect("the window is open");
        assert_eq!(title.contains(HIDDEN), hidden, "{title}");
        assert_eq!(title.contains("Имя-секрет"), !hidden, "{title}");
    }
}

#[test]
fn window_protection_is_requested_once_per_change() {
    let ctx = Context::default();
    let mut mode = with(MODE);
    let frame = |mode: Streamer| {
        let output = ctx.run_ui(RawInput::default(), |ui| mode.protect(ui.ctx()));
        let sent: Vec<_> = output
            .viewport_output
            .values()
            .flat_map(|v| &v.commands)
            .filter_map(|c| match c {
                ViewportCommand::ContentProtected(on) => Some(*on),
                _ => None,
            })
            .collect();
        output.drop_without_applying_deltas();
        sent
    };
    assert!(frame(mode).is_empty());
    mode.set_capture_mode(2);
    assert_eq!(frame(mode), [true]);
    assert!(frame(mode).is_empty());
    mode.turn_off();
    assert_eq!(frame(mode), [false]);
    assert!(frame(mode).is_empty());
}

#[test]
fn settings_written_before_this_feature_stay_byte_identical() {
    let old = serde_json::to_value(crate::theme::Theme::default()).unwrap();
    assert!(old.get("streamer").is_none());
    let mut theme = crate::theme::Theme::default();
    theme.streamer.set(MODE | CHANNELS, true);
    let saved = serde_json::to_string(&theme).unwrap();
    let loaded: crate::theme::Theme = serde_json::from_str(&saved).unwrap();
    assert!(loaded == theme);
    // A bare number from a newer build loads without its unknown switches.
    let newer = saved.replace(
        &format!("\"streamer\":{}", u32::from(theme.streamer)),
        &format!("\"streamer\":{}", u32::from(theme.streamer) | 1 << 30),
    );
    assert_ne!(newer, saved);
    assert!(serde_json::from_str::<crate::theme::Theme>(&newer).unwrap() == theme);
}

#[test]
fn a_preset_changes_only_its_own_choices_and_undo_never_reveals_later_ones() {
    use oblique_migration::preview_preset;
    let tmp = tempfile::tempdir().unwrap();
    let path = crate::lab_dir(&tmp).unwrap().join("sparse.mawpreset");
    let plan = |field: &str| {
        let text = format!(r#"{{"format":"mawgram-preset-v1","settings":{{{field}}}}}"#);
        std::fs::write(&path, text).unwrap();
        preview_preset(&path).unwrap().review_against(None).unwrap()
    };
    for (field, bits, record) in [
        (r#""maw_glass_radius":12"#, 0, false),
        (r#""streamer_channels_name":true"#, CHANNELS & NAMES, true),
        (r#""streamer_capture":2"#, 2 << 15, true),
    ] {
        let plan = plan(field);
        let mut active = Settings::default();
        let sparse = plan.sparse_overrides();
        assert!(active.apply_change(None, Some(plan.profile()), false, sparse, true));
        assert_eq!(u32::from(active.theme.streamer), DEFAULT | bits, "{field}");
        // The mode is turned on by hand after the import, then a restart.
        active.theme.streamer.set(MODE | EVERYWHERE, true);
        let stored = serde_json::to_value(&active).unwrap();
        let step = &stored["import_undo"][0];
        assert_eq!(step.get("restore_streamer").is_some(), record);
        let mut active: Settings = serde_json::from_value(stored).unwrap();
        let shown = active.undo_result().unwrap().theme.streamer;
        assert!(active.apply_change(Some(plan.profile()), None, true, None, true));
        assert_eq!(active.theme.streamer, with(MODE | EVERYWHERE));
        assert_eq!(shown, active.theme.streamer);
    }
    // A set about something else must not end a mode which is already on.
    let plan = plan(r#""maw_glass_radius":12"#);
    let mut active = Settings::default();
    active.theme.streamer.set(MODE | EVERYWHERE, true);
    active.theme.streamer.set_capture_mode(2);
    let before = active.theme.streamer;
    let sparse = plan.sparse_overrides();
    assert!(active.apply_change(None, Some(plan.profile()), false, sparse, true));
    assert_eq!(active.theme.streamer, before);
}

#[test]
fn every_switch_survives_an_export_and_a_full_import() {
    for (key, bit, _) in SWITCHES {
        let mut source = Settings::default();
        let value = !source.theme.streamer.switch(bit);
        source.theme.streamer.set(bit, value);
        source.theme.streamer.set_capture_mode(1);
        let profile = source.appearance_profile(None).unwrap();
        assert_eq!(profile.bool(key), Some(value), "{key}");
        assert_eq!(profile.integer("streamer_capture"), Some(1));
        let mut restored = Settings::default();
        restored.restore_import(Some(&profile));
        assert_eq!(restored.theme.streamer, source.theme.streamer, "{key}");
    }
}

/// Two imports and a cold start. The journal is replayed before the first save.
#[test]
fn undo_after_a_replayed_journal_keeps_later_choices() {
    use oblique_migration::{MawGramVersion, preview_mawgram, preview_preset};
    let tmp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&tmp).unwrap();
    let (tdata, imports) = (root.join("tdata"), root.join("import"));
    std::fs::create_dir(&tdata).unwrap();
    std::fs::write(
        tdata.join("extera.json"),
        r#"{"streamer_mode":true,"streamer_everywhere":true}"#,
    )
    .unwrap();
    let keep = std::sync::atomic::AtomicBool::new(false);
    let plan = preview_mawgram(&tdata, MawGramVersion::V0_7_0).unwrap();
    let plan = plan.review_against(None).unwrap();
    let first = plan.commit(&imports, &keep).unwrap();
    let preset = root.join("next.mawpreset");
    std::fs::write(
        &preset,
        r#"{"format":"mawgram-preset-v1","settings":{"streamer_everywhere":false}}"#,
    )
    .unwrap();
    let plan = preview_preset(&preset).unwrap();
    let plan = plan.review_against(Some(&first)).unwrap();
    let second = plan.commit(&imports, &keep).unwrap();

    let mut s = Settings::default();
    assert!(s.apply_change(None, Some(&second), false, None, false));
    let mut history = vec![Ok(second.clone()), Ok(first.clone())].into_iter();
    s.prepare_first_undo(&mut history).unwrap();
    assert!(s.theme.streamer.on() && !s.theme.streamer.switch(EVERYWHERE));
    s.theme.streamer.set(PRIVATE & TEXTS, false);
    assert!(s.apply_change(Some(&second), Some(&first), true, None, true));
    assert!(s.theme.streamer.on() && s.theme.streamer.switch(EVERYWHERE));
    assert!(!s.theme.streamer.switch(PRIVATE & TEXTS));
    let shown = s.undo_result().unwrap().theme.streamer;
    assert!(s.theme.streamer.reveals(shown));
    assert!(s.apply_change(Some(&first), None, true, None, true));
    assert_eq!(s.theme.streamer, shown);
    assert!(!shown.on() && !shown.switch(PRIVATE & TEXTS));

    // The first undo may also come before the first save. The next one still
    // has to end what the remaining import turned on.
    let mut s = Settings::default();
    assert!(s.apply_change(None, Some(&second), false, None, false));
    assert!(s.apply_change(Some(&second), Some(&first), true, None, false));
    assert!(s.theme.streamer.on() && s.theme.streamer.switch(EVERYWHERE));
    assert!(s.apply_change(Some(&first), None, true, None, true));
    assert!(s.theme.streamer.is_default());
}
