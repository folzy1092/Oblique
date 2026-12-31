// SPDX-License-Identifier: GPL-3.0-or-later
//! Only an ordinary photograph brings its shape and its preview to the window.
use super::*;

fn picture(ttl_seconds: Option<i32>) -> M {
    let sizes = vec![
        t::PhotoStrippedSize {
            r#type: "i".into(),
            bytes: vec![1, 30, 40, 9],
        }
        .into(),
        t::PhotoSize {
            r#type: "x".into(),
            w: 800,
            h: 600,
            size: 90_000,
        }
        .into(),
    ];
    let M::Photo(mut media) = photo(ttl_seconds) else {
        unreachable!()
    };
    media.photo = Some(
        t::Photo {
            has_stickers: false,
            id: 1,
            access_hash: 1,
            file_reference: vec![1],
            date: 1,
            sizes,
            video_sizes: None,
            dc_id: 1,
        }
        .into(),
    );
    media.into()
}

#[test]
fn a_photograph_keeps_its_shape_with_and_without_a_caption() {
    let bare = row(with(picture(None)));
    assert!(bare.extra.kind == Kind::Photo && bare.text.is_empty());
    let shown = bare.extra.picture.clone().unwrap();
    assert_eq!(shown.size(), (800, 600));
    assert!(shown.preview().is_some());
    assert_eq!(bare.extra.heap_bytes(), shown.heap_bytes());

    let mut captioned = with(picture(None));
    captioned.message = "Закат".into();
    captioned.noforwards = true;
    let captioned = row(captioned);
    assert!(captioned.extra.picture == bare.extra.picture && captioned.extra.protected);
    assert_eq!(captioned.preview(), "Фотография, Закат");
}

#[test]
fn nothing_of_a_closed_photograph_leaves_the_worker() {
    let mut banned = with(picture(None));
    banned.restriction_reason = Some(vec![
        t::RestrictionReason {
            platform: "all".into(),
            reason: "terms".into(),
            text: String::new(),
        }
        .into(),
    ]);
    let once = with(picture(Some(10)));
    for closed in [banned.clone(), once.clone()] {
        // The same message in a copy which does not say so.
        let mut open: e::Message = with(picture(None)).into();
        content::Restriction::of(&closed).impose(&mut open);
        for m in [closed.into(), open] {
            let row = chats::project(m, None).unwrap().unwrap();
            assert!(row.extra.picture.is_none());
            assert!(row.extra.kind.withheld());
        }
    }
}
