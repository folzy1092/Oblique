//! AvatarShapePath adapted from MawGram, extera/maw_glass.cpp at 005e8da.
//! GPL-3.0-or-later. The shape is painted by an antialiased radial fan.
use eframe::egui::{
    self, Color32, Mesh, Pos2, TextureHandle, Ui, Vec2,
    epaint::{Vertex, WHITE_UV},
    pos2, vec2,
};
use std::{
    f32::consts::{FRAC_PI_2, PI, TAU},
    sync::OnceLock,
};

pub const LABELS: [&str; 9] = [
    "Круг",
    "Скруглённый квадрат",
    "Квадрат",
    "Печенье",
    "Клевер",
    "Вспышка",
    "Солнце",
    "Пятиугольник",
    "Шестиугольник",
];

pub const MAX_CORNERS: u8 = 28;

pub fn default_corners(value: &u8) -> bool {
    *value == MAX_CORNERS
}

pub fn label(kind: u8, corners: u8) -> &'static str {
    if kind == 0 && corners < MAX_CORNERS {
        "Своя форма"
    } else {
        LABELS[usize::from(kind.min(8))]
    }
}

pub fn corner_control(ui: &mut Ui, theme: &mut crate::theme::Theme) -> bool {
    ui.label(label(theme.shape, theme.avatar_corners));
    if theme.shape != 0 {
        ui.weak("Чтобы настроить скругление, выберите первую форму.");
        return false;
    }
    ui.add(egui::Slider::new(&mut theme.avatar_corners, 0..=MAX_CORNERS).text("Скругление аватара"))
        .on_hover_text("От квадрата до круга. Остальные формы сохраняют свои очертания.")
        .changed()
}

fn rounded(radius: f32) -> Vec<Vec2> {
    let d = 1. - radius;
    let mut points = Vec::with_capacity(36);
    for (corner, center) in [vec2(d, d), vec2(-d, d), vec2(-d, -d), vec2(d, -d)]
        .into_iter()
        .enumerate()
    {
        if radius == 0. {
            points.push(center);
            continue;
        }
        for i in 0..=8 {
            points
                .push(center + Vec2::angled((corner as f32 + i as f32 / 8.) * FRAC_PI_2) * radius);
        }
    }
    points
}

// Keep explicit decorative shapes independent of the plain avatar radius.
// Cache only requested sizes, shared between list, profile and settings.
fn outline(kind: u8, corners: u8) -> &'static [Vec2] {
    static ROUNDED: [OnceLock<Vec<Vec2>>; MAX_CORNERS as usize] =
        [const { OnceLock::new() }; MAX_CORNERS as usize];
    if kind == 0 && corners < MAX_CORNERS {
        ROUNDED[corners as usize]
            .get_or_init(|| rounded(f32::from(corners) / f32::from(MAX_CORNERS)))
    } else {
        shape(kind)
    }
}

fn build(kind: usize) -> Vec<Vec2> {
    if matches!(kind, 1 | 2) {
        return rounded(if kind == 1 { 0.48 } else { 0.08 });
    }
    let mut points = Vec::with_capacity(96);
    match kind {
        3..=6 => {
            let (lobes, base, amp, phase, steps) = match kind {
                3 => (10., 0.92, 0.08, 0., 80),
                4 => (4., 0.84, 0.15, PI, 96),
                5 => (12., 0.87, 0.13, 0., 96),
                _ => (8., 0.90, 0.10, 0., 64),
            };
            for i in 0..steps {
                let angle = i as f32 * TAU / steps as f32;
                points.push(Vec2::angled(angle) * (base + amp * (angle * lobes + phase).cos()));
            }
        }
        7 | 8 => {
            let (sides, start) = if kind == 7 {
                (5, -FRAC_PI_2)
            } else {
                (6, -PI / 6.)
            };
            let vertex = |i| Vec2::angled(start + i as f32 * TAU / sides as f32) * 0.96;
            for i in 0..sides {
                let c = vertex(i);
                let a = c * 0.78 + vertex(i - 1) * 0.22;
                let b = c * 0.78 + vertex(i + 1) * 0.22;
                for j in 0..=6 {
                    let t = j as f32 / 6.;
                    points.push(a * (1. - t).powi(2) + c * (2. * t * (1. - t)) + b * t * t);
                }
            }
        }
        _ => {}
    }
    points
}

fn shape(kind: u8) -> &'static [Vec2] {
    static CACHE: OnceLock<[Vec<Vec2>; 9]> = OnceLock::new();
    CACHE
        .get_or_init(|| std::array::from_fn(build))
        .get(usize::from(kind))
        .map_or(&[], Vec::as_slice)
}

/// With a picture instead of one colour. Only the outline turns.
fn fan(
    points: &[Vec2],
    (center, r): (Pos2, f32),
    angle: f32,
    aa: f32,
    color: Color32,
    face: Option<&TextureHandle>,
) -> Mesh {
    let rotation = egui::emath::Rot2::from_angle(angle);
    let mut mesh = Mesh::with_texture(face.map_or(Default::default(), |face| face.id()));
    mesh.reserve_triangles(points.len() * 3);
    mesh.reserve_vertices(1 + points.len() * 2);
    // The middle of one which is not square.
    let part = face.map(|face| {
        let size = face.resolution_vec2();
        Vec2::splat(size.min_elem() / (2. * r)) / size
    });
    let mut vertex = |place: Vec2, color| {
        let uv = part.map_or(WHITE_UV, |part| pos2(0.5, 0.5) + place * part);
        let pos = center + place;
        mesh.vertices.push(Vertex { pos, uv, color });
    };
    vertex(Vec2::ZERO, color);
    for v in points {
        let dir = rotation * *v;
        vertex(dir * (r - aa * 0.5), color);
        vertex(dir * (r + aa * 0.5), Color32::TRANSPARENT);
    }
    for i in 0..points.len() as u32 {
        let a = 2 * i + 1;
        let b = 2 * ((i + 1) % points.len() as u32) + 1;
        mesh.add_triangle(0, a, b);
        mesh.add_triangle(a, a + 1, b);
        mesh.add_triangle(b, a + 1, b + 1);
    }
    mesh
}

pub fn draw(
    ui: &Ui,
    center: Pos2,
    r: f32,
    kind: u8,
    corners: u8,
    rotation: Option<crate::theme::Cadence>,
    color: Color32,
) {
    if !ui.is_rect_visible(egui::Rect::from_center_size(center, Vec2::splat(2. * r))) {
        return;
    }
    let points = outline(kind, corners);
    if points.is_empty() {
        ui.painter().circle_filled(center, r, color);
        return;
    }
    let angle = rotation.and_then(|rate| rate.request(ui)).unwrap_or(0.);
    let aa = 1. / ui.ctx().pixels_per_point();
    ui.painter()
        .add(fan(points, (center, r), angle, aa, color, None));
}

/// A square picture in the shape which the person has chosen.
pub fn picture(
    ui: &Ui,
    (center, r): (Pos2, f32),
    kind: u8,
    corners: u8,
    rotation: Option<crate::theme::Cadence>,
    face: &TextureHandle,
) {
    static CIRCLE: OnceLock<Vec<Vec2>> = OnceLock::new();
    if !ui.is_rect_visible(egui::Rect::from_center_size(center, Vec2::splat(2. * r))) {
        return;
    }
    let mut points = outline(kind, corners);
    let mut angle = 0.;
    if points.is_empty() {
        let point = |i| Vec2::angled(i as f32 * TAU / 64.);
        points = CIRCLE.get_or_init(|| (0..64).map(point).collect());
    } else {
        angle = rotation.and_then(|rate| rate.request(ui)).unwrap_or(0.);
    }
    let aa = 1. / ui.ctx().pixels_per_point();
    let mesh = fan(points, (center, r), angle, aa, Color32::WHITE, Some(face));
    // A corner which has turned out of the picture has nothing to show.
    let place = egui::Rect::from_center_size(center, Vec2::splat(2. * r + aa));
    match angle == 0. {
        true => ui.painter().add(mesh),
        false => ui.painter_at(place).add(mesh),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_avatar_slider_changes_only_the_radius() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut theme = crate::theme::Theme {
            shape: 0,
            ..Default::default()
        };
        let mut draw = |events| {
            let mut changed = false;
            let mut frame = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    changed |= corner_control(ui, &mut theme);
                },
            );
            frame.textures_delta.clear();
            (
                changed,
                frame.platform_output.accesskit_update.unwrap().nodes,
            )
        };
        let (changed, nodes) = draw(vec![]);
        assert!(!changed);
        let slider = nodes
            .iter()
            .find(|(_, n)| n.role() == egui::accesskit::Role::Slider)
            .unwrap()
            .1
            .bounds()
            .unwrap();
        let pos = egui::pos2(
            ((slider.x0 + slider.x1) * 0.5) as f32,
            ((slider.y0 + slider.y1) * 0.5) as f32,
        );
        let button = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Default::default(),
        };
        let changed = draw(vec![egui::Event::PointerMoved(pos), button(true)]).0;
        assert!(draw(vec![button(false)]).0 || changed);
        assert_eq!(theme.shape, 0);
        assert!((1..MAX_CORNERS).contains(&theme.avatar_corners));
    }

    #[test]
    fn plain_avatar_corners_are_bounded_and_do_not_replace_decorative_shapes() {
        assert!(outline(0, MAX_CORNERS).is_empty());
        assert_eq!(outline(0, 0).len(), 4);
        for corners in 0..MAX_CORNERS {
            for kind in 1..=8 {
                assert_eq!(outline(kind, corners), shape(kind));
            }
            let points = outline(0, corners);
            assert!(points.iter().all(|p| p.x.abs() <= 1. && p.y.abs() <= 1.));
            let mesh = fan(points, (Pos2::ZERO, 20.), PI, 1., Color32::BLUE, None);
            assert!(mesh.is_valid());
        }
    }

    #[test]
    fn all_shapes_are_bounded_simple_fans() {
        for kind in 1..=8 {
            let points = shape(kind);
            assert!(!points.is_empty());
            for i in 0..points.len() {
                let a = points[i];
                let b = points[(i + 1) % points.len()];
                assert!(a.length() > 0.65 && a.length() <= 1.5);
                assert!(a.x * b.y - a.y * b.x > 0.);
            }
            let mesh = fan(points, (Pos2::ZERO, 20.), PI, 1., Color32::WHITE, None);
            assert!(mesh.is_valid());
            assert_eq!(mesh.indices.len(), points.len() * 9);
        }
        assert!(shape(0).is_empty() && shape(255).is_empty());
    }
}

#[cfg(test)]
mod rotation_wakeups {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Beside the picture its outermost points would be drawn as stripes.
    #[test]
    fn a_turned_shape_shows_nothing_beside_the_picture() {
        let ctx = egui::Context::default();
        let image = egui::ColorImage::filled([160, 160], Color32::RED);
        let face = ctx.load_texture("face", image, Default::default());
        let place = egui::Rect::from_center_size(pos2(100., 100.), Vec2::splat(40.));
        let mut turned = 0;
        for (kind, step) in (1..=8).flat_map(|kind| (0..16).map(move |step| (kind, step))) {
            let input = egui::RawInput {
                focused: true,
                time: Some(1. + f64::from(step) / 2.),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let turns = Some(crate::theme::Cadence(60));
                let place = (place.center(), place.width() / 2.);
                picture(ui, place, kind, MAX_CORNERS, turns, &face);
            });
            out.textures_delta.clear();
            let of = |shape: &egui::epaint::ClippedShape| match &shape.shape {
                egui::Shape::Mesh(mesh) => Some((mesh.calc_bounds(), shape.clip_rect)),
                _ => None,
            };
            let (bounds, clip) = out.shapes.iter().find_map(of).unwrap();
            turned += usize::from(!place.expand(1.).contains_rect(bounds));
            let seen = bounds.intersect(clip);
            assert!(place.expand(1.).contains_rect(seen), "{kind} {step}");
        }
        assert!(turned > 0);
    }

    #[test]
    fn visible_avatar_grid_has_one_shared_wakeup_and_hidden_grid_has_none() {
        let ctx = egui::Context::default();
        ctx.options_mut(|o| o.max_passes = 1.try_into().unwrap());
        let samples = Arc::new(Mutex::new(Vec::new()));
        ctx.set_repaint_observer({
            let samples = samples.clone();
            move |info| samples.lock().unwrap().push(info.delay)
        });
        for (focused, hidden, expected) in
            [(true, false, 1usize), (false, false, 0), (true, true, 0)]
        {
            let mut input = egui::RawInput {
                focused,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(620., 620.),
                )),
                ..Default::default()
            };
            let vp = input.viewports.get_mut(&input.viewport_id).unwrap();
            vp.occluded = Some(hidden);
            vp.monitor_refresh_rate = Some(60.);
            let out = ctx.run_ui(input, |ui| {
                samples.lock().unwrap().clear();
                for n in 0..100 {
                    let c = egui::pos2(32. + 59. * (n % 10) as f32, 32. + 59. * (n / 10) as f32);
                    draw(
                        ui,
                        c,
                        18.,
                        4,
                        MAX_CORNERS,
                        Some(crate::theme::Cadence(144)),
                        Color32::BLUE,
                    );
                }
                let delays = samples.lock().unwrap();
                eprintln!(
                    "avatars=100 focused={focused} occluded={hidden} repaint_requests={}",
                    delays.len()
                );
                assert!(
                    delays
                        .iter()
                        .all(|delay| *delay == std::time::Duration::from_millis(16))
                );
                assert_eq!(delays.len(), expected);
            });
            out.drop_without_applying_deltas();
        }
    }
}
