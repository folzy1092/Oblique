//! AvatarShapePath adapted from MawGram, extera/maw_glass.cpp at 005e8da.
//! GPL-3.0-or-later. The shape is painted by an antialiased radial fan.
use eframe::egui::{self, Color32, Mesh, Pos2, Ui, Vec2, vec2};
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

fn build(kind: usize) -> Vec<Vec2> {
    let mut points = Vec::with_capacity(96);
    match kind {
        1 | 2 => {
            let radius = if kind == 1 { 0.48 } else { 0.08 };
            let d = 1. - radius;
            for (corner, center) in [vec2(d, d), vec2(-d, d), vec2(-d, -d), vec2(d, -d)]
                .into_iter()
                .enumerate()
            {
                for i in 0..=8 {
                    points.push(
                        center + Vec2::angled((corner as f32 + i as f32 / 8.) * FRAC_PI_2) * radius,
                    );
                }
            }
        }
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

fn fan(points: &[Vec2], center: Pos2, r: f32, angle: f32, aa: f32, color: Color32) -> Mesh {
    let rotation = egui::emath::Rot2::from_angle(angle);
    let mut mesh = Mesh::default();
    mesh.reserve_triangles(points.len() * 3);
    mesh.reserve_vertices(1 + points.len() * 2);
    mesh.colored_vertex(center, color);
    for v in points {
        let dir = rotation * *v;
        mesh.colored_vertex(center + dir * (r - aa * 0.5), color);
        mesh.colored_vertex(center + dir * (r + aa * 0.5), Color32::TRANSPARENT);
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
    rotation: Option<crate::theme::Cadence>,
    color: Color32,
) {
    if !ui.is_rect_visible(egui::Rect::from_center_size(center, Vec2::splat(2. * r))) {
        return;
    }
    let points = shape(kind);
    if points.is_empty() {
        ui.painter().circle_filled(center, r, color);
        return;
    }
    let angle = rotation.and_then(|rate| rate.request(ui)).unwrap_or(0.);
    ui.painter().add(fan(
        points,
        center,
        r,
        angle,
        1. / ui.ctx().pixels_per_point(),
        color,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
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
            let mesh = fan(points, Pos2::ZERO, 20., PI, 1., Color32::WHITE);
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
