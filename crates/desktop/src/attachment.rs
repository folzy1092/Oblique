//! One explicit save or preview at a time. Losing the model, the selection,
//! authorization, or the bound row also revokes pending worker consent.
#[cfg(feature = "lab")]
pub(crate) mod fixture;
mod preview;
#[cfg(all(test, feature = "lab"))]
mod tests;

use crate::{model::Model, picker::Picker};
use eframe::egui::{self, Ui};
use oblique_telegram::{Auth, Command, Document, DocumentKind, Scope};
use std::{
    path::PathBuf,
    sync::{Arc, Weak, mpsc},
    task::Poll,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

type ResultCode = Result<(), oblique_migration::Error>;
pub struct Save {
    scope: Scope,
    document: Document,
    ticket: Arc<()>,
    stage: Stage,
}
enum Stage {
    Image(preview::Preview),
    Choosing(Picker<PathBuf>),
    Downloading { path: PathBuf, started: Instant },
    Saving(mpsc::Receiver<ResultCode>),
}
impl Save {
    fn current(&self, m: &Model) -> bool {
        let (peer, id) = self.document.message();
        m.scope == self.scope
            && crate::chats::may_copy(m, peer)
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

pub fn choose(ctx: &egui::Context, m: &mut Model, document: Document) {
    if m.save_document.is_some() || m.auth != Auth::Authorized {
        return;
    }
    if document.kind() != DocumentKind::Text {
        if !ctx.input(crate::chats::active_window)
            || m.details.is_some()
            || m.change.is_some()
            || m.guard.pending.is_some()
        {
            return;
        }
        let save = Save {
            scope: m.scope,
            document,
            ticket: Arc::new(()),
            stage: Stage::Image(preview::Preview::Downloading(Instant::now())),
        };
        if save.current(m) {
            m.commands.push(Command::Download {
                document: save.document.clone(),
                ticket: Arc::downgrade(&save.ticket),
            });
            m.save_document = Some(save);
            ctx.request_repaint();
        }
        return;
    }
    let save = Save {
        scope: m.scope,
        document,
        ticket: Arc::new(()),
        stage: Stage::Choosing(Picker::new(ctx, async {
            let file = rfd::AsyncFileDialog::new()
                .set_title("Сохранить текстовый файл под новым именем")
                .add_filter("Текст UTF-8", &["txt"])
                .set_file_name("document.txt")
                .save_file()
                .await?;
            Some(file.path().to_owned())
        })),
    };
    if save.current(m) {
        m.save_document = Some(save);
    }
}

pub fn cancel_picker(m: &mut Model) {
    if matches!(
        m.save_document.as_ref().map(|s| &s.stage),
        Some(Stage::Choosing(_) | Stage::Image(_))
    ) {
        m.save_document = None;
    }
}

pub fn received(m: &mut Model, doc: Document, ticket: Weak<()>, bytes: Zeroizing<Vec<u8>>) {
    let Some(save) = &m.save_document else { return };
    if doc != save.document || !ticket.ptr_eq(&Arc::downgrade(&save.ticket)) {
        return;
    }
    if !save.current(m) {
        m.save_document = None;
        return;
    }
    if let Stage::Image(preview::Preview::Downloading(started)) = &save.stage {
        if started.elapsed() > Duration::from_secs(45) {
            m.fail("Истекло время загрузки изображения.");
        } else if let Some(decoding) = preview::start(doc, ticket, bytes) {
            m.save_document.as_mut().unwrap().stage = Stage::Image(decoding);
        } else {
            m.fail("Не удалось начать обработку изображения.");
        }
        return;
    }
    let Stage::Downloading { path, started } = &save.stage else {
        return;
    };
    if started.elapsed() > Duration::from_secs(45) {
        m.save_document = None;
        return;
    }
    let path = path.clone();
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
        save.stage = Stage::Saving(rx);
    }
}

pub fn revoke_if_stale(m: &mut Model) {
    if m.save_document.as_ref().is_some_and(|s| !s.current(m)) {
        m.save_document = None;
        // Selection can change later in the same frame as the picker reply.
        m.commands
            .retain(|cmd| !matches!(cmd, Command::Download { .. }));
    }
}

/// Run after split geometry has settled. A hidden secondary pane must
/// not keep a preview alive or dispatch a new request.
pub fn show_preview(
    ctx: &egui::Context,
    m: &mut Model,
    split: bool,
    streamer: crate::streamer::Streamer,
) {
    revoke_if_stale(m);
    let Some(save) = &m.save_document else {
        return;
    };
    // The mode may have been turned on while the picture was loading.
    let peer = save.document.message().0;
    let group = m.dialog(peer).and_then(|d| d.group.as_deref());
    let veiled = streamer.elsewhere(peer, group).text;
    let Some(save) = &mut m.save_document else {
        return;
    };
    let Stage::Image(image) = &mut save.stage else {
        return;
    };
    let (peer, id) = save.document.message();
    if (m.secondary == Some(peer) && !split)
        || m.change.is_some()
        || m.details.is_some()
        || m.guard.pending.is_some()
        || veiled
        || !ctx.input(crate::chats::active_window)
        || image.show(
            ctx,
            egui::Id::unique(("image-preview", m.scope, peer, id)),
            save.document.name(),
        )
    {
        m.save_document = None;
        m.commands
            .retain(|cmd| !matches!(cmd, Command::Download { .. }));
        ctx.request_repaint();
    }
}

pub fn status(ui: &mut Ui, m: &mut Model) {
    revoke_if_stale(m);
    let Some(save) = &mut m.save_document else {
        return;
    };
    if matches!(save.stage, Stage::Image(_)) {
        return;
    }
    if let Stage::Choosing(picker) = &mut save.stage {
        let choice = egui::Panel::top("text-file-picker")
            .show(ui, |ui| picker.show(ui))
            .inner;
        if let Poll::Ready(path) = choice {
            let Some(path) = path else {
                m.save_document = None;
                return;
            };
            // The ticket, revision, current chat and scope were checked above.
            save.stage = Stage::Downloading {
                path,
                started: Instant::now(),
            };
            m.commands.push(Command::Download {
                document: save.document.clone(),
                ticket: Arc::downgrade(&save.ticket),
            });
        }
        return;
    }
    let saving = matches!(save.stage, Stage::Saving(_));
    if let Stage::Saving(rx) = &save.stage {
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
    } else if let Stage::Downloading { started, .. } = &save.stage
        && started.elapsed() > Duration::from_secs(45)
    {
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
