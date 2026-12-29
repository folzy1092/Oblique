//! One native save operation at a time. Losing the model, the selection,
//! authorization, or the bound row also revokes pending worker consent.
use crate::model::Model;
use eframe::egui::{self, Ui};
use oblique_telegram::{Auth, Command, Document, Scope};
use std::{
    path::PathBuf,
    sync::{Arc, Weak, mpsc},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

type ResultCode = Result<(), oblique_migration::Error>;
pub struct Save {
    scope: Scope,
    document: Document,
    path: PathBuf,
    ticket: Arc<()>,
    result: Option<mpsc::Receiver<ResultCode>>,
    started: Instant,
}
impl Save {
    fn current(&self, m: &Model) -> bool {
        let (peer, id) = self.document.message();
        m.auth == Auth::Authorized
            && m.scope == self.scope
            && (m.primary == Some(peer) || m.secondary == Some(peer))
            && m.timelines.get(&peer).is_some_and(|t| {
                t.rows
                    .binary_search_by_key(&id.0, |row| row.id.0)
                    .is_ok_and(|i| {
                        t.rows[i].peer == peer
                            && t.rows[i].document.as_ref() == Some(&self.document)
                    })
            })
    }
}

pub fn choose(m: &mut Model, document: Document) {
    if m.save_document.is_some() || m.auth != Auth::Authorized {
        return;
    }
    let Some(path) = rfd::FileDialog::new()
        .set_title("Сохранить текстовый файл под новым именем")
        .add_filter("Текст UTF-8", &["txt"])
        .set_file_name("document.txt")
        .save_file()
    else {
        return;
    };
    let save = Save {
        scope: m.scope,
        document,
        path,
        ticket: Arc::new(()),
        result: None,
        started: Instant::now(),
    };
    if !save.current(m) {
        return;
    }
    m.commands.push(Command::Download {
        document: save.document.clone(),
        ticket: Arc::downgrade(&save.ticket),
    });
    m.save_document = Some(save);
}

pub fn received(m: &mut Model, doc: Document, ticket: Weak<()>, bytes: Zeroizing<Vec<u8>>) {
    let Some(save) = &m.save_document else { return };
    if doc != save.document
        || !ticket.ptr_eq(&Arc::downgrade(&save.ticket))
        || save.result.is_some()
    {
        return;
    }
    if !save.current(m) || save.started.elapsed() > Duration::from_secs(45) {
        m.save_document = None;
        return;
    }
    let path = save.path.clone();
    let (tx, rx) = mpsc::sync_channel(1);
    let job = std::thread::Builder::new()
        .name("oblique-text-save".into())
        .spawn(move || {
            let outcome = oblique_migration::export_text_attachment(&path, &bytes, || {
                ticket.strong_count() > 0
            });
            let _ = tx.send(outcome);
        });
    if job.is_err() {
        m.fail("Не удалось начать сохранение файла.");
    } else if let Some(save) = &mut m.save_document {
        save.result = Some(rx);
    }
}

pub fn revoke_if_stale(m: &mut Model) {
    if m.save_document.as_ref().is_some_and(|s| !s.current(m)) {
        m.save_document = None;
    }
}

pub fn status(ui: &mut Ui, m: &mut Model) {
    revoke_if_stale(m);
    let Some(save) = &m.save_document else { return };
    let saving = save.result.is_some();
    if let Some(rx) = &save.result {
        let result = match rx.try_recv() {
            Ok(value) => Some(value),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err(oblique_migration::Error::CheckAfterRestart))
            }
        };
        if let Some(result) = result {
            use oblique_migration::Error::*;
            m.save_document = None;
            m.error = result.is_err();
            m.notice = Some(match result {
                Ok(()) => "Текстовый файл сохранён.".into(),
                Err(UnsafePath | UnsupportedSource) => {
                    "Выберите новое простое имя с расширением .txt в личной папке без ссылок."
                        .into()
                }
                Err(Malformed | TooLarge) => "Нужен текстовый файл UTF-8 до 256 КиБ.".into(),
                Err(Checksum) => "Не удалось проверить сохранённый файл.".into(),
                Err(other) => crate::errors::migration(other),
            });
            ui.ctx().request_repaint();
            return;
        }
    } else if save.started.elapsed() > Duration::from_secs(45) {
        m.fail("Загрузка файла заняла слишком много времени.");
        return;
    }
    ui.ctx()
        .request_repaint_after(Duration::from_millis(if saving { 100 } else { 1000 }));
    egui::Panel::top("text-file-save").show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spinner();
            ui.label(if saving {
                "Сохраняем файл…"
            } else {
                "Проверяем и загружаем текстовый файл…"
            });
            if ui.button("Отмена").clicked() {
                m.save_document = None;
            }
        });
    });
}
