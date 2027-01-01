//! Local-only import. The wizard does not have a transport or vault handle.
mod coverage;
#[cfg(test)]
mod interaction;
mod review;
use crate::chats::question::{meant, pressed};
use crate::picker::Picker;
use crate::profile::Settings;
use crate::theme::{DoubleClick, Mode, Palette, Theme};
use eframe::egui::{self, RichText};
use oblique_migration::{self as mig, MawGramVersion, Plan, Profile, Style};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    task::Poll,
    thread,
};

type Response = Result<Step, mig::Error>;

fn rgb([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

fn state(enabled: bool) -> &'static str {
    if enabled { "вкл." } else { "выкл." }
}

// No account, proxy, or undo history enters a preview or its worker.
fn appearance(active: &Settings) -> Settings {
    Settings {
        theme: active.theme,
        wallpaper: active.wallpaper,
        compact: active.compact,
        quick: active.quick,
        profile: active.profile,
        paste_guard: active.paste_guard,
        ..Default::default()
    }
}

// Show clipboard changes even when the detailed comparison is collapsed.
fn gesture_changes(ui: &mut egui::Ui, active: Theme, preview: Theme) {
    let mut copy = false;
    let mut forward = false;
    for (direction, outgoing) in [("Входящие", false), ("Исходящие", true)] {
        let before = active.double_click(outgoing);
        let after = preview.double_click(outgoing);
        if before != after {
            ui.label(format!(
                "{direction} · двойной щелчок  {} → {}",
                before.label(outgoing),
                after.label(outgoing)
            ));
            copy |= after == DoubleClick::Copy;
            forward |= after == DoubleClick::Forward;
        }
    }
    if forward {
        ui.weak(
            "Двойной щелчок откроет выбор получателя. Для пересылки потребуется подтверждение.",
        );
    }
    if copy {
        ui.weak("При двойном щелчке текст сообщения попадёт в системный буфер обмена, если копирование разрешено.");
    }
}

// MawGram 0.7.0's preset writer preserves shapes 7 and 8. Its preset
// reader caps them at 6, but the normal renderer supports both polygons.
// Keep the file value and show the difference before confirmation.
fn preset_avatar(ui: &mut egui::Ui, plan: &Plan, p: Palette) {
    let Some(kind @ (7 | 8)) = plan
        .sparse_overrides()
        .and_then(|set| set.integer("maw_avatar_shape"))
    else {
        return;
    };
    ui.label("Форма аватара в пресете");
    for (label, shape) in [("Oblique", kind as u8), ("MawGram 0.7.0", 6)] {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(27.), egui::Sense::hover());
            crate::avatar::draw(
                ui,
                rect.center(),
                12.,
                shape,
                p.avatar_corners,
                None,
                p.primary,
            );
            ui.label(format!(
                "{label} · {}",
                crate::avatar::LABELS[usize::from(shape)]
            ));
        });
    }
    ui.weak("При импорте этого файла MawGram 0.7.0 выберет «Солнце».");
}

fn scheme(night: Option<bool>) -> &'static str {
    match night {
        Some(true) => "Тёмная",
        Some(false) => "Светлая",
        None => "Система",
    }
}

/// Every reviewed difference, including actions that have their own wording.
fn changes(ui: &mut egui::Ui, active: &Settings, result: &Settings) {
    compare(ui, active, result);
    gesture_changes(ui, active.theme, result.theme);
}

fn compare(ui: &mut egui::Ui, active: &Settings, preview: &Settings) {
    if !active.appearance_differs(preview) {
        ui.label("Оформление, действия в чате и проверка перед отправкой совпадают.");
        return;
    }
    let (a, b) = (active.theme, preview.theme);
    let (wa, wb) = (active.wallpaper, preview.wallpaper);
    let intensity = |level| match level {
        0 => "выкл.",
        1 => "плавные",
        _ => "выразительные",
    };
    let shape = |t: Theme| crate::avatar::label(t.shape, t.avatar_corners);
    let wall = |n| match n {
        -1 => "случайно".to_owned(),
        0 => "выкл.".to_owned(),
        _ => format!("№{n}"),
    };
    for (label, before, after) in [
        ("Стиль", a.mode.name(), b.mode.name()),
        ("Тема", scheme(a.night), scheme(b.night)),
        ("Форма аватара", shape(a), shape(b)),
        ("Эффекты", intensity(a.intensity), intensity(b.intensity)),
    ] {
        if before != after {
            ui.label(format!("{label}  {before} → {after}"));
        }
    }
    if a.accent != b.accent {
        ui.label(format!("Акцент  {} → {}", rgb(a.accent), rgb(b.accent)));
    }
    if wa.style() != wb.style() {
        ui.label(format!("Обои  {} → {}", wall(wa.style()), wall(wb.style())));
    }
    for (label, before, after, unit) in [
        (
            "Плотность стекла",
            u32::from(a.opacity),
            u32::from(b.opacity),
            " %",
        ),
        (
            "Плотность панелей",
            a.panel_opacity.into(),
            b.panel_opacity.into(),
            " %",
        ),
        ("Скругление", a.radius.into(), b.radius.into(), ""),
        (
            "Скругление аватара",
            a.avatar_corners.into(),
            b.avatar_corners.into(),
            "",
        ),
        ("Скорость наведения", a.speed.into(), b.speed.into(), " %"),
        (
            "Частота эффектов",
            a.animation_fps.into(),
            b.animation_fps.into(),
            " кадр/с",
        ),
        ("Частота обоев", wa.fps(), wb.fps(), " кадров/с"),
        ("Размер обоев", wa.resolution(), wb.resolution(), " пикс."),
    ] {
        if before != after {
            ui.label(format!("{label}  {before}{unit} → {after}{unit}"));
        }
    }
    for (label, before, after) in [
        (
            "Единый фон в режиме стекла",
            a.unified_background,
            b.unified_background,
        ),
        ("Обводка в режиме стекла", a.glass_border, b.glass_border),
        ("Анимации", a.animations, b.animations),
        ("Анимация при наведении", a.motion, b.motion),
        (Theme::MD3_SPRING, a.md3_spring, b.md3_spring),
        ("Статичный фон", wa.still(), wb.still()),
        (oblique_wallpaper::Settings::PAUSE, wa.pause(), wb.pause()),
        (oblique_wallpaper::Settings::LITE, wa.lite(), wb.lite()),
        ("Вращение аватара", a.spin, b.spin),
        ("Скрывать аватары в списке", a.hide_avatars, b.hide_avatars),
        (Theme::NAME_ACCENT, a.name_accent, b.name_accent),
        (
            Theme::EXACT_UNREAD,
            a.disable_number_rounding,
            b.disable_number_rounding,
        ),
        (Theme::LOUD_FOLDERS, a.loud_folders, b.loud_folders),
        (Theme::HIDE_ALL_CHATS, a.hide_all_chats, b.hide_all_chats),
        ("Секунды в сообщениях", a.seconds, b.seconds),
        ("Счётчик символов", a.chars_counter, b.chars_counter),
        ("Значок правки", a.edited_icon, b.edited_icon),
        (
            Theme::REMOVE_TAIL,
            a.remove_message_tail,
            b.remove_message_tail,
        ),
        (
            "Скруглять выделение",
            a.rounded_selection,
            b.rounded_selection,
        ),
        ("Узкое боковое меню", a.compact_rail, b.compact_rail),
        ("Имена в быстрых чатах", a.quick_names, b.quick_names),
        ("Панель быстрых чатов", active.quick, preview.quick),
        ("Компактный список", active.compact, preview.compact),
        ("Сведения о чате справа", active.profile, preview.profile),
        (
            "Проверка перед отправкой",
            active.paste_guard,
            preview.paste_guard,
        ),
        (
            "Фон на снимке сообщений",
            a.shot.background,
            b.shot.background,
        ),
        (
            "Время на снимке сообщений",
            !a.shot.hide_date,
            !b.shot.hide_date,
        ),
    ] {
        if before != after {
            ui.label(format!("{label}  {} → {}", state(before), state(after)));
        }
    }
    for (_, bit, label) in crate::streamer::SWITCHES {
        let (before, after) = (a.streamer.switch(bit), b.streamer.switch(bit));
        if before != after {
            ui.label(format!("{label}  {} → {}", state(before), state(after)));
        }
    }
    let [before, after] = [a, b].map(|t| match t.streamer.capture_mode() {
        0 => "показывать",
        1 => "чёрный прямоугольник",
        _ => "не показывать",
    });
    if before != after {
        ui.label(format!("Окно на записи экрана  {before} → {after}"));
    }
    let (before, after) = (a.shot.theme_label(), b.shot.theme_label());
    if before != after {
        ui.label(format!("Тема снимка  {before} → {after}"));
    }
    if a.mode == b.mode && a.style_flags() != b.style_flags() {
        ui.label("Различаются настройки MD3, скрытые текущим стилем.");
    }
    if a.navigation != b.navigation {
        ui.label("Настройки боковой панели различаются.");
        let (top, bottom) = a.navigation.visible();
        let (new_top, new_bottom) = b.navigation.visible();
        for (label, before, after) in [("Сверху", top, new_top), ("Снизу", bottom, new_bottom)]
        {
            if before != after {
                let [left, right] = [before, after].map(|items| {
                    let titles: Vec<_> = items
                        .into_iter()
                        .flatten()
                        .map(|item| item.title())
                        .collect();
                    if titles.is_empty() {
                        "пусто".into()
                    } else {
                        titles.join(", ")
                    }
                });
                ui.label(format!("{label}  {left} → {right}"));
            }
        }
    }
}

fn saved_values<'a>(
    ui: &mut egui::Ui,
    set: &mig::Preferences,
    keys: impl IntoIterator<Item = &'a str>,
) {
    for key in keys {
        let value = if matches!(key, "double_click_incoming" | "double_click_outgoing") {
            let n = set.integer(key).unwrap_or(5);
            let action = DoubleClick::from_legacy(n).label(key == "double_click_outgoing");
            format!("{n} · {action}")
        } else if let Some(flag) = set.bool(key) {
            state(flag).to_owned()
        } else if let Some(n) = set.integer(key) {
            n.to_string()
        } else if key == "maw_accent_color" {
            rgb(set.accent())
        } else {
            set.rail_items(key == "maw_rail_bottom_items")
                .collect::<Vec<_>>()
                .join(", ")
        };
        ui.monospace(format!("{key}  {value}"));
    }
}

struct UndoReview {
    plan: mig::UndoPlan,
    target: Option<[u8; 32]>,
    first_appearance: (Theme, bool),
    first_layout: [bool; 2],
}
impl UndoReview {
    fn read(destination: &std::path::Path, current: &Profile) -> Result<Box<Self>, mig::Error> {
        let plan = mig::preview_undo(destination, current)?;
        let target = plan.previous().map(Profile::selection_digest).transpose()?;
        // The cold wizard has no vault. Its only durable source for the
        // previous guard and theme is the exact preceding journal record.
        let mut settings = Settings::default();
        settings.restore_import(plan.previous());
        Ok(Box::new(Self {
            plan,
            target,
            first_appearance: (settings.theme, settings.paste_guard),
            first_layout: [settings.compact, settings.profile],
        }))
    }
    fn effects(&self, active: &Settings, unlocked: bool, mismatch: bool) -> Option<(Theme, bool)> {
        if !unlocked {
            Some(self.first_appearance)
        } else if !mismatch && active.can_finish_undo(self.target) {
            active.undo_effects()
        } else {
            None
        }
    }
}

enum Step {
    Restored(Box<Settings>),
    UndoReview(Box<UndoReview>),
    Undone(Option<Profile>),
    Source,
    Preview(Box<Plan>),
    Finished(
        Option<Profile>,
        Option<mig::Preferences>,
        Option<Box<Profile>>,
    ),
    Saved(&'static str),
}
enum Selection {
    Folder(PathBuf),
    Preset(PathBuf),
    Export(PathBuf),
}
#[derive(Default)]
pub struct Wizard {
    picker: Option<Picker<Selection>>,
    export_review: Option<Box<review::Export>>,
    section: review::Section,
    plan: Option<Plan>,
    pub current: Option<Profile>,
    selected: Option<[u8; 32]>,
    valid_selection: bool,
    recovery: Option<Arc<mig::PublishedUndo>>,
    rx: Option<Receiver<Response>>,
    cancel: Arc<AtomicBool>,
    status: Option<String>,
    undo: Option<Box<UndoReview>>,
    confirmed_closed: bool,
    // A fresh settings-only choice must precede even the first source picker.
    // Deliberately ephemeral. An earlier visit is not permission to downgrade.
    settings_only: bool,
}

pub enum Action {
    FinishUndo,
    Restored(Box<Settings>),
    Return {
        proceed: bool,
    },
    Changed {
        previous: Option<Box<Profile>>,
        undo: bool,
        patch: Option<mig::Preferences>,
    },
}

pub fn wallpaper(profile: &mig::Preferences) -> oblique_wallpaper::Settings {
    let mut settings = oblique_wallpaper::Settings::from_legacy(
        profile.integer("maw_studio_bg_style").unwrap_or(-1).into(),
        profile.integer("maw_studio_bg_fps").unwrap_or(30).into(),
        profile.integer("maw_studio_bg_res").unwrap_or(1024).into(),
    );
    settings.set_still(profile.bool("maw_opt_static_md3e").unwrap_or(false));
    settings.set_pause(profile.bool("maw_opt_pause_bg").unwrap_or(true));
    settings.set_lite(profile.bool("maw_opt_lite_glass").unwrap_or(false));
    settings
}

pub fn imported(profile: &Profile) -> Theme {
    from_preferences(profile.preferences())
}

pub fn from_preferences(profile: &mig::Preferences) -> Theme {
    let mode = match profile.style() {
        Style::GlassMd3e => Mode::Glass,
        Style::Md3e => Mode::Expressive,
        Style::BaseMd3 => Mode::Base,
        Style::Telegram => Mode::Classic,
    };
    Theme {
        mode,
        masked_md3_off: mode == Mode::Glass && profile.bool("md3") == Some(false),
        masked_base: matches!(mode, Mode::Glass | Mode::Classic)
            && profile.bool("maw_base_md3") == Some(true),
        accent: profile.accent(),
        opacity: profile.integer("maw_glass_bubble_opacity").unwrap_or(54) as u8,
        radius: profile.integer("maw_glass_radius").unwrap_or(18) as u8,
        panel_opacity: profile.integer("maw_glass_opacity").unwrap_or(42) as u8,
        glass_border: profile.bool("maw_glass_border").unwrap_or(false),
        unified_background: profile.bool("maw_glass_unified_bg").unwrap_or(true),
        animations: profile.bool("maw_anim_enabled").unwrap_or(true),
        intensity: profile.integer("maw_anim_intensity").unwrap_or(2) as u8,
        speed: profile.integer("maw_anim_speed").unwrap_or(100) as u8,
        animation_fps: profile.integer("maw_anim_fps").unwrap_or(144) as u8,
        motion: profile.bool("maw_anim_hover").unwrap_or(true),
        md3_spring: profile.bool("md3_expressive").unwrap_or(true),
        shape: profile.integer("maw_avatar_shape").unwrap_or(1) as u8,
        avatar_corners: profile.integer("avatar_corners").unwrap_or(28) as u8,
        name_accent: profile.bool("name_accent").unwrap_or(false),
        disable_number_rounding: profile.bool("disable_number_rounding").unwrap_or(false),
        loud_folders: profile.integer("folder_counter") == Some(1),
        hide_all_chats: profile.bool("hide_all_chats").unwrap_or(false),
        spin: profile.bool("maw_avatar_rotate").unwrap_or(false),
        seconds: profile.bool("time_with_seconds").unwrap_or(true),
        chars_counter: profile.bool("chars_counter").unwrap_or(true),
        edited_icon: profile.bool("edited_icon").unwrap_or(true),
        remove_message_tail: profile.bool("remove_message_tail").unwrap_or(false),
        double_click_incoming: DoubleClick::from_legacy(
            profile.integer("double_click_incoming").unwrap_or(0),
        ),
        double_click_outgoing: DoubleClick::from_legacy(
            profile.integer("double_click_outgoing").unwrap_or(0),
        ),
        hide_avatars: profile.bool("maw_hide_chatlist_avatars").unwrap_or(false),
        navigation: crate::navigation::Navigation::from_legacy(profile),
        compact_rail: profile.bool("maw_rail_compact").unwrap_or(false),
        quick_names: profile.bool("maw_quick_bar_show_names").unwrap_or(true),
        rounded_selection: profile.bool("md3_rounded_selection").unwrap_or(true),
        shot: crate::chats::shot::Prefs {
            theme: profile.integer("exd_shot_theme").unwrap_or(0) as u8,
            background: profile.bool("exd_shot_background").unwrap_or(true),
            hide_date: profile.bool("exd_shot_hide_date").unwrap_or(false),
        },
        streamer: crate::streamer::Streamer::read(profile, None),
        night: None,
    }
}

// A stale first-run window must not change the settings selected for a
// profile that another instance just created. Never follow the vault path.
fn check_first_run(destination: &std::path::Path, first: bool) -> Result<(), mig::Error> {
    if !first {
        return Ok(());
    }
    let root = destination.parent().ok_or(mig::Error::UnsafePath)?;
    match root.join("profile.redb").symlink_metadata() {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => Err(mig::Error::ProfileConflict),
    }
}

fn space_label(disk: mig::StorageEstimate) -> String {
    // Never imply that an import fits by rounding up the free space.
    let free = match disk.available {
        0..1024 => format!("{} Б", disk.available),
        1024..1_048_576 => format!("{} КиБ", disk.available / 1024),
        _ => format!("{} МиБ", disk.available / 1_048_576),
    };
    format!("{} КиБ / {free}", disk.required.div_ceil(1024))
}

impl Wizard {
    pub fn select(&mut self, profile: Option<Profile>) -> Option<Profile> {
        self.picker = None;
        self.export_review = None;
        self.recovery = None;
        self.selected = profile.as_ref().and_then(|p| p.selection_digest().ok());
        self.valid_selection = profile.is_none() || self.selected.is_some();
        std::mem::replace(&mut self.current, profile)
    }
    pub fn refresh(
        &mut self,
        result: Result<(Option<Profile>, Option<Box<mig::PublishedUndo>>), mig::Error>,
    ) {
        *self = Self::default();
        match result {
            Ok((current, recovery)) => {
                self.select(current);
                self.recovery = recovery.map(Arc::from);
            }
            Err(err) => self.status = Some(crate::errors::migration(err)),
        }
    }
    pub fn finish_undo(
        &mut self,
        ctx: &egui::Context,
        destination: PathBuf,
        active: &Settings,
        save: impl FnOnce(&Settings, Arc<AtomicBool>) -> Result<(), mig::Error> + Send + 'static,
    ) {
        let Some(applied) = active.applied_selection() else {
            return;
        };
        let Some(proof) = self.recovery.clone() else {
            return;
        };
        let mut next = Box::new(active.clone());
        if !next.finish_undo(self.selected) {
            return;
        }
        self.run(ctx, move |cancel| {
            proof.finish(&destination, applied, &cancel, || {
                save(&next, cancel.clone())
            })?;
            Ok(Step::Restored(next))
        });
    }
    pub fn mismatch(&self, active: &crate::profile::Settings) -> bool {
        !self.valid_selection || active.applied_selection() != self.selected
    }
    pub fn report_only_notice(&mut self) {
        self.status = Some("Отчёт о переносе откачен. Текущие настройки сохранены, так как для этого переноса нет подходящей резервной копии.".into());
    }
    #[cfg(all(test, feature = "lab"))]
    pub(crate) fn stage_test_preset(&mut self, source: &std::path::Path) {
        self.plan = Some(
            mig::preview_preset(source)
                .unwrap()
                .review_against(self.current.as_ref())
                .unwrap(),
        );
    }

    // A worker may already have published the journal. Consume its reply
    // and pair it with the active settings before leaving this profile.
    pub fn leave(&mut self) -> bool {
        if self.busy() {
            return false;
        }
        self.picker = None;
        self.export_review = None;
        self.section = Default::default();
        self.plan = None;
        self.undo = None;
        self.confirmed_closed = false;
        self.settings_only = false;
        self.status = None;
        true
    }

    // Picking does not start a worker. Leaving or locking discards the
    // pending choice, whereas a worker must finish before we leave.
    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }

    fn selected_file(&mut self, ctx: &egui::Context, selection: Selection, destination: PathBuf) {
        match selection {
            Selection::Export(path) => {
                // Only the snapshot shown for this picker may be published.
                let Some(review) = self.export_review.take() else {
                    return;
                };
                self.run(ctx, move |cancel| {
                    mig::export_settings_outside_journal_if(
                        review.profile(),
                        &path,
                        &destination,
                        || !cancel.load(Ordering::Acquire),
                    )?;
                    Ok(Step::Saved(review.saved_notice()))
                });
            }
            Selection::Folder(path) => self.preview(ctx, destination, move |cancel| {
                if cancel.load(Ordering::Acquire) {
                    return Err(mig::Error::Cancelled);
                }
                mig::preview_mawgram(&path, MawGramVersion::V0_7_0).map(Some)
            }),
            Selection::Preset(path) => self.preview(ctx, destination, move |cancel| {
                if cancel.load(Ordering::Acquire) {
                    return Err(mig::Error::Cancelled);
                }
                mig::preview_preset(&path).map(Some)
            }),
        }
    }
    fn run(
        &mut self,
        ctx: &egui::Context,
        task: impl FnOnce(Arc<AtomicBool>) -> Response + Send + 'static,
    ) {
        if self.busy() {
            return;
        }
        self.status = None;
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel.clone();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        self.rx = Some(rx);
        thread::spawn(move || {
            let _ = tx.send(task(cancel));
            ctx.request_repaint();
        });
    }

    fn preview(
        &mut self,
        ctx: &egui::Context,
        destination: PathBuf,
        read: impl FnOnce(&AtomicBool) -> Result<Option<Plan>, mig::Error> + Send + 'static,
    ) {
        let current = self.current.clone();
        self.run(ctx, move |cancel| {
            let Some(plan) = read(&cancel)? else {
                return Ok(Step::Source);
            };
            if cancel.load(Ordering::Acquire) {
                return Err(mig::Error::Cancelled);
            }
            plan.review_against(current.as_ref())?
                .inspect_storage(&destination)
                .map(|plan| Step::Preview(Box::new(plan)))
        });
    }

    fn preview_saved(
        &mut self,
        ctx: &egui::Context,
        destination: PathBuf,
        index: usize,
        active: &Settings,
        unlocked: bool,
    ) {
        let Some(profile) = self.current.clone() else {
            return;
        };
        let mut preview = appearance(active);
        let reapply = unlocked
            && !self.mismatch(active)
            && profile.summary().loaded_preset() == Some(index)
            && profile.presets().get(index).is_some_and(|set| {
                preview.overlay(set);
                active.appearance_differs(&preview)
            });
        self.run(ctx, move |_| {
            profile
                .preview_saved_preset(index, reapply)?
                .inspect_storage(&destination)
                .map(|plan| Step::Preview(Box::new(plan)))
        });
    }

    pub fn poll(&mut self) -> Option<Action> {
        let response = match self.rx.as_ref()?.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => Err(mig::Error::Io),
        };
        self.rx = None;
        let undo = matches!(response, Ok(Step::Undone(_)));
        let response = match response {
            Ok(Step::Undone(profile)) => Ok(Step::Finished(profile, None, None)),
            other => other,
        };
        match response {
            Ok(Step::Restored(settings)) => {
                self.recovery = None;
                self.status =
                    Some("Прерванный откат завершён. Настройки сохранены в профиле.".into());
                return Some(Action::Restored(settings));
            }
            Ok(Step::UndoReview(review)) if !self.cancel.load(Ordering::Acquire) => {
                self.undo = Some(review);
            }
            Ok(Step::Preview(plan)) if !self.cancel.load(Ordering::Acquire) => {
                self.plan = Some(*plan)
            }
            Ok(Step::Finished(profile, patch, predecessor)) => {
                self.status = Some(
                    if profile.is_none() {
                        "Перенос отменён. Исходные настройки остались на месте."
                    } else if undo {
                        "Восстановлен предыдущий набор настроек Oblique."
                    } else if profile
                        .as_ref()
                        .is_some_and(|p| p.summary().loaded_preset().is_some())
                    {
                        "Набор применён. Список наборов сохранён."
                    } else {
                        "Настройки сохранены. Проверьте оформление."
                    }
                    .into(),
                );
                let old_report = self.select(profile);
                // After "start fresh" a retry may be several steps ahead of
                // the vault. Bind its checkpoint to the journal's undo target.
                let previous = if undo {
                    old_report.map(Box::new)
                } else {
                    predecessor
                };
                self.plan = None;
                self.undo = None;
                return Some(Action::Changed {
                    previous,
                    undo,
                    patch,
                });
            }
            Ok(Step::Saved(notice)) => self.status = Some(notice.into()),
            Ok(_) => (),
            Err(mig::Error::ProfileConflict) => {
                // Only a confirmed restoration, a fresh unlock or a new
                // selection can clear proof of a pending interrupted undo.
                // A refused or stale write must not unlock journal edits.
                self.undo = None;
                self.status = Some("Профиль изменился или несовместим. Перезапустите Oblique и проверьте набор перед повторной попыткой.".into());
            }
            Err(error) => self.status = Some(crate::errors::migration(error)),
        }
        None
    }

    fn summary(
        ui: &mut egui::Ui,
        profile: &Profile,
        settings: &Settings,
        preview: bool,
        p: Palette,
        space: Option<mig::StorageEstimate>,
    ) {
        let s = profile.summary();
        egui::Frame::new()
            .inner_margin(16)
            .corner_radius(p.round)
            .fill(p.panel)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let saved = s.loaded_preset();
                if let Some(index) = saved {
                    ui.strong(format!("Сохранённый набор №{}", index + 1));
                }
                for (label, value) in [
                    (
                        if preview {
                            "После переноса"
                        } else {
                            "Сейчас в Oblique"
                        },
                        settings.theme.mode.name().to_owned(),
                    ),
                    (
                        if saved.is_some() {
                            "Параметров в наборе"
                        } else {
                            "Принято из источника"
                        },
                        s.accepted.to_string(),
                    ),
                    ("Пропущено", s.skipped.to_string()),
                    ("Скорректировано", s.adjusted.to_string()),
                    ("Наборов в профиле", s.presets.to_string()),
                    (
                        if saved.is_some() {
                            "Размер набора"
                        } else if s.accounts > 0 {
                            "Размер примера"
                        } else {
                            "Файлы настроек"
                        },
                        format!("{} Б", s.source_bytes),
                    ),
                    match space {
                        Some(disk) => ("Журнал / свободно", space_label(disk)),
                        None => ("Оценка места в журнале", format!("{} Б", s.required_bytes)),
                    },
                ] {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(label).color(p.muted));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.strong(value);
                        });
                    });
                }
                if s.retained > 0 {
                    if saved.is_some() {
                        // A validated saved load has every accepted key in the
                        // main set. The collection keeps its own copy of the
                        // loaded patch, including values also in the main set.
                        let main = profile.preferences().explicit_keys().count() - s.accepted;
                        let collection = s.retained - main;
                        ui.label(format!("Из основного набора сохранено — {main}"));
                        ui.label(format!("В сохранённых наборах — {collection}"));
                    } else {
                        // Legacy journal totals do not distinguish a main-set
                        // replacement from a collection-only directory import.
                        ui.label(format!("Сохранено из прежнего профиля — {}", s.retained));
                    }
                }
                if let Some(display) = profile.display() {
                    ui.collapsing("Интерфейс Oblique в журнале", |ui| {
                        review::display_fields(ui, display);
                    });
                }
                if let Some(skipped) = s.skipped_by_class
                    && skipped.invalid > 0
                {
                    ui.colored_label(
                        p.danger,
                        format!(
                            "Отброшено значений неверного типа — {}. Остальные параметры прочитаны.",
                            skipped.invalid
                        ),
                    );
                }
                if let Some(skipped) = s.skipped_by_class {
                    ui.collapsing("Какие настройки пропущены", |ui| {
                        for (count, label) in [
                            (
                                skipped.plugins,
                                "Плагины и разрешения. Проверьте их отдельно",
                            ),
                            (
                                skipped.connections,
                                "Прокси, ИИ и синхронизация. Настройте подключения вручную",
                            ),
                            (
                                skipped.local,
                                "Локальные файлы и списки чатов. Оставлены в прежнем клиенте",
                            ),
                            (
                                skipped.restricted,
                                "Исключённые функции и их прежние варианты",
                            ),
                            (skipped.other, "Прочие неподдерживаемые параметры"),
                            (skipped.invalid, "Известные параметры с неверным значением"),
                        ] {
                            if count > 0 {
                                ui.label(format!("{count} · {label}"));
                            }
                        }
                    });
                } else if s.skipped > 0 {
                    ui.weak("В этом отчёте есть только общее число пропусков.");
                }
                #[cfg(feature = "lab")]
                if let Some(initial) = s.active {
                    let selected = if preview {
                        u64::from(initial) + 1
                    } else {
                        settings.active
                    };
                    ui.separator();
                    ui.label(format!("Стенд • {} мест, выбрано №{selected}", s.accounts));
                }
            });
    }

    fn undo_changes(ui: &mut egui::Ui, active: &Settings) {
        if let Some(night) = active.undo_keeps_night() {
            ui.label(format!("Выбранная вами тема останется — {}", scheme(night)));
        }
        if let Some(result) = active.undo_result() {
            ui.collapsing("Что изменится после отката", |ui| {
                changes(ui, active, &result);
            });
        }
    }

    fn undo_effects(
        ui: &mut egui::Ui,
        active: &Settings,
        p: Palette,
        effects: Option<(Theme, bool)>,
        layout: Option<[bool; 2]>,
    ) {
        if let Some((theme, warnings)) = effects {
            ui.label(format!(
                "После отката — {}, проверка перед отправкой {}",
                theme.mode.name(),
                state(warnings)
            ));
            if let Some([compact, profile]) = layout {
                if compact != active.compact {
                    ui.label(format!(
                        "Компактный список после отката — {}",
                        state(compact)
                    ));
                }
                if profile != active.profile {
                    ui.label(format!(
                        "Сведения о чате справа после отката — {}",
                        state(profile)
                    ));
                }
            }
            gesture_changes(ui, active.theme, theme);
            if active.paste_guard && !warnings {
                ui.colored_label(
                    p.danger,
                    "После отката предупреждения перед отправкой паролей и ключей отключатся.",
                );
            }
            if active.theme.streamer.reveals(theme.streamer) {
                ui.colored_label(
                    p.danger,
                    "После отката режим стримера будет скрывать меньше, чем сейчас.",
                );
            }
        }
    }

    fn review_export(&mut self, ui: &mut egui::Ui, result: Result<review::Export, mig::Error>) {
        self.confirmed_closed = false;
        self.status = None;
        match result {
            Ok(export) => self.export_review = Some(Box::new(export)),
            Err(err) => self.status = Some(crate::errors::migration(err)),
        }
        // The export buttons may be well below the fold in the report.
        ui.scroll_to_rect_animation(
            ui.min_rect(),
            Some(egui::Align::Min),
            egui::style::ScrollAnimation::none(),
        );
        ui.ctx().request_repaint();
    }

    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        p: Palette,
        destination: PathBuf,
        lab: bool,
        active: &crate::profile::Settings,
        first: bool,
    ) -> Option<Action> {
        let ctx = ui.ctx().clone();
        let unlocked = !lab && !first;
        let recovering = unlocked
            && self.valid_selection
            && self.recovery.is_some()
            && active.can_finish_undo(self.selected);
        if recovering {
            // The journal's latest two publications are the proof needed to
            // restore this vault. A second commit would replace that proof.
            // Discard any transient selections before a picker can run.
            self.picker = None;
            self.export_review = None;
            self.plan = None;
            self.undo = None;
            self.confirmed_closed = false;
        }
        if let Some(picker) = &mut self.picker {
            ui.heading(if self.export_review.is_some() {
                "Сохранение настроек"
            } else {
                "Выбор источника"
            });
            if let Poll::Ready(selection) = picker.show(ui) {
                self.picker = None;
                if !lab && let Some(choice) = selection {
                    self.selected_file(&ctx, choice, destination);
                }
                self.export_review = None;
            }
            return None;
        }
        if self.busy() {
            ui.heading("Обработка настроек");
            ui.spinner();
            if self.cancel.load(Ordering::Acquire) {
                ui.label("Проверяем, можно ли ещё отменить операцию…");
            } else if meant(&p.action(ui, "Отменить операцию", false)) {
                self.cancel.store(true, Ordering::Release);
            }
            return None;
        }
        if let Some(export) = &self.export_review {
            export.show(ui, active, p);
            if p.action(ui, "Сохранить файл…", true).clicked() {
                self.picker = Some(Picker::new(&ctx, async {
                    let file = rfd::AsyncFileDialog::new()
                        .add_filter("Oblique", &["obliquepreset"])
                        .set_file_name("Oblique.obliquepreset")
                        .save_file()
                        .await?;
                    Some(Selection::Export(file.path().to_owned()))
                }));
            } else if p.action(ui, "Отменить экспорт", false).clicked() {
                self.export_review = None;
            }
            return None;
        }
        let saved = self
            .plan
            .as_ref()
            .is_some_and(|plan| plan.summary().loaded_preset().is_some());
        if saved {
            ui.heading("Проверка набора настроек");
            ui.weak("Набор уже сохранён в Oblique. Исходная папка не нужна. Сеансы Telegram останутся без изменений.");
        } else {
            let title = "Открыть мастер переноса";
            if self.plan.is_none() && self.undo.is_none() {
                let mut back = false;
                ui.horizontal_wrapped(|ui| {
                    ui.heading(title);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        back = ui.button("Назад").clicked();
                    });
                });
                if back {
                    return Some(Action::Return { proceed: false });
                }
            } else {
                // Avoid reserving a button-height row when the preview has
                // its own cancellation action at the bottom of the card.
                ui.heading(title);
            }
            if first && !lab && self.current.is_none() && self.plan.is_none() && !self.settings_only
            {
                // This page also appears after undoing the last entry. The
                // user may already have selected a folder in this process.
                if let Some(info) = &self.status {
                    ui.label(RichText::new(info).color(p.primary));
                }
                ui.colored_label(p.danger, "Перенос без повторного входа недоступен");
                ui.label("Сеансы версии 0.7.0 останутся в прежнем клиенте. Для каждого аккаунта в Oblique нужен новый вход в Telegram.");
                ui.weak("Для проверки совместимости не нужны папка tdata и подключение к сети.");
                review::scope(ui, &mut self.section, active, first);
                if p.action(ui, "Оставить всё как есть", true).clicked() {
                    return Some(Action::Return { proceed: false });
                }
                ui.separator();
                ui.label("Можно отдельно перенести оформление, проверенные настройки и пресеты.");
                if p.action(ui, "Перенести только настройки", false).clicked()
                {
                    self.settings_only = true;
                    ctx.request_repaint();
                }
                return None;
            }
            if lab {
                ui.weak("Тестовые аккаунты и данные. Сеть отключена.");
            } else {
                ui.weak("Только настройки и пресеты. Исходные файлы останутся без изменений.");
                if first {
                    ui.colored_label(
                        p.danger,
                        "Для каждого аккаунта нужен новый вход в Telegram.",
                    );
                } else {
                    ui.label("Сеансы Oblique сохранятся. Продолжить сеансы прежнего клиента здесь нельзя.");
                }
                review::scope(ui, &mut self.section, active, first);
            }
        }
        if let Some(info) = &self.status {
            ui.label(RichText::new(info).color(p.primary));
        }
        let mismatch = unlocked && self.mismatch(active);
        if mismatch {
            ui.colored_label(
                p.danger,
                "Отчёт о переносе расходится с сохранёнными настройками.",
            );
            if recovering {
                ui.label("Можно восстановить оформление, действия в чате и проверку перед отправкой по резервной копии в этом профиле.");
                Self::undo_effects(ui, active, p, active.undo_effects(), active.undo_layout());
                Self::undo_changes(ui, active);
                if meant(&p.action(ui, "Завершить прерванный откат", true))
                {
                    self.status = None;
                    return Some(Action::FinishUndo);
                }
                ui.weak("Другие операции станут доступны после восстановления. Можно вернуться назад и завершить откат позже.");
                return None;
            } else if self.valid_selection {
                ui.label("Проверьте и повторите импорт, чтобы применить его.");
            } else {
                ui.label("Не удалось прочитать журнал. Текущие настройки профиля сохранены.");
            }
        }
        if let Some(plan) = &self.plan {
            // Match Settings::apply_change. A matching publication can still
            // need a retry if it was never applied to the unlocked profile.
            if !mismatch && self.current.as_ref() == Some(plan.profile()) {
                ui.strong("Этот набор уже сохранён в журнале.");
                ui.label(
                    "Текущее оформление и ручные изменения сохранятся. Повторная запись не нужна.",
                );
                ui.weak("Чтобы применить набор заново, сначала выберите «Откатить перенос», затем откройте файл ещё раз.");
                if p.action(ui, "Вернуться без изменений", true).clicked() {
                    self.plan = None;
                }
                return None;
            }
            let mut preview = appearance(active);
            preview.preview_change(Some(plan.profile()), plan.sparse_overrides(), unlocked);
            Self::summary(
                ui,
                plan.profile(),
                &preview,
                true,
                p,
                plan.storage_estimate(),
            );
            let dropped = [
                ("В основном наборе", plan.invalid_settings()),
                ("В сохранённых наборах", plan.invalid_saved_settings()),
            ];
            if dropped.iter().any(|(_, keys)| !keys.is_empty()) {
                ui.collapsing("Отброшенные параметры", |ui| {
                    ui.label(
                        "В исходном файле у них неверное значение, поэтому оно не переносится.",
                    );
                    for (title, keys) in dropped {
                        if !keys.is_empty() {
                            ui.label(title);
                            for key in keys {
                                ui.monospace(*key);
                            }
                        }
                    }
                });
            }
            ui.label("Профиль сохранит проверенные значения. Клиент применит часть настроек оформления, чатов и защиты сообщений.");
            if plan.replaces_from_export() {
                if plan.profile().display().is_some() {
                    ui.label("Файл v3 заменит основной набор и настройки интерфейса Oblique. Для отсутствующих параметров действуют стандартные значения Oblique.");
                } else if plan.profile().uses_native_defaults() {
                    ui.label("Файл заменит основной набор. Для отсутствующих параметров будут использованы стандартные настройки Oblique.");
                } else {
                    ui.label("Файл v1 заменит основной набор. Для отсутствующих параметров будут использованы стандартные настройки версии 0.7.0. Проверьте оформление перед переносом.");
                }
            }
            if !saved {
                preset_avatar(ui, plan, p);
            }
            gesture_changes(ui, active.theme, preview.theme);
            if active.paste_guard && !preview.paste_guard {
                ui.colored_label(
                    p.danger,
                    "После переноса предупреждения перед отправкой паролей и ключей отключатся.",
                );
            }
            if active.theme.streamer.reveals(preview.theme.streamer) {
                ui.colored_label(
                    p.danger,
                    "После переноса режим стримера будет скрывать меньше, чем сейчас.",
                );
            }
            if saved {
                ui.label("Изменятся только параметры набора. Остальные настройки и список наборов сохранятся.");
                compare(ui, active, &preview);
                if let Some(set) = plan.sparse_overrides() {
                    ui.collapsing("Все параметры набора", |ui| {
                        coverage::explain(ui, set);
                    });
                }
            } else {
                ui.collapsing("Сравнить перед переносом", |ui| {
                    compare(ui, active, &preview);
                    coverage::explain(
                        ui,
                        plan.sparse_overrides()
                            .unwrap_or_else(|| plan.profile().preferences()),
                    );
                    let base = mig::Preferences::default();
                    let prior = self
                        .current
                        .as_ref()
                        .map(Profile::preferences)
                        .unwrap_or(&base);
                    if plan.sparse_overrides().is_some() {
                        ui.label("В основном наборе изменятся только явно заданные параметры.");
                    }
                    if let Some(previous) = &self.current {
                        if previous.display().is_some() && plan.profile().display().is_none() {
                            ui.label("Новая запись журнала не будет содержать дополнительные настройки интерфейса Oblique.");
                        }
                        if previous.uses_native_defaults() != plan.profile().uses_native_defaults()
                        {
                            ui.label(if plan.profile().uses_native_defaults() {
                                "Стандартные значения изменятся с версии 0.7.0 на Oblique."
                            } else {
                                "Стандартные значения изменятся с Oblique на версию 0.7.0."
                            });
                        }
                        ui.weak("Изменённые, добавленные и удалённые параметры основного набора.");
                    } else {
                        ui.weak("Параметры, заданные явно в основном наборе.");
                    }
                    let mut changed = false;
                    for key in prior.explicit_differences(plan.profile().preferences()) {
                        changed = true;
                        ui.monospace(key);
                    }
                    if !changed {
                        ui.label("Явно заданные параметры не изменятся.");
                    }
                });
            }
            let label = if saved {
                "Применить набор"
            } else {
                "Перенести настройки"
            };
            if plan
                .storage_estimate()
                .is_some_and(|space| !space.sufficient())
            {
                ui.colored_label(p.danger,"Места для записи в журнал недостаточно. Освободите место и откройте предпросмотр заново.");
            } else if meant(&p.action(ui, label, true)) {
                let plan = self.plan.take()?;
                self.run(&ctx, move |cancel| {
                    let patch = plan.sparse_overrides().cloned();
                    plan.commit_with_predecessor(&destination, &cancel, || {
                        check_first_run(&destination, first)
                    })
                    .map(|(v, prior)| Step::Finished(Some(v), patch, prior.map(Box::new)))
                });
                return None;
            }
            if meant(&p.action(ui, "Отменить", false)) {
                self.plan = None;
            }
            return None;
        }
        if let Some(profile) = &self.current {
            Self::summary(ui, profile, active, false, p, None);
            #[cfg(feature = "lab")]
            if lab && self.undo.is_none() {
                ui.collapsing("Проверка по аккаунтам", |ui| {
                    for slot in profile.slots() {
                        if let Some(view) = profile.fixture_view(*slot) {
                            ui.strong(format!(
                                "Аккаунт №{}{}",
                                slot + 1,
                                if active.active == u64::from(*slot) + 1 {
                                    " · активный"
                                } else {
                                    ""
                                }
                            ));
                            ui.label(format!(
                                "Диалог {} · сообщение {} · курсор {} · позиция {} мс",
                                view.dialog, view.anchor, view.cursor, view.position_ms
                            ));
                            if view.pending {
                                ui.weak("Старая отправка не поставлена в очередь.");
                            }
                            if view.offline {
                                ui.weak("Смоделирован сбой связи.");
                            }
                            if view.muted {
                                ui.weak("Уведомления отключены в исходном примере.");
                            }
                        }
                    }
                });
            }
            if let Some(review) = &self.undo {
                let effects = review.effects(active, unlocked, mismatch);
                if effects.is_none() {
                    ui.label(
                        "Отменить эту запись в отчёте? Настройки и сеансы останутся без изменений.",
                    );
                } else {
                    ui.label("Вернуть предыдущий набор настроек Oblique? Подключённые сеансы останутся на месте.");
                    if !lab {
                        if unlocked {
                            ui.label("Обои, оформление, быстрые чаты, действия в чате и предупреждения вернутся к сохранённому состоянию.");
                        }
                        let layout = if unlocked {
                            active.undo_layout()
                        } else {
                            Some(review.first_layout)
                        };
                        Self::undo_effects(ui, active, p, effects, layout);
                        if unlocked {
                            Self::undo_changes(ui, active);
                        }
                    }
                }
                if pressed(&p.action(ui, "Подтвердить откат", true)) {
                    let review = self.undo.take()?;
                    self.run(&ctx, move |cancel| {
                        review
                            .plan
                            .commit_when(&destination, &cancel, || {
                                check_first_run(&destination, first)
                            })
                            .map(Step::Undone)
                    });
                } else if meant(&p.action(ui, "Оставить как есть", false)) {
                    self.undo = None;
                }
                return None;
            }
            if !lab && !profile.presets().is_empty() {
                ui.strong("Наборы настроек");
                ui.weak("Названия не перенесены. Выберите набор для сравнения.");
                let mut selected = None;
                egui::ScrollArea::vertical()
                    .id_salt("saved-mawgram-presets")
                    .auto_shrink([false, true])
                    .max_height(152.)
                    .show(ui, |ui| {
                        for (index, set) in profile.presets().iter().enumerate() {
                            ui.horizontal_wrapped(|ui| {
                                if ui
                                    .button(format!("Посмотреть набор №{}", index + 1))
                                    .clicked()
                                {
                                    selected = Some(index);
                                }
                                if set.contains_explicit("maw_accent_color") {
                                    ui.monospace(rgb(set.accent()));
                                }
                                if active.paste_guard && set.bool("exd_paste_guard") == Some(false)
                                {
                                    ui.colored_label(p.danger, "Отключит проверку")
                                        .on_hover_text("Отключит предупреждения перед отправкой паролей и ключей.");
                                }
                            });
                        }
                    });
                if let Some(index) = selected {
                    self.preview_saved(&ctx, destination.clone(), index, active, unlocked);
                    return None;
                }
            }
            if p.action(ui, "Продолжить", true).clicked() {
                return Some(Action::Return { proceed: true });
            }
            if p.action(ui, "Откатить перенос", false).clicked() {
                let expected = profile.clone();
                self.run(&ctx, move |cancel| {
                    if cancel.load(Ordering::Acquire) {
                        return Err(mig::Error::Cancelled);
                    }
                    UndoReview::read(&destination, &expected).map(Step::UndoReview)
                });
                return None;
            }
        }
        if !lab {
            if unlocked
                && p.action(ui, "Экспортировать текущее оформление", false)
                    .clicked()
            {
                let result = active
                    .appearance_profile(self.current.as_ref())
                    .map(review::Export::Current);
                self.review_export(ui, result);
                return None;
            }
            if let Some(profile) = &self.current {
                if profile.has_main_settings() {
                    let label = if unlocked {
                        "Экспортировать набор из журнала"
                    } else {
                        "Экспортировать настройки"
                    };
                    if p.action(ui, label, false).clicked() {
                        self.review_export(ui, Ok(review::Export::Journal(profile.clone())));
                        return None;
                    }
                    ui.collapsing(
                        "Какие настройки основного набора поддерживаются",
                        |ui| {
                            coverage::explain(ui, profile.preferences());
                        },
                    );
                } else {
                    ui.weak("Для экспорта из журнала сначала примените один из сохранённых наборов. Основной набор пока пуст.");
                }
            }
        }
        ui.add_space(6.);
        #[cfg(feature = "lab")]
        if lab
            && self.current.is_none()
            && p.action(ui, "Тестовый профиль • 7 аккаунтов", true)
                .clicked()
        {
            let path = destination.parent()?.join("synthetic");
            self.preview(&ctx, destination.clone(), move |cancel| {
                if cancel.load(Ordering::Acquire) {
                    return Err(mig::Error::Cancelled);
                }
                if !path.exists() {
                    mig::write_fixture(&path, &[0, 3, 1, 6, 5, 4, 2], 6)?;
                }
                mig::preview_fixture(&path).map(Some)
            });
        }
        if !lab {
            ui.checkbox(
                &mut self.confirmed_closed,
                "Я проверил версию приложения (0.7.0) и закрыл приложение",
            );
            ui.add_enabled_ui(self.confirmed_closed, |ui| {
                if p.action(ui, "Выбрать папку tdata", true).clicked() {
                    self.confirmed_closed = false;
                    self.picker = Some(Picker::new(&ctx, async {
                        let folder = rfd::AsyncFileDialog::new()
                            .set_title("Папка tdata • версия 0.7.0")
                            .pick_folder()
                            .await?;
                        Some(Selection::Folder(folder.path().to_owned()))
                    }));
                }
            });
            if p.action(ui, "Открыть файл пресета", false).clicked() {
                self.confirmed_closed = false;
                self.picker = Some(Picker::new(&ctx, async {
                    let file = rfd::AsyncFileDialog::new()
                        .add_filter("Пресеты", &["mawpreset", "obliquepreset"])
                        .pick_file()
                        .await?;
                    Some(Selection::Preset(file.path().to_owned()))
                }));
                return None;
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undoing_the_last_entry_shows_the_result_on_the_compatibility_page() {
        let temp = tempfile::tempdir().unwrap();
        let dst = crate::lab_dir(&temp).unwrap().join("import");
        let (tx, rx) = mpsc::sync_channel(1);
        let mut wizard = Wizard {
            rx: Some(rx),
            ..Default::default()
        };
        tx.send(Ok(Step::Undone(None))).unwrap();
        assert!(matches!(
            wizard.poll(),
            Some(Action::Changed { undo: true, .. })
        ));
        let active = Settings::default();
        let palette = active.theme.palette(false);
        let frame = egui::Context::default().run_ui(Default::default(), |ui| {
            assert!(
                wizard
                    .render(ui, palette, dst.clone(), false, &active, true)
                    .is_none()
            );
        });
        let shown = |text: &str| {
            frame
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains(text)))
        };
        assert!(shown("Перенос отменён"));
        assert!(shown("Перенос без повторного входа недоступен"));
        assert!(!shown("не открывал её"));
        assert!(!dst.exists());
        frame.drop_without_applying_deltas();
    }

    #[test]
    fn collection_without_main_settings_explains_how_to_enable_export() {
        let tmp = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&tmp).unwrap();
        let source = root.join("tdata");
        std::fs::create_dir(&source).unwrap();
        std::fs::write(source.join("extera.json"), b"{}").unwrap();
        std::fs::write(source.join("exd_presets.json"), br#"{"one":{"md3":false}}"#).unwrap();
        let stored = mig::preview_mawgram(&source, MawGramVersion::V0_7_0)
            .unwrap()
            .profile()
            .clone();
        assert_eq!(stored.export_settings(), Err(mig::Error::NoSettings));
        let loaded = stored
            .preview_saved_preset(0, false)
            .unwrap()
            .profile()
            .clone();
        let active = Settings::default();
        for (current, enabled) in [(stored, false), (loaded, true)] {
            let mut wizard = Wizard::default();
            wizard.select(Some(current));
            let frame = egui::Context::default().run_ui(Default::default(), |ui| {
                assert!(
                    wizard
                        .render(
                            ui,
                            active.theme.palette(false),
                            root.join("import"),
                            false,
                            &active,
                            true
                        )
                        .is_none()
                );
            });
            let shown = |text: &str| {
                frame.shapes.iter().any(
                    |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains(text)),
                )
            };
            assert_eq!(shown("Экспортировать настройки"), enabled);
            assert_eq!(shown("Для экспорта из журнала сначала примените"), !enabled);
            frame.drop_without_applying_deltas();
        }
    }

    #[test]
    fn available_space_below_one_megabyte_stays_visible() {
        for (available, expected) in [
            (512, "65 КиБ / 512 Б"),
            (65 * 1024, "65 КиБ / 65 КиБ"),
            (1_048_575, "65 КиБ / 1023 КиБ"),
            (1_048_576, "65 КиБ / 1 МиБ"),
        ] {
            assert_eq!(
                space_label(mig::StorageEstimate {
                    required: 65537,
                    available,
                }),
                expected
            );
        }
    }

    #[test]
    fn double_click_preview_discloses_clipboard_and_forward_confirmation_before_apply() {
        let tmp = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&tmp).unwrap();
        let source = root.join("actions.mawpreset");
        std::fs::write(
            &source,
            br#"{"format":"mawgram-preset-v1","settings":{"double_click_incoming":3,"double_click_outgoing":4}}"#,
        ).unwrap();
        let mut wizard = Wizard {
            plan: Some(mig::preview_preset(&source).unwrap()),
            ..Default::default()
        };
        let active = Settings::default();
        let palette = active.theme.palette(false);
        let frame = egui::Context::default().run_ui(Default::default(), |ui| {
            assert!(
                wizard
                    .render(ui, palette, root.join("selection"), false, &active, true)
                    .is_none()
            );
        });
        let shown = |text: &str| {
            frame
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains(text)))
        };
        let missing = [
            "Ответить → Копировать",
            "системный буфер обмена",
            "Ответить → Переслать…",
            "потребуется подтверждение",
        ]
        .into_iter()
        .find(|text| !shown(text));
        frame.drop_without_applying_deltas();
        assert_eq!(missing, None);
        assert!(!root.join("selection").exists());
    }

    #[test]
    fn a_change_which_hides_less_is_announced_before_import_and_undo() {
        let tmp = tempfile::tempdir().unwrap();
        let root = crate::lab_dir(&tmp).unwrap();
        let source = root.join("streamer.mawpreset");
        std::fs::write(
            &source,
            br#"{"format":"mawgram-preset-v1","settings":{"streamer_mode":false,"streamer_capture":0}}"#,
        )
        .unwrap();
        for on in [false, true] {
            let mut active = Settings::default();
            let bits = if on { 1 | 1 << 15 } else { 0 };
            active.theme.streamer = (u32::from(active.theme.streamer) | bits).into();
            assert_eq!(active.theme.streamer.on(), on);
            let mut wizard = Wizard {
                plan: Some(mig::preview_preset(&source).unwrap()),
                ..Default::default()
            };
            let palette = active.theme.palette(false);
            let frame = egui::Context::default().run_ui(Default::default(), |ui| {
                wizard.render(ui, palette, root.join("selection"), false, &active, true);
                Wizard::undo_effects(
                    ui,
                    &active,
                    palette,
                    Some((Settings::default().theme, false)),
                    None,
                );
                // The list itself is folded until the user opens it.
                changes(ui, &active, &Settings::default());
            });
            let texts = [
                "После переноса режим",
                "После отката режим",
                "Режим стримера  вкл. → выкл.",
                "Окно на записи экрана  чёрный прямоугольник → показывать",
            ];
            let shown = texts.map(|text| {
                frame.shapes.iter().any(
                    |s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains(text)),
                )
            });
            frame.drop_without_applying_deltas();
            assert_eq!(shown, [on; 4]);
        }
    }

    #[test]
    fn leaving_waits_for_publication_then_forgets_only_transient_consent() {
        let tmp = tempfile::tempdir().unwrap();
        let source = crate::lab_dir(&tmp).unwrap().join("sample.mawpreset");
        std::fs::write(
            &source,
            br#"{"format":"mawgram-preset-v1","settings":{"md3":true}}"#,
        )
        .unwrap();
        let profile = mig::preview_preset(&source).unwrap().profile().clone();
        let (tx, rx) = mpsc::sync_channel(1);
        let mut wizard = Wizard {
            rx: Some(rx),
            ..Default::default()
        };
        tx.send(Ok(Step::Finished(Some(profile.clone()), None, None)))
            .unwrap();
        assert!(!wizard.leave());
        assert!(matches!(wizard.poll(), Some(Action::Changed { .. })));
        wizard.picker = Some(Picker::new(&Default::default(), std::future::pending()));
        assert!(wizard.leave());
        assert!(wizard.picker.is_none());
        wizard.plan = Some(mig::preview_preset(&source).unwrap());
        wizard.confirmed_closed = true;
        let dest = crate::lab_dir(&tmp).unwrap().join("review");
        let stored = mig::preview_preset(&source)
            .unwrap()
            .commit(&dest, &AtomicBool::new(false))
            .unwrap();
        wizard.undo = Some(UndoReview::read(&dest, &stored).unwrap());
        assert!(wizard.leave());
        assert_eq!(wizard.current.as_ref(), Some(&profile));
        assert!(wizard.valid_selection && wizard.selected.is_some());
        assert!(wizard.plan.is_none() && wizard.status.is_none());
        assert!(!wizard.confirmed_closed && wizard.undo.is_none());
    }
}
