//! Local-only import. The wizard does not have a transport or vault handle.
mod coverage;
use crate::picker::Picker;
use crate::profile::Settings;
use crate::theme::{DoubleClick, Mode, Palette, Theme};
use eframe::egui::{self, RichText};
use oblique_migration::{self as mig, MawGramVersion, Plan, Profile, Style, Summary};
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
        quick: active.quick,
        paste_guard: active.paste_guard,
        ..Default::default()
    }
}

// Show clipboard changes even when the detailed comparison is collapsed.
fn gesture_changes(ui: &mut egui::Ui, active: Theme, preview: Theme) {
    let mut copy = false;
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
        }
    }
    if copy {
        ui.weak("При двойном щелчке текст сообщения попадёт в системный буфер обмена, если копирование разрешено.");
    }
}

fn compare(ui: &mut egui::Ui, active: &Settings, preview: &Settings) {
    ui.label(format!(
        "Стиль  {} → {}",
        active.theme.mode.name(),
        preview.theme.mode.name()
    ));
    ui.label(format!(
        "Акцент  {} → {}",
        rgb(active.theme.accent),
        rgb(preview.theme.accent)
    ));
    ui.label(format!(
        "Форма аватара  {} → {}",
        active.theme.shape, preview.theme.shape
    ));
    for (label, current, projected) in [
        (
            "Единый фон в режиме стекла",
            active.theme.unified_background,
            preview.theme.unified_background,
        ),
        (
            "Обводка в режиме стекла",
            active.theme.glass_border,
            preview.theme.glass_border,
        ),
        (
            "Анимации",
            active.theme.motion_enabled(),
            preview.theme.motion_enabled(),
        ),
        (
            "Анимация при наведении",
            active.theme.motion,
            preview.theme.motion,
        ),
        (
            "Статичный фон",
            active.wallpaper.still(),
            preview.wallpaper.still(),
        ),
        (
            "Счётчик символов",
            active.theme.chars_counter,
            preview.theme.chars_counter,
        ),
        (
            "Значок правки",
            active.theme.edited_icon,
            preview.theme.edited_icon,
        ),
    ] {
        if current != projected {
            ui.label(format!(
                "{label}  {} → {}",
                state(current),
                state(projected)
            ));
        }
    }
    if active.theme.intensity != preview.theme.intensity {
        let name = |level| match level {
            0 => "выкл.",
            1 => "плавные",
            _ => "выразительные",
        };
        ui.label(format!(
            "Эффекты  {} → {}",
            name(active.theme.intensity),
            name(preview.theme.intensity)
        ));
    }
    if active.theme.speed != preview.theme.speed {
        ui.label(format!(
            "Скорость наведения  {} % → {} %",
            active.theme.speed, preview.theme.speed
        ));
    }
    ui.label(format!(
        "Проверка перед отправкой  {} → {}",
        state(active.paste_guard),
        state(preview.paste_guard)
    ));
}

fn saved_values(ui: &mut egui::Ui, set: &mig::Preferences) {
    for key in set.explicit_keys() {
        let value = if let Some(flag) = set.bool(key) {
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
    Preview(Plan),
    Finished(Option<Profile>, Option<mig::Preferences>),
    Saved,
}
enum Selection {
    Folder(PathBuf),
    Preset(PathBuf),
    Export(PathBuf),
}
#[derive(Default)]
pub struct Wizard {
    picker: Option<Picker<Selection>>,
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
        motion: profile.bool("maw_anim_hover").unwrap_or(true),
        shape: profile.integer("maw_avatar_shape").unwrap_or(1) as u8,
        spin: profile.bool("maw_avatar_rotate").unwrap_or(false),
        seconds: profile.bool("time_with_seconds").unwrap_or(true),
        chars_counter: profile.bool("chars_counter").unwrap_or(true),
        edited_icon: profile.bool("edited_icon").unwrap_or(true),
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
                let Some(profile) = self.current.clone() else {
                    return;
                };
                self.run(ctx, move |cancel| {
                    mig::export_settings_if(&profile, &path, || !cancel.load(Ordering::Acquire))?;
                    Ok(Step::Saved)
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
                .map(Step::Preview)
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
                preview.theme != active.theme
                    || preview.wallpaper != active.wallpaper
                    || preview.quick != active.quick
                    || preview.paste_guard != active.paste_guard
            });
        self.run(ctx, move |_| {
            profile
                .preview_saved_preset(index, reapply)?
                .inspect_storage(&destination)
                .map(Step::Preview)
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
            Ok(Step::Undone(profile)) => Ok(Step::Finished(profile, None)),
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
                self.plan = Some(plan)
            }
            Ok(Step::Finished(profile, patch)) => {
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
                let previous = self.select(profile).map(Box::new);
                self.plan = None;
                self.undo = None;
                return Some(Action::Changed {
                    previous,
                    undo,
                    patch,
                });
            }
            Ok(Step::Saved) => self.status = Some("Файл настроек сохранён.".into()),
            Ok(_) => (),
            Err(mig::Error::ProfileConflict) => {
                self.recovery = None;
                self.undo = None;
                self.status = Some("Профиль изменился или несовместим. Перезапустите Oblique и проверьте набор перед повторной попыткой.".into());
            }
            Err(error) => self.status = Some(crate::errors::migration(error)),
        }
        None
    }

    fn summary(
        ui: &mut egui::Ui,
        s: &Summary,
        style: Mode,
        p: Palette,
        space: Option<mig::StorageEstimate>,
    ) {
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
                    ("Оформление", style.name().to_owned()),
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
                        } else {
                            "Прочитано"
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
                    ui.label(format!("Сохранено из предыдущего набора — {}.", s.retained));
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
                        ] {
                            if count > 0 {
                                ui.label(format!("{count} · {label}"));
                            }
                        }
                    });
                } else if s.skipped > 0 {
                    ui.weak("В этом отчёте есть только общее число пропусков.");
                }
                if s.accounts == 0 && saved.is_none() {
                    ui.label("Число аккаунтов неизвестно. Файлы авторизации не открывались.");
                }
                #[cfg(feature = "lab")]
                if s.accounts > 0 {
                    ui.separator();
                    ui.label(format!(
                        "Стенд • {} слотов, активный №{}",
                        s.accounts,
                        s.active.unwrap_or_default() + 1
                    ));
                }
            });
    }

    fn undo_effects(
        ui: &mut egui::Ui,
        active: &Settings,
        p: Palette,
        effects: Option<(Theme, bool)>,
    ) {
        if let Some((theme, warnings)) = effects {
            ui.label(format!(
                "После отката — {}, проверка перед отправкой {}",
                theme.mode.name(),
                state(warnings)
            ));
            gesture_changes(ui, active.theme, theme);
            if active.paste_guard && !warnings {
                ui.colored_label(
                    p.danger,
                    "После отката предупреждения перед отправкой паролей и ключей отключатся.",
                );
            }
        }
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
        let saved = self
            .plan
            .as_ref()
            .is_some_and(|plan| plan.summary().loaded_preset().is_some());
        if saved {
            ui.heading("Проверка набора настроек");
            ui.weak("Набор уже сохранён в Oblique. Исходная папка не нужна. Сеансы Telegram останутся без изменений.");
        } else {
            let title = "Открыть мастер переноса";
            if self.plan.is_none() && self.picker.is_none() && !self.busy() && self.undo.is_none() {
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
            if first
                && !lab
                && self.current.is_none()
                && self.plan.is_none()
                && self.picker.is_none()
                && !self.busy()
                && !self.settings_only
            {
                // This page also appears after undoing the last entry. The
                // user may already have selected a folder in this process.
                if let Some(info) = &self.status {
                    ui.label(RichText::new(info).color(p.primary));
                }
                ui.colored_label(p.danger, "Перенос без повторного входа недоступен");
                ui.label("Oblique не может продолжить сеансы из версии 0.7.0. Если важно сохранить вход во все аккаунты, оставьте их в прежнем клиенте.");
                ui.weak("Для проверки совместимости не требуется открывать папку tdata или подключаться к Telegram.");
                if p.action(ui, "Оставить всё как есть", true).clicked() {
                    return Some(Action::Return { proceed: false });
                }
                ui.separator();
                ui.label("Можно отдельно перенести оформление, проверенные настройки и пресеты. Аккаунты, чаты и черновики останутся в прежнем клиенте. Вход по QR или телефону создаст новый сеанс для каждого аккаунта.");
                if p.action(ui, "Перенести только настройки", false).clicked()
                {
                    self.settings_only = true;
                    ctx.request_repaint();
                }
                return None;
            }
            ui.label(RichText::new("Только локальные настройки и пресеты версии 0.7.0. Исходные файлы останутся без изменений.").color(p.muted));
            ui.add_space(4.);
            if first || lab {
                ui.label(RichText::new("Для каждого аккаунта потребуется новый вход в Telegram. Старый сеанс останется в прежнем клиенте.").color(p.danger));
            } else {
                ui.label("Сеансы и порядок аккаунтов в Oblique сохранятся. Авторизации из других клиентов не переносятся.");
            }
            ui.collapsing("Что останется в прежнем клиенте", |ui| {
                ui.label("Аккаунты и их порядок, локальные черновики, медиа и загрузки не копируются. Сохраните исходную папку.");
                ui.label("Плагины и их разрешения не переносятся. Пароли, ключи и данные кошелька не нужны для этого шага.");
                ui.label("Блокировка приложения и облачный пароль Telegram действуют отдельно. Для возврата закройте Oblique и откройте прежний клиент.");
            });
        }
        if let Some(info) = &self.status {
            ui.label(RichText::new(info).color(p.primary));
        }
        if let Some(picker) = &mut self.picker {
            if let Poll::Ready(selection) = picker.show(ui) {
                self.picker = None;
                if !lab && let Some(choice) = selection {
                    self.selected_file(&ctx, choice, destination.clone());
                }
            }
            return None;
        }
        if self.busy() {
            ui.spinner();
            if self.cancel.load(Ordering::Acquire) {
                ui.label("Проверяем, можно ли ещё отменить операцию…");
            } else if p.action(ui, "Отменить операцию", false).clicked() {
                self.cancel.store(true, Ordering::Release);
            }
            return None;
        }
        let unlocked = !lab && !first;
        let mismatch = unlocked && self.mismatch(active);
        if mismatch {
            ui.colored_label(
                p.danger,
                "Отчёт о переносе расходится с сохранёнными настройками.",
            );
            if self.valid_selection
                && self.recovery.is_some()
                && active.can_finish_undo(self.selected)
                && self.plan.is_none()
                && self.undo.is_none()
            {
                ui.label("Можно восстановить оформление, действия в чате и проверку перед отправкой по резервной копии в этом профиле.");
                Self::undo_effects(ui, active, p, active.undo_effects());
                if p.action(ui, "Завершить прерванный откат", true).clicked()
                {
                    self.status = None;
                    return Some(Action::FinishUndo);
                }
            } else if self.valid_selection {
                ui.label("Проверьте и повторите импорт, чтобы применить его.");
            } else {
                ui.label("Не удалось прочитать журнал. Текущие настройки профиля сохранены.");
            }
        }
        if let Some(plan) = &self.plan {
            let mut preview = appearance(active);
            // Preview never needs an undo checkpoint or a digest of all presets.
            if mismatch || self.current.as_ref() != Some(plan.profile()) {
                preview.preview_change(Some(plan.profile()), plan.sparse_overrides(), unlocked);
            }
            Self::summary(
                ui,
                plan.summary(),
                preview.theme.mode,
                p,
                plan.storage_estimate(),
            );
            ui.label("Профиль сохранит проверенные значения. Клиент применит часть настроек оформления, чатов и защиты сообщений.");
            if plan.replaces_from_export() {
                if plan.profile().uses_native_defaults() {
                    ui.label("Файл заменит основной набор. Для отсутствующих параметров будут использованы стандартные настройки Oblique.");
                } else {
                    ui.label("Файл v1 заменит основной набор. Для отсутствующих параметров будут использованы стандартные настройки версии 0.7.0. Проверьте оформление перед переносом.");
                }
            }
            gesture_changes(ui, active.theme, preview.theme);
            if active.paste_guard && !preview.paste_guard {
                ui.colored_label(
                    p.danger,
                    "После переноса предупреждения перед отправкой паролей и ключей отключатся.",
                );
            }
            if saved {
                ui.label("Изменятся только параметры набора. Остальные настройки и список наборов сохранятся.");
                compare(ui, active, &preview);
                if let Some(set) = plan.sparse_overrides() {
                    ui.collapsing("Все параметры набора", |ui| {
                        coverage::explain(ui, set);
                        saved_values(ui, set)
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
            } else if saved && !mismatch && self.current.as_ref() == Some(plan.profile()) {
                ui.weak("Этот набор уже применён.");
            } else if p.action(ui, label, true).clicked() {
                let plan = self.plan.take()?;
                self.run(&ctx, move |cancel| {
                    let patch = plan.sparse_overrides().cloned();
                    plan.commit_when(&destination, &cancel, || {
                        check_first_run(&destination, first)
                    })
                    .map(|v| Step::Finished(Some(v), patch))
                });
                return None;
            }
            if p.action(ui, "Отменить", false).clicked() {
                self.plan = None;
            }
            return None;
        }
        if let Some(profile) = &self.current {
            Self::summary(ui, profile.summary(), active.theme.mode, p, None);
            #[cfg(feature = "lab")]
            if lab && self.undo.is_none() {
                ui.collapsing("Проверка по аккаунтам", |ui| {
                    for slot in profile.slots() {
                        if let Some(view) = profile.fixture_view(*slot) {
                            ui.strong(format!(
                                "Аккаунт №{}{}",
                                slot + 1,
                                if profile.active() == Some(*slot) {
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
                            ui.label("Обои, тема, быстрые чаты, действия в чате и предупреждения вернутся к сохранённому состоянию.");
                        }
                        Self::undo_effects(ui, active, p, effects);
                    }
                }
                if p.action(ui, "Подтвердить откат", true).clicked() {
                    let review = self.undo.take()?;
                    self.run(&ctx, move |cancel| {
                        review
                            .plan
                            .commit_when(&destination, &cancel, || {
                                check_first_run(&destination, first)
                            })
                            .map(Step::Undone)
                    });
                } else if p.action(ui, "Оставить как есть", false).clicked() {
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
            if !lab && !profile.has_main_settings() {
                ui.weak("Для экспорта сначала примените один из сохранённых наборов. Основной набор пока пуст.");
            }
            if !lab
                && profile.has_main_settings()
                && p.action(ui, "Экспортировать настройки", false).clicked()
            {
                self.confirmed_closed = false;
                self.picker = Some(Picker::new(&ctx, async {
                    let file = rfd::AsyncFileDialog::new()
                        .add_filter("Oblique", &["obliquepreset"])
                        .set_file_name("Oblique.obliquepreset")
                        .save_file()
                        .await?;
                    Some(Selection::Export(file.path().to_owned()))
                }));
                return None;
            }
            if !lab {
                ui.collapsing(
                    "Какие настройки основного набора поддерживаются",
                    |ui| {
                        coverage::explain(ui, profile.preferences());
                    },
                );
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
            assert_eq!(shown("Для экспорта сначала примените"), !enabled);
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
    fn double_click_preview_discloses_clipboard_and_inactive_choices_before_apply() {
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
        assert!(shown("Ответить → Копировать"));
        assert!(shown("системный буфер обмена"));
        assert!(shown("Ответить → Пересылка недоступна"));
        assert!(!root.join("selection").exists());
        frame.drop_without_applying_deltas();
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
        tx.send(Ok(Step::Finished(Some(profile.clone()), None)))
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
