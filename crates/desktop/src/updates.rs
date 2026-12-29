//! The update pane never contacts a feed. Official pins are compiled into
//! the verifier only after owner provisioning. File selection runs off the UI.
use eframe::egui::Ui;
use oblique_update::{Error, VerifiedUpdate, Verifier};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver},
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
    Verified(Box<VerifiedUpdate>),
    Staged(String),
    Confirm(String),
    Failed(String),
}

fn verify(verifier: Verifier, dir: PathBuf) -> Result<Status, String> {
    oblique_store::private_directory(&dir).map_err(|e| e.to_string())?;
    if let Some(version) = verifier.staged_version(&dir).map_err(|e| e.to_string())? {
        return Ok(Status::Staged(version));
    }
    let Some(metadata) = rfd::FileDialog::new()
        .set_title("Метаданные обновления Oblique")
        .add_filter("JSON", &["json"])
        .pick_file()
    else {
        return Ok(Status::Idle);
    };
    let Some(signature) = rfd::FileDialog::new()
        .set_title("Подпись метаданных Oblique")
        .pick_file()
    else {
        return Ok(Status::Idle);
    };
    let Some(package) = rfd::FileDialog::new()
        .set_title("Установщик Oblique")
        .add_filter("Oblique", &["msi", "dmg"])
        .pick_file()
    else {
        return Ok(Status::Idle);
    };
    verifier
        .verify(&metadata, &signature, &package, &dir)
        .map(|v| Status::Verified(Box::new(v)))
        .map_err(|e| e.to_string())
}
impl Updates {
    pub fn busy(&self) -> bool {
        self.job.is_some()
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
        if let Some(rx) = &self.job {
            self.status = match rx.try_recv() {
                Ok(v) => v.unwrap_or_else(Status::Failed),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Status::Failed("Проверка прервана.".into())
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ui.spinner();
                    ui.label("Проверка локальных файлов…");
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(250));
                    return;
                }
            };
            self.job = None;
        }
        ui.label("Обновление можно проверить и сохранить локально. Установка не запускается.");
        match &self.status {
            Status::Idle | Status::Failed(_) => {
                if let Status::Failed(text) = &self.status {
                    ui.colored_label(ui.visuals().error_fg_color, text);
                }
                if ui.button("Проверить локальное обновление…").clicked()
                {
                    self.run(ui, move || verify(verifier, dir));
                }
            }
            Status::Verified(info) => {
                ui.label(format!(
                    "Подпись проверена · {} · {} Б",
                    info.version(),
                    info.bytes()
                ));
                ui.monospace(info.source_commit());
                if ui.button("Отмена").clicked() {
                    self.status = Status::Idle;
                } else if ui.button("Подготовить проверенный файл").clicked()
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
                if ui.button("Оставить").clicked() {
                    self.status = Status::Staged(version);
                } else if ui.button("Удалить копию").clicked() {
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
