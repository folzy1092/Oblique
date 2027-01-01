#![forbid(unsafe_code)]
#![cfg_attr(
    all(windows, not(debug_assertions), not(feature = "lab")),
    windows_subsystem = "windows"
)]
mod actions;
mod app;
mod appearance;
mod attachment;
mod avatar;
mod chat_keys;
mod chats;
mod cloud_draft_panel;
mod contacts;
mod desktop_shell;
mod errors;
mod folder_view;
mod heights;
#[path = "chats/message_shot/mod.rs"]
pub mod message_shot;
mod metrics;
mod model;
mod navigation;
mod notices;
mod notification_policy;
mod paste_guard;
mod picker;
mod plugins;
mod profile;
mod roster;
mod setup;
mod streamer;
mod theme;
mod typing_state;
pub mod unread_badge;
mod updates;
mod view;
mod web;
mod wizard;

use eframe::egui;
use std::path::PathBuf;

// An explicit lab-only marker for the native measurement harness. A release
// compiler can inline short argument comparisons and omit string constants.
#[cfg(feature = "lab")]
#[used]
static LAB_BUILD: &[u8] = b"oblique-qa-v1 --lab";

const ID: &str = "io.github.folzy1092.Oblique";

/// Logical layout in viewport points. A galley's origin is the alignment
/// anchor, which need not be its left edge. Do not substitute glyph ink
/// extents here: whitespace still participates in layout and click targets.
#[cfg(any(test, feature = "lab"))]
fn text_layout_bounds(text: &egui::epaint::TextShape) -> egui::Rect {
    text.galley
        .rect
        .rotate_bb(egui::emath::Rot2::from_angle(text.angle))
        .translate(text.pos.to_vec2())
}

struct Startup {
    root: PathBuf,
    lab: bool,
    #[cfg(feature = "lab")]
    fixture: bool,
    #[cfg(feature = "lab")]
    _temp: Option<tempfile::TempDir>,
}

#[cfg(any(test, feature = "lab"))]
fn lab_dir(temp: &tempfile::TempDir) -> std::io::Result<PathBuf> {
    // Canonicalize Unix temp aliases only. Windows canonicalize returns a
    // verbatim namespace, which is intentionally rejected by the vault.
    #[cfg(unix)]
    {
        temp.path().canonicalize()
    }
    #[cfg(not(unix))]
    {
        Ok(temp.path().to_path_buf())
    }
}

impl Startup {
    fn prepare() -> Result<Self, &'static str> {
        #[cfg(feature = "lab")]
        std::hint::black_box(LAB_BUILD);
        #[cfg(windows)]
        oblique_windows_shell::set_identity().map_err(
            |_| "Не удалось задать идентификатор Oblique в Windows. Проверьте установку приложения.",
        )?;
        let args: Vec<_> = std::env::args_os().skip(1).collect();
        #[cfg(feature = "lab")]
        if args.len() == 1
            && (args[0] == "--lab" || args[0] == "--lab-wizard" || args[0] == "--lab-notify")
        {
            let temp = tempfile::tempdir().map_err(|_| "Cannot isolate the test directory")?;
            let root = lab_dir(&temp)
                .map_err(|_| "Cannot open test directory")?
                .join("lab");
            oblique_store::private_directory(&root).map_err(|_| "Cannot protect test directory")?;
            return Ok(Self {
                root,
                lab: true,
                fixture: args[0] != "--lab-wizard",
                _temp: Some(temp),
            });
        }
        if !args.is_empty() {
            return Err("Unsupported startup argument. No profile opened.");
        }
        let root = directories::ProjectDirs::from("io.github", "folzy1092", "Oblique")
            .ok_or("Не найдена личная папка для данных. Проверьте локальную учётную запись ОС.")?
            .data_local_dir()
            .to_owned();
        oblique_store::private_directory(&root)
            .map_err(|_| "Не удалось открыть личную папку Oblique. Проверьте свободное место и права доступа. Используйте локальную папку без ссылок. Не удаляйте профиль.")?;
        Ok(Self {
            root,
            lab: false,
            #[cfg(feature = "lab")]
            fixture: false,
            #[cfg(feature = "lab")]
            _temp: None,
        })
    }
}

fn icon() -> egui::IconData {
    let mut rgba = Vec::with_capacity(128 * 128 * 4);
    for y in 0..128 {
        for x in 0..128 {
            let (u, v) = (x as f32 - 63.5, y as f32 - 63.5);
            let r = (u + 0.36 * v).hypot(v);
            let c = if u.abs().max(v.abs()) > 59.
                || (u.abs() - 32.).max(0.).hypot((v.abs() - 32.).max(0.)) > 27.
            {
                [0; 4]
            } else if (20.0..34.0).contains(&r) || ((u + 0.36 * v).abs() < 5.0 && v.abs() < 42.) {
                [255, 246, 249, 255]
            } else {
                [
                    120 + (x / 5) as u8,
                    73 + (y / 4) as u8,
                    104 + (x / 3) as u8,
                    255,
                ]
            };
            rgba.extend(c);
        }
    }
    egui::IconData {
        rgba,
        width: 128,
        height: 128,
    }
}

// Finder and the Windows GUI subsystem normally hide standard error.
// Keep command-line probes noninteractive, including rejected lab flags.
// Only static messages can reach the dialog. Never include paths or driver output.
fn stop_launch(message: &'static str, code: i32) -> ! {
    eprintln!("{message}");
    if cfg!(any(windows, target_os = "macos")) && std::env::args_os().nth(1).is_none() {
        let _ = rfd::MessageDialog::new()
            .set_title("Не удалось открыть Oblique")
            .set_level(rfd::MessageLevel::Error)
            .set_description(message)
            .show();
    }
    std::process::exit(code);
}

/// The lab has no desktop, so that a measurement changes nothing around it.
fn has_desktop(startup: &Startup) -> bool {
    #[cfg(feature = "lab")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--lab-notify")) {
        return true;
    }
    !startup.lab
}

/// `None` if a running copy has come to the front instead.
#[cfg(windows)]
fn only_copy(startup: &Startup) -> Option<oblique_windows_shell::OnlyCopy> {
    use oblique_windows_shell::Start;
    // Longer than saving and leaving the network take.
    let patience = std::time::Duration::from_secs(10);
    let name = oblique_windows_shell::copy_name(&startup.root);
    match oblique_windows_shell::only_copy(&name, patience) {
        Start::First(copy) => Some(copy),
        Start::Shown => None,
        Start::Silent => stop_launch(
            "Oblique уже запущен, но не отвечает. Подождите немного или завершите его в Диспетчере задач и откройте снова.",
            3,
        ),
    }
}

fn main() -> eframe::Result {
    #[cfg(feature = "lab")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--lab-capture")) {
        return app::captures::run();
    }
    let startup = match Startup::prepare() {
        Ok(startup) => startup,
        Err(e) => stop_launch(e, 2),
    };
    let desktop = has_desktop(&startup);
    // Held until the profile is closed at the end of this function.
    #[cfg(windows)]
    let _copy = if desktop {
        match only_copy(&startup) {
            Some(copy) => Some(copy),
            None => return Ok(()),
        }
    } else {
        None
    };
    let title = if startup.lab {
        "Oblique · Синтетический стенд"
    } else {
        "Oblique"
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id(ID)
            .with_title(title)
            .with_inner_size([1340., 820.])
            .with_min_inner_size([420., 480.])
            .with_icon(icon()),
        ..Default::default()
    };
    eframe::run_native(
        title,
        options,
        Box::new(move |cc| {
            let shell = desktop
                .then(|| desktop_shell::start(cc, &startup))
                .flatten();
            Ok(Box::new(
                app::App::new(startup, &cc.egui_ctx).with_shell(shell),
            ))
        }),
    )
    .unwrap_or_else(|_| {
        stop_launch(
            "Не удалось открыть окно приложения. Проверьте графический драйвер и поддержку OpenGL в этом сеансе.",
            1,
        )
    });
    Ok(())
}

#[path = "photo_viewer_state/egui.rs"]
mod photo_viewer_egui;
mod photo_viewer_state;

#[path = "photo_viewer_state/integration.rs"]
mod photo_viewer_integration;
