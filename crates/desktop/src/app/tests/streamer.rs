use super::*;
use crate::streamer::Streamer;
use egui::ViewportCommand;

/// Mode on, window left out of recordings while it is on.
const PROTECTED: u32 = 1 | 1 << 15;

#[test]
fn a_restart_protects_the_window_in_its_first_frame() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&temp).unwrap().join("streamer"), true);
    let sent = |out: egui::FullOutput| -> Vec<bool> {
        out.viewport_output
            .values()
            .flat_map(|v| &v.commands)
            .filter_map(|command| match command {
                ViewportCommand::ContentProtected(on) => Some(*on),
                _ => None,
            })
            .collect()
    };
    let default = u32::from(Streamer::default());
    lab.app.settings.theme.streamer = (default | PROTECTED).into();
    assert_eq!(sent(lab.draw(vec![])), [true]);
    assert!(sent(lab.draw(vec![])).is_empty());
    lab.app.settings.theme.streamer.turn_off();
    assert_eq!(sent(lab.draw(vec![])), [false]);
}
