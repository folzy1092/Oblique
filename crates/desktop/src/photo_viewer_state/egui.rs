// SPDX-License-Identifier: GPL-3.0-or-later
//! The large view as a modal window of egui. The caller brings the texture of
//! a photograph which may be shown in this frame, or None to close the view.
//!
//! Every outcome except Hidden means that the chat below is not drawn and gets
//! no input. That holds for the frame which closes the view as well, because
//! the click or the key of that frame belongs to the view.

use crate::photo_viewer_state::{self as viewer, Viewer};
use eframe::egui::{
    self, Color32, Context, Event, EventFilter, Frame, Id, Key, Modal, Modifiers, MouseWheelUnit,
    Pos2, Rect, Role, Sense, TextureHandle, Vec2, WidgetInfo, gui_zoom::kb_shortcuts, pos2, vec2,
};

/// Of a button or a key.
const STEP: f64 = 1.25;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Hidden,
    Showing,
    /// The person has closed it.
    Dismissed,
    /// It may not be shown any more, or there is no room for it.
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

/// The size in points for which the texture has to be good enough. None if the
/// window is too small for the view.
pub(crate) fn detail(viewer: &Viewer, ctx: &Context) -> Option<Vec2> {
    let room = draw_size(ctx.content_rect().size())?;
    let [w, h] = viewer.detail([room.x.into(), room.y.into()])?;
    Some(vec2(w as f32, h as f32))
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

/// Ctrl or Cmd with plus, minus and zero, which otherwise change the size of
/// the interface at the end of the frame.
fn zoom_keys(ctx: &Context, frame: &viewer::Frame) -> Option<f64> {
    use kb_shortcuts::{ZOOM_IN, ZOOM_IN_SECONDARY, ZOOM_OUT, ZOOM_RESET};
    ctx.input_mut(|i| {
        let mut target = None;
        for (keys, zoom) in [
            (ZOOM_IN, frame.zoom * STEP),
            (ZOOM_IN_SECONDARY, frame.zoom * STEP),
            (ZOOM_OUT, frame.zoom / STEP),
            (ZOOM_RESET, frame.fill),
        ] {
            if i.consume_shortcut(&keys) {
                target = Some(zoom);
            }
        }
        target
    })
}

fn opening(id: Id) -> Id {
    id.with("opening-click")
}

/// A click has opened the view in this frame.
pub(crate) fn opened(ctx: &Context, id: Id) {
    let click = ctx.input(|i| (i.time, i.pointer.interact_pos()));
    ctx.data_mut(|d| d.insert_temp(opening(id), click));
}

/// Whether a click here still belongs to the series whose first one has opened
/// the view. An impatient person clicks more than twice.
fn opening_echo(ctx: &Context, id: Id) -> bool {
    let (now, to) = ctx.input(|i| (i.time, i.pointer.interact_pos()));
    let last = ctx.data(|d| d.get_temp::<(f64, Option<Pos2>)>(opening(id)));
    let echo = ctx.options(|o| {
        let options = &o.input_options;
        let near = |(from, to): (Pos2, Pos2)| from.distance(to) < options.max_click_dist;
        last.is_some_and(|(at, from)| {
            now - at < options.max_double_click_delay && from.zip(to).is_some_and(near)
        })
    });
    if echo && ctx.input(|i| i.pointer.primary_clicked()) {
        opened(ctx, id);
    }
    echo
}

/// Shows nothing and takes the input of this frame.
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

/// With a word if the texture is not good enough yet.
pub(crate) fn show(
    viewer: &mut Viewer,
    ctx: &Context,
    id: Id,
    texture: Option<(&TextureHandle, Option<&'static str>)>,
) -> Outcome {
    let fence = id.with("dismissed-frame");
    let frame_nr = ctx.cumulative_frame_nr();
    let closed = |outcome| {
        ctx.data_mut(|d| d.insert_temp(fence, (frame_nr, outcome)));
        ctx.request_repaint();
        outcome
    };
    if let Some((frame, outcome)) = ctx.data_mut(|d| d.get_temp::<(u64, Outcome)>(fence)) {
        // Another pass of the same frame has the same input. A key which is
        // still held in the next one does not keep the chat away.
        if frame == frame_nr {
            viewer.close();
            shield(ctx, id);
            return outcome;
        }
        ctx.data_mut(|d| d.remove::<(u64, Outcome)>(fence));
    }
    if !viewer.is_open() {
        return Outcome::Hidden;
    }
    let texture = texture.filter(|_| ctx.input(|i| i.focused));
    let room = draw_size(ctx.content_rect().size());
    let room = room.map(|size| (size, [f64::from(size.x), f64::from(size.y)]));
    let frame = room.and_then(|(_, view)| viewer.frame(view));
    let (Some((texture, word)), Some((size, view)), Some(mut frame)) = (texture, room, frame)
    else {
        viewer.close();
        shield(ctx, id);
        return closed(Outcome::Revoked);
    };
    let first_pass = ctx.current_pass_index() == 0;
    let echo = opening_echo(ctx, id);
    let pressed = |button: egui::Response| button.clicked() && first_pass && !echo;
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
            let top = ctx.memory(|m| m.top_modal_layer() == Some(ui.layer_id()));
            if top
                && first_pass
                && let Some(target) = zoom_keys(ctx, &frame)
            {
                viewer.zoom(view, target, center);
                frame = viewer.frame(view).unwrap_or(frame);
            }
            ui.horizontal_wrapped(|ui| {
                let zoom = frame.zoom;
                close |= pressed(ui.button("Закрыть"));
                let less = egui::Button::new("Уменьшить");
                if pressed(ui.add_enabled(zoom > 1.0, less)) {
                    viewer.zoom(view, zoom / STEP, center);
                }
                let more = egui::Button::new("Увеличить");
                if pressed(ui.add_enabled(zoom < frame.limit, more)) {
                    viewer.zoom(view, zoom * STEP, center);
                }
                if pressed(ui.button("По размеру окна")) {
                    viewer.zoom(view, frame.fill, center);
                }
                frame = viewer.frame(view).unwrap_or(frame);
                ui.label(format!("{:.0}%", frame.zoom * 100.0));
                if let Some(word) = word {
                    ui.label(word);
                }
            });

            let (canvas, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
            response.widget_info(|| WidgetInfo::labeled(Role::Image, true, "Фотография"));
            if top {
                // The outside/backdrop also blocks wheel, not just the canvas.
                ctx.input_mut(|input| input.smooth_scroll_delta = Vec2::ZERO);
            }
            if top && first_pass && !close {
                if response.dragged_by(egui::PointerButton::Primary) {
                    let delta = response.drag_delta();
                    viewer.pan(view, [f64::from(delta.x), f64::from(delta.y)]);
                }
                if let Some(pos) = response.hover_pos() {
                    let factor = ctx.input(|input| zoom_factor(&input.events));
                    if factor != 1.0 {
                        viewer.zoom(view, frame.zoom * factor, point(pos, canvas));
                    }
                }
                if response.has_focus() {
                    // Otherwise egui also goes to a button with them.
                    let filter = EventFilter {
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        ..Default::default()
                    };
                    ctx.memory_mut(|m| m.set_focus_lock_filter(response.id, filter));
                }
                // From one button to another they still lead.
                if ctx.memory(|m| m.focused().is_none_or(|id| id == response.id)) {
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
                        viewer.pan(view, delta);
                    }
                }
            }

            if let Some(frame) = viewer.frame(view) {
                let [x, y] = frame.image.min.map(|value| value as f32);
                let [w, h] = frame.image.size.map(|value| value as f32);
                let image = Rect::from_min_size(canvas.min + vec2(x, y), vec2(w, h));
                let painter = ui.painter().with_clip_rect(canvas);
                painter.rect_filled(canvas, 0.0, Color32::BLACK);
                if top
                    && first_pass
                    && !echo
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
                        texture.id(),
                        image,
                        Rect::from_min_max(pos2(0., 0.), pos2(1., 1.)),
                        Color32::WHITE,
                    );
                }
            }
            close
        });
    let outside = result.backdrop_response.clicked();
    let close = result.inner || result.should_close() && !(echo && outside);
    if first_pass && result.is_top_modal && close {
        viewer.close();
        closed(Outcome::Dismissed)
    } else {
        Outcome::Showing
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{ColorImage, PointerButton, RawInput, TextureOptions};

    struct Stand {
        ctx: Context,
        viewer: Viewer,
        texture: TextureHandle,
    }

    impl Stand {
        /// With an open photograph.
        fn new() -> Self {
            let ctx = Context::default();
            let image = ColorImage::filled([8, 4], Color32::WHITE);
            let texture = ctx.load_texture("synthetic photo", image, TextureOptions::LINEAR);
            let mut stand = Self {
                ctx,
                viewer: Viewer::default(),
                texture,
            };
            stand.open();
            stand
        }

        fn open(&mut self) {
            self.viewer.open((1280, 640));
            for _ in 0..3 {
                assert_eq!(self.draw(vec![]), Outcome::Showing);
            }
        }

        fn draw(&mut self, events: Vec<Event>) -> Outcome {
            self.frame(true, events).0
        }

        /// The outcome and whether the chat below has been clicked.
        fn frame(&mut self, allowed: bool, events: Vec<Event>) -> (Outcome, bool) {
            let mut result = (Outcome::Hidden, false);
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900., 650.))),
                focused: true,
                events,
                ..Default::default()
            };
            let (ctx, viewer) = (self.ctx.clone(), &mut self.viewer);
            let texture = allowed.then_some(&self.texture);
            let mut output = ctx.run_ui(input, |ui| {
                let below = ui.interact(
                    Rect::from_min_size(Pos2::ZERO, vec2(16.0, 16.0)),
                    Id::unique("underlying chat"),
                    Sense::click(),
                );
                let outcome = show(
                    viewer,
                    ui.ctx(),
                    Id::unique("photo viewer"),
                    texture.map(|t| (t, None)),
                );
                assert!(outcome == Outcome::Hidden || !below.clicked());
                result = (outcome, result.1 | below.clicked());
            });
            output.textures_delta.clear();
            result
        }
    }

    fn escape(pressed: bool) -> Event {
        Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    const BESIDE: Pos2 = pos2(2.0, 2.0);

    fn button(pressed: bool) -> Event {
        Event::PointerButton {
            pos: BESIDE,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    #[test]
    fn escape_closes_it_once_and_a_held_key_keeps_nothing_away() {
        let mut stand = Stand::new();
        assert_eq!(stand.draw(vec![escape(true)]), Outcome::Dismissed);
        // The key is still down.
        assert_eq!(stand.draw(vec![]), Outcome::Hidden);
        assert_eq!(stand.draw(vec![escape(false)]), Outcome::Hidden);
        assert!(!stand.viewer.is_open());
        assert!(stand.ctx.memory(|m| m.top_modal_layer().is_none()));
    }

    #[test]
    fn a_click_beside_it_closes_it_and_only_the_next_one_reaches_the_chat() {
        let mut stand = Stand::new();
        let press = vec![Event::PointerMoved(BESIDE), button(true)];
        assert_eq!(stand.draw(press), Outcome::Showing);
        let released = stand.frame(true, vec![button(false)]);
        assert_eq!(released, (Outcome::Dismissed, false));
        assert_eq!(stand.frame(true, vec![]), (Outcome::Hidden, false));
        let pressed = stand.frame(true, vec![button(true)]);
        assert_eq!(pressed, (Outcome::Hidden, false));
        let released = stand.frame(true, vec![button(false)]);
        assert_eq!(released, (Outcome::Hidden, true));
    }

    #[test]
    fn a_photograph_which_may_not_be_shown_closes_and_stays_closed() {
        let mut stand = Stand::new();
        assert_eq!(stand.frame(false, vec![]).0, Outcome::Revoked);
        assert_eq!(stand.draw(vec![]), Outcome::Hidden);
        // The click and the key of that frame do not reach the chat.
        stand.open();
        stand.draw(vec![Event::PointerMoved(BESIDE), button(true)]);
        let events = vec![button(false), escape(true)];
        assert_eq!(stand.frame(false, events), (Outcome::Revoked, false));
        assert!(!stand.ctx.input(|i| i.key_pressed(Key::Escape)));
        assert_eq!(stand.frame(true, vec![]), (Outcome::Hidden, false));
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
