// SPDX-License-Identifier: GPL-3.0-or-later
//! Explicit, local observations. The default state has no timer, samples or export.
use crate::chats::question::meant;
use eframe::egui::Ui;
use oblique_migration::FrameReport;
use std::{collections::VecDeque, time::Instant};

const CAPACITY: usize = 1024;

#[derive(Default)]
pub struct Diagnostics {
    recording: Option<Box<Recording>>,
    preview: Option<FrameReport>,
    saved: bool,
}
struct Recording {
    enabled_at: Instant,
    start: Option<Instant>,
    frames: VecDeque<u32>,
    count: u32,
    updates: u32,
    full_batches: u32,
    max_commands: u32,
}
impl Recording {
    fn new(now: Instant) -> Self {
        Self {
            enabled_at: now,
            start: None,
            frames: VecDeque::with_capacity(CAPACITY),
            count: 0,
            updates: 0,
            full_batches: 0,
            max_commands: 0,
        }
    }
    fn sample(&mut self, micros: u32) {
        if self.frames.len() == CAPACITY {
            self.frames.pop_front();
        }
        self.frames.push_back(micros);
        self.count = self.count.saturating_add(1);
    }
    fn freeze(self, lab: bool) -> FrameReport {
        let mut samples: Vec<_> = self.frames.into();
        samples.sort_unstable();
        let quantile = |p: usize| {
            let rank = (samples.len() * p).div_ceil(100);
            samples
                .get(rank.saturating_sub(1))
                .copied()
                .unwrap_or_default()
        };
        FrameReport {
            lab,
            duration_secs: self.enabled_at.elapsed().as_secs().min(u64::from(u32::MAX)) as u32,
            frames: self.count,
            sample_count: samples.len() as u32,
            ui_micros_p50: quantile(50),
            ui_micros_p95: quantile(95),
            ui_micros_p99: quantile(99),
            ui_micros_max: quantile(100),
            received_events: self.updates,
            batches_at_limit: self.full_batches,
            max_commands_per_frame: self.max_commands,
        }
    }
}

impl Diagnostics {
    pub fn begin_frame(&mut self) {
        if let Some(rec) = &mut self.recording {
            rec.start = Some(Instant::now());
        }
    }
    pub fn end_frame(&mut self) {
        if let Some(rec) = &mut self.recording
            && let Some(start) = rec.start.take()
        {
            rec.sample(start.elapsed().as_micros().min(u128::from(u32::MAX)) as u32);
        }
    }
    pub fn received(&mut self, last_allowed: bool) {
        if let Some(rec) = &mut self.recording {
            rec.updates = rec.updates.saturating_add(1);
            rec.full_batches = rec.full_batches.saturating_add(u32::from(last_allowed));
        }
    }
    pub fn commands(&mut self, count: usize) {
        if let Some(rec) = &mut self.recording {
            rec.max_commands = rec.max_commands.max(count.min(u32::MAX as usize) as u32);
        }
    }
    pub fn saved(&mut self) {
        self.saved = true;
    }
    pub fn ui(&mut self, ui: &mut Ui, lab: bool) -> Option<FrameReport> {
        ui.label("Замеры на этом устройстве отключаются при блокировке и смене аккаунта. Содержимое экрана, переписка, имена, идентификаторы и адреса в отчёт не входят.");
        ui.label("Время подготовки интерфейса в мкс до передачи графике. Последние 1 024 кадра. Время показа на экране и работа GPU измеряются отдельно.");
        if self.recording.is_some() {
            ui.label("Идёт измерение. Откройте чаты, затем вернитесь сюда.");
            if meant(&ui.button("Завершить и посмотреть"))
                && let Some(rec) = self.recording.take()
            {
                self.preview = Some(rec.freeze(lab));
            }
        } else if meant(&ui.button("Начать измерение")) {
            self.recording = Some(Box::new(Recording::new(Instant::now())));
            self.preview = None;
            self.saved = false;
        }
        if let Some(report) = self.preview {
            if let Ok(text) = report.preview() {
                ui.monospace(text);
                if !lab && ui.button("Сохранить показанный отчёт…").clicked()
                {
                    return Some(report);
                }
            }
            if self.saved {
                ui.label("Отчёт сохранён локально.");
            }
        }
        if (self.recording.is_some() || self.preview.is_some())
            && meant(&ui.button("Сбросить замеры"))
        {
            *self = Self::default();
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opt_in_only_bounded_history_has_known_ranks_and_explicit_reset() {
        let mut state = Diagnostics::default();
        state.begin_frame();
        state.received(true);
        state.commands(37);
        state.end_frame();
        assert!(state.recording.is_none() && state.preview.is_none());
        state.recording = Some(Box::new(Recording::new(Instant::now())));
        state.received(true);
        state.received(false);
        state.commands(4);
        state.commands(2);
        for n in 1..=2048 {
            state.recording.as_mut().unwrap().sample(n);
        }
        let report = state.recording.take().unwrap().freeze(true);
        assert_eq!((report.frames, report.sample_count), (2048, 1024));
        assert_eq!(
            (
                report.ui_micros_p50,
                report.ui_micros_p95,
                report.ui_micros_p99,
                report.ui_micros_max
            ),
            (1536, 1997, 2038, 2048)
        );
        assert_eq!(
            (
                report.received_events,
                report.batches_at_limit,
                report.max_commands_per_frame
            ),
            (2, 1, 4)
        );
        let preview = report.preview().unwrap();
        let json: serde_json::Value = serde_json::from_str(&preview).unwrap();
        assert!(
            json.as_object()
                .unwrap()
                .values()
                .all(|v| v.is_boolean() || v.is_u64())
        );
        assert!(preview.len() < 512);
    }
}
