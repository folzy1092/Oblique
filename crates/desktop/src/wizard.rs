//! Local-only import. The wizard does not have a transport or vault handle.
use crate::theme::{Mode, Palette, Theme};
use eframe::egui::{self, RichText};
use oblique_migration::{self as mig, MawGramVersion, Plan, Profile, Style, Summary};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
};

type Response = Result<Step, mig::Error>;
enum Step {
    Source,
    Preview(Plan),
    Finished(Option<Profile>, Option<mig::Preferences>),
    Saved,
}
#[derive(Default)]
pub struct Wizard {
    plan: Option<Plan>,
    pub current: Option<Profile>,
    selected: Option<[u8; 32]>,
    valid_selection: bool,
    rx: Option<Receiver<Response>>,
    cancel: Arc<AtomicBool>,
    status: Option<String>,
    confirm_undo: bool,
    confirmed_closed: bool,
}

pub enum Action {
    FinishUndo(Option<[u8; 32]>),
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
        accent: profile.accent(),
        opacity: profile.integer("maw_glass_bubble_opacity").unwrap_or(54) as u8,
        radius: profile.integer("maw_glass_radius").unwrap_or(18) as u8,
        panel_opacity: profile.integer("maw_glass_opacity").unwrap_or(42) as u8,
        motion: profile.bool("maw_anim_hover").unwrap_or(true)
            && !profile.bool("maw_opt_static_md3e").unwrap_or(false),
        shape: profile.integer("maw_avatar_shape").unwrap_or(1) as u8,
        spin: profile.bool("maw_avatar_rotate").unwrap_or(false),
        seconds: profile.bool("time_with_seconds").unwrap_or(true),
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

impl Wizard {
    pub fn select(&mut self, profile: Option<Profile>) -> Option<Profile> {
        self.selected = profile.as_ref().and_then(|p| p.selection_digest().ok());
        self.valid_selection = profile.is_none() || self.selected.is_some();
        std::mem::replace(&mut self.current, profile)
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
        self.plan = None;
        self.confirm_undo = false;
        self.confirmed_closed = false;
        self.status = None;
        true
    }

    pub fn busy(&self) -> bool {
        self.rx.is_some()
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
            plan.review_against(current.as_ref()).map(Step::Preview)
        });
    }

    pub fn poll(&mut self) -> Option<Action> {
        let response = match self.rx.as_ref()?.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) => Err(mig::Error::Io),
        };
        self.rx = None;
        match response {
            Ok(Step::Preview(plan)) if !self.cancel.load(Ordering::Acquire) => {
                self.plan = Some(plan)
            }
            Ok(Step::Finished(profile, patch)) => {
                self.status = Some(
                    if profile.is_none() {
                        "Перенос отменён. Настройки MawGram остались на месте."
                    } else if self.confirm_undo {
                        "Восстановлен предыдущий набор настроек Oblique."
                    } else {
                        "Настройки сохранены. Проверьте оформление."
                    }
                    .into(),
                );
                let previous = self.select(profile).map(Box::new);
                let undo = self.confirm_undo;
                self.plan = None;
                self.confirm_undo = false;
                return Some(Action::Changed {
                    previous,
                    undo,
                    patch,
                });
            }
            Ok(Step::Saved) => self.status = Some("Файл настроек сохранён.".into()),
            Ok(_) => (),
            Err(mig::Error::ProfileConflict) => {
                self.confirm_undo = false;
                self.status = Some("Профиль изменился или несовместим. Перезапустите Oblique и проверьте набор перед повторной попыткой.".into());
            }
            Err(error) => self.status = Some(crate::errors::migration(error)),
        }
        None
    }

    fn summary(ui: &mut egui::Ui, s: &Summary, style: Mode, p: Palette) {
        egui::Frame::new()
            .inner_margin(16)
            .corner_radius(p.round)
            .fill(p.panel)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                for (label, value) in [
                    ("Оформление", style.name().to_owned()),
                    ("Принято из источника", s.accepted.to_string()),
                    ("Пропущено", s.skipped.to_string()),
                    ("Скорректировано", s.adjusted.to_string()),
                    ("Наборов в профиле", s.presets.to_string()),
                    ("Прочитано", format!("{} Б", s.source_bytes)),
                    ("Требуется места", format!("{} Б", s.required_bytes)),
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
                                "Локальные файлы и списки чатов. Оставлены в MawGram",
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
                if s.accounts == 0 {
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
        ui.heading("Перенести из MawGram");
        ui.label(RichText::new("Только локальные настройки и пресеты версии 0.7.0. Исходные файлы останутся без изменений.").color(p.muted));
        ui.add_space(4.);
        ui.label(RichText::new("Для каждого аккаунта потребуется новый вход в Telegram. Старый сеанс останется в MawGram.").color(p.danger));
        ui.collapsing("Что останется в MawGram", |ui| {
            ui.label("Аккаунты и их порядок, локальные черновики, медиа и загрузки не копируются. Сохраните исходную папку.");
            ui.label("Плагины и их разрешения не переносятся. Пароли, ключи и данные кошелька не нужны для этого шага.");
            ui.label("Блокировка приложения и облачный пароль Telegram действуют отдельно. Для возврата закройте Oblique и откройте MawGram.");
        });
        if let Some(info) = &self.status {
            ui.label(RichText::new(info).color(p.primary));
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
                && active.can_finish_undo(self.selected)
                && self.plan.is_none()
                && !self.confirm_undo
            {
                ui.label("Можно восстановить оформление и проверку перед отправкой по резервной копии в этом профиле.");
                if p.action(ui, "Завершить прерванный откат", true).clicked()
                {
                    self.status = None;
                    return Some(Action::FinishUndo(self.selected));
                }
            } else if self.valid_selection {
                ui.label("Проверьте и повторите импорт, чтобы применить его.");
            } else {
                ui.label("Не удалось прочитать журнал. Текущие настройки профиля сохранены.");
            }
        }
        if let Some(plan) = &self.plan {
            let mut preview = crate::profile::Settings {
                theme: active.theme,
                wallpaper: active.wallpaper,
                quick: active.quick,
                paste_guard: active.paste_guard,
                ..Default::default()
            };
            // Preview never needs an undo checkpoint or a digest of all presets.
            if mismatch || self.current.as_ref() != Some(plan.profile()) {
                preview.preview_change(Some(plan.profile()), plan.sparse_overrides(), unlocked);
            }
            Self::summary(ui, plan.summary(), preview.theme.mode, p);
            ui.label("Профиль сохранит проверенные значения. Клиент применит часть настроек оформления и защиты сообщений.");
            if active.paste_guard && !preview.paste_guard {
                ui.colored_label(
                    p.danger,
                    "После переноса предупреждения перед отправкой паролей и ключей отключатся.",
                );
            }
            let base = mig::Preferences::default();
            let prior = self
                .current
                .as_ref()
                .map(Profile::preferences)
                .unwrap_or(&base);
            ui.collapsing("Сравнить перед переносом", |ui| {
                let rgb = |c: [u8; 3]| format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2]);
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
                let state = |on| if on { "вкл." } else { "выкл." };
                ui.label(format!(
                    "Проверка перед отправкой  {} → {}",
                    state(active.paste_guard),
                    state(preview.paste_guard)
                ));
                if plan.sparse_overrides().is_some() {
                    ui.label("В основном наборе изменятся только явно заданные параметры.");
                }
                if self.current.is_none() {
                    ui.weak("Ниже указаны отличия файла от стандартных значений MawGram 0.7.0.");
                } else {
                    ui.weak("Ниже указаны отличия от предыдущего импортированного набора.");
                }
                let mut changed = false;
                for key in prior.differences(plan.profile().preferences()) {
                    changed = true;
                    ui.monospace(key);
                }
                if !changed {
                    ui.label("Отличий в основном наборе нет.");
                }
            });
            if p.action(ui, "Перенести настройки", true).clicked() {
                let plan = self.plan.take()?;
                self.run(&ctx, move |cancel| {
                    let patch = plan.sparse_overrides().cloned();
                    plan.commit_when(&destination, &cancel, || {
                        check_first_run(&destination, first)
                    })
                    .map(|v| Step::Finished(Some(v), patch))
                });
            } else if p.action(ui, "Отменить", false).clicked() {
                self.plan = None;
            }
            return None;
        }
        if let Some(profile) = &self.current {
            Self::summary(ui, profile.summary(), active.theme.mode, p);
            #[cfg(feature = "lab")]
            if lab && !self.confirm_undo {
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
            if self.confirm_undo {
                if mismatch {
                    ui.label(
                        "Отменить эту запись в отчёте? Настройки и сеансы останутся без изменений.",
                    );
                } else {
                    ui.label("Вернуть предыдущий набор настроек Oblique? Подключённые сеансы останутся на месте.");
                }
                if p.action(ui, "Подтвердить откат", true).clicked() {
                    let expected = profile.clone();
                    self.run(&ctx, move |cancel| {
                        mig::rollback_when(&destination, &expected, &cancel, || {
                            check_first_run(&destination, first)
                        })
                        .map(|v| Step::Finished(v, None))
                    });
                } else if p.action(ui, "Оставить как есть", false).clicked() {
                    self.confirm_undo = false;
                }
                return None;
            }
            if p.action(ui, "Продолжить", true).clicked() {
                return Some(Action::Return { proceed: true });
            }
            if p.action(ui, "Откатить перенос", false).clicked() {
                self.confirm_undo = true;
            }
            if !lab && p.action(ui, "Экспортировать настройки", false).clicked()
            {
                let profile = profile.clone();
                self.run(&ctx, move |cancel| {
                    let Some(path) = rfd::FileDialog::new()
                        .set_file_name("Oblique.obliquepreset")
                        .save_file()
                    else {
                        return Ok(Step::Source);
                    };
                    if cancel.load(Ordering::Acquire) {
                        return Err(mig::Error::Cancelled);
                    }
                    mig::export_settings_if(&profile, &path, || !cancel.load(Ordering::Acquire))?;
                    Ok(Step::Saved)
                });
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
            self.preview(&ctx, move |cancel| {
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
                "Я проверил версию MawGram 0.7.0 и закрыл приложение",
            );
            ui.add_enabled_ui(self.confirmed_closed, |ui| {
                if p.action(ui, "Выбрать папку tdata", true).clicked() {
                    self.confirmed_closed = false;
                    self.preview(&ctx, move |cancel| {
                        let Some(path) = rfd::FileDialog::new()
                            .set_title("MawGram 0.7.0 • tdata")
                            .pick_folder()
                        else {
                            return Ok(None);
                        };
                        if cancel.load(Ordering::Acquire) {
                            return Err(mig::Error::Cancelled);
                        }
                        mig::preview_mawgram(&path, MawGramVersion::V0_7_0).map(Some)
                    });
                }
            });
            if p.action(ui, "Открыть файл пресета", false).clicked() {
                self.preview(&ctx, move |cancel| {
                    let Some(path) = rfd::FileDialog::new()
                        .add_filter("MawGram", &["mawpreset", "obliquepreset"])
                        .pick_file()
                    else {
                        return Ok(None);
                    };
                    if cancel.load(Ordering::Acquire) {
                        return Err(mig::Error::Cancelled);
                    }
                    mig::preview_preset(&path).map(Some)
                });
            }
        }
        if ui.button("Назад").clicked() {
            return Some(Action::Return { proceed: false });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        wizard.plan = Some(mig::preview_preset(&source).unwrap());
        wizard.confirmed_closed = true;
        wizard.confirm_undo = true;
        assert!(wizard.leave());
        assert_eq!(wizard.current.as_ref(), Some(&profile));
        assert!(wizard.valid_selection && wizard.selected.is_some());
        assert!(wizard.plan.is_none() && wizard.status.is_none());
        assert!(!wizard.confirmed_closed && !wizard.confirm_undo);
    }
}
