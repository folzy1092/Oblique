use super::*;
use tg::dialog_mute::{DialogMute, MuteSetting};

#[test]
fn the_first_frame_with_chats_asks_what_they_inherit() {
    let temp = tempfile::tempdir().unwrap();
    let mut lab = Lab::new(crate::lab_dir(&temp).unwrap().join("mute"), true);
    let m = &mut lab.app.model;
    let peer = tg::PeerId(4);
    let set = |mute| tg::Event::DialogMute { peer, mute };
    let muted = |lab: &Lab| lab.app.model.dialog_muted_until(peer, 50).is_some();
    m.ingest(m.scope, set(DialogMute::Inherit));
    // The stand answers that groups and channels are muted, people are not.
    m.dialogs[m.indices[&peer]].group = Some(
        tg::GroupInfo::Active(tg::GroupDetails {
            kind: tg::GroupKind::Supergroup,
            members: None,
            role: None,
            protected: false,
            admin: Box::new([]),
            personal: None,
            defaults: None,
            community: false,
        })
        .into(),
    );
    assert!(!muted(&lab));
    lab.draw(vec![]);
    assert!(muted(&lab));
    let m = &mut lab.app.model;
    m.ingest(m.scope, set(DialogMute::Explicit(MuteSetting::Audible)));
    assert!(!muted(&lab));
}
