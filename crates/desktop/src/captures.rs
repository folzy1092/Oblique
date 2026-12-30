// SPDX-License-Identifier: GPL-3.0-or-later
//! Opt-in, synthetic-only root viewport captures. No OS display capture API.
use super::{App, Mode, Page, Startup, tg};
use eframe::egui::{self, Event, Pos2, Rect, ViewportCommand, ViewportId};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, SyncSender},
    time::{Duration, Instant},
};

type Check<T> = Result<T, &'static str>;
const TIMEOUT: Duration = Duration::from_secs(20);
const LAB: &str = "Синтетический стенд   •   сеть отключена";
const OPEN: &str = "Открыть мастер переноса";
const FIXTURE: &str = "Тестовый профиль • 7 аккаунтов";

#[derive(Clone, Copy)]
enum Next {
    Click(&'static str),
    Reopen,
    Done,
}
use Next::{Click, Done, Reopen};

// Each step is captured only after async work completes. No fixed click positions.
const WIZARD: &[(&str, Page, Next)] = &[
    ("welcome", Page::Welcome, Click(OPEN)),
    ("source", Page::Wizard, Click(FIXTURE)),
    ("preview", Page::Wizard, Click("Отменить")),
    ("cancelled", Page::Wizard, Click(FIXTURE)),
    (
        "accepted-preview",
        Page::Wizard,
        Click("Перенести настройки"),
    ),
    ("report", Page::Wizard, Click("Продолжить")),
    ("imported", Page::Chats, Reopen),
    ("reopened", Page::Welcome, Click("Открыть отчёт о переносе")),
    ("saved-report", Page::Wizard, Click("Откатить перенос")),
    ("rollback", Page::Wizard, Click("Подтвердить откат")),
    ("rolled-back", Page::Wizard, Click("Назад")),
    ("fresh-choice", Page::Welcome, Click("Начать с нуля")),
    ("fresh", Page::Chats, Done),
];

#[derive(Clone, Copy, Serialize)]
struct Case {
    wizard: bool,
    points: [u32; 2],
    zoom: f32,
    accent: [u8; 3],
    accounts: u64,
    split: bool,
    state: &'static str,
}

impl Case {
    fn parse(args: &[&str]) -> Check<Self> {
        let arg = |n: usize, fallback| args.get(n).copied().unwrap_or(fallback);
        let wizard = match arg(0, "styles") {
            "styles" => false,
            "wizard" => true,
            _ => return Err("Expected styles or wizard"),
        };
        if args.len() > if wizard { 2 } else { 6 } {
            return Err("Unexpected capture arguments");
        }
        let points = match arg(1, "normal") {
            "narrow" => [490, 700],
            "small" | "scaled" => [1280, 720],
            "normal" => [1340, 820],
            "large" => [1440, 900],
            "wide" => [1920, 1080],
            "portrait" => [1340, 1240],
            _ => return Err("Unknown layout"),
        };
        let accent = match arg(2, "muted") {
            "muted" => [166, 151, 156],
            "saturated" => [165, 35, 215],
            "warm" => [206, 111, 66],
            "cool" => [75, 137, 203],
            _ => return Err("Unknown accent"),
        };
        let accounts = match arg(3, "seven") {
            "one" => 1,
            "seven" => 7,
            _ => return Err("Unknown account count"),
        };
        let split = match arg(4, "single") {
            "single" => false,
            "split" => true,
            _ => return Err("Unknown pane selection"),
        };
        let state = ["content", "empty", "loading", "offline", "error"]
            .into_iter()
            .find(|v| *v == arg(5, "content"))
            .ok_or("Unknown state")?;
        if split && !matches!(state, "content" | "error") {
            return Err("Split needs two open conversations");
        }
        Ok(Self {
            wizard,
            points,
            zoom: if arg(1, "normal") == "scaled" {
                0.75
            } else {
                1.0
            },
            accent,
            accounts,
            split,
            state,
        })
    }

    fn start(self, root: PathBuf, ctx: &egui::Context) -> App {
        let mut app = App::new(
            Startup {
                root,
                lab: true,
                fixture: false,
                _temp: None,
            },
            ctx,
        );
        if self.wizard {
            return app;
        }
        app.settings.slots = (1..=self.accounts).collect();
        if matches!(self.state, "content" | "error") {
            app.lab_select(self.accounts);
            if self.split {
                app.model.split_pick = true;
                app.model.open(tg::PeerId(2));
            }
            if self.state == "error" {
                app.model
                    .ingest(app.model.scope, tg::Event::Failed(tg::Failure::Timeout));
            }
        } else {
            app.activate(self.accounts);
            if self.state != "offline" {
                app.model.auth = tg::Auth::Authorized;
                app.model.pages = [if self.state == "loading" {
                    crate::model::DialogPage::Loading
                } else {
                    crate::model::DialogPage::End
                }; 2];
                app.go(Page::Chats);
            }
        }
        app.settings.theme.accent = self.accent;
        set_style(&mut app, 0);
        app
    }
}

fn set_style(app: &mut App, step: usize) {
    app.settings.theme.mode = Mode::ALL[step % 4];
    app.settings.theme.night = Some(step < 4);
}

#[derive(Serialize)]
struct Frame {
    file: String,
    sha256: String,
    pixels: [usize; 2],
    pixels_per_point: f32,
    style: &'static str,
    dark: bool,
    slots: usize,
    active: u64,
    click: Option<[f32; 2]>,
    composer_hints: usize,
    profile_visible: bool,
    // Visible text bounds and their clip rectangles, in logical points.
    // Never serialize the app model, input events or raw labels.
    text_bounds: Vec<[[f32; 4]; 2]>,
}

fn rect(r: Rect) -> [f32; 4] {
    [r.left(), r.top(), r.right(), r.bottom()]
}

fn measure(output: &egui::FullOutput, next: Next, viewport: Rect) -> Check<FrameGeometry> {
    let mut banner = false;
    let mut composer_hints = 0;
    let mut profile_visible = false;
    let mut click = None;
    let mut text_bounds = Vec::new();
    for shape in &output.shapes {
        let egui::Shape::Text(text) = &shape.shape else {
            continue;
        };
        let bounds = crate::text_layout_bounds(text);
        let clip = shape.clip_rect.intersect(viewport);
        if !bounds.intersects(clip) {
            continue;
        }
        if !bounds.is_finite() || !clip.is_finite() {
            return Err("Invalid text geometry");
        }
        text_bounds.push([rect(bounds), rect(clip)]);
        if clip.contains(bounds.center()) {
            let label = text.galley.text();
            banner |= label == LAB;
            composer_hints += usize::from(label == "Сообщение…");
            profile_visible |= label == "Загружено сообщений";
            if let Click(target) = next
                && label == target
                && !text.galley.elided
                && text.opacity_factor > 0.
                && bounds.is_positive()
                && clip
                    .expand(0.5 / output.pixels_per_point)
                    .contains_rect(bounds)
                && click.replace(bounds.center()).is_some()
            {
                return Err("Ambiguous wizard control");
            }
        }
    }
    if !banner || text_bounds.len() < 2 {
        return Err("Synthetic content missing");
    }
    if matches!(next, Click(_)) && click.is_none() {
        return Err("Wizard control missing or clipped");
    }
    Ok(FrameGeometry {
        click,
        text_bounds,
        composer_hints,
        profile_visible,
    })
}

struct FrameGeometry {
    composer_hints: usize,
    profile_visible: bool,
    click: Option<Pos2>,
    text_bounds: Vec<[[f32; 4]; 2]>,
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn write_new(path: &Path, bytes: &[u8]) -> Check<()> {
    File::create_new(path)
        .and_then(|mut file| file.write_all(bytes))
        .map_err(|_| "Cannot write new evidence file")
}

fn encode(image: &egui::ColorImage, points: [u32; 2], scale: f32) -> Check<Vec<u8>> {
    let [w, h] = image.resolution();
    if !(0.5..=4.).contains(&scale)
        || image
            .resolution()
            .into_iter()
            .zip(points)
            .any(|(pixels, points)| pixels.abs_diff((points as f32 * scale).round() as usize) > 1)
        || w.checked_mul(h) != Some(image.pixels().len())
        || image.pixels().is_empty()
    {
        eprintln!(
            "Capture mismatch. Received {w}x{h} px, requested {}x{} pt at {scale}",
            points[0], points[1]
        );
        return Err("Viewport size mismatch. Check display size and scale");
    }
    let first = image.pixels()[0].to_array();
    let mut contrast = 0;
    for pixel in image.pixels() {
        let [r, g, b, a] = pixel.to_array();
        if a > 200
            && (r
                .abs_diff(first[0])
                .max(g.abs_diff(first[1]))
                .max(b.abs_diff(first[2]))
                > 48)
        {
            contrast += 1;
        }
    }
    if contrast < w * h / 2000 {
        return Err("Blank or low-contrast viewport");
    }
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, w as u32, h as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().map_err(|_| "PNG header failed")?;
        writer
            .write_image_data(image.as_raw())
            .map_err(|_| "PNG encode failed")?;
        writer.finish().map_err(|_| "PNG finish failed")?;
    }
    Ok(bytes)
}

struct Runner {
    app: App,
    case: Case,
    output: PathBuf,
    elapsed: Instant,
    ticks: u64,
    settled: u8,
    input: Vec<Event>,
    pending: Option<Receiver<Check<Frame>>>,
    frames: Vec<Frame>,
    result: Option<SyncSender<Check<Vec<Frame>>>>,
}

impl Runner {
    fn stage(&self) -> Check<(String, Next)> {
        if !self.app.startup.lab || self.app.client.is_some() || self.app.local.is_some() {
            return Err("Unexpected profile or connection");
        }
        let i = self.frames.len();
        if !self.case.wizard {
            let style = ["glass", "md3e", "base", "telegram"][i % 4];
            let shade = if i < 4 { "dark" } else { "light" };
            return Ok((format!("{shade}-{style}"), Done));
        }
        let (name, expected, next) = WIZARD[i];
        if self.app.page != expected {
            return Err("Wizard navigation failed");
        }
        let app = &self.app;
        let imported = matches!(
            name,
            "report" | "imported" | "reopened" | "saved-report" | "rollback"
        );
        if imported != app.wizard.current.is_some()
            || (imported
                && (app.settings.slots != [1, 4, 2, 7, 6, 5, 3] || app.settings.active != 7))
            || (name == "cancelled" && app.startup.root.join("import").exists())
            || (name == "imported"
                && (app.model.primary != Some(tg::PeerId(601))
                    || app
                        .model
                        .timelines
                        .get(&tg::PeerId(601))
                        .and_then(|t| t.anchor)
                        .map(|a| a.0)
                        != Some(tg::MessageId(6010))
                    || !matches!(app.model.drafts.get(&601), Some(s) if s == "Synthetic draft 6")))
            || (matches!(name, "rolled-back" | "fresh-choice" | "fresh")
                && (app.settings.slots != [1]
                    || app.settings.active != 1
                    || !app.model.drafts.is_empty()))
        {
            return Err("Wizard profile verification failed");
        }
        if name == "rolled-back"
            && oblique_migration::reopen(&app.startup.root.join("import"))
                .map_err(|_| "Cannot verify rollback")?
                .is_some()
        {
            return Err("Rollback left a profile");
        }
        Ok((name.to_owned(), next))
    }

    fn step(&mut self, ctx: &egui::Context, out: &mut egui::FullOutput) -> Check<bool> {
        if let Some(rx) = &self.pending {
            let frame = match rx.try_recv() {
                Ok(frame) => frame?,
                Err(mpsc::TryRecvError::Empty) => return Ok(false),
                Err(_) => return Err("Viewport callback or PNG worker stopped"),
            };
            self.pending = None;
            let (_, next) = self.stage()?;
            let click = frame.click;
            self.frames.push(frame);
            if self.case.wizard {
                match next {
                    Click(_) => {
                        let pos = Pos2::from(click.ok_or("Missing target")?);
                        let button = |pressed| Event::PointerButton {
                            pos,
                            pressed,
                            button: egui::PointerButton::Primary,
                            modifiers: Default::default(),
                        };
                        self.input = vec![
                            Event::PointerGone,
                            button(false),
                            button(true),
                            Event::PointerMoved(pos),
                        ];
                    }
                    Reopen => {
                        // This synthetic restart retains the same host GL context.
                        let mut fresh = self.case.start(self.app.startup.root.clone(), ctx);
                        std::mem::swap(&mut fresh.wallpaper, &mut self.app.wallpaper);
                        self.app = fresh;
                    }
                    Done => return Ok(true),
                }
            } else if self.frames.len() == 8 {
                return Ok(true);
            } else {
                set_style(&mut self.app, self.frames.len());
            }
            self.elapsed = Instant::now();
            self.settled = 0;
        }
        if self.app.wizard.busy() || !self.input.is_empty() {
            self.settled = 0;
            return Ok(false);
        }
        self.settled += 1;
        if self.settled < 5 {
            return Ok(false);
        }
        let (name, next) = self.stage()?;
        let geometry = measure(out, next, ctx.viewport_rect())?;
        let mut frame = Frame {
            file: format!("{:02}-{name}.png", self.frames.len() + 1),
            sha256: String::new(),
            pixels: [0; 2],
            pixels_per_point: out.pixels_per_point,
            style: self.app.settings.theme.mode.name(),
            dark: self.app.settings.theme.night.unwrap_or(false),
            slots: self.app.settings.slots.len(),
            active: self.app.settings.active,
            click: geometry.click.map(|p| [p.x, p.y]),
            text_bounds: geometry.text_bounds,
            composer_hints: geometry.composer_hints,
            profile_visible: geometry.profile_visible,
        };
        let (tx, rx) = mpsc::sync_channel(1);
        self.pending = Some(rx);
        let directory = self.output.clone();
        let points = self.case.points;
        let screenshot = egui::ScreenshotCallback::new(move |image| {
            // At most one frame in flight. Never compress on the render thread.
            std::thread::spawn(move || {
                let result = encode(&image, points, frame.pixels_per_point).and_then(|png| {
                    write_new(&directory.join(&frame.file), &png)?;
                    frame.pixels = image.resolution();
                    frame.sha256 = digest(&png);
                    Ok(frame)
                });
                let _ = tx.send(result);
            });
        });
        out.viewport_output
            .get_mut(&ViewportId::ROOT)
            .ok_or("No root viewport")?
            .commands
            .push(ViewportCommand::Screenshot(screenshot));
        Ok(false)
    }

    fn finish(&mut self, result: Check<Vec<Frame>>) {
        if let Some(tx) = self.result.take() {
            let _ = tx.send(result);
        }
    }
}

impl eframe::App for Runner {
    fn raw_input_hook(&mut self, _: &egui::Context, input: &mut egui::RawInput) {
        input.events.clear();
        input.dropped_files.clear();
        input.hovered_files.clear();
        input.system_theme = Some(egui::Theme::Light);
        input.focused = true;
        // Never let PNG throughput or worker completion change spinner phase.
        if self.pending.is_none() {
            self.ticks += 1;
        }
        input.time = Some(self.ticks as f64 / 60.);
        if let Some(event) = self.input.pop() {
            input.events.push(event);
        }
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if self.elapsed.elapsed() >= TIMEOUT {
            self.finish(Err("Timed out waiting for native viewport or wizard"));
        }
        if self.result.is_some() {
            self.app.logic(ctx, frame);
            ctx.request_repaint_after(Duration::from_millis(20));
        } else {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui, frame);
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.app.on_exit(gl);
    }

    fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
        if self.result.is_some() {
            match self.step(ctx, output) {
                Ok(false) => return,
                Ok(true) => {
                    let frames = std::mem::take(&mut self.frames);
                    self.finish(Ok(frames));
                }
                Err(e) => self.finish(Err(e)),
            }
            ctx.request_repaint();
        }
    }
}

fn error(message: &'static str) -> eframe::Error {
    eframe::Error::AppCreation(message.into())
}

struct CaptureDirectories {
    profile: tempfile::TempDir,
    evidence: tempfile::TempDir,
    root: PathBuf,
    output: PathBuf,
}

fn prepare_directories() -> eframe::Result<CaptureDirectories> {
    let temp = |prefix| {
        let mut builder = tempfile::Builder::new();
        // tempfile directories otherwise inherit the process umask. In
        // particular a normal 022 umask makes the evidence directory 0755.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        builder
            .prefix(prefix)
            .tempdir()
            .map_err(|_| error("Cannot isolate capture"))
    };
    let profile = temp("oblique-fixture-")?;
    let evidence = temp("oblique-frames-")?;
    let root = crate::lab_dir(&profile)
        .map_err(|_| error("Invalid fixture directory"))?
        .join("lab");
    let output = crate::lab_dir(&evidence).map_err(|_| error("Invalid evidence directory"))?;
    for (role, dir) in [("fixture", &root), ("evidence", &output)] {
        oblique_store::lab_private_directory(dir).map_err(|(stage, code)| {
            // No paths, tokens, ACEs or other environment values in logs.
            eframe::Error::AppCreation(
                format!("Capture {role} failed at {stage} (OS code {code:?})").into(),
            )
        })?;
    }
    Ok(CaptureDirectories {
        profile,
        evidence,
        root,
        output,
    })
}

pub(crate) fn run() -> eframe::Result {
    let args = std::env::args_os()
        .skip(2)
        .map(|arg| {
            arg.into_string()
                .map_err(|_| error("Invalid capture argument"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let case = Case::parse(&args.iter().map(String::as_str).collect::<Vec<_>>()).map_err(error)?;
    let CaptureDirectories {
        profile,
        evidence,
        root,
        output,
    } = prepare_directories()?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("io.github.folzy1092.Oblique.LabCapture")
            .with_inner_size(case.points.map(|v| v as f32 * case.zoom))
            .with_icon(crate::icon()),
        ..Default::default()
    };
    let (tx, rx) = mpsc::sync_channel(1);
    eframe::run_native(
        "Oblique · Синтетические снимки",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_zoom_factor(case.zoom);
            let app = case.start(root, &cc.egui_ctx);
            Ok(Box::new(Runner {
                app,
                case,
                output,
                elapsed: Instant::now(),
                ticks: 0,
                settled: 0,
                input: vec![],
                pending: None,
                frames: vec![],
                result: Some(tx),
            }))
        }),
    )?;
    let frames = rx
        .try_recv()
        .map_err(|_| error("Capture interrupted"))?
        .map_err(error)?;
    profile
        .close()
        .map_err(|_| error("Cannot remove temporary fixture"))?;
    let mut hasher = Sha256::new();
    std::env::current_exe()
        .and_then(File::open)
        .and_then(|mut source| std::io::copy(&mut source, &mut hasher))
        .map_err(|_| error("Cannot identify executable"))?;
    let manifest = serde_json::to_vec(&serde_json::json!({
        "schema": 1, "synthetic": true, "renderer": "glow", "locale": "ru",
        "binary_sha256": format!("{:x}", hasher.finalize()),
        "os": std::env::consts::OS, "arch": std::env::consts::ARCH,
        "case": case, "frames": frames,
    }))
    .map_err(|_| error("Cannot encode manifest"))?;
    write_new(&evidence.path().join("frames.json"), &manifest).map_err(error)?;
    let path = evidence.keep();
    println!(
        "{}",
        serde_json::json!({"directory": path.file_name().and_then(|v| v.to_str()), "count": frames.len(), "manifest_sha256": digest(&manifest)})
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::App as _;
    use egui::{Color32, ColorImage};

    #[test]
    fn aligned_layout_and_click_follow_the_drawn_galley_inside_its_clip() {
        let ctx = egui::Context::default();
        let viewport = Rect::from_min_size(Pos2::ZERO, egui::vec2(920., 520.));
        for (align, offset) in [
            (egui::Align::LEFT, 0.),
            (egui::Align::Center, 0.5),
            (egui::Align::RIGHT, 1.),
        ] {
            let mut expected = Rect::NOTHING;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(viewport),
                    ..Default::default()
                },
                |ui| {
                    ui.label(LAB);
                    let mut job = egui::text::LayoutJob::simple_singleline(
                        "17 КиБ / 2739 МиБ".into(),
                        egui::FontId::proportional(16.),
                        Color32::WHITE,
                    );
                    job.halign = align;
                    let galley = ui.painter().layout_job(job);
                    let pos = egui::pos2(420., 200.);
                    expected = Rect::from_min_size(
                        pos - egui::vec2(offset * galley.size().x, 0.),
                        galley.size(),
                    );
                    ui.painter().with_clip_rect(expected.expand(1.)).galley(
                        pos,
                        galley,
                        Color32::WHITE,
                    );
                },
            );
            output.textures_delta.clear();
            let target = Click("17 КиБ / 2739 МиБ");
            let layout = measure(&output, target, viewport).unwrap();
            let center = layout.click.unwrap();
            assert!(
                center.distance(expected.center()) <= 0.51,
                "{align:?} {center:?} {expected:?}"
            );
            let [bounds, _] = layout.text_bounds.last().unwrap();
            for (actual, expected) in bounds.iter().zip(rect(expected)) {
                assert!((actual - expected).abs() <= 0.51);
            }
            let shape = output.shapes.last_mut().unwrap();
            let egui::Shape::Text(text) = &mut shape.shape else {
                panic!()
            };
            text.angle = std::f32::consts::FRAC_PI_2;
            let rotated = crate::text_layout_bounds(text);
            assert!((rotated.width() - expected.height()).abs() < 0.05);
            assert!((rotated.height() - expected.width()).abs() < 0.05);
            assert!((rotated.right() - text.pos.x).abs() < 0.05);
            assert!((rotated.top() - (text.pos.y - offset * expected.width())).abs() <= 0.51);
            text.angle = 0.;
            text.opacity_factor = 0.;
            assert!(measure(&output, target, viewport).is_err());
            let shape = output.shapes.last_mut().unwrap();
            let egui::Shape::Text(text) = &mut shape.shape else {
                panic!()
            };
            text.opacity_factor = 1.;
            shape.clip_rect.min.x = center.x - 4.;
            assert!(shape.clip_rect.contains(center));
            assert!(measure(&output, target, viewport).is_err());
        }
    }

    #[test]
    fn both_capture_directories_are_private_before_graphics() {
        let dirs = prepare_directories().unwrap();
        assert!(dirs.root.is_dir() && dirs.output.is_dir());
        assert_ne!(dirs.root.parent(), Some(dirs.output.as_path()));
        oblique_store::private_directory(&dirs.root).unwrap();
        oblique_store::private_directory(&dirs.output).unwrap();
        #[cfg(unix)]
        for path in [dirs.profile.path(), dirs.evidence.path()] {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
        }
        dirs.profile.close().unwrap();
        dirs.evidence.close().unwrap();
        assert!(!dirs.root.exists() && !dirs.output.exists());
    }

    #[test]
    fn only_named_fixture_cases() {
        for args in [
            &["../../profile"][..],
            &["wizard", "/tmp"],
            &["wizard", "normal", "extra"],
            &["styles", "small", "muted", "one", "split", "offline"],
            &["styles", "narrow", "cool", "two"],
            &[
                "styles", "small", "cool", "one", "single", "content", "extra",
            ],
        ] {
            assert!(Case::parse(args).is_err());
        }
        let case = Case::parse(&["styles", "portrait", "warm", "one", "split", "error"]).unwrap();
        assert!(case.split);
        assert_eq!(case.accounts, 1);
        assert_eq!(case.points, [1340, 1240]);
        assert!(Case::parse(&["wizard"]).unwrap().wizard);
        let scaled = Case::parse(&["wizard", "scaled"]).unwrap();
        assert_eq!(scaled.points.map(|v| v as f32 * scaled.zoom), [960., 540.]);
    }

    #[test]
    fn reject_blank_mis_sized_or_replaced_evidence() {
        let blank = ColorImage::filled([96, 64], Color32::BLACK);
        assert!(encode(&blank, [96, 64], 1.).is_err());
        let mut sample = blank;
        sample.pixels_mut()[..50].fill(Color32::WHITE);
        assert!(encode(&sample, [96, 64], f32::NAN).is_err());
        assert!(encode(&sample, [96, 64], 2.).is_err());
        let bytes = encode(&sample, [48, 32], 2.).unwrap();
        let decoder = png::Decoder::new(std::io::Cursor::new(&bytes));
        let mut reader = decoder.read_info().unwrap();
        let mut decoded = vec![0; reader.output_buffer_size().unwrap()];
        reader.next_frame(&mut decoded).unwrap();
        assert_eq!(decoded, sample.as_raw());
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("frame.png");
        write_new(&dest, &bytes).unwrap();
        assert!(write_new(&dest, b"replacement").is_err());
        assert_eq!(std::fs::read(dest).unwrap(), bytes);
    }

    #[test]
    fn ignore_external_input_and_fail_on_missing_or_clipped_controls() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let case = Case::parse(&["wizard"]).unwrap();
        let root = crate::lab_dir(&dir).unwrap().join("lab");
        oblique_store::private_directory(&root).unwrap();
        let app = case.start(root, &ctx);
        let (tx, rx) = mpsc::sync_channel(1);
        let mut runner = Runner {
            app,
            case,
            output: dir.path().to_owned(),
            elapsed: Instant::now(),
            ticks: 0,
            settled: 0,
            input: vec![],
            pending: None,
            frames: vec![],
            result: Some(tx),
        };
        let viewport = Rect::from_min_size(Pos2::ZERO, egui::vec2(1280., 720.));
        let mut input = egui::RawInput {
            screen_rect: Some(viewport),
            events: vec![
                Event::Text("external".into()),
                Event::Paste("external".into()),
            ],
            hovered_files: vec![egui::HoveredFile::default()],
            ..Default::default()
        };
        runner.raw_input_hook(&ctx, &mut input);
        assert!(input.events.is_empty() && input.hovered_files.is_empty());
        let mut frame = eframe::Frame::_new_kittest();
        let mut output = ctx.run_ui(input, |ui| runner.ui(ui, &mut frame));
        let target = measure(&output, Click(OPEN), viewport)
            .unwrap()
            .click
            .unwrap();
        assert!(viewport.contains(target));
        assert!(measure(&output, Click(FIXTURE), viewport).is_err());
        assert!(
            measure(
                &output,
                Click(OPEN),
                Rect::from_min_max(Pos2::ZERO, egui::pos2(1280., 70.))
            )
            .is_err()
        );
        output.textures_delta.clear();
        runner.elapsed = Instant::now() - TIMEOUT;
        let mut output = ctx.run_ui(Default::default(), |ui| runner.logic(ui.ctx(), &mut frame));
        output.textures_delta.clear();
        assert!(rx.try_recv().unwrap().is_err());
        assert!(!dir.path().join("frames.json").exists());
    }
}
