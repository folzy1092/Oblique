use super::*;
use egui::{Context, Event, FullOutput, PointerButton, Pos2, RawInput, Shape, ViewportId, vec2};
use std::cell::Cell;

const ACCENT: [u8; 3] = [166, 151, 156];

#[test]
fn legacy_values_are_bounded_and_unknown_effects_are_inert() {
    let defaults = Settings::default();
    assert!(!defaults.is_active());
    assert_eq!((defaults.fps(), defaults.resolution()), (30, 1024));
    assert_eq!(serde_json::from_str::<Settings>("{}").unwrap(), defaults);
    for style in [i64::MIN, -2, 7, i64::MAX] {
        assert!(!Settings::from_legacy(style, 30, 1024).is_active());
    }
    for style in -1..=6 {
        let mut s = Settings::from_legacy(style, 45, 1280);
        s.set_still(true);
        assert_eq!(i64::from(s.style()), style);
        let encoded = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&encoded).unwrap(), s);
    }
    let settings =
        serde_json::from_str::<Settings>(r#"{"style":4,"fps":-10000,"resolution":3000000000}"#)
            .unwrap();
    assert_eq!((settings.fps(), settings.resolution()), (10, 1920));
    let fast = Settings::from_legacy(2, i64::MAX, i64::MIN);
    assert_eq!((fast.fps(), fast.resolution()), (120, 480));
    for json in [
        r#"{"source":"glsl"}"#,
        r#"{"style":4.25}"#,
        r#"{"fps":false}"#,
    ] {
        assert!(serde_json::from_str::<Settings>(json).is_err());
    }
}

#[test]
fn session_random_is_stable_and_all_effect_ids_match() {
    let app = Wallpaper::default();
    let random = Settings::from_legacy(-1, 30, 1024);
    for (i, effect) in Effect::ALL.iter().enumerate() {
        let s = Settings::from_legacy(i as i64 + 1, 30, 1024);
        assert_eq!(s.effect(app.random), Some(*effect));
        assert_eq!(random.effect(app.random), Some(app.random));
    }
}

#[test]
fn physical_sizes_include_dpi_caps_and_legacy_minima() {
    let rect = |w, h| Rect::from_min_size(Pos2::ZERO, vec2(w, h));
    assert_eq!(size(rect(640., 360.), 1.25, 1024), Some([800, 450]));
    assert_eq!(size(rect(640., 360.), 2., 1024), Some([1024, 576]));
    assert_eq!(size(rect(1440., 2560.), 1.5, 720), Some([405, 720]));
    assert_eq!(size(rect(1., 2.), 1., 480), Some([64, 48]));
    assert_eq!(size(rect(0., 1.), 1., 720), None);
    assert_eq!(size(rect(f32::INFINITY, 1.), 2., 1920), None);
    assert_eq!(size(rect(1., 1.), f32::NAN, 1920), None);
}

#[test]
fn high_refresh_and_split_paints_do_not_accelerate_animation() {
    for fps in [10, 15, 24, 30, 45, 60, 120] {
        let mut clock = Clock::default();
        let mut ticks = 0;
        let mut last = 0.;
        for frame in 0..=3600 {
            let t = frame as f64 / 360.;
            let (phase, delay) = clock.tick(t, fps, true);
            assert!(delay.is_some_and(|dt| !dt.is_zero() && dt <= Duration::from_millis(100)));
            if phase != last {
                ticks += 1;
                last = phase;
            }
            assert_eq!(clock.tick(t, fps, true).0, phase);
        }
        assert_eq!(ticks, 10 * fps);
        assert!((clock.phase - 10. * std::f64::consts::TAU / 18.).abs() < 0.04);
        assert_eq!(clock.tick(10.1, fps, false), (last, None));
        assert_eq!(clock.tick(120., fps, true).0, last);
        assert_eq!(clock.tick(f64::NAN, fps, true), (last, None));
    }
}

fn screen() -> Rect {
    Rect::from_min_size(Pos2::ZERO, vec2(420., 900.))
}

fn frame(
    settings: Settings,
    motion: bool,
    rect: Rect,
    minimized: bool,
    occluded: bool,
    focused: bool,
) -> (usize, Duration) {
    let mut wp = Wallpaper::default();
    let ctx = Context::default();
    let mut last = (0, Duration::ZERO);
    for frame in 0..5 {
        let mut input = RawInput {
            time: Some(frame as f64 / 60.),
            screen_rect: Some(screen()),
            focused,
            ..Default::default()
        };
        let viewport = input.viewports.get_mut(&ViewportId::ROOT).unwrap();
        viewport.minimized = Some(minimized);
        viewport.occluded = Some(occluded);
        let mut output = ctx.run_ui(input, |ui| {
            wp.paint(ui, rect, &settings, ACCENT, true, motion)
        });
        output.textures_delta.clear();
        last = (
            output
                .shapes
                .iter()
                .filter(|s| matches!(s.shape, Shape::Callback(_)))
                .count(),
            output.viewport_output[&ViewportId::ROOT].repaint_delay,
        );
    }
    last
}

#[test]
fn hidden_inactive_and_reduced_motion_views_do_not_tick() {
    let mut s = Settings::from_legacy(4, 30, 1024);
    let offscreen = screen().translate(vec2(0., 950.));
    let idle = (0, Duration::MAX);
    assert_eq!(
        frame(Settings::default(), true, screen(), false, false, true),
        idle
    );
    assert_eq!(frame(s, true, screen(), true, false, true), idle);
    assert_eq!(frame(s, true, screen(), false, true, true), idle);
    assert_eq!(frame(s, true, offscreen, false, false, true), idle);
    assert_eq!(
        frame(s, true, screen(), false, false, false),
        (1, Duration::MAX)
    );
    assert_eq!(
        frame(s, false, screen(), false, false, true),
        (1, Duration::MAX)
    );
    let (callbacks, delay) = frame(s, true, screen(), false, false, true);
    assert_eq!(callbacks, 1);
    assert!(delay > Duration::ZERO && delay <= Duration::from_millis(34));
    // An inactive window animates only by choice, a hidden one never does.
    s.set_pause(false);
    let (_, delay) = frame(s, true, screen(), false, false, false);
    assert!(delay <= Duration::from_millis(34));
    assert_eq!(frame(s, true, screen(), true, false, false), idle);
    assert_eq!(frame(s, true, screen(), false, true, false), idle);
    // Both clocks last ticked on the frame at 67 ms.
    let mut fast = Settings::from_legacy(4, 60, 1024);
    assert!(frame(fast, true, screen(), false, false, true).1 <= Duration::from_millis(17));
    fast.set_lite(true);
    assert!(frame(fast, true, screen(), false, false, true).1 > Duration::from_millis(30));
    s.set_still(true);
    assert_eq!(
        frame(s, true, screen(), false, false, true),
        (1, Duration::MAX)
    );
}

#[test]
fn lite_limits_the_work_and_keeps_the_chosen_values() {
    let mut s = Settings::from_legacy(3, 60, 1600);
    assert_eq!(s.limits(), (1600, 60));
    s.set_lite(true);
    assert_eq!((s.limits(), s.fps(), s.resolution()), ((720, 20), 60, 1600));
    assert_eq!(s.still_edge(), 1600);
    let mut low = Settings::from_legacy(3, 15, 480);
    low.set_lite(true);
    assert_eq!((low.limits(), low.still_edge()), ((480, 15), 960));
    // Records written before these choices keep their meaning, and unchanged
    // defaults are not written.
    let old = r#"{"style":3,"fps":60,"resolution":1600,"still":false}"#;
    let read: Settings = serde_json::from_str(old).unwrap();
    assert!(read.pause() && !read.lite());
    assert_eq!(serde_json::to_string(&read).unwrap(), old);
    s.set_pause(false);
    let bytes = serde_json::to_vec(&s).unwrap();
    assert_eq!(serde_json::from_slice::<Settings>(&bytes).unwrap(), s);
}

struct Picker {
    ctx: Context,
    wp: Wallpaper,
    settings: Settings,
    time: f64,
}

impl Picker {
    fn draw(&mut self, events: Vec<Event>) -> (FullOutput, bool) {
        self.time += 0.3;
        let input = RawInput {
            screen_rect: Some(screen()),
            events,
            time: Some(self.time),
            ..Default::default()
        };
        let mut changed = false;
        let mut out = self.ctx.run_ui(input, |ui| {
            changed |= self
                .wp
                .settings_ui(ui, &mut self.settings, ACCENT, true, true);
        });
        out.textures_delta.clear();
        (out, changed)
    }

    fn click(&mut self, label: &str) -> bool {
        self.draw(vec![]);
        let (out, _) = self.draw(vec![]);
        let pos = out
            .shapes
            .iter()
            .find_map(|s| {
                if let Shape::Text(text) = &s.shape
                    && text.galley.text() == label
                {
                    Some(text.pos + text.galley.rect.center().to_vec2())
                } else {
                    None
                }
            })
            .unwrap_or_else(|| panic!("Missing {label}"));
        let button = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Default::default(),
        };
        self.draw(vec![Event::PointerMoved(pos), button(true)]);
        self.draw(vec![button(false)]).1
    }
}

#[test]
fn real_settings_ui_changes_preview_fps_resolution_and_stillness() {
    let mut picker = Picker {
        ctx: Context::default(),
        wp: Wallpaper::default(),
        settings: Settings::default(),
        time: 0.,
    };
    assert!(!picker.click("Анимированные обои"));
    assert!(picker.click("Шёлковые нити"));
    assert_eq!(picker.settings.style(), 2);
    let preview = picker.draw(vec![]).0;
    assert!(
        preview
            .shapes
            .iter()
            .any(|s| matches!(s.shape, Shape::Callback(_)))
    );
    assert!(picker.click("1280"));
    assert!(picker.click("45"));
    assert_eq!(picker.settings, Settings::from_legacy(2, 45, 1280));
    assert!(picker.click(Settings::LITE));
    assert!(picker.click(Settings::PAUSE));
    assert!(picker.settings.lite() && !picker.settings.pause());
    assert!(picker.click("Неподвижный фон"));
    assert!(picker.settings.still());
    assert!(picker.click("Случайно"));
    assert_eq!(picker.settings.style(), -1);
    assert!(picker.click("Выкл."));
    assert!(!picker.settings.is_active());
    assert!(
        !picker
            .draw(vec![])
            .0
            .shapes
            .iter()
            .any(|s| matches!(s.shape, Shape::Callback(_)))
    );
}

#[test]
fn cpu_frames_are_distinct_deterministic_and_accent_responsive() {
    let mut results = Vec::new();
    for effect in Effect::ALL {
        for dark in [false, true] {
            let scene = Scene {
                effect,
                dark,
                size: [96, 64],
                accent: [215, 92, 45],
            };
            let draw = |s| cpu::render(s, || false).unwrap();
            let image = draw(scene);
            assert_eq!(image, draw(scene));
            let different = draw(Scene {
                accent: [63, 105, 207],
                ..scene
            });
            assert_ne!(image.pixels(), different.pixels());
            assert!(image.pixels().iter().all(|p| p.a() == 255));
            assert!(image.pixels().windows(2).any(|p| p[0] != p[1]));
            assert!(!results.contains(&image));
            results.push(image);
        }
    }
}

#[test]
fn cpu_checks_dimensions_and_cancels_between_scanlines() {
    let scene = Scene {
        effect: Effect::Ribbons,
        size: [64, 48],
        dark: false,
        accent: ACCENT,
    };
    for size in [[0, 1], [1, 0], [1921, 1], [1, usize::MAX]] {
        assert!(cpu::render(Scene { size, ..scene }, || false).is_none());
    }
    let checks = Cell::new(0);
    assert!(
        cpu::render(scene, || {
            checks.set(checks.get() + 1);
            checks.get() == 4
        })
        .is_none()
    );
    assert_eq!(checks.get(), 4);
}

#[test]
fn contextless_shutdown_is_idempotent() {
    let mut wp = Wallpaper::default();
    wp.on_exit(None);
    wp.on_exit(None);
}

#[test]
fn fractional_refresh_ratios_keep_the_requested_average_rate() {
    for (refresh, fps) in [(60, 24), (60, 45), (120, 45), (180, 24), (180, 60)] {
        let mut clock = Clock::default();
        let mut last = 0.;
        let mut ticks = 0;
        for frame in 0..=refresh * 8 {
            let now = f64::from(frame) / f64::from(refresh);
            let (phase, _) = clock.tick(now, fps, true);
            if phase != last {
                ticks += 1;
                last = phase;
            }
        }
        assert_eq!(ticks, 8 * fps);
        assert_eq!(clock.tick(500., fps, true).0, last);
    }
}
