// SPDX-License-Identifier: GPL-3.0-or-later
//! Native egui adapter for the admitted-photo viewer. No loader, cache,
//! network, disk, image transform or retained texture handle lives here.
//!
//! The caller owns the route/lock/streamer checks, resolves the exact current
//! row and its currently admitted sharp texture each frame, and supplies
//! None immediately on revocation. Draw before ordinary chat shortcuts;
//! while Showing or Dismissed, do not handle that frame's chat input.
//! On explicit dismissal the caller may restore the still-valid opener
//! focus on a later frame after held keys are released, as details::modal does.

use crate::photo_viewer_state::{Current, Viewer};
use eframe::egui::{
    self, Color32, Context, Event, Frame, Id, Key, Modal, Modifiers, MouseWheelUnit, Pos2, Rect,
    Sense, TextureHandle, TextureId, Vec2, pos2, vec2,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Nothing to show, or admission/window geometry ceased to be valid.
    Hidden,
    /// Modal visible; ordinary chat input remains blocked.
    Showing,
    /// An actual modal dismissal consumed this event; don't replay it.
    Dismissed,
}

fn point(pos: Pos2, canvas: Rect) -> [f64; 2] {
    [
        f64::from(pos.x - canvas.min.x),
        f64::from(pos.y - canvas.min.y),
    ]
}

fn draw_size(screen: Vec2) -> Option<Vec2> {
    if !screen.x.is_finite() || !screen.y.is_finite() || screen.x < 360.0 || screen.y < 240.0 {
        return None;
    }
    Some(vec2(
        (screen.x - 64.0).min(32_768.0),
        (screen.y - 120.0).min(32_768.0),
    ))
}

/// Raw input only: no synthetic smooth-scroll tail or animation. Positive
/// wheel delta enlarges, negative reduces. Accept explicit trackpad pinch.
fn zoom_factor(events: &[Event]) -> f64 {
    let mut log = 0.0;
    let pinch = events
        .iter()
        .any(|e| matches!(e, Event::Zoom(f) if f.is_finite() && *f > 0.0));
    for event in events {
        match event {
            Event::MouseWheel { unit, delta, .. } if !pinch && delta.y.is_finite() => {
                let multiplier = match unit {
                    MouseWheelUnit::Point => 1.0,
                    MouseWheelUnit::Line => 24.0,
                    MouseWheelUnit::Page => 120.0,
                };
                log += (f64::from(delta.y) * multiplier / 240.0).clamp(-1.0, 1.0);
            }
            Event::Zoom(factor) if factor.is_finite() && *factor > 0.0 => {
                log += f64::from(*factor).ln().clamp(-1.0, 1.0);
            }
            _ => {}
        }
    }
    log.clamp(-2.0, 2.0).exp()
}

/// Paint a genuine modal above chat widgets. The texture identity and
/// resolution must match the actual borrowed handle, even if an adapter
/// mistakenly supplies an older identity with a replacement texture.
pub(crate) fn show<P: Copy + Eq>(
    viewer: &mut Viewer<P, TextureId>,
    ctx: &Context,
    id: Id,
    current: Option<&Current<'_, P, TextureId, TextureHandle>>,
) -> Outcome {
    let fence = id.with("dismissed-frame");
    let frame_nr = ctx.cumulative_frame_nr();
    if ctx.data_mut(|d| d.get_temp::<u64>(fence)) == Some(frame_nr) {
        return Outcome::Dismissed;
    }
    // Keep only a frame number, never a texture, identity, or row.
    ctx.data_mut(|d| d.remove::<u64>(fence));
    let current = current.filter(|c| {
        c.key.texture == c.handle.id()
            && c.pixels.map(|x| x as usize) == c.handle.resolution()
            && ctx.input(|i| i.focused)
    });
    if !viewer.reconcile(current) {
        return Outcome::Hidden;
    }
    let Some(size) = draw_size(ctx.content_rect().size()) else {
        viewer.close();
        return Outcome::Hidden;
    };
    let view = [f64::from(size.x), f64::from(size.y)];
    let Some(initial) = viewer.frame(current, view) else {
        return Outcome::Hidden;
    };
    let mut zoom = initial.zoom;
    let first_pass = ctx.current_pass_index() == 0;
    let result = Modal::new(id)
        .backdrop_color(Color32::from_black_alpha(224))
        .frame(Frame::new().fill(Color32::from_gray(24)).inner_margin(8))
        .show(ctx, |ui| {
            ui.set_width(size.x);
            // The modal has its own style: preserve strong foreground contrast
            // under both the light and dark client themes.
            let mut visuals = egui::Visuals::dark();
            visuals.override_text_color = Some(Color32::WHITE);
            ui.visuals_mut().clone_from(&visuals);
            let mut close = false;
            let center = [view[0] / 2.0, view[1] / 2.0];
            ui.horizontal_wrapped(|ui| {
                close |= ui.button("Закрыть").clicked() && first_pass;
                if ui
                    .add_enabled(zoom > 1.0, egui::Button::new("Уменьшить"))
                    .clicked()
                    && first_pass
                {
                    viewer.zoom(current, view, zoom / 1.25, center);
                }
                if ui
                    .add_enabled(zoom < 8.0, egui::Button::new("Увеличить"))
                    .clicked()
                    && first_pass
                {
                    viewer.zoom(current, view, zoom * 1.25, center);
                }
                if ui.button("По размеру окна").clicked() && first_pass {
                    viewer.zoom(current, view, 1.0, center);
                }
                zoom = viewer.frame(current, view).map_or(1.0, |f| f.zoom);
                ui.label(format!("{:.0}%", zoom * 100.0));
            });

            let (canvas, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
            let top = ctx.memory(|m| m.top_modal_layer() == Some(ui.layer_id()));
            if top && first_pass && !close {
                if response.dragged_by(egui::PointerButton::Primary) {
                    let delta = response.drag_delta();
                    viewer.pan(current, view, [f64::from(delta.x), f64::from(delta.y)]);
                }
                if let Some(pos) = response.hover_pos() {
                    let factor = ctx.input_mut(|input| {
                        let factor = zoom_factor(&input.events);
                        // Preserve the modal input fence: never deliver wheel
                        // motion to an obscured history or a different pane.
                        input.smooth_scroll_delta = Vec2::ZERO;
                        factor
                    });
                    if factor != 1.0 {
                        viewer.zoom(current, view, zoom * factor, point(pos, canvas));
                    }
                }
                if response.has_focus() {
                    let delta = ctx.input_mut(|i| {
                        let step = 32.0;
                        let mut delta = [0.0, 0.0];
                        for (key, axis, sign) in [
                            (Key::ArrowLeft, 0, 1.0),
                            (Key::ArrowRight, 0, -1.0),
                            (Key::ArrowUp, 1, 1.0),
                            (Key::ArrowDown, 1, -1.0),
                        ] {
                            if i.consume_key(Modifiers::NONE, key) {
                                delta[axis] += sign * step;
                            }
                        }
                        delta
                    });
                    if delta != [0.0, 0.0] {
                        viewer.pan(current, view, delta);
                    }
                }
            }

            if let Some(frame) = viewer.frame(current, view) {
                let [x, y] = frame.image.min.map(|value| value as f32);
                let [w, h] = frame.image.size.map(|value| value as f32);
                let image = Rect::from_min_size(canvas.min + vec2(x, y), vec2(w, h));
                let painter = ui.painter().with_clip_rect(canvas);
                painter.rect_filled(canvas, 0.0, Color32::BLACK);
                if top
                    && first_pass
                    && response.clicked_by(egui::PointerButton::Primary)
                    && response
                        .interact_pointer_pos()
                        .is_some_and(|p| !image.contains(p))
                {
                    // Click the empty canvas/letterbox (not the photo) to
                    // dismiss. A drag cannot trigger a click here.
                    close = true;
                }
                if !close {
                    painter.image(
                        frame.handle.id(),
                        image,
                        Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
                        Color32::WHITE,
                    );
                }
            }
            close
        });
    if first_pass && result.is_top_modal && (result.inner || result.should_close()) {
        viewer.close();
        ctx.data_mut(|d| d.insert_temp(fence, frame_nr));
        ctx.request_repaint();
        Outcome::Dismissed
    } else {
        Outcome::Showing
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::photo_viewer_state::Key as PhotoKey;
    use eframe::egui::{ColorImage, RawInput, TextureOptions};

    fn key(texture: TextureId) -> PhotoKey<u32, TextureId> {
        PhotoKey {
            account: 1,
            generation: 1,
            scene: 1,
            peer: 5,
            message: 9,
            photo: 22,
            texture,
        }
    }

    fn image(ctx: &Context, color: Color32) -> TextureHandle {
        ctx.load_texture(
            "synthetic photo",
            ColorImage::filled([8, 4], color),
            TextureOptions::LINEAR,
        )
    }

    fn draw(
        ctx: &Context,
        viewer: &mut Viewer<u32, TextureId>,
        current: Option<&Current<'_, u32, TextureId, TextureHandle>>,
        events: Vec<Event>,
    ) -> Outcome {
        let mut outcome = Outcome::Hidden;
        let _ = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900., 650.))),
                focused: true,
                events,
                ..Default::default()
            },
            |ui| {
                let below = ui.interact(
                    Rect::from_min_size(Pos2::ZERO, vec2(16.0, 16.0)),
                    Id::new("underlying chat"),
                    Sense::click(),
                );
                outcome = show(viewer, ui.ctx(), Id::new("photo viewer"), current);
                if matches!(outcome, Outcome::Showing | Outcome::Dismissed) {
                    assert!(!below.clicked(), "modal click leaked to chat");
                }
            },
        );
        outcome
    }

    #[test]
    fn actual_egui_escape_closes_modal_once_without_reopening() {
        let ctx = Context::default();
        let texture = image(&ctx, Color32::WHITE);
        let c = Current {
            key: key(texture.id()),
            pixels: [8, 4],
            handle: &texture,
        };
        let mut viewer = Viewer::default();
        assert!(viewer.open(Some(&c)));
        for _ in 0..3 {
            assert_eq!(draw(&ctx, &mut viewer, Some(&c), vec![]), Outcome::Showing);
        }
        let escape = Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        assert_eq!(
            draw(&ctx, &mut viewer, Some(&c), vec![escape]),
            Outcome::Dismissed
        );
        assert_eq!(draw(&ctx, &mut viewer, Some(&c), vec![]), Outcome::Hidden);
    }

    #[test]
    fn actual_egui_backdrop_click_and_revocation() {
        let ctx = Context::default();
        let texture = image(&ctx, Color32::WHITE);
        let c = Current {
            key: key(texture.id()),
            pixels: [8, 4],
            handle: &texture,
        };
        let mut viewer = Viewer::default();
        viewer.open(Some(&c));
        for _ in 0..3 {
            assert_eq!(draw(&ctx, &mut viewer, Some(&c), vec![]), Outcome::Showing);
        }
        let pos = pos2(2., 2.);
        let button = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        assert_eq!(
            draw(
                &ctx,
                &mut viewer,
                Some(&c),
                vec![Event::PointerMoved(pos), button(true)]
            ),
            Outcome::Showing
        );
        assert_eq!(
            draw(&ctx, &mut viewer, Some(&c), vec![button(false)]),
            Outcome::Dismissed
        );
        viewer.open(Some(&c));
        assert_eq!(draw(&ctx, &mut viewer, None, vec![]), Outcome::Hidden);
        assert_eq!(draw(&ctx, &mut viewer, Some(&c), vec![]), Outcome::Hidden);
    }

    #[test]
    fn adapter_never_shows_a_stale_texture_witness() {
        let ctx = Context::default();
        let old = image(&ctx, Color32::WHITE);
        let replacement = image(&ctx, Color32::RED);
        let c = Current {
            key: key(old.id()),
            pixels: [8, 4],
            handle: &old,
        };
        let spoof = Current {
            handle: &replacement,
            ..c
        };
        let mut viewer = Viewer::default();
        viewer.open(Some(&c));
        assert_eq!(
            draw(&ctx, &mut viewer, Some(&spoof), vec![]),
            Outcome::Hidden
        );
        assert_eq!(draw(&ctx, &mut viewer, Some(&c), vec![]), Outcome::Hidden);
    }

    #[test]
    fn only_actual_wheel_or_pinch_input_changes_zoom() {
        assert_eq!(zoom_factor(&[]), 1.0);
        assert_eq!(zoom_factor(&[Event::Zoom(f32::NAN)]), 1.0);
        assert!(zoom_factor(&[Event::Zoom(2.0)]) > 1.0);
        assert!(zoom_factor(&[Event::Zoom(0.5)]) < 1.0);
        assert!(draw_size(vec2(300., 200.)).is_none());
        assert!(draw_size(vec2(f32::NAN, 1000.)).is_none());
    }
}
