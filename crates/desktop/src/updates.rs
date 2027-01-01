//! The update pane never contacts a feed. Official pins are compiled into
//! the verifier only after owner provisioning. Native sheets are polled on
//! the window thread. Only a worker can inspect, verify or stage files.
use crate::chats::question::{meant, pressed};
use crate::picker::Picker;
use eframe::egui::Ui;
use oblique_update::{Error, VerifiedUpdate, Verifier};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver},
    task::Poll,
};

#[derive(Default)]
pub struct Updates {
    status: Status,
    job: Option<Receiver<Result<Status, String>>>,
}
#[derive(Default)]
enum Status {
    #[default]
    Idle,
    Choose,
    Choosing(Picker<[PathBuf; 3]>),
    Verified(Box<VerifiedUpdate>),
    Staged(String),
    Confirm(String),
    Failed(String),
}

fn check_staged(verifier: Verifier, dir: PathBuf) -> Result<Status, String> {
    oblique_store::private_directory(&dir).map_err(|e| e.to_string())?;
    if let Some(version) = verifier.staged_version(&dir).map_err(|e| e.to_string())? {
        return Ok(Status::Staged(version));
    }
    Ok(Status::Choose)
}

async fn files() -> Option<[PathBuf; 3]> {
    let metadata = rfd::AsyncFileDialog::new()
        .set_title("Метаданные обновления Oblique")
        .add_filter("JSON", &["json"])
        .pick_file()
        .await?;
    let signature = rfd::AsyncFileDialog::new()
        .set_title("Подпись метаданных Oblique")
        .pick_file()
        .await?;
    let package = rfd::AsyncFileDialog::new()
        .set_title("Установщик Oblique")
        .add_filter("Oblique", &["msi", "dmg"])
        .pick_file()
        .await?;
    Some([metadata, signature, package].map(|file| file.path().to_owned()))
}
impl Updates {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }
    pub fn picking(&self) -> bool {
        matches!(self.status, Status::Choose | Status::Choosing(_))
    }

    // Authorization events can leave About without visiting its UI again.
    // Drain terminal replies even there so a finished job cannot block lock.
    pub fn poll(&mut self, active: bool) {
        if let Some(rx) = &self.job {
            self.status = match rx.try_recv() {
                Ok(v) => v.unwrap_or_else(Status::Failed),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Status::Failed("Проверка прервана.".into())
                }
                Err(mpsc::TryRecvError::Empty) => return,
            };
            self.job = None;
        }
        if !active && !matches!(self.status, Status::Staged(_)) {
            self.status = Status::Idle;
        }
    }

    fn run(&mut self, ui: &Ui, work: impl FnOnce() -> Result<Status, String> + Send + 'static) {
        let ctx = ui.ctx().clone();
        let (tx, rx) = mpsc::sync_channel(1);
        self.job = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(work());
            ctx.request_repaint();
        });
    }
    pub fn ui(&mut self, ui: &mut Ui, dir: PathBuf) {
        ui.separator();
        ui.strong("Обновления");
        let verifier = match Verifier::for_current_build() {
            Ok(v) => v,
            Err(Error::NoTrustedKeys) => {
                ui.label("В этой сборке нет утверждённых ключей издателя. Проверка и установка обновлений отключены.");
                return;
            }
            Err(_) => {
                ui.label("Канал обновлений для этой сборки недоступен.");
                return;
            }
        };
        if self.busy() {
            ui.spinner();
            ui.label("Проверка локальных файлов…");
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(250));
            return;
        }
        ui.label("Обновление можно проверить и сохранить локально. Установка не запускается.");
        match &mut self.status {
            Status::Choose => {
                self.status = Status::Choosing(Picker::new(ui.ctx(), files()));
            }
            Status::Choosing(picker) => {
                if let Poll::Ready(selected) = picker.show(ui) {
                    self.status = Status::Idle;
                    if let Some([metadata, signature, package]) = selected {
                        self.run(ui, move || {
                            verifier
                                .verify(&metadata, &signature, &package, &dir)
                                .map(|v| Status::Verified(Box::new(v)))
                                .map_err(|e| e.to_string())
                        });
                    }
                }
            }
            Status::Idle | Status::Failed(_) => {
                if let Status::Failed(text) = &self.status {
                    ui.colored_label(ui.visuals().error_fg_color, text);
                }
                if ui.button("Проверить локальное обновление…").clicked()
                {
                    self.run(ui, move || check_staged(verifier, dir));
                }
            }
            Status::Verified(info) => {
                ui.label(format!(
                    "Подпись проверена · {} · {} Б",
                    info.version(),
                    info.bytes()
                ));
                ui.monospace(info.source_commit());
                if meant(&ui.button("Отмена")) {
                    self.status = Status::Idle;
                } else if meant(&ui.button("Подготовить проверенный файл"))
                    && let Status::Verified(file) = std::mem::take(&mut self.status)
                {
                    self.run(ui, move || {
                        let version = file.version().to_owned();
                        file.stage().map_err(|e| e.to_string())?;
                        Ok(Status::Staged(version))
                    });
                }
            }
            Status::Staged(version) => {
                ui.label(format!("Подготовлена версия {version}"));
                if ui.button("Отменить подготовку…").clicked() {
                    self.status = Status::Confirm(version.clone());
                }
            }
            Status::Confirm(version) => {
                let version = version.clone();
                ui.label("Удалить подготовленную копию установщика? Оригинал останется на месте.");
                if meant(&ui.button("Оставить")) {
                    self.status = Status::Staged(version);
                } else if pressed(&ui.button("Удалить копию")) {
                    self.run(ui, move || {
                        verifier
                            .discard_staged(&dir, &version)
                            .map_err(|e| e.to_string())?;
                        Ok(Status::Idle)
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui;
    #[test]
    fn leaving_about_drains_finished_checks_and_discards_file_choices() {
        let (tx, rx) = mpsc::sync_channel(1);
        let mut pane = Updates {
            job: Some(rx),
            ..Default::default()
        };
        tx.send(Ok(Status::Choose)).unwrap();
        pane.poll(false);
        assert!(!pane.busy() && !pane.picking());
        pane.status = Status::Choosing(Picker::new(&Default::default(), std::future::pending()));
        pane.poll(false);
        assert!(!pane.picking());
    }

    #[test]
    fn unpinned_about_page_never_creates_a_directory_or_opens_files() {
        let ctx = egui::Context::default();
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("inactive");
        let mut pane = Updates::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| pane.ui(ui, path.clone()));
        out.textures_delta.clear();
        assert!(!pane.busy());
        assert!(!path.exists());
    }
}
