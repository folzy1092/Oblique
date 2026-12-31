// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;
use tg::folder_projection::{DialogMetadata, Kind};

/// Nothing else would draw a frame in which the date can be asked for.
#[test]
fn an_idle_window_wakes_up_for_the_date_of_a_deleted_message() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&temp).unwrap().join("order"), true);
    let idle = |lab: &mut Lab| {
        let mut delay = Duration::ZERO;
        // A photograph which has just been decoded wakes the window up as well.
        for frame in 0..200 {
            if frame >= 20 && delay > Duration::ZERO {
                break;
            }
            let out = lab.draw(vec![]);
            delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        }
        delay
    };
    let news = |lab: &mut Lab, activity| {
        let fact = DialogMetadata {
            peer: tg::PeerId(4),
            kind: Kind::Contact,
            has_unread_mention: Some(false),
            activity,
        };
        let m = &mut lab.app.model;
        m.ingest(m.scope, tg::Event::FolderMetadata(vec![fact]));
    };
    // The stand answers the first request for the folders.
    idle(&mut lab);
    news(&mut lab, Some((900, 100)));
    let delay = idle(&mut lab);
    assert!(delay > Duration::from_secs(10), "{delay:?}");
    news(&mut lab, None);
    let delay = idle(&mut lab);
    assert!(delay > Duration::from_secs(1) && delay <= Duration::from_secs(5));
}
