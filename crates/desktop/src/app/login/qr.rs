// SPDX-License-Identifier: GPL-3.0-or-later
//! Paint an existing login image in this frame, without caching a texture.
use eframe::egui::{self, Color32, Mesh, Rect, Vec2, emath::GuiRounding};
use std::time::Duration;

/// False tells the login screen to discard the expired image and offer renewal.
/// QrImage exposes only expiry, so the UI cannot promise a remaining lifetime.
pub(super) fn show(ui: &mut egui::Ui, qr: &oblique_telegram::QrImage) -> bool {
    render(ui, qr.size(), || qr.expired(), |x, y| qr.dark(x, y))
}

fn module_size(width: f32, scale: f32, side: usize) -> Option<f32> {
    if side == 0 || !width.is_finite() || !scale.is_finite() || scale <= 0. {
        return None;
    }
    let pixels = (width.min(270.) * scale / side as f32).floor();
    (pixels >= 1.).then_some(pixels / scale)
}

fn render(
    ui: &mut egui::Ui,
    side: usize,
    expired: impl Fn() -> bool,
    mut dark: impl FnMut(usize, usize) -> bool,
) -> bool {
    if expired() {
        return false;
    }
    ui.ctx().request_repaint_after(Duration::from_millis(250));
    let scale = ui.ctx().pixels_per_point();
    let visible = ui.available_rect_before_wrap().intersect(ui.clip_rect());
    let Some(cell) = module_size(visible.width(), scale, side) else {
        ui.label("Расширьте окно, чтобы увидеть QR-код.");
        return true;
    };

    // The transport includes four white modules on each edge. Keep every
    // module on whole device pixels, including at fractional Windows scaling.
    let extent = Vec2::splat(cell * side as f32);
    let (rect, _) = ui.allocate_exact_size(extent, egui::Sense::hover());
    let origin = egui::pos2(visible.left(), rect.top()).round_to_pixels(scale);
    let mut mesh = Mesh::default();
    mesh.add_colored_rect(Rect::from_min_size(origin, extent), Color32::WHITE);
    for y in 0..side {
        for x in 0..side {
            if dark(x, y) {
                let pos = origin + egui::vec2(x as f32, y as f32) * cell;
                mesh.add_colored_rect(Rect::from_min_size(pos, Vec2::splat(cell)), Color32::BLACK);
            }
        }
    }
    // A code can expire during the scan. Submit the whole image or nothing.
    if expired() {
        return false;
    }
    ui.painter().add(egui::Shape::mesh(mesh));
    ui.label("В Telegram на телефоне откройте «Устройства» и отсканируйте код.");
    ui.weak("Подтверждайте только свой вход в Oblique.");
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn fit_uses_whole_device_pixels_and_the_existing_quiet_zone() {
        assert_eq!(module_size(48., 1., 49), None);
        assert_eq!(module_size(49., 1., 49), Some(1.));
        assert_eq!(module_size(400., 1., 49), Some(5.));
        assert_eq!(module_size(196., 1.25, 49), Some(4.));
        assert_eq!(module_size(196., 1.5, 49), Some(4.));
        assert_eq!(module_size(0., 2., 49), None);
        assert_eq!(module_size(270., 1., 0), None);
    }

    // Only a single synthetic square. No login token, URI or real symbol.
    fn frame(width: f32, start: u64, finish: u64) -> (bool, bool, usize) {
        let now = Cell::new(start);
        let mut active = false;
        let mut sampled = false;
        let output = egui::Context::default().run_ui(Default::default(), |ui| {
            ui.set_width(width);
            active = render(
                ui,
                49,
                || now.get() >= 10,
                |x, y| {
                    sampled = true;
                    now.set(finish);
                    (x, y) == (4, 4)
                },
            );
        });
        let meshes = output
            .shapes
            .iter()
            .filter(|s| matches!(s.shape, egui::Shape::Mesh(_)))
            .count();
        output.drop_without_applying_deltas();
        (active, sampled, meshes)
    }

    #[test]
    fn narrow_frame_hides_the_symbol_without_discarding_it() {
        assert_eq!(frame(48., 9, 9), (true, false, 0));
        assert_eq!(frame(240., 9, 9), (true, true, 1));
    }

    #[test]
    fn expiry_before_or_during_a_frame_never_paints_the_symbol() {
        assert_eq!(frame(240., 10, 10), (false, false, 0));
        assert_eq!(frame(240., 9, 10), (false, true, 0));
        assert_eq!(frame(48., 11, 11), (false, false, 0));
    }
}
