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
    Finished(Option<Profile>),
    Saved,
}
#[derive(Default)]
pub struct Wizard {
    plan: Option<Plan>,
    pub current: Option<Profile>,
    rx: Option<Receiver<Response>>,
    cancel: Arc<AtomicBool>,
    status: Option<String>,
    confirm_undo: bool,
    confirmed_closed: bool,
}

pub enum Action {
    Return,
    Changed,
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
        compact_rail: profile.bool("maw_rail_compact").unwrap_or(false),
        quick_names: profile.bool("maw_quick_bar_show_names").unwrap_or(true),
        rounded_selection: profile.bool("md3_rounded_selection").unwrap_or(true),
        night: None,
    }
}

impl Wizard {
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
            Ok(Step::Finished(profile)) => {
                self.status = Some(
                    if profile.is_some() {
                        "Сохранённые настройки проверены. Проверьте оформление."
                    } else {
                        "Импорт отменён. Настройки MawGram остались на месте."
                    }
                    .into(),
                );
                self.current = profile;
                self.plan = None;
                self.confirm_undo = false;
                return Some(Action::Changed);
            }
            Ok(Step::Saved) => self.status = Some("Файл настроек сохранён.".into()),
            Ok(_) => (),
            Err(error) => {
                self.status = Some(match error {
                    mig::Error::Cancelled => "Перенос отменён до записи.".into(),
                    mig::Error::Missing => {
                        "Нужен каталог tdata с extera.json или экспортированный пресет.".into()
                    }
                    mig::Error::SourceChanged => {
                        "Файлы изменились. Откройте их заново и ещё раз проверьте список.".into()
                    }
                    mig::Error::Busy => {
                        "Файл занят. Полностью закройте MawGram и повторите попытку.".into()
                    }
                    mig::Error::UnsafePath => {
                        "Нужна отдельная папка без ссылок и точек повторной обработки.".into()
                    }
                    mig::Error::NoSettings => "Совместимые настройки не найдены.".into(),
                    mig::Error::NoSpace => "Недостаточно места для безопасной записи.".into(),
                    _ => error.to_string(),
                })
            }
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
                    ("Сохранить в профиле", s.accepted.to_string()),
                    ("Пропустить", s.skipped.to_string()),
                    ("Скорректировать", s.adjusted.to_string()),
                    ("Наборы настроек", s.presets.to_string()),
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
    ) -> Option<Action> {
        let ctx = ui.ctx().clone();
        ui.heading("Перенести из MawGram");
        ui.label(RichText::new("Только локальные настройки и пресеты версии 0.7.0. Исходные файлы останутся без изменений.").color(p.muted));
        ui.add_space(4.);
        ui.label(RichText::new("Сеансы входа, порядок аккаунтов, черновики, медиа и ключи не переносятся. Для каждого аккаунта потребуется отдельный вход в Telegram.").color(p.danger));
        if let Some(info) = &self.status {
            ui.label(RichText::new(info).color(p.primary));
        }
        if self.busy() {
            ui.spinner();
            if p.action(ui, "Отменить операцию", false).clicked() {
                self.cancel.store(true, Ordering::Release);
            }
            return None;
        }
        if let Some(plan) = &self.plan {
            Self::summary(ui, plan.summary(), imported(plan.profile()).mode, p);
            ui.label("Профиль сохранит проверенные значения. В этой версии применяется часть настроек оформления.");
            if let Some(current) = &self.current {
                let differences = current
                    .preferences()
                    .differences(plan.profile().preferences())
                    .collect::<Vec<_>>();
                ui.collapsing(
                    format!("Изменения в основном наборе ({})", differences.len()),
                    |ui| {
                        for key in differences {
                            ui.monospace(key);
                        }
                    },
                );
            }
            if p.action(ui, "Перенести настройки", true).clicked() {
                let plan = self.plan.take()?;
                self.run(&ctx, move |cancel| {
                    plan.commit(&destination, &cancel)
                        .map(|v| Step::Finished(Some(v)))
                });
            } else if p.action(ui, "Отменить", false).clicked() {
                self.plan = None;
            }
            return None;
        }
        if let Some(profile) = &self.current {
            Self::summary(ui, profile.summary(), imported(profile).mode, p);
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
                ui.label("Вернуть предыдущий набор настроек Oblique? Подключённые сеансы останутся на месте.");
                if p.action(ui, "Подтвердить откат", true).clicked() {
                    self.run(&ctx, move |_| {
                        mig::rollback(&destination).map(Step::Finished)
                    });
                } else if p.action(ui, "Оставить как есть", false).clicked() {
                    self.confirm_undo = false;
                }
                return None;
            }
            if p.action(ui, "Продолжить", true).clicked() {
                return Some(Action::Return);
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
                    mig::export_settings_to(&profile, &path)?;
                    Ok(Step::Saved)
                });
            }
        }
        ui.add_space(6.);
        #[cfg(feature = "lab")]
        if lab
            && p.action(ui, "Тестовый профиль • 7 аккаунтов", true)
                .clicked()
        {
            let path = destination.parent()?.join("synthetic");
            self.run(&ctx, move |_| {
                if !path.exists() {
                    mig::write_fixture(&path, &[0, 3, 1, 6, 5, 4, 2], 6)?;
                }
                mig::preview_fixture(&path).map(Step::Preview)
            });
        }
        if !lab {
            ui.checkbox(
                &mut self.confirmed_closed,
                "MawGram 0.7.0 закрыт, исходная папка выбрана мной",
            );
            ui.add_enabled_ui(self.confirmed_closed, |ui| {
                if p.action(ui, "Выбрать папку tdata", true).clicked() {
                    self.run(&ctx, move |_| {
                        let Some(path) = rfd::FileDialog::new()
                            .set_title("MawGram 0.7.0 • tdata")
                            .pick_folder()
                        else {
                            return Ok(Step::Source);
                        };
                        mig::preview_mawgram(&path, MawGramVersion::V0_7_0).map(Step::Preview)
                    });
                }
            });
            if p.action(ui, "Открыть файл пресета", false).clicked() {
                self.run(&ctx, move |_| {
                    let Some(path) = rfd::FileDialog::new()
                        .add_filter("MawGram", &["mawpreset", "obliquepreset"])
                        .pick_file()
                    else {
                        return Ok(Step::Source);
                    };
                    mig::preview_preset(&path).map(Step::Preview)
                });
            }
        }
        if ui.button("Назад").clicked() {
            return Some(Action::Return);
        }
        None
    }
}
