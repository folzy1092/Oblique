// SPDX-License-Identifier: GPL-3.0-or-later
//! A closed schema for local, user-approved aggregate measurements.
use crate::{Error, export::publish_bytes_if};
use std::path::Path;

#[derive(Clone, Copy, serde::Serialize)]
pub struct FrameReport {
    pub lab: bool,
    pub duration_secs: u32,
    pub frames: u32,
    pub sample_count: u32,
    pub ui_micros_p50: u32,
    pub ui_micros_p95: u32,
    pub ui_micros_p99: u32,
    pub ui_micros_max: u32,
    pub received_events: u32,
    pub batches_at_limit: u32,
    pub max_commands_per_frame: u32,
}
impl FrameReport {
    pub fn preview(&self) -> Result<String, Error> {
        serde_json::to_string_pretty(self).map_err(|_| Error::Io)
    }
    pub fn save_to(&self, destination: &Path) -> Result<(), Error> {
        publish_bytes_if(
            destination,
            "obliquediag",
            self.preview()?.as_bytes(),
            || true,
        )
    }
}
