// SPDX-License-Identifier: GPL-3.0-or-later
//! MawGram 005e8da8, extera/maw_glass.cpp AnimationTickMs. Limit requests
//! made by visible effects. Input, video, and Studio have independent clocks.
use eframe::egui::{self, Ui};
use std::{f32::consts::TAU, time::Duration};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Cadence(pub u8);

#[derive(Clone, Copy)]
struct Sample {
    pass: u64,
    fps: u8,
    angle: Option<f32>,
}

impl Cadence {
    fn delay(self, refresh: Option<f32>) -> Duration {
        let display = refresh
            .filter(|x| x.is_finite() && *x > 1.)
            .unwrap_or(60.)
            .floor()
            .clamp(30., 240.) as u8;
        let rate = self.0.clamp(30, display);
        // As in the original, avoid requesting 17 ms and missing the next
        // 60 Hz frame. The window system and GPU determine presentation.
        Duration::from_millis(1000 / u64::from(rate))
    }

    /// Sample a single phase and issue a single request per visible pass,
    /// even for a long list of rotating avatars and several hovered icons.
    /// Cached state stays local to this viewport and holds no widget data.
    pub fn request(self, ui: &Ui) -> Option<f32> {
        let ctx = ui.ctx();
        let pass = ctx.cumulative_pass_nr();
        let key = egui::Id::unique(("oblique-motion-cadence", ctx.viewport_id()));
        if let Some(frame) = ui.data(|data| data.get_temp::<Sample>(key))
            && frame.pass == pass
            && frame.fps == self.0
        {
            return frame.angle;
        }
        let sample = ui.input(|i| {
            (crate::chats::active_window(i) && i.time.is_finite()).then(|| {
                let angle = (i.time.rem_euclid(8.) / 8.) as f32 * TAU;
                (angle, self.delay(i.viewport().monitor_refresh_rate))
            })
        });
        let angle = sample.map(|(angle, delay)| {
            ctx.request_repaint_after(delay);
            angle
        });
        ui.data_mut(|data| {
            data.insert_temp(
                key,
                Sample {
                    pass,
                    fps: self.0,
                    angle,
                },
            )
        });
        angle
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn refresh_and_user_cap_follow_legacy_tick_without_zero_intervals() {
        for (fps, hz, ms) in [
            (144, Some(180.), 6),
            (180, Some(180.), 5),
            (240, Some(120.), 8),
            (240, Some(60.), 16),
            (240, Some(59.94), 16),
            (240, Some(300.), 4),
            (30, Some(144.), 33),
            (1, Some(120.), 33),
            (240, Some(25.), 33),
            (144, Some(0.), 16),
            (240, Some(f32::NAN), 16),
            (240, Some(f32::INFINITY), 16),
            (144, None, 16),
        ] {
            assert_eq!(Cadence(fps).delay(hz), Duration::from_millis(ms));
        }
    }

    #[test]
    fn one_wakeup_per_visible_pass_and_no_timer_while_hidden_or_out_of_focus() {
        let ctx = egui::Context::default();
        ctx.options_mut(|o| o.max_passes = 1.try_into().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        ctx.set_repaint_observer({
            let requests = requests.clone();
            move |info| requests.lock().unwrap().push(info.delay)
        });
        for (n, (focus, minimized, occluded, hz, expected)) in [
            (true, false, false, 180., Some(5)),
            (true, false, false, 60., Some(16)),
            (false, false, false, 180., None),
            (true, true, false, 180., None),
            (true, false, true, 180., None),
            (true, false, false, 120., Some(8)),
        ]
        .into_iter()
        .enumerate()
        {
            let mut input = egui::RawInput {
                focused: focus,
                time: Some(n as f64),
                ..Default::default()
            };
            let view = input.viewports.get_mut(&input.viewport_id).unwrap();
            view.monitor_refresh_rate = Some(hz);
            view.minimized = Some(minimized);
            view.occluded = Some(occluded);
            let frame = ctx.run_ui(input, |ui| {
                requests.lock().unwrap().clear();
                for _ in 0..100 {
                    assert_eq!(
                        Cadence(180).request(ui),
                        expected.map(|_| (n as f32 / 8.) * TAU)
                    );
                }
                let actual = requests.lock().unwrap();
                assert_eq!(
                    *actual,
                    expected
                        .into_iter()
                        .map(Duration::from_millis)
                        .collect::<Vec<_>>()
                );
            });
            frame.drop_without_applying_deltas();
        }
    }
}
