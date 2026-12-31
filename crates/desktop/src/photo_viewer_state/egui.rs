// SPDX-License-Identifier: GPL-3.0-or-later
//! Native egui adapter for the admitted-photo viewer. No loader, cache,
//! network, disk, image transform or retained texture handle lives here.
//!
//! The caller owns the route/lock/streamer checks, resolves the exact current
//! row and its currently admitted sharp texture each frame, and supplies
//! None immediately on revocation. Draw before ordinary chat shortcuts;
//! every outcome except Hidden fences ordinary chat input, including a
//! revocation frame and held-button/key release. On explicit Dismissed,
//! the caller may queue focus restoration once, only when Hidden returns
//! and the original opener is still valid. Revoked must discard old focus.
//! Ordinary shortcuts and history effects must honor that fence even if
//! chat widgets were already laid out; no event may be replayed.

use crate::photo_viewer_state::{Current, Viewer};
use eframe::egui::{
    self, Color32, Context, Event, Frame, Id, Key, Modal, Modifiers, MouseWheelUnit, Pos2, Rect,
    Sense, TextureHandle, TextureId, Vec2, pos2, vec2,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// No viewer and no pending closing-input fence.
    Hidden,
    /// Modal visible; ordinary chat input remains blocked.
    Showing,
    /// An actual modal dismissal consumed this event; don't replay it.
    Dismissed,
    /// Formerly open, but admission or geometry failed. No old focus restore.
    Revoked,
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

fn input_held(ctx: &Context) -> bool {
    ctx.input(|input| input.pointer.any_down() || !input.keys_down.is_empty())
}

/// Keep the fence through the release frame so a held pointer or key
/// cannot act on an obscured chat after its viewer closes.
fn input_releasing(ctx: &Context) -> bool {
    ctx.input(|input| {
        input.pointer.any_down()
            || !input.keys_down.is_empty()
            || input.events.iter().any(|e| {
                matches!(
                    e,
                    Event::Key { pressed: false, .. } | Event::PointerButton { pressed: false, .. }
                )
            })
    })
}

/// Transparent, input-only layer. No image or identifying content is drawn
/// when admission has been lost, but pointer events remain in the modal.
fn shield(ctx: &Context, id: Id) {
    let size = ctx.content_rect().size();
    if size.x.is_finite() && size.y.is_finite() && size.x > 0.0 && size.y > 0.0 {
        let _ = Modal::new(id)
            .backdrop_color(Color32::TRANSPARENT)
            .frame(Frame::new())
            .show(ctx, |_| {});
    }
    ctx.input_mut(|i| {
        i.consume_key(Modifiers::NONE, Key::Escape);
        i.smooth_scroll_delta = Vec2::ZERO;
    });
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
    if let Some((frame, outcome)) = ctx.data_mut(|d| d.get_temp::<(u64, Outcome)>(fence)) {
        if frame == frame_nr || input_releasing(ctx) {
            viewer.close();
            shield(ctx, id);
            // The final release still needs a quiet frame without the modal.
            // Otherwise a sleeping UI could leave the transparent shield
            // registered until the next unrelated click. Do not busy-repaint
            // for the entire time a key or button is held.
            if !input_held(ctx) {
                ctx.request_repaint();
            }
            return outcome;
        }
        ctx.data_mut(|d| d.remove::<(u64, Outcome)>(fence));
    }
    let was_open = viewer.is_open();
    let revoke = || {
        if was_open {
            ctx.data_mut(|d| d.insert_temp(fence, (frame_nr, Outcome::Revoked)));
            shield(ctx, id);
            ctx.request_repaint();
            Outcome::Revoked
        } else {
            Outcome::Hidden
        }
    };
    let current = current.filter(|c| {
        c.key.texture == c.handle.id()
            && c.pixels.map(|x| x as usize) == c.handle.resolution()
            && ctx.input(|i| i.focused)
    });
    if !viewer.reconcile(current) {
        return revoke();
    }
    let Some(size) = draw_size(ctx.content_rect().size()) else {
        viewer.close();
        return revoke();
    };
    let view = [f64::from(size.x), f64::from(size.y)];
    let Some(initial) = viewer.frame(current, view) else {
        return revoke();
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
            if top {
                // The outside/backdrop also blocks wheel, not just the canvas.
                ctx.input_mut(|input| input.smooth_scroll_delta = Vec2::ZERO);
            }
            if top && first_pass && !close {
                if response.dragged_by(egui::PointerButton::Primary) {
                    let delta = response.drag_delta();
                    viewer.pan(current, view, [f64::from(delta.x), f64::from(delta.y)]);
                }
                if let Some(pos) = response.hover_pos() {
                    let factor = ctx.input(|input| zoom_factor(&input.events));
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
        ctx.data_mut(|d| d.insert_temp(fence, (frame_nr, Outcome::Dismissed)));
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
        draw_observed(ctx, viewer, current, events).0
    }

    fn draw_observed(
        ctx: &Context,
        viewer: &mut Viewer<u32, TextureId>,
        current: Option<&Current<'_, u32, TextureId, TextureHandle>>,
        events: Vec<Event>,
    ) -> (Outcome, bool) {
        let mut outcome = Outcome::Hidden;
        let mut underlying_clicked = false;
        let mut output = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900., 650.))),
                focused: true,
                events,
                ..Default::default()
            },
            |ui| {
                let below = ui.interact(
                    Rect::from_min_size(Pos2::ZERO, vec2(16.0, 16.0)),
                    Id::unique("underlying chat"),
                    Sense::click(),
                );
                outcome = show(viewer, ui.ctx(), Id::unique("photo viewer"), current);
                if outcome != Outcome::Hidden {
                    assert!(!below.clicked(), "modal click leaked to chat");
                }
                underlying_clicked |= below.clicked();
            },
        );
        // The lab has no renderer; discard deltas explicitly as App::Lab does.
        output.textures_delta.clear();
        (outcome, underlying_clicked)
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
        let escape = |pressed| Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        assert_eq!(
            draw(&ctx, &mut viewer, Some(&c), vec![escape(true)]),
            Outcome::Dismissed
        );
        assert_eq!(
            draw(&ctx, &mut viewer, Some(&c), vec![]),
            Outcome::Dismissed
        );
        assert_eq!(
            draw(&ctx, &mut viewer, Some(&c), vec![escape(false)]),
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
        assert_eq!(draw(&ctx, &mut viewer, None, vec![]), Outcome::Revoked);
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
            Outcome::Revoked
        );
        assert_eq!(draw(&ctx, &mut viewer, Some(&c), vec![]), Outcome::Hidden);
    }

    #[test]
    fn revocation_fences_concurrent_escape_and_background_release() {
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
        let pos = pos2(2.0, 2.0);
        let pointer = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let escape = |pressed| Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        assert_eq!(
            draw(
                &ctx,
                &mut viewer,
                Some(&c),
                vec![Event::PointerMoved(pos), pointer(true)]
            ),
            Outcome::Showing
        );
        assert_eq!(
            draw(&ctx, &mut viewer, None, vec![pointer(false), escape(true)]),
            Outcome::Revoked
        );
        assert!(!ctx.input(|i| i.key_pressed(Key::Escape)));
        assert_eq!(draw(&ctx, &mut viewer, Some(&c), vec![]), Outcome::Revoked);
        assert_eq!(
            draw(&ctx, &mut viewer, Some(&c), vec![escape(false)]),
            Outcome::Revoked
        );
        assert_eq!(draw(&ctx, &mut viewer, Some(&c), vec![]), Outcome::Hidden);
    }

    #[test]
    fn final_release_requests_quiet_frame_and_next_click_reaches_chat() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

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
        let escape = |pressed| Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        assert_eq!(
            draw(&ctx, &mut viewer, Some(&c), vec![escape(true)]),
            Outcome::Dismissed
        );
        assert_eq!(
            draw(&ctx, &mut viewer, Some(&c), vec![]),
            Outcome::Dismissed
        );
        let repaints = Arc::new(AtomicUsize::new(0));
        let observed = repaints.clone();
        ctx.set_repaint_observer(move |request| {
            if request.delay.is_zero() {
                observed.fetch_add(1, Ordering::Relaxed);
            }
        });
        assert_eq!(
            draw(&ctx, &mut viewer, Some(&c), vec![escape(false)]),
            Outcome::Dismissed
        );
        assert!(
            repaints.load(Ordering::Relaxed) > 0,
            "release must schedule a quiet follow-up"
        );
        assert_eq!(draw(&ctx, &mut viewer, None, vec![]), Outcome::Hidden);
        assert!(ctx.memory(|m| m.top_modal_layer().is_none()));

        let pos = pos2(2.0, 2.0);
        let button = |pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        assert_eq!(
            draw_observed(
                &ctx,
                &mut viewer,
                None,
                vec![Event::PointerMoved(pos), button(true)]
            ),
            (Outcome::Hidden, false)
        );
        assert_eq!(
            draw_observed(&ctx, &mut viewer, None, vec![button(false)]),
            (Outcome::Hidden, true)
        );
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
