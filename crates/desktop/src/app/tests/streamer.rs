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
    // The letter stands there only without a photograph.
    lab.app.model.faces.clear();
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

/// What the frame asks of the system, and whether it shows nothing at all.
fn capture(lab: &Lab, out: &egui::FullOutput) -> (Vec<bool>, bool) {
    let commands = out.viewport_output.values().flat_map(|v| &v.commands);
    let asked = commands.filter_map(|command| match command {
        ViewportCommand::ContentProtected(on) => Some(*on),
        _ => None,
    });
    let screen = Rect::from_min_size(Pos2::ZERO, lab.viewport);
    // The last shape is the topmost one.
    let covered = matches!(
        out.shapes.last().map(|s| (&s.shape, s.clip_rect)),
        Some((Shape::Rect(r), clip))
            if r.rect.contains_rect(screen) && clip.contains_rect(screen) && r.fill.is_opaque()
    );
    (asked.collect(), covered)
}

/// eframe hands the request to the system after it has shown the frame.
#[test]
fn the_window_shows_nothing_until_the_system_knows_that_it_is_protected() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&temp).unwrap().join("streamer"), true);
    let default = u32::from(Streamer::default());
    lab.app.settings.theme.streamer = (default | PROTECTED).into();
    let frame = |lab: &mut Lab| {
        let out = lab.draw(vec![]);
        capture(lab, &out)
    };
    // A restart with these settings.
    assert_eq!(frame(&mut lab), (vec![true], true));
    assert_eq!(frame(&mut lab), (vec![], false));
    lab.app.settings.theme.streamer.turn_off();
    assert_eq!(frame(&mut lab), (vec![false], false));
    lab.app.settings.theme.streamer = (default | PROTECTED).into();
    assert_eq!(frame(&mut lab), (vec![true], true));
    assert_eq!(frame(&mut lab), (vec![], false));
}

#[test]
fn an_unlocked_profile_is_protected_before_its_first_visible_frame() {
    let temp = tempfile::tempdir().unwrap();
    let root = crate::lab_dir(&temp).unwrap().join("streamer");
    let mut lab = Lab::new(root.join("stand"), true);
    let mut saved = Settings::default();
    saved.theme.streamer = (u32::from(Streamer::default()) | PROTECTED).into();
    let pass = Zeroizing::new("synthetic streamer pass".to_owned());
    let profile = root.join("profile");
    let (local, saved) = Local::unlock(&profile, pass, true, saved, lab.ctx.clone()).unwrap();
    lab.app.settings = Settings::default();
    let out = lab.draw(vec![]);
    assert_eq!(capture(&lab, &out), (vec![], false));

    let (tx, rx) = std::sync::mpsc::channel();
    let report = Box::new(Ok((None, None)));
    assert!(
        tx.send(Ok(Completion::Unlocked(local, saved, report)))
            .is_ok()
    );
    lab.app.job = Some(rx);
    let out = lab.draw(vec![]);
    assert!(lab.app.local.is_some() && lab.app.settings.theme.streamer.captured());
    assert_eq!(capture(&lab, &out), (vec![true], true));
    let out = lab.draw(vec![]);
    assert_eq!(capture(&lab, &out), (vec![], false));
    lab.app.local.take().unwrap().finish();
}
