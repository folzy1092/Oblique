//! Optional stand check using a real GL driver and a private, offscreen EGL pbuffer.
//! No window, account, external assets or network are required.
use super::*;
use crate::{Settings, Wallpaper, cpu};
use egui::{Context, Pos2, RawInput, pos2, vec2};
use glutin::{
    api::egl::{device, display},
    config::{Api, ConfigSurfaceTypes, ConfigTemplateBuilder},
    context::{ContextApi, ContextAttributesBuilder, GlProfile, Version},
    prelude::*,
    surface::{PbufferSurface, SurfaceAttributesBuilder},
};
use std::num::NonZeroU32;

const WIDTH: usize = 160;
const HEIGHT: usize = 96;

fn with_context([width, height]: [usize; 2], exercise: impl FnOnce(&Arc<glow::Context>)) {
    let device = device::Device::query_devices()
        .unwrap()
        .next()
        .expect("EGL device");
    let template = ConfigTemplateBuilder::new()
        .with_api(Api::OPENGL)
        .with_surface_type(ConfigSurfaceTypes::PBUFFER)
        .build();
    let attributes = ContextAttributesBuilder::new()
        .with_context_api(ContextApi::OpenGl(Some(Version::new(3, 3))))
        .with_profile(GlProfile::Core)
        .build(None);
    let pbuffer = SurfaceAttributesBuilder::<PbufferSurface>::new().build(
        NonZeroU32::new(width as u32).unwrap(),
        NonZeroU32::new(height as u32).unwrap(),
    );
    // SAFETY: the display, context, config and surface all use one live device
    // on the test thread, with no foreign window or display pointers.
    let (display, context, surface) = unsafe {
        let display = display::Display::with_device(&device, None).unwrap();
        let config = display
            .find_configs(template)
            .unwrap()
            .next()
            .expect("OpenGL pbuffer");
        let context = display.create_context(&config, &attributes).unwrap();
        let surface = display.create_pbuffer_surface(&config, &pbuffer).unwrap();
        (display, context, surface)
    };
    let context = context.make_current(&surface).unwrap();
    // SAFETY: GL entry points come from the live, current context's display.
    let gl = Arc::new(unsafe {
        glow::Context::from_loader_function_cstr(|name| display.get_proc_address(name))
    });
    // SAFETY: these GL string queries are valid on the current core context.
    unsafe {
        eprintln!(
            "GL {} on {}",
            gl.get_parameter_string(glow::VERSION),
            gl.get_parameter_string(glow::RENDERER)
        );
    }
    exercise(&gl);
    drop(gl);
    context.make_not_current().unwrap();
}

fn read(gl: &glow::Context) -> Vec<[u8; 4]> {
    read_image(gl, [WIDTH, HEIGHT])
}

fn read_image(gl: &glow::Context, [width, height]: [usize; 2]) -> Vec<[u8; 4]> {
    let mut data = vec![0; width * height * 4];
    // SAFETY: pack buffer is unbound. Exact RGBA8 byte count with each row
    // aligned to the default 4 bytes, within the private pbuffer.
    unsafe {
        gl.read_pixels(
            0,
            0,
            width as i32,
            height as i32,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelPackData::Slice(Some(&mut data)),
        );
        assert_eq!(gl.get_error(), glow::NO_ERROR);
    }
    data.chunks_exact(width * 4)
        .rev()
        .flat_map(|row| row.as_chunks::<4>().0.iter().copied())
        .collect()
}

/// Optional lossless export for independent visual review. Only this test
/// binary can export, always from its own synthetic pbuffer.
fn capture(name: &str, [width, height]: [usize; 2], pixels: &[[u8; 4]]) {
    use std::io::Write;
    let Some(directory) = std::env::var_os("OBLIQUE_WALLPAPER_CAPTURE") else {
        return;
    };
    assert_eq!(pixels.len(), width * height);
    let path = std::path::PathBuf::from(directory).join(name);
    let mut writer = std::io::BufWriter::new(std::fs::File::create_new(path).unwrap());
    writeln!(writer, "P6\n{width} {height}\n255").unwrap();
    for pixel in pixels {
        writer.write_all(&pixel[..3]).unwrap();
    }
    writer.flush().unwrap();
}

fn info() -> PaintCallbackInfo {
    let viewport = Rect::from_min_size(Pos2::ZERO, vec2(WIDTH as f32, HEIGHT as f32));
    PaintCallbackInfo {
        viewport,
        clip_rect: viewport,
        pixels_per_point: 1.,
        screen_size_px: [WIDTH as u32, HEIGHT as u32],
    }
}

fn draw(gl: &Arc<glow::Context>, state: &mut State, scene: Scene, phase: f32) -> Vec<[u8; 4]> {
    let before = Bindings::save(gl);
    let start = Instant::now();
    loop {
        let result = state.draw(gl, info(), scene, phase);
        assert_eq!(Bindings::save(gl), before);
        match result {
            Ok(Ready::Drawn) => return read(gl),
            Ok(Ready::Linking) => {
                assert!(start.elapsed() < Duration::from_secs(6));
                thread::sleep(Duration::from_millis(2));
            }
            Ok(Ready::ForeignContext) => panic!("unexpected GL context switch"),
            Err(()) => panic!("GL draw failure for {scene:?}"),
        }
    }
}

#[test]
#[ignore = "requires EGL_EXT_platform_device and OpenGL 3.3"]
fn all_glsl_effects_match_cpu_animate_clip_resize_and_release() {
    with_context([WIDTH, HEIGHT], |gl| {
        let mut state = State::default();
        // SAFETY: all GL changes here target the test's current pbuffer.
        unsafe {
            gl.viewport(3, 1, 53, 60);
            gl.enable(glow::BLEND);
            gl.active_texture(glow::TEXTURE1);
        }
        let mut target_names = None;
        let mut sheet = vec![[0; 4]; 12 * WIDTH * HEIGHT];
        for effect in Effect::ALL {
            for dark in [false, true] {
                let scene = Scene {
                    effect,
                    dark,
                    accent: [95, 126, 207],
                    size: [WIDTH, HEIGHT],
                };
                let phase = effect.still_phase();
                let gpu = draw(gl, &mut state, scene, phase);
                for (y, row) in gpu.as_chunks::<WIDTH>().0.iter().enumerate() {
                    let start = ((usize::from(dark) * HEIGHT + y) * 6 + effect as usize) * WIDTH;
                    sheet[start..start + WIDTH].copy_from_slice(row);
                }
                let cpu = cpu::render(scene, || false).unwrap();
                let difference: f32 = cpu
                    .pixels()
                    .iter()
                    .zip(&gpu)
                    .map(|(a, b)| {
                        a.to_array()
                            .iter()
                            .zip(b)
                            .take(3)
                            .map(|(&x, &y)| f32::from(x.abs_diff(y)))
                            .sum::<f32>()
                    })
                    .sum::<f32>()
                    / (WIDTH * HEIGHT * 3) as f32;
                eprintln!(
                    "{effect:?} dark={dark} RGB mean absolute difference {difference:.3}/255"
                );
                assert!(difference < 2., "{effect:?} dark={dark} {difference}");
                assert!(gpu.iter().all(|p| p[3] == 255));
                assert_eq!(gpu, draw(gl, &mut state, scene, phase));
                assert_ne!(gpu, draw(gl, &mut state, scene, phase + 0.6));
                assert_ne!(
                    gpu,
                    draw(
                        gl,
                        &mut state,
                        Scene {
                            accent: [200, 87, 40],
                            ..scene
                        },
                        phase
                    )
                );
                let target = &state.device.as_ref().unwrap().target;
                let names = (
                    target.tex.unwrap(),
                    target.fbo.unwrap(),
                    target.vao.unwrap(),
                );
                assert_eq!(names, *target_names.get_or_insert(names));
            }
        }
        let scene = Scene {
            effect: Effect::Velvet,
            dark: true,
            accent: [166, 151, 156],
            size: [80, 48],
        };
        capture("wallpaper-effects.ppm", [WIDTH * 6, HEIGHT * 2], &sheet);
        let downsampled = draw(gl, &mut state, scene, 0.35);
        // SAFETY: clear the pbuffer to a unique sentinel, then protect all
        // pixels except a narrow slice. The test asserts scissor restoration.
        unsafe {
            gl.clear_color(1., 0., 1., 1.);
            gl.clear(glow::COLOR_BUFFER_BIT);
            gl.scissor(20, 0, 30, HEIGHT as i32);
            gl.enable(glow::SCISSOR_TEST);
        }
        let clipped = draw(gl, &mut state, scene, 0.35);
        for (i, p) in clipped.iter().enumerate() {
            if (20..50).contains(&(i % WIDTH)) {
                assert_eq!(*p, downsampled[i]);
            } else {
                assert_eq!(*p, [255, 0, 255, 255]);
            }
        }
        // Force both capacity growth and shrink while retaining one GL texture.
        for size in [[321, 193], [144, 288], [64, 48]] {
            draw(gl, &mut state, Scene { size, ..scene }, 0.35);
        }
        let device = state.device.as_ref().unwrap();
        let programs: Vec<_> = device
            .effects
            .iter()
            .flatten()
            .chain(&device.composite)
            .map(|p| p.handle)
            .collect();
        assert_eq!(programs.len(), 7);
        let (tex, fbo, vao) = target_names.unwrap();
        assert_eq!(device.target.tex, Some(tex));
        assert_eq!(device.target.fbo, Some(fbo));
        assert_eq!(device.target.vao, Some(vao));
        // Without a context, retain ownership for a subsequent valid release.
        state.release(None);
        assert!(state.device.is_some());
        state.release(Some(gl));
        state.release(Some(gl));
        // SAFETY: glIs* explicitly accepts previously deleted names.
        unsafe {
            assert!(!gl.is_texture(tex) && !gl.is_framebuffer(fbo));
            assert!(programs.into_iter().all(|p| !gl.is_program(p)));
            assert_eq!(gl.get_error(), glow::NO_ERROR);
        }
    });
}

#[test]
#[ignore = "requires EGL_EXT_platform_device and OpenGL 3.3"]
fn real_egui_callbacks_share_a_scene_in_split_view() {
    with_context([WIDTH, HEIGHT], |gl| {
        let mut painter = egui_glow::Painter::new(gl.clone(), "", None, false).unwrap();
        let ctx = Context::default();
        let mut wallpaper = Wallpaper::default();
        let settings = Settings::from_legacy(3, 30, 1024);
        let start = Instant::now();
        let mut render = |split, wallpaper: &mut Wallpaper, settings: Settings| {
            let mut output = ctx.run_ui(
                RawInput {
                    screen_rect: Some(info().viewport),
                    ..Default::default()
                },
                |ui| {
                    let draw = |wallpaper: &mut Wallpaper, rect| {
                        wallpaper.paint(ui, rect, &settings, [95, 126, 207], true, false);
                    };
                    if split {
                        draw(
                            wallpaper,
                            Rect::from_min_max(Pos2::ZERO, pos2(80., HEIGHT as f32)),
                        );
                        draw(
                            wallpaper,
                            Rect::from_min_max(pos2(80., 0.), info().viewport.max),
                        );
                    } else {
                        draw(wallpaper, info().viewport);
                    }
                },
            );
            let jobs = ctx.tessellate(output.shapes, output.pixels_per_point);
            painter.clear(info().screen_size_px, [0., 0., 0., 0.]);
            painter.paint_and_update_textures(
                info().screen_size_px,
                output.pixels_per_point,
                &jobs,
                &mut output.textures_delta,
            );
            read(gl)
        };
        let full = loop {
            let pixels = render(false, &mut wallpaper, settings);
            assert!(!wallpaper.software());
            if pixels.iter().all(|p| p[3] == 255) {
                break pixels;
            }
            assert!(start.elapsed() < Duration::from_secs(6));
            thread::sleep(Duration::from_millis(2));
        };
        let split = render(true, &mut wallpaper, settings);
        assert_eq!(full, split);
        assert!(full.windows(2).any(|p| p[0] != p[1]));
        render(false, &mut wallpaper, Settings::default());
        assert!(wallpaper.renderer.state().device.is_none());

        // A fixed deliberately invalid test shader exercises the same arm as
        // an unsupported driver. Rendering must continue with the CPU image.
        let mut device = Device::new(gl);
        let invalid = Program::submit(gl, "#version 330 core\n#error synthetic\n").unwrap();
        device.effects[Effect::Titanium as usize] = Some(invalid);
        wallpaper.renderer.state().device = Some(device);
        let start = Instant::now();
        let fallback = loop {
            let pixels = render(false, &mut wallpaper, settings);
            if wallpaper.software() && pixels.iter().all(|p| p[3] == 255) {
                break pixels;
            }
            assert!(start.elapsed() < Duration::from_secs(8));
            thread::sleep(Duration::from_millis(4));
        };
        assert!(wallpaper.renderer.state().device.is_none());
        let expected = cpu::render(
            Scene {
                effect: Effect::Titanium,
                size: [WIDTH, HEIGHT],
                dark: true,
                accent: [95, 126, 207],
            },
            || false,
        )
        .unwrap();
        assert!(
            fallback
                .iter()
                .zip(expected.pixels())
                .all(|(a, b)| *a == b.to_array())
        );
        wallpaper.retry();
        assert!(!wallpaper.software());
        let start = Instant::now();
        loop {
            if render(false, &mut wallpaper, settings) == full {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(6));
            thread::sleep(Duration::from_millis(2));
        }
        wallpaper.on_exit(Some(gl));
        assert!(wallpaper.renderer.state().device.is_none());
        painter.destroy();
    });
}

#[test]
#[ignore = "requires EGL_EXT_platform_device and OpenGL 3.3"]
fn picker_with_live_preview_and_completed_thumbnails() {
    use egui::{CentralPanel, Event, PointerButton, Shape, TextureId};

    let size = [452, 600];
    with_context(size, |gl| {
        let mut painter = egui_glow::Painter::new(gl.clone(), "", None, false).unwrap();
        let ctx = Context::default();
        let mut wallpaper = Wallpaper::default();
        let mut settings = Settings::from_legacy(3, 30, 1024);
        let mut time = 0.;
        let mut atlas_uploaded = false;
        let mut draw = |events: Vec<Event>, wallpaper: &mut Wallpaper| {
            time += 0.25;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    vec2(size[0] as f32, size[1] as f32),
                )),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                CentralPanel::default().show(ui, |ui| {
                    wallpaper.settings_ui(ui, &mut settings, [95, 126, 207], true, true);
                });
            });
            atlas_uploaded |= output
                .textures_delta
                .set
                .keys()
                .any(|id| *id != TextureId::Managed(0));
            let header = output.shapes.iter().find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == "Анимированные обои" => {
                    Some(t.pos + t.galley.rect.center().to_vec2())
                }
                _ => None,
            });
            let jobs = ctx.tessellate(output.shapes, output.pixels_per_point);
            painter.clear(size.map(|v| v as u32), [0., 0., 0., 0.]);
            painter.paint_and_update_textures(
                size.map(|v| v as u32),
                output.pixels_per_point,
                &jobs,
                &mut output.textures_delta,
            );
            (header, atlas_uploaded)
        };
        draw(vec![], &mut wallpaper);
        let pos = draw(vec![], &mut wallpaper)
            .0
            .expect("visible picker header");
        let press = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Default::default(),
        };
        draw(vec![Event::PointerMoved(pos), press(true)], &mut wallpaper);
        draw(vec![press(false)], &mut wallpaper);
        let start = Instant::now();
        loop {
            let (_, ready) = draw(vec![], &mut wallpaper);
            if ready
                && wallpaper
                    .renderer
                    .state()
                    .device
                    .as_ref()
                    .is_some_and(|d| d.target.rendered.is_some())
            {
                break;
            }
            assert!(!wallpaper.software());
            assert!(start.elapsed() < Duration::from_secs(8));
            thread::sleep(Duration::from_millis(5));
        }
        let before = read_image(gl, size);
        draw(vec![], &mut wallpaper);
        let after = read_image(gl, size);
        assert!(before != after, "the selected GPU preview must animate");
        capture("wallpaper-picker.ppm", size, &after);
        wallpaper.on_exit(Some(gl));
        painter.destroy();
    })
}

#[test]
#[ignore = "requires EGL_EXT_platform_device and OpenGL 3.3"]
fn review_error_left_by_another_painter_does_not_disable_acceleration() {
    with_context([WIDTH, HEIGHT], |gl| {
        let mut state = State::default();
        let mut scene = Scene {
            effect: Effect::Silk,
            dark: true,
            accent: [95, 126, 207],
            size: [WIDTH, HEIGHT],
        };
        draw(gl, &mut state, scene, 0.);
        scene.dark = false;
        // SAFETY: an invalid enum only records GL_INVALID_ENUM, no state changes.
        unsafe { gl.enable(0xdead) };
        let result = state.draw(gl, info(), scene, 0.);
        state.release(Some(gl));
        assert_eq!(result, Ok(Ready::Drawn));
    });
}
