//! One sleeping worker for the static CPU fallback and the picker atlas.
//! Each has exactly one replaceable job and one completed image. The
//! worker never touches a GL object, logs data or polls for new work.
use super::{Effect, Scene, cpu};
use egui::{
    Color32, ColorImage, Context, Painter, Pos2, Rect, TextureHandle, TextureId, TextureOptions,
    ViewportId, pos2,
};
use std::{
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
};

#[derive(Default)]
pub(super) struct Fallback {
    slots: [Slot; 2],
    worker: Option<Worker>,
}

#[derive(Default)]
struct Slot {
    current: Option<Request>,
    texture: Option<TextureHandle>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Request {
    Frame(Scene),
    Picker {
        cell: [usize; 2],
        accent: [u8; 3],
        dark: bool,
    },
}

impl Request {
    fn index(self) -> usize {
        match self {
            Self::Frame(_) => 0,
            Self::Picker { .. } => 1,
        }
    }

    fn same_colors(self, other: Self) -> bool {
        match (self, other) {
            (Self::Frame(a), Self::Frame(b)) => {
                a.effect == b.effect && a.accent == b.accent && a.dark == b.dark
            }
            (
                Self::Picker {
                    accent: a,
                    dark: ad,
                    ..
                },
                Self::Picker {
                    accent: b,
                    dark: bd,
                    ..
                },
            ) => a == b && ad == bd,
            _ => false,
        }
    }

    fn render(self, cancelled: impl Fn() -> bool) -> Option<ColorImage> {
        match self {
            Self::Frame(scene) => cpu::render(scene, cancelled),
            Self::Picker {
                cell: [w, h],
                accent,
                dark,
            } => {
                if w == 0 || h == 0 || w > 384 || h > 256 || cancelled() {
                    return None;
                }
                let mut atlas = vec![Color32::TRANSPARENT; 6 * w * h];
                for (index, effect) in Effect::ALL.into_iter().enumerate() {
                    let scene = Scene {
                        size: [w, h],
                        effect,
                        accent,
                        dark,
                    };
                    let image = cpu::render(scene, &cancelled)?;
                    for (row, pixels) in image.pixels().chunks_exact(w).enumerate() {
                        let start = ((index / 3 * h + row) * 3 + index % 3) * w;
                        atlas[start..start + w].copy_from_slice(pixels);
                    }
                }
                Some(ColorImage::new([3 * w, 2 * h], atlas))
            }
        }
    }
}

struct Worker {
    shared: Arc<Shared>,
    handle: JoinHandle<()>,
}

struct Job {
    request: Request,
    ctx: Context,
    viewport: ViewportId,
    generation: u64,
}

#[derive(Default)]
struct Queue {
    pending: [Option<Job>; 2],
    image: [Option<(Request, ColorImage)>; 2],
    closing: bool,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
    generation: [AtomicU64; 2],
}

impl Shared {
    fn queue(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.queue
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn replace(&self, index: usize, job: Option<(Request, &Context)>) {
        let mut queue = self.queue();
        let generation = self.generation[index]
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        queue.image[index] = None;
        queue.pending[index] = job.map(|(request, ctx)| Job {
            request,
            ctx: ctx.clone(),
            viewport: ctx.viewport_id(),
            generation,
        });
        if queue.pending[index].is_some() {
            self.wake.notify_one();
        }
    }

    fn run(&self) {
        loop {
            let job = {
                let mut queue = self
                    .wake
                    .wait_while(self.queue(), |q| {
                        q.pending.iter().all(Option::is_none) && !q.closing
                    })
                    .unwrap_or_else(|poison| poison.into_inner());
                if queue.closing {
                    return;
                }
                let Some(job) = queue.pending.iter_mut().find_map(Option::take) else {
                    continue;
                };
                job
            };
            let index = job.request.index();
            let cancelled = || self.generation[index].load(Ordering::Relaxed) != job.generation;
            let Some(image) = job.request.render(cancelled) else {
                continue;
            };
            let mut queue = self.queue();
            if !cancelled() && !queue.closing {
                queue.image[index] = Some((job.request, image));
                drop(queue);
                job.ctx.request_repaint_of(job.viewport);
            }
        }
    }
}

impl Worker {
    fn spawn() -> Option<Self> {
        let shared = Arc::new(Shared::default());
        let task = shared.clone();
        let handle = thread::Builder::new()
            .name("oblique-wallpaper".into())
            .spawn(move || task.run())
            .ok()?;
        Some(Self { shared, handle })
    }
}

impl Fallback {
    fn clear_slot(&mut self, index: usize) {
        let slot = &mut self.slots[index];
        if slot.current.take().is_some() {
            slot.texture = None;
            if let Some(worker) = &self.worker {
                worker.shared.replace(index, None);
            }
        }
    }

    pub(super) fn clear(&mut self) {
        self.clear_slot(0);
    }

    pub(super) fn clear_picker(&mut self) {
        self.clear_slot(1);
    }

    pub(super) fn shutdown(&mut self) {
        self.clear();
        self.clear_picker();
        if let Some(worker) = self.worker.take() {
            worker.shared.queue().closing = true;
            worker.shared.wake.notify_one();
            let _ = worker.handle.join();
        }
    }

    fn texture(&mut self, ctx: &Context, request: Request) -> Option<TextureId> {
        let index = request.index();
        let slot = &mut self.slots[index];
        if slot.current != Some(request) {
            if slot.current.is_some_and(|old| !old.same_colors(request)) {
                slot.texture = None;
            }
            slot.current = Some(request);
            if self.worker.is_none() {
                self.worker = Worker::spawn();
            }
            if let Some(worker) = &self.worker {
                worker.shared.replace(index, Some((request, ctx)));
            }
        }
        let response = self.worker.as_ref()?.shared.queue().image[index].take();
        if let Some((key, image)) = response
            && key == request
        {
            slot.texture = Some(ctx.load_texture("Studio", image, TextureOptions::LINEAR));
        }
        slot.texture.as_ref().map(TextureHandle::id)
    }

    pub(super) fn picker(
        &mut self,
        ctx: &Context,
        cell: [usize; 2],
        accent: [u8; 3],
        dark: bool,
    ) -> Option<TextureId> {
        self.texture(ctx, Request::Picker { cell, accent, dark })
    }

    pub(super) fn paint(&mut self, painter: &Painter, rect: Rect, scene: Scene) {
        if let Some(id) = self.texture(painter.ctx(), Request::Frame(scene)) {
            painter.image(
                id,
                rect,
                Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
                Color32::WHITE,
            );
        }
    }
}

impl Drop for Fallback {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn picker_tiles_are_the_six_effects_in_order() {
        let accent = [166, 151, 156];
        let cell = [64, 48];
        let request = Request::Picker {
            cell,
            accent,
            dark: true,
        };
        let atlas = request.render(|| false).unwrap();
        assert_eq!(atlas.resolution(), [192, 96]);
        for (i, effect) in Effect::ALL.into_iter().enumerate() {
            let expected = cpu::render(
                Scene {
                    size: cell,
                    effect,
                    accent,
                    dark: true,
                },
                || false,
            )
            .unwrap();
            for y in 0..48 {
                let start = (i / 3 * 48 + y) * 192 + i % 3 * 64;
                assert_eq!(
                    &atlas.pixels()[start..start + 64],
                    &expected.pixels()[y * 64..y * 64 + 64]
                );
            }
        }
    }

    #[test]
    fn replace_stale_jobs_cancel_both_slots_and_join() {
        let ctx = Context::default();
        let mut fallback = Fallback::default();
        let mut scene = Scene {
            effect: Effect::Ribbons,
            accent: [155, 50, 212],
            dark: true,
            size: [1920, 1080],
        };
        for i in 0..48 {
            scene.accent[0] = i;
            assert!(fallback.texture(&ctx, Request::Frame(scene)).is_none());
            assert!(
                fallback
                    .picker(&ctx, [320, 200], scene.accent, false)
                    .is_none()
            );
        }
        scene.size = [64, 48];
        let expected = Request::Frame(scene);
        fallback.clear_picker();
        fallback.texture(&ctx, expected);
        let deadline = Instant::now() + Duration::from_secs(5);
        let shared = &fallback.worker.as_ref().unwrap().shared;
        while shared.queue().image[0].is_none() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        {
            let queue = shared.queue();
            assert!(queue.pending.iter().all(Option::is_none));
            assert_eq!(queue.image[0].as_ref().unwrap().0, expected);
            assert!(queue.image[1].is_none());
        }
        let id = fallback.texture(&ctx, expected).unwrap();
        assert_eq!(fallback.texture(&ctx, expected), Some(id));
        fallback.shutdown();
        assert!(fallback.worker.is_none());
        assert!(fallback.slots.iter().all(|s| s.texture.is_none()));
    }
}
