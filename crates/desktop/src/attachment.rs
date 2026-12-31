//! One explicit save or preview at a time. Losing the model, the selection,
//! authorization, or the bound row also revokes pending worker consent.
#[cfg(feature = "lab")]
pub(crate) mod fixture;
mod preview;
#[cfg(all(test, feature = "lab"))]
mod tests;

use crate::{model::Model, picker::Picker};
use eframe::egui::{self, Ui};
use oblique_telegram::{Auth, Command, Document, DocumentKind, Failure, Scope};
use std::{
    path::PathBuf,
    sync::{Arc, Weak, mpsc},
    task::Poll,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

/// The worker stops earlier. This also counts the wait behind other requests.
pub const PATIENCE: Duration = Duration::from_secs(45);
const SLOW: &str = "Telegram отвечает слишком медленно.";

type ResultCode = Result<(), oblique_migration::Error>;
pub struct Save {
    scope: Scope,
    document: Document,
    ticket: Arc<()>,
    /// The latest download of this file. Zero before the first one.
    request: u64,
    opened: Instant,
    stage: Stage,
}
enum Stage {
    Image(preview::Preview),
    Choosing(Picker<PathBuf>),
    Checking(mpsc::Receiver<ResultCode>, PathBuf),
    Downloading { path: PathBuf, started: Instant },
    Saving(mpsc::Receiver<ResultCode>),
}
impl Save {
    fn new(m: &Model, document: Document, stage: Stage) -> Self {
        Self {
            scope: m.scope,
            document,
            ticket: Arc::new(()),
            request: 0,
            opened: Instant::now(),
            stage,
        }
    }

    /// Every request has its own ticket, so an earlier one stops.
    fn download(&mut self, m: &mut Model) {
        self.ticket = Arc::new(());
        self.request = m.download(self.document.clone(), Arc::downgrade(&self.ticket));
    }

    fn current(&self, m: &Model) -> bool {
        let (peer, id) = self.document.message();
        m.scope == self.scope
            && m.online()
            && crate::chats::may_copy(m, peer)
            && m.confirmed(peer, id)
            && m.timelines.get(&peer).is_some_and(|t| {
                t.rows
                    .binary_search_by_key(&id.0, |row| row.id.0)
                    .is_ok_and(|i| {
                        t.rows[i].peer == peer
                            && crate::chats::content::free(&t.rows[i])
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
        let stage = Stage::Image(preview::Preview::Downloading(Instant::now()));
        let mut save = Save::new(m, document, stage);
        if save.current(m) {
            save.download(m);
            m.save_document = Some(save);
            ctx.request_repaint();
        }
        return;
    }
    let picker = Picker::new(ctx, async {
        let file = rfd::AsyncFileDialog::new()
            .set_title("Сохранить текстовый файл под новым именем")
            .add_filter("Текст UTF-8", &["txt"])
            .set_file_name("document.txt")
            .save_file()
            .await?;
        Some(file.path().to_owned())
    });
    let save = Save::new(m, document, Stage::Choosing(picker));
    if save.current(m) {
        m.save_document = Some(save);
    }
}

/// A file is on its way to the disk.
pub fn writing(m: &Model) -> bool {
    matches!(
        m.save_document.as_ref().map(|s| &s.stage),
        Some(Stage::Downloading { .. } | Stage::Saving(_))
    )
}

/// Another page is open. A transfer goes on without the chat.
pub fn cancel_picker(m: &mut Model) {
    if matches!(
        m.save_document.as_ref().map(|s| &s.stage),
        Some(Stage::Choosing(_) | Stage::Checking(..) | Stage::Image(_))
    ) && let Some(left) = abandon(m)
        && m.auth == Auth::Authorized
    {
        m.warn(left);
    }
}

pub const DROPPED: &str = "Файл не сохранён. Повторите сохранение.";
/// The file may have been complete by then.
pub const UNKNOWN: &str = "Сохранение файла прервано. Проверьте, появился ли файл.";

/// Ends the save because of something else. Says what is left of a file the
/// user is waiting for. A picture disappears in front of them.
pub fn abandon(m: &mut Model) -> Option<&'static str> {
    match m.save_document.take()?.stage {
        Stage::Image(_) => None,
        Stage::Saving(_) => Some(UNKNOWN),
        _ => Some(DROPPED),
    }
}

pub fn received(m: &mut Model, doc: Document, ticket: Weak<()>, bytes: Zeroizing<Vec<u8>>) {
    revoke_if_stale(m);
    let Some(save) = &m.save_document else { return };
    if doc != save.document || !ticket.ptr_eq(&Arc::downgrade(&save.ticket)) {
        return;
    }
    if let Stage::Image(preview::Preview::Downloading(_)) = &save.stage {
        let image = preview::start(doc, ticket, bytes).unwrap_or_else(|| {
            preview::Preview::failed("Не удалось начать обработку изображения.", true)
        });
        m.save_document.as_mut().unwrap().stage = Stage::Image(image);
        return;
    }
    let Stage::Downloading { path, .. } = &save.stage else {
        return;
    };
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
        m.save_document = None;
        m.warn(UNSAVED);
    } else if let Some(save) = &mut m.save_document {
        save.stage = Stage::Saving(rx);
    }
}

const UNSAVED: &str = "Не удалось сохранить файл.";

/// Only the latest request of this very file. The user gave up any other one.
pub fn failed(m: &mut Model, request: u64, error: Failure) {
    revoke_if_stale(m);
    let Some(save) = &mut m.save_document else {
        return;
    };
    if save.request != request {
        return;
    }
    let (reason, again) = refusal(error);
    match &mut save.stage {
        Stage::Image(image @ preview::Preview::Downloading(_)) => {
            *image = preview::Preview::failed(&reason, again);
        }
        Stage::Downloading { .. } => {
            m.save_document = None;
            m.warn(format!("{UNSAVED} {reason}"));
        }
        _ => (),
    }
}

/// Why a file did not arrive, and whether the same request can still succeed.
/// The general texts advise checking for a result, but nothing was changed.
fn refusal(error: Failure) -> (String, bool) {
    match error {
        Failure::Slow | Failure::Timeout => (SLOW.into(), true),
        Failure::Stale | Failure::Changed | Failure::UnknownPeer => (
            "Сообщение изменилось или недоступно. Обновите чат.".into(),
            false,
        ),
        Failure::Denied => (
            "Telegram или настройки этого чата не разрешают загрузить файл.".into(),
            false,
        ),
        Failure::Unsupported => (crate::errors::network(error), false),
        _ => (crate::errors::network(error), true),
    }
}

pub fn revoke_if_stale(m: &mut Model) {
    if m.save_document.as_ref().is_none_or(|save| save.current(m)) {
        return;
    }
    let same = m.save_document.as_ref().is_some_and(|s| s.scope == m.scope);
    let left = abandon(m);
    // Selection can change later in the same frame as the picker reply.
    m.commands
        .retain(|cmd| !matches!(cmd, Command::Download { .. }));
    // A lost session tells about its files itself, and another account needs
    // no message.
    if let Some(left) = left
        && same
        && m.auth == Auth::Authorized
    {
        m.warn(format!("Чат закрыт или обновился. {left}"));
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
    {
        close(ctx, m);
        return;
    }
    if matches!(image, preview::Preview::Downloading(started) if started.elapsed() > PATIENCE) {
        // Without a ticket the worker stops as well.
        save.ticket = Arc::new(());
        *image = preview::Preview::failed(SLOW, true);
    }
    // The second click of a double-click on the message lands on the backdrop.
    let fresh = save.opened.elapsed() < Duration::from_millis(500);
    let id = egui::Id::unique(("image-preview", m.scope, peer, id));
    match image.show(ctx, id, save.document.name(), fresh) {
        preview::Answer::Keep => (),
        preview::Answer::Close => close(ctx, m),
        preview::Answer::Again => {
            *image = preview::Preview::Downloading(Instant::now());
            if let Some(mut save) = m.save_document.take() {
                // The second click of a double-click lands on the new button.
                save.opened = Instant::now();
                save.download(m);
                m.save_document = Some(save);
            }
            ctx.request_repaint();
        }
    }
}

fn close(ctx: &egui::Context, m: &mut Model) {
    m.save_document = None;
    m.commands
        .retain(|cmd| !matches!(cmd, Command::Download { .. }));
    ctx.request_repaint();
}

/// The import has its own texts for these errors. They speak of a source
/// folder and of presets, which have nothing to do with this file.
fn saving(error: oblique_migration::Error) -> String {
    use oblique_migration::Error::*;
    let reason = match error {
        UnsafePath | UnsupportedSource => {
            "Выберите новое простое имя с расширением .txt в личной папке без ссылок."
        }
        Permission => {
            "В эту папку сохранить нельзя. Выберите папку в своём профиле, например «Документы»."
        }
        Missing => "Папка не найдена. Выберите другую.",
        ExportExists => "Файл с таким именем уже есть. Выберите новое имя.",
        JournalDestination => "В этой папке Oblique хранит свои данные. Выберите другую.",
        NoSpace | StorageLimit => "На диске недостаточно места.",
        TooLarge => "Файл больше 256 КиБ.",
        // Telegram's side has already refused anything but UTF-8.
        Malformed => "В файле есть управляющие символы.",
        Checksum => "Не удалось проверить сохранённый файл.",
        CheckAfterRestart => {
            return "Не удалось подтвердить сохранение. Проверьте, появился ли файл.".into();
        }
        SourceChanged | Busy => "Папка изменилась во время сохранения. Повторите попытку.",
        Cancelled => return "Сохранение отменено.".into(),
        UnsupportedSchema | InvalidSetting | NoSettings | InvalidRoster | ProfileConflict
        | CorruptJournal | Io => "Проверьте папку и повторите попытку.",
    };
    format!("{UNSAVED} {reason}")
}

pub fn status(ui: &mut Ui, m: &mut Model) {
    revoke_if_stale(m);
    if !matches!(&m.save_document, Some(save) if !matches!(save.stage, Stage::Image(_))) {
        return;
    }
    let Some(mut save) = m.save_document.take() else {
        return;
    };
    // The ticket, revision, current chat and scope were checked above.
    let label = match &mut save.stage {
        Stage::Image(_) => return,
        Stage::Choosing(picker) => {
            let choice = egui::Panel::top("text-file-picker")
                .show(ui, |ui| picker.show(ui))
                .inner;
            match choice {
                Poll::Pending => m.save_document = Some(save),
                Poll::Ready(None) => (),
                Poll::Ready(Some(path)) => match check(path) {
                    Some(stage) => {
                        // This is the new attempt.
                        for old in [DROPPED, UNKNOWN] {
                            m.drop_advice(old);
                        }
                        save.stage = stage;
                        m.save_document = Some(save);
                        ui.ctx().request_repaint();
                    }
                    None => m.warn(UNSAVED),
                },
            }
            return;
        }
        Stage::Checking(rx, path) => match finished(rx, oblique_migration::Error::Io) {
            Some(Ok(())) => {
                save.stage = Stage::Downloading {
                    path: std::mem::take(path),
                    started: Instant::now(),
                };
                save.download(m);
                "Проверяем и загружаем текстовый файл…"
            }
            Some(Err(error)) => {
                m.warn(saving(error));
                return;
            }
            None => "Проверяем папку…",
        },
        Stage::Downloading { started, .. } => {
            if started.elapsed() > PATIENCE {
                m.warn(format!("{UNSAVED} {SLOW}"));
                return;
            }
            "Проверяем и загружаем текстовый файл…"
        }
        Stage::Saving(rx) => match finished(rx, oblique_migration::Error::CheckAfterRestart) {
            Some(Ok(())) => {
                m.say("Текстовый файл сохранён.");
                return;
            }
            Some(Err(error)) => {
                m.warn(saving(error));
                return;
            }
            None => "Сохраняем файл…",
        },
    };
    let pause = match save.stage {
        Stage::Downloading { .. } => 1000,
        _ => 100,
    };
    ui.ctx().request_repaint_after(Duration::from_millis(pause));
    let cancelled = egui::Panel::top("text-file-save")
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(label);
                ui.button("Отмена").clicked()
            })
            .inner
        })
        .inner;
    if !cancelled {
        m.save_document = Some(save);
    }
}

/// A slow disk must not stop the window.
fn check(path: PathBuf) -> Option<Stage> {
    let (tx, rx) = mpsc::sync_channel(1);
    let target = path.clone();
    std::thread::Builder::new()
        .name("oblique-text-check".into())
        .spawn(move || {
            let _ = tx.send(oblique_migration::check_text_destination(&target));
        })
        .ok()?;
    Some(Stage::Checking(rx, path))
}

/// The thread may end without an answer.
fn finished(
    rx: &mpsc::Receiver<ResultCode>,
    broken: oblique_migration::Error,
) -> Option<ResultCode> {
    match rx.try_recv() {
        Ok(result) => Some(result),
        Err(mpsc::TryRecvError::Empty) => None,
        Err(mpsc::TryRecvError::Disconnected) => Some(Err(broken)),
    }
}
