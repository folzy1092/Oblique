//! Studio wallpapers for native egui_glow. See the crate README for lifecycle and limits.
#![deny(unsafe_code, clippy::undocumented_unsafe_blocks)]

mod cpu;
mod fallback;
#[allow(unsafe_code)]
mod gpu;
mod settings;
#[cfg(test)]
mod tests;

use egui::{Painter, Rect, Ui};
use egui_glow::glow;
use std::{
    hash::{BuildHasher, RandomState},
    time::Duration,
};

pub use settings::Settings;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect {
    Ribbons,
    Silk,
    Titanium,
    Caustics,
    Velvet,
    Chromatic,
}

impl Effect {
    const ALL: [Self; 6] = [
        Self::Ribbons,
        Self::Silk,
        Self::Titanium,
        Self::Caustics,
        Self::Velvet,
        Self::Chromatic,
    ];

    fn random() -> Self {
        // A session-wide visual choice. No account data or identifiers enter the seed.
        let index = RandomState::new().hash_one(()) % Self::ALL.len() as u64;
        Self::ALL[index as usize]
    }

    fn still_phase(self) -> f32 {
        if self == Self::Caustics { 0.6 } else { 0.35 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Scene {
    effect: Effect,
    size: [usize; 2],
    accent: [u8; 3],
    dark: bool,
}

/// Bounded physical size of the render target. Keep the original aspect
/// ratio and minimum dimensions used by MawGram's AdaptiveRenderSize.
fn size(rect: Rect, scale: f32, max_edge: u32) -> Option<[usize; 2]> {
    let dimensions = rect.size() * scale;
    if !dimensions.is_finite() || dimensions.min_elem() <= 0. {
        return None;
    }
    let ratio = (max_edge as f32 / dimensions.max_elem()).min(1.);
    Some([
        (dimensions.x * ratio).round().max(64.) as usize,
        (dimensions.y * ratio).round().max(48.) as usize,
    ])
}

#[derive(Default)]
struct Clock {
    last_tick: Option<f64>,
    next_tick: f64,
    fps: u32,
    phase: f64,
}

impl Clock {
    // Called on every egui frame, possibly repeatedly for split chats. The
    // shader only gets a new phase at a tick, even during high-rate scrolling.
    fn tick(&mut self, now: f64, fps: u32, focused: bool) -> (f32, Option<Duration>) {
        if !focused || !now.is_finite() {
            self.last_tick = None;
            return (self.phase as f32, None);
        }
        let interval = 1. / f64::from(fps);
        let elapsed = now - self.last_tick.unwrap_or(now);
        // Anchor the next tick to the original cadence. Resetting it to
        // now + interval on every frame loses ticks on non-integral display
        // ratios (e.g. 24 fps on 60 Hz) and through f64 rounding.
        const EPSILON: f64 = 1e-9;
        if self.last_tick.is_none() || elapsed < 0. || self.fps != fps {
            self.fps = fps;
            self.last_tick = Some(now);
            self.next_tick = now + interval;
        } else if now + EPSILON >= self.next_tick {
            // After suspension, resume without replaying missed ticks.
            if elapsed <= 0.25 {
                self.phase = (self.phase + elapsed * std::f64::consts::TAU / 18.)
                    .rem_euclid(std::f64::consts::TAU);
            }
            self.last_tick = Some(now);
            self.next_tick += interval;
            if self.next_tick <= now + EPSILON {
                self.next_tick = now + interval;
            }
        }
        let remaining = self.next_tick - now;
        (
            self.phase as f32,
            Some(Duration::from_secs_f64(remaining.max(0.001))),
        )
    }
}

/// One per native eframe window. Keep this separate from persisted Settings.
/// Call [Wallpaper::on_exit] from App::on_exit, with its current glow context.
pub struct Wallpaper {
    random: Effect,
    clock: Clock,
    renderer: gpu::Renderer,
    fallback: fallback::Fallback,
}

impl Default for Wallpaper {
    fn default() -> Self {
        Self {
            random: Effect::random(),
            clock: Clock::default(),
            renderer: gpu::Renderer::default(),
            fallback: fallback::Fallback::default(),
        }
    }
}

impl Wallpaper {
    /// Paint above an opaque base and before text or overlays. All slices of
    /// the current window sample the same image, including split views.
    /// Pass false for motion when system or app animations are disabled.
    pub fn paint(
        &mut self,
        ui: &Ui,
        rect: Rect,
        settings: &Settings,
        accent: [u8; 3],
        dark: bool,
        motion: bool,
    ) {
        self.fallback.clear_picker();
        self.paint_region(
            &ui.painter().with_clip_rect(rect),
            ui.ctx().viewport_rect(),
            *settings,
            accent,
            dark,
            motion,
        );
    }

    fn paint_region(
        &mut self,
        painter: &Painter,
        rect: Rect,
        settings: Settings,
        accent: [u8; 3],
        dark: bool,
        motion: bool,
    ) {
        let Some(effect) = settings.effect(self.random) else {
            self.renderer.unload(painter);
            self.fallback.clear();
            self.clock.last_tick = None;
            return;
        };
        let ctx = painter.ctx();
        let (visible, focused, now) =
            ctx.input(|i| (i.viewport().visible() != Some(false), i.focused, i.time));
        if !visible
            || !painter.is_visible()
            || !rect
                .intersect(painter.clip_rect())
                .intersect(ctx.viewport_rect())
                .is_positive()
        {
            return;
        }
        let (edge, fps) = settings.limits();
        let edge = if self.software() {
            settings.still_edge()
        } else {
            edge
        };
        let Some(size) = size(rect, painter.pixels_per_point(), edge) else {
            return;
        };
        let scene = Scene {
            effect,
            size,
            accent,
            dark,
        };
        if self.software() {
            self.clock.last_tick = None;
            self.fallback.paint(painter, rect, scene);
            return;
        }
        let phase = if motion && !settings.still() {
            let running = focused || !settings.pause();
            let (phase, delay) = self.clock.tick(now, fps, running);
            if let Some(delay) = delay {
                ctx.request_repaint_after(delay);
            }
            phase
        } else {
            self.clock.last_tick = None;
            effect.still_phase()
        };
        self.renderer.paint(painter, rect, scene, phase);
    }

    /// True when a graphics or shader failure switched the scene to static CPU rendering.
    pub fn software(&self) -> bool {
        self.renderer.failed()
    }

    fn retry(&mut self) {
        self.fallback.clear();
        self.renderer.retry();
    }

    /// Releases the GL objects in the matching current eframe context,
    /// invalidates queued callbacks and joins any in-flight fallback worker.
    pub fn on_exit(&mut self, gl: Option<&glow::Context>) {
        self.renderer.close(gl);
        self.fallback.shutdown();
    }
}
