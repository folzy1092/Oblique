// SPDX-License-Identifier: GPL-3.0-or-later
//! Local-only player. Own one instance in an unlocked session. Drop on lock,
//! account change or exit to cancel active I/O, release the device and clear
//! all names, positions, metadata and queue history.
#![forbid(unsafe_code)]

mod decode;
mod input;
mod output;
mod queue;
mod tags;
mod ui;

use std::{
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicU8, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use decode::Mp3Analysis;
use output::Backend;
use queue::{Id, Queue};
use tags::Tags;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Failure {
    Path,
    Read,
    TooLarge,
    Format,
    QueueFull,
    Seek,
    Device,
    Worker,
    Cancelled,
}

impl Failure {
    fn message(self) -> &'static str {
        match self {
            Self::Path => {
                "Выберите обычный локальный файл вне папки tdata. Ссылки не поддерживаются."
            }
            Self::Read => "Не удалось прочитать файл. Проверьте доступ и повторите попытку.",
            Self::TooLarge => "Файл, его длительность или метаданные превышают допустимый размер.",
            Self::Format => {
                "Файл повреждён или не поддерживается. Выберите WAV, MP3 или FLAC с одним или двумя каналами."
            }
            Self::QueueFull => "В очереди может быть до 128 записей. Добавьте меньше файлов.",
            Self::Seek => "Не удалось перейти к выбранной позиции. Начните воспроизведение заново.",
            Self::Device => {
                "Не удалось вывести звук. Проверьте устройство воспроизведения и повторите попытку."
            }
            Self::Worker => "Не удалось запустить проигрыватель. Повторите попытку.",
            Self::Cancelled => "Воспроизведение остановлено.",
        }
    }
}

impl From<std::io::Error> for Failure {
    fn from(_: std::io::Error) -> Self {
        Self::Read
    }
}

impl From<symphonia::core::errors::Error> for Failure {
    fn from(_: symphonia::core::errors::Error) -> Self {
        Self::Format
    }
}

#[derive(Default, Clone, Copy, Debug, Eq, PartialEq)]
enum Status {
    #[default]
    Ready,
    Loading,
    Playing,
    Paused,
    Finished,
    Failed(Failure),
}

impl Status {
    fn active(self) -> bool {
        matches!(self, Self::Loading | Self::Playing)
    }
}

#[derive(Default, Clone)]
struct State {
    queue: Queue,
    status: Status,
    position: u64,
    duration: Option<u64>,
    tags: Arc<Tags>,
    analysis: Option<Mp3Analysis>,
    // Ownership is the generation that accepted the first PCM. An old
    // failure may evict only its own entry, never a later accepted one.
    analysis_owner: u64,
    revision: u64,
    shutdown: bool,
}

enum Action {
    Toggle,
    Play,
    Pause,
    Stop,
    Seek(Id, u64),
    Select(Id),
    PlayNext(Id),
    Next,
    Previous,
    Remove(Id),
    Swap(Id, Id),
    Repeat,
    Shuffle,
    Clear,
}

impl State {
    fn reset(&mut self, status: Status) {
        self.status = status;
        self.position = 0;
        self.duration = None;
        self.tags = Arc::default();
        self.analysis = None;
    }

    fn invalidate_analysis(&mut self, ticket: u64) {
        if self.analysis_owner == ticket {
            self.analysis = None;
        }
    }

    /// `true` invalidates any in-flight file open, decoder and render callback.
    fn apply(&mut self, action: Action) -> bool {
        // Resolve toggles under the worker's lock. A stale Play button
        // must never pause a track which has already started.
        let action = match action {
            Action::Toggle if self.status.active() => Action::Pause,
            Action::Toggle => Action::Play,
            other => other,
        };
        match action {
            Action::Pause if self.status.active() => self.status = Status::Paused,
            Action::Stop if self.status != Status::Ready => {
                self.status = Status::Ready;
                self.position = 0;
                self.analysis = None;
            }
            Action::Play if !self.status.active() && self.queue.current.is_some() => {
                if matches!(
                    self.status,
                    Status::Finished | Status::Failed(Failure::Seek)
                ) {
                    self.position = 0;
                }
                self.status = Status::Loading;
            }
            Action::Select(id) if self.queue.select(id) => self.reset(Status::Loading),
            Action::Next if self.queue.advance(false) => self.reset(Status::Loading),
            Action::Previous if self.queue.previous() => self.reset(Status::Loading),
            Action::Seek(id, ms) if self.queue.current == Some(id) => {
                let Some(total) = self.duration else {
                    return false;
                };
                self.position = ms.min(total.saturating_sub(1));
                self.status = if self.status.active() {
                    Status::Loading
                } else {
                    Status::Paused
                };
            }
            Action::Remove(id) => {
                let was_current = self.queue.current == Some(id);
                self.queue.remove(id);
                if !was_current {
                    return false;
                }
                self.reset(Status::Ready);
            }
            Action::Swap(id, neighbor) => {
                self.queue.swap(id, neighbor);
                return false;
            }
            Action::PlayNext(id) => {
                self.queue.play_next(id);
                return false;
            }
            Action::Repeat => {
                self.queue.cycle();
                return false;
            }
            Action::Shuffle => {
                self.queue.toggle_shuffle();
                return false;
            }
            Action::Clear => {
                self.queue = Queue::default();
                self.reset(Status::Ready);
            }
            _ => return false,
        }
        true
    }
}

struct Control {
    state: Mutex<State>,
    wake: Condvar,
    // The renderer never locks the queue. The latest request supersedes any
    // older one, so a busy decoder cannot accumulate a backlog of commands.
    active: Arc<AtomicU64>,
    volume: Arc<AtomicU8>,
}

impl Default for Control {
    fn default() -> Self {
        Self {
            state: Default::default(),
            wake: Condvar::new(),
            active: Default::default(),
            volume: Arc::new(AtomicU8::new(65)),
        }
    }
}

impl Control {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn invalidate(&self, state: &mut State) {
        state.revision = state.revision.wrapping_add(1);
        self.active.store(state.revision, Ordering::Release);
        self.wake.notify_one();
    }

    fn check(&self, ticket: u64) -> Result<(), Failure> {
        if self.active.load(Ordering::Acquire) == ticket {
            Ok(())
        } else {
            Err(Failure::Cancelled)
        }
    }

    fn wait(&self, ticket: u64, duration: Duration) -> Result<(), Failure> {
        let state = self.lock();
        self.check(ticket)?;
        let _guard = self
            .wake
            .wait_timeout_while(state, duration, |s| s.revision == ticket)
            .map_err(|_| Failure::Worker)?;
        self.check(ticket)
    }

    fn run(&self, backend: Backend) {
        loop {
            let (ticket, path, start, previous) = {
                let mut state = self.lock();
                while !state.shutdown && state.status != Status::Loading {
                    state = self
                        .wake
                        .wait(state)
                        .unwrap_or_else(|poison| poison.into_inner());
                }
                if state.shutdown {
                    return;
                }
                let Some(current) = state.queue.selected() else {
                    state.reset(Status::Ready);
                    continue;
                };
                // A superseded or failed open cannot put an analysis back.
                // Ordinary pause/seek of an already accepted track can use it.
                (
                    state.revision,
                    current.path.clone(),
                    state.position,
                    state.analysis.take(),
                )
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                output::play(self, backend, ticket, &path, start, previous)
            }))
            .unwrap_or(Err(Failure::Format));
            let mut state = self.lock();
            if result.is_err_and(|e| e != Failure::Cancelled) {
                state.invalidate_analysis(ticket);
            }
            if state.revision != ticket {
                continue;
            }
            match result {
                Ok(()) if state.queue.advance(true) => {
                    state.reset(Status::Loading);
                    self.invalidate(&mut state);
                }
                Ok(()) => {
                    state.status = Status::Finished;
                    state.duration = Some(state.position);
                }
                Err(e) => {
                    state.analysis = None;
                    state.status = Status::Failed(e);
                }
            }
        }
    }
}

/// Session-local media panel. Construction and empty frames do not start a
/// worker, scan any files or open any audio device.
#[derive(Default)]
pub struct Player {
    control: Arc<Control>,
    worker: Option<JoinHandle<()>>,
    backend: Backend,
    notice: Option<Failure>,
    cover: Option<(Arc<Tags>, egui::TextureHandle)>,
    scrub: Option<(Id, u64)>,
    picker: Option<ui::Picker>,
    queue_query: String,
}

impl Player {
    /// Leaving the full player revokes only its unfinished file choice.
    /// Existing playback and explicitly accepted queue entries survive.
    pub fn cancel_picker(&mut self) {
        self.picker = None;
    }

    /// Do not reserve space in the chat when the queue is empty.
    pub fn has_selection(&self) -> bool {
        self.control.lock().queue.selected().is_some()
    }
    fn add(&mut self, paths: Vec<PathBuf>) {
        self.notice = self.control.lock().queue.add(paths).err();
    }

    fn apply(&mut self, action: Action) {
        self.apply_when(action, |_| true);
    }

    /// Keep a UI admission check in the same lock as its state change.
    /// A rejected check must not clear notices, change playback or wake the worker.
    fn apply_when(&mut self, action: Action, current: impl FnOnce(&State) -> bool) -> bool {
        let mut state = self.control.lock();
        if !current(&state) {
            return false;
        }
        self.notice = None;
        if !state.apply(action) {
            return false;
        }
        if state.queue.items.is_empty() {
            self.queue_query.clear();
        }
        self.scrub = None;
        self.control.invalidate(&mut state);
        if state.status == Status::Loading && self.worker.is_none() {
            let control = self.control.clone();
            let backend = self.backend;
            match thread::Builder::new()
                .name("oblique-audio".into())
                .spawn(move || control.run(backend))
            {
                Ok(worker) => self.worker = Some(worker),
                Err(_) => state.status = Status::Failed(Failure::Worker),
            }
        }
        true
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            {
                let mut state = self.control.lock();
                state.shutdown = true;
                self.control.invalidate(&mut state);
            }
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests;
