//! The production GL boundary. The only entry points taking a GL context
//! are the egui_glow paint callback and eframe's on_exit. GL names never
//! leave this module. All shader sources are fixed at build time.

use super::{Effect, Scene};
use egui::{PaintCallback, PaintCallbackInfo, Painter, Rect};
use egui_glow::{
    CallbackFn,
    glow::{self, HasContext},
};
use std::{
    sync::{Arc, Mutex, Weak},
    thread::{self, ThreadId},
    time::{Duration, Instant},
};

#[cfg(all(test, target_os = "linux"))]
mod tests;

const VERTEX: &str = include_str!("shaders/triangle.vert");
const COMPOSITE: &str = include_str!("shaders/composite.frag");

fn source(effect: Effect) -> &'static str {
    macro_rules! shader {
        ($name:literal) => {
            concat!(include_str!("shaders/common.glsl"), include_str!($name))
        };
    }
    match effect {
        Effect::Ribbons => shader!("shaders/ribbons.glsl"),
        Effect::Silk => shader!("shaders/silk.glsl"),
        Effect::Titanium => shader!("shaders/titanium.glsl"),
        Effect::Caustics => shader!("shaders/caustics.glsl"),
        Effect::Velvet => shader!("shaders/velvet.glsl"),
        Effect::Chromatic => shader!("shaders/chromatic.glsl"),
    }
}

#[derive(Default)]
pub(super) struct Renderer(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    device: Option<Device>,
    failed: bool,
    closed: bool,
}

impl Renderer {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    pub(super) fn failed(&self) -> bool {
        self.state().failed
    }

    pub(super) fn retry(&self) {
        self.state().failed = false;
    }

    pub(super) fn paint(&self, painter: &Painter, rect: Rect, scene: Scene, phase: f32) {
        let state = Arc::downgrade(&self.0);
        let ctx = painter.ctx().clone();
        let viewport_id = ctx.viewport_id();
        painter.add(PaintCallback {
            rect,
            callback: Arc::new(CallbackFn::new(move |info, painter| {
                let Some(state) = state.upgrade() else { return };
                let mut state = state.lock().unwrap_or_else(|poison| poison.into_inner());
                if state.closed || state.failed {
                    return;
                }
                let gl = painter.gl();
                let result = state.draw(gl, info, scene, phase);
                if result.is_err() {
                    state.release(Some(gl));
                    state.failed = true;
                }
                drop(state);
                match result {
                    Ok(Ready::Drawn | Ready::ForeignContext) => {}
                    Ok(Ready::Linking) => {
                        ctx.request_repaint_after_for(Duration::from_millis(16), viewport_id)
                    }
                    Err(()) => ctx.request_repaint_of(viewport_id),
                }
            })),
        });
    }

    /// Switching Studio off releases the cached texture and programs on the
    /// next actual GL paint. The default-off case never queues a callback.
    pub(super) fn unload(&self, painter: &Painter) {
        if self.state().device.is_none() || !painter.is_visible() {
            return;
        }
        let state = Arc::downgrade(&self.0);
        painter.add(PaintCallback {
            rect: painter.ctx().viewport_rect(),
            callback: Arc::new(CallbackFn::new(move |_, painter| {
                if let Some(state) = state.upgrade() {
                    state
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner())
                        .release(Some(painter.gl()));
                }
            })),
        });
    }

    pub(super) fn close(&self, gl: Option<&glow::Context>) {
        let mut state = self.state();
        state.closed = true;
        state.release(gl);
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum Ready {
    ForeignContext,
    Linking,
    Drawn,
}

impl State {
    fn draw(
        &mut self,
        gl: &Arc<glow::Context>,
        info: PaintCallbackInfo,
        scene: Scene,
        phase: f32,
    ) -> Result<Ready, ()> {
        let version = gl.version();
        if version.is_embedded || (version.major, version.minor) < (3, 3) {
            return Err(());
        }
        if let Some(device) = &self.device
            && !device.matches(gl)
        {
            // Never drop a live context's handles because another renderer
            // replayed the same paint list. Only rebuild after its owner dies.
            if device.context.strong_count() > 0 {
                return Ok(Ready::ForeignContext);
            }
            self.device = None;
        }
        let device = self.device.get_or_insert_with(|| Device::new(gl));
        let previous = Bindings::save(gl);
        let result = device.draw(gl, &previous, info, scene, phase);
        previous.restore(gl);
        result
    }

    fn release(&mut self, gl: Option<&glow::Context>) {
        if let Some(gl) = gl
            && self
                .device
                .as_ref()
                .is_some_and(|device| device.matches(gl))
            && let Some(device) = self.device.take()
        {
            device.delete(gl);
        }
    }
}

/// Explicit state restoration, including failure paths before a frame is drawn.
/// Only DRAW_FRAMEBUFFER changes. The read framebuffer and scissor box stay intact.
#[derive(Debug, Eq, PartialEq)]
struct Bindings {
    program: Option<glow::Program>,
    vao: Option<glow::VertexArray>,
    draw_fbo: Option<glow::Framebuffer>,
    texture: Option<glow::Texture>,
    sampler: Option<glow::Sampler>,
    active_unit: u32,
    unpack: Option<glow::Buffer>,
    viewport: [i32; 4],
    scissor: bool,
    blend: bool,
}

impl Bindings {
    fn save(gl: &glow::Context) -> Self {
        // SAFETY: current GL 3.3+ painter context, only scalar queries except
        // VIEWPORT, for which we supply all four required integers.
        unsafe {
            let mut viewport = [0; 4];
            gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
            let active_unit = gl.get_parameter_i32(glow::ACTIVE_TEXTURE) as u32;
            gl.active_texture(glow::TEXTURE0);
            let saved = Self {
                program: gl.get_parameter_program(glow::CURRENT_PROGRAM),
                vao: gl.get_parameter_vertex_array(glow::VERTEX_ARRAY_BINDING),
                draw_fbo: gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING),
                active_unit,
                texture: gl.get_parameter_texture(glow::TEXTURE_BINDING_2D),
                sampler: gl.get_parameter_sampler(glow::SAMPLER_BINDING),
                unpack: gl.get_parameter_buffer(glow::PIXEL_UNPACK_BUFFER_BINDING),
                viewport,
                scissor: gl.is_enabled(glow::SCISSOR_TEST),
                blend: gl.is_enabled(glow::BLEND),
            };
            gl.active_texture(active_unit);
            saved
        }
    }

    fn restore(&self, gl: &glow::Context) {
        // SAFETY: all names belong to the same current context, were obtained
        // just before drawing and are owned by the caller, never deleted here.
        unsafe {
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, self.draw_fbo);
            gl.bind_vertex_array(self.vao);
            gl.use_program(self.program);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, self.texture);
            gl.bind_sampler(0, self.sampler);
            gl.active_texture(self.active_unit);
            gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, self.unpack);
            let [x, y, width, height] = self.viewport;
            gl.viewport(x, y, width, height);
            for (flag, enabled) in [
                (glow::SCISSOR_TEST, self.scissor),
                (glow::BLEND, self.blend),
            ] {
                if enabled {
                    gl.enable(flag)
                } else {
                    gl.disable(flag)
                }
            }
        }
    }
}

#[derive(Default)]
struct Uniforms {
    resolution: Option<glow::UniformLocation>,
    phase: Option<glow::UniformLocation>,
    accent: Option<glow::UniformLocation>,
    dark: Option<glow::UniformLocation>,
    image: Option<glow::UniformLocation>,
}

struct Program {
    handle: glow::Program,
    submitted: Instant,
    linked: bool,
    uniforms: Uniforms,
}

impl Program {
    fn submit(gl: &glow::Context, fragment: &'static str) -> Result<Self, ()> {
        // SAFETY: called by the GL painter on the owning thread. Both inputs
        // are static GLSL. Attached shaders are flagged for deletion, then
        // detached after linking. Partial setup is unwound on every error.
        unsafe {
            let handle = gl.create_program().map_err(|_| ())?;
            let mut shader_names = [None; 2];
            for (slot, (stage, source)) in shader_names.iter_mut().zip([
                (glow::VERTEX_SHADER, VERTEX),
                (glow::FRAGMENT_SHADER, fragment),
            ]) {
                let Ok(shader) = gl.create_shader(stage) else {
                    gl.delete_program(handle);
                    return Err(());
                };
                gl.shader_source(shader, source);
                gl.compile_shader(shader);
                gl.attach_shader(handle, shader);
                gl.delete_shader(shader);
                *slot = Some(shader);
            }
            gl.link_program(handle);
            for shader in shader_names.into_iter().flatten() {
                gl.detach_shader(handle, shader);
            }
            Ok(Self {
                handle,
                submitted: Instant::now(),
                linked: false,
                uniforms: Uniforms::default(),
            })
        }
    }

    fn ready(&mut self, gl: &glow::Context, parallel: bool) -> Result<bool, ()> {
        if self.linked {
            return Ok(true);
        }
        // SAFETY: valid program owned by this device. Query completion only
        // when the driver advertises the parallel shader compilation extension.
        unsafe {
            if parallel && !gl.get_program_completion_status(self.handle) {
                return if self.submitted.elapsed() > Duration::from_secs(5) {
                    Err(())
                } else {
                    Ok(false)
                };
            }
            if !gl.get_program_link_status(self.handle) {
                return Err(());
            }
            // Query once per linked program, never in the animation loop.
            self.uniforms = Uniforms {
                resolution: gl.get_uniform_location(self.handle, "u_res"),
                phase: gl.get_uniform_location(self.handle, "u_phase"),
                accent: gl.get_uniform_location(self.handle, "u_accent"),
                dark: gl.get_uniform_location(self.handle, "u_dark"),
                image: gl.get_uniform_location(self.handle, "u_image"),
            };
            self.linked = true;
            Ok(true)
        }
    }
}

#[derive(Default)]
struct Target {
    tex: Option<glow::Texture>,
    fbo: Option<glow::Framebuffer>,
    vao: Option<glow::VertexArray>,
    capacity: [usize; 2],
    rendered: Option<(Scene, f32)>,
}

impl Target {
    fn bind(&mut self, gl: &glow::Context, [width, height]: [usize; 2]) -> Result<(), ()> {
        // SAFETY: current context and private objects. Allocate only the bounded
        // dimensions from size(). An unbound unpack buffer plus Slice(None)
        // guarantees GL never dereferences an arbitrary client memory pointer.
        unsafe {
            if self.vao.is_none() {
                self.vao = Some(gl.create_vertex_array().map_err(|_| ())?);
                self.fbo = Some(gl.create_framebuffer().map_err(|_| ())?);
                self.tex = Some(gl.create_texture().map_err(|_| ())?);
            }
            gl.bind_vertex_array(self.vao);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_sampler(0, None);
            gl.bind_texture(glow::TEXTURE_2D, self.tex);
            gl.disable(glow::BLEND);
            if width <= self.capacity[0] && height <= self.capacity[1] {
                return Ok(());
            }
            // Grow in bounded chunks to avoid reallocating on every resize event.
            let [w, h] = [
                width.next_multiple_of(128).max(self.capacity[0]),
                height.next_multiple_of(128).max(self.capacity[1]),
            ];
            gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, None);
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                w as i32,
                h as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            for parameter in [glow::TEXTURE_MIN_FILTER, glow::TEXTURE_MAG_FILTER] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, glow::LINEAR as i32);
            }
            for parameter in [glow::TEXTURE_WRAP_S, glow::TEXTURE_WRAP_T] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, glow::CLAMP_TO_EDGE as i32);
            }
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, self.fbo);
            gl.framebuffer_texture_2d(
                glow::DRAW_FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                self.tex,
                0,
            );
            if gl.check_framebuffer_status(glow::DRAW_FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE
                || gl.get_error() != glow::NO_ERROR
            {
                return Err(());
            }
            self.rendered = None;
            self.capacity = [w, h];
            Ok(())
        }
    }
}

struct Device {
    context: Weak<glow::Context>,
    thread: ThreadId,
    parallel: bool,
    effects: [Option<Program>; 6],
    composite: Option<Program>,
    target: Target,
}

impl Device {
    fn new(gl: &Arc<glow::Context>) -> Self {
        let extensions = gl.supported_extensions();
        Self {
            context: Arc::downgrade(gl),
            thread: thread::current().id(),
            parallel: extensions.contains("GL_KHR_parallel_shader_compile")
                || extensions.contains("GL_ARB_parallel_shader_compile"),
            effects: Default::default(),
            composite: None,
            target: Target::default(),
        }
    }

    fn matches(&self, gl: &glow::Context) -> bool {
        self.thread == thread::current().id() && std::ptr::eq(self.context.as_ptr(), gl)
    }

    fn draw(
        &mut self,
        gl: &glow::Context,
        previous: &Bindings,
        info: PaintCallbackInfo,
        scene: Scene,
        phase: f32,
    ) -> Result<Ready, ()> {
        let effect = &mut self.effects[scene.effect as usize];
        if effect.is_none() {
            *effect = Some(Program::submit(gl, source(scene.effect))?);
        }
        if self.composite.is_none() {
            self.composite = Some(Program::submit(gl, COMPOSITE)?);
        }
        let effect = effect.as_mut().ok_or(())?;
        let composite = self.composite.as_mut().ok_or(())?;
        if !effect.ready(gl, self.parallel)? || !composite.ready(gl, self.parallel)? {
            return Ok(Ready::Linking);
        }
        let [w, h] = scene.size;
        self.target.bind(gl, scene.size)?;
        // SAFETY: only linked programs, initialized GL-owned targets and a
        // vertex-id triangle with no client pointers. egui_glow has disabled
        // culling and depth testing. Restore its scissor before presentation.
        unsafe {
            if self.target.rendered != Some((scene, phase)) {
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, self.target.fbo);
                gl.disable(glow::SCISSOR_TEST);
                gl.viewport(0, 0, w as i32, h as i32);
                gl.use_program(Some(effect.handle));
                let uniforms = &effect.uniforms;
                gl.uniform_2_f32(uniforms.resolution.as_ref(), w as f32, h as f32);
                gl.uniform_1_f32(uniforms.phase.as_ref(), phase);
                let [r, g, b] = scene.accent.map(|c| f32::from(c) / 255.);
                gl.uniform_3_f32(uniforms.accent.as_ref(), r, g, b);
                gl.uniform_1_f32(uniforms.dark.as_ref(), f32::from(scene.dark));
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
                if gl.get_error() != glow::NO_ERROR {
                    return Err(());
                }
                self.target.rendered = Some((scene, phase));
            }
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, previous.draw_fbo);
            if previous.scissor {
                gl.enable(glow::SCISSOR_TEST);
            }
            // Unlike viewport_in_pixels(), leave this rectangle unclamped.
            // Scrolling a preview partly outside the screen should crop it.
            let rect = info.viewport;
            let pixels = |value: f32| (value * info.pixels_per_point).round() as i32;
            let x = pixels(rect.min.x);
            let bottom = pixels(rect.max.y);
            gl.viewport(
                x,
                (info.screen_size_px[1] as i32).saturating_sub(bottom),
                pixels(rect.max.x).saturating_sub(x),
                bottom.saturating_sub(pixels(rect.min.y)),
            );
            gl.use_program(Some(composite.handle));
            let uniforms = &composite.uniforms;
            gl.uniform_1_i32(uniforms.image.as_ref(), 0);
            gl.uniform_2_f32(uniforms.resolution.as_ref(), w as f32, h as f32);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            if gl.get_error() != glow::NO_ERROR {
                return Err(());
            }
        }
        Ok(Ready::Drawn)
    }

    fn delete(self, gl: &glow::Context) {
        // SAFETY: matching thread and owning GL context checked by release().
        // Option fields cover creation failure, ownership prevents double delete.
        unsafe {
            if let Some(name) = self.target.fbo {
                gl.delete_framebuffer(name);
            }
            if let Some(name) = self.target.tex {
                gl.delete_texture(name);
            }
            if let Some(name) = self.target.vao {
                gl.delete_vertex_array(name);
            }
            for program in self.effects.into_iter().flatten().chain(self.composite) {
                gl.delete_program(program.handle);
            }
        }
    }
}
