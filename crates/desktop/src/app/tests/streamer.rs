use super::*;
use crate::streamer::Streamer;
use egui::ViewportCommand;

#[test]
fn the_contact_page_hides_names_and_letters() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&temp).unwrap().join("contacts"), true);
    lab.ctx.enable_accesskit();
    lab.app.model.notice = None;
    lab.app.go(Page::Contacts);
    let default = u32::from(Streamer::default());
    // The mode alone covers the chat list, "everywhere" this page as well.
    for (bits, hidden) in [(0, false), (1, false), (1 | 1 << 2, true)] {
        lab.app.settings.theme.streamer = (default | bits).into();
        for _ in 0..3 {
            lab.draw(vec![]);
        }
        let out = lab.draw(vec![]);
        let mut texts: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        let tree = out.platform_output.accesskit_update.unwrap();
        for (_, node) in &tree.nodes {
            texts.extend(node.label().map(str::to_owned));
        }
        // Елена and the letter on its avatar.
        for part in ["Елена", "Е"] {
            assert_eq!(texts.iter().any(|t| t == part), !hidden, "{bits}: {part}");
        }
    }
}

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
