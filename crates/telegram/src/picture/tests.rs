// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

/// 40x30, the left half red and the right half blue.
const STRIPPED: [u8; 58] = [
    0x01, 0x1e, 0x28, 0x8e, 0x8a, 0x28, 0xac, 0x0f, 0x40, 0x6b, 0x76, 0xa6, 0xd3, 0x9b, 0xb5, 0x36,
    0xbb, 0xe8, 0xfc, 0x08, 0xf3, 0xab, 0xff, 0x00, 0x11, 0x85, 0x14, 0x51, 0x5b, 0x18, 0x92, 0x51,
    0x45, 0x15, 0xe5, 0x1e, 0xb8, 0xd6, 0xed, 0x4d, 0xa7, 0x37, 0x6a, 0x6d, 0x77, 0xd1, 0xf8, 0x11,
    0xe7, 0x57, 0xfe, 0x23, 0x0a, 0x28, 0xa2, 0xb6, 0x31, 0x3f,
];

fn size(letter: &str, w: i32, h: i32) -> e::PhotoSize {
    t::PhotoSize {
        r#type: letter.into(),
        w,
        h,
        size: 1000,
    }
    .into()
}

fn progressive(letter: &str, w: i32, h: i32) -> e::PhotoSize {
    t::PhotoSizeProgressive {
        r#type: letter.into(),
        w,
        h,
        sizes: vec![100, 1000],
    }
    .into()
}

fn stripped(bytes: &[u8]) -> e::PhotoSize {
    t::PhotoStrippedSize {
        r#type: "i".into(),
        bytes: bytes.into(),
    }
    .into()
}

fn media(sizes: Vec<e::PhotoSize>) -> t::MessageMediaPhoto {
    t::MessageMediaPhoto {
        spoiler: false,
        live_photo: false,
        photo: Some(
            t::Photo {
                has_stickers: false,
                id: 1,
                access_hash: 2,
                file_reference: vec![3],
                date: 4,
                sizes,
                video_sizes: None,
                dc_id: 2,
            }
            .into(),
        ),
        ttl_seconds: None,
        video: None,
    }
}

fn shape_of(sizes: Vec<e::PhotoSize>) -> Option<(u16, u16)> {
    of(&media(sizes), false).map(|p| p.size())
}

#[test]
fn the_shape_is_that_of_the_size_which_mawgram_would_load() {
    let sizes = || vec![size("s", 90, 60), size("m", 320, 213), size("x", 800, 533)];
    assert_eq!(shape_of(sizes()), Some((800, 533)));
    // A cut size does not know the shape, but a photograph can lack all others.
    assert_eq!(shape_of(vec![size("a", 160, 160)]), Some((160, 160)));
    let mut with_y = sizes();
    with_y.extend([size("w", 2560, 1707), size("y", 1280, 853)]);
    assert_eq!(shape_of(with_y.clone()), Some((1280, 853)));
    with_y.extend([progressive("x", 700, 466), progressive("y", 1200, 800)]);
    assert_eq!(shape_of(with_y), Some((1200, 800)));
}

#[test]
fn a_size_which_cannot_be_painted_is_passed_over() {
    let broken = [
        (0, 100),
        (100, 0),
        (-1, 5),
        (70_000, 5),
        (i32::MAX, i32::MAX),
    ];
    for (w, h) in broken {
        assert_eq!(shape_of(vec![size("y", w, h)]), None);
        assert_eq!(shape_of(vec![progressive("y", w, h)]), None);
        let rest = vec![size("y", w, h), progressive("y", w, h), size("m", 320, 200)];
        assert_eq!(shape_of(rest), Some((320, 200)));
    }
    for unknown in ["", "ж", "z"] {
        assert_eq!(shape_of(vec![size(unknown, 10, 10)]), None);
    }
    assert_eq!(shape_of(vec![stripped(&STRIPPED)]), None);
    assert_eq!(shape_of(vec![]), None);
    let mut gone = media(vec![size("y", 10, 10)]);
    gone.photo = Some(t::PhotoEmpty { id: 1 }.into());
    assert!(of(&gone, false).is_none());
    gone.photo = None;
    assert!(of(&gone, false).is_none());
}

#[test]
fn the_preview_becomes_a_whole_file_with_its_size() {
    let photo = of(
        &media(vec![stripped(&STRIPPED), size("x", 800, 600)]),
        false,
    )
    .unwrap();
    let file = photo.preview().unwrap();
    assert!(file.starts_with(&[0xff, 0xd8, 0xff]) && file.ends_with(&[0x31, 0x3f, 0xff, 0xd9]));
    // Height and width stand in the frame header.
    let frame = file.windows(2).position(|w| w == [0xff, 0xc0]).unwrap();
    assert_eq!(file[frame + 5..frame + 9], [0, 30, 0, 40]);
    // The reference has one byte.
    let file = size_of::<PictureFile>();
    assert_eq!(photo.heap_bytes(), size_of::<Picture>() + 58 + file + 1);
    assert!(!photo.spoiler);
}

#[test]
fn a_strange_preview_is_left_out_without_losing_the_shape() {
    let mut other_version = STRIPPED;
    other_version[0] = 2;
    let long = [&[1, 30, 40][..], &[0; PREVIEW]].concat();
    for bytes in [&[][..], &[1], &[1, 30, 40], &other_version, &long] {
        let photo = of(&media(vec![size("x", 800, 600), stripped(bytes)]), false).unwrap();
        assert_eq!(photo.size(), (800, 600));
        assert!(photo.preview().is_none(), "{}", bytes.len());
        let file = size_of::<PictureFile>();
        assert_eq!(photo.heap_bytes(), size_of::<Picture>() + file + 1);
    }
}

fn letters(sizes: Vec<e::PhotoSize>) -> String {
    let photo = of(&media(sizes), false).unwrap();
    let files = photo.source.as_ref().map(|s| &*s.files).unwrap_or_default();
    files.iter().map(|f| char::from(f.letter)).collect()
}

fn with_bytes(letter: &str, w: i32, h: i32, size: i32) -> e::PhotoSize {
    let r#type = letter.into();
    t::PhotoSize { r#type, w, h, size }.into()
}

#[test]
fn only_usable_files_of_the_whole_photograph_are_offered() {
    let all = vec![
        stripped(&STRIPPED),
        size("w", 2560, 1920),
        progressive("y", 1280, 960),
        size("m", 320, 240),
        size("x", 800, 600),
        // Cut to a square, and the same as `m`, but larger.
        size("c", 640, 640),
        with_bytes("s", 100, 75, 900),
    ];
    assert_eq!(letters(all), "smxy");
    // The length of a progressive file is its largest number.
    let photo = of(&media(vec![progressive("y", 1280, 960)]), false).unwrap();
    assert_eq!(photo.file((9, 9)).unwrap().size(), 1000);
    let whole = size("y", 1280, 960);
    for bad in [
        with_bytes("x", 800, 600, 0),
        with_bytes("x", 800, 600, -5),
        with_bytes("x", 800, 600, 512 * 1024 + 1),
        size("xx", 800, 600),
        size("", 800, 600),
        size("ы", 800, 600),
        size("x", 0, 600),
        size("x", 800, 660),
        size("x", 1281, 961),
        progressive("x", 1281, 961),
    ] {
        let sizes = vec![with_bytes("y", 1280, 960, 512 * 1024), bad];
        assert!(!letters(sizes).contains('x'));
    }
    // Rounding of a small file is no other proportion.
    let narrow = vec![size("y", 1280, 57), size("s", 90, 4), size("m", 320, 14)];
    assert_eq!(letters(narrow), "smy");
    let mut many = vec![whole.clone(); 20];
    assert_eq!(letters(many.clone()).len(), 20);
    many.push(whole);
    assert_eq!(letters(many), "");
}

#[test]
fn a_photograph_without_an_address_only_keeps_its_preview() {
    let change = |change: fn(&mut t::Photo)| {
        let mut media = media(vec![stripped(&STRIPPED), size("x", 800, 600)]);
        let Some(e::Photo::Photo(photo)) = &mut media.photo else {
            unreachable!()
        };
        change(photo);
        let photo = of(&media, false).unwrap();
        assert!(photo.preview().is_some() && photo.size() == (800, 600));
        photo.file((400, 300)).is_some()
    };
    assert!(change(|_| ()));
    assert!(!change(|photo| photo.id = 0));
    assert!(!change(|photo| photo.dc_id = 0));
    assert!(!change(|photo| photo.file_reference.clear()));
    assert!(change(|photo| photo.file_reference = vec![0; 1024]));
    assert!(!change(|photo| photo.file_reference = vec![0; 1025]));
}

#[test]
fn the_smallest_file_which_looks_sharp_is_chosen() {
    let sizes = vec![
        size("y", 1280, 960),
        size("m", 320, 240),
        size("x", 800, 600),
    ];
    let photo = of(&media(sizes), false).unwrap();
    for (pixels, letter) in [
        ((1, 1), b'm'),
        ((400, 300), b'm'),
        ((401, 300), b'x'),
        ((400, 301), b'x'),
        ((1000, 750), b'x'),
        ((1001, 750), b'y'),
        ((9000, 9000), b'y'),
    ] {
        assert_eq!(photo.file(pixels).unwrap().letter, letter, "{pixels:?}");
    }
}

#[test]
fn another_page_with_a_new_reference_shows_the_same_picture() {
    let page = |id, reference| {
        let mut media = media(vec![stripped(&STRIPPED), size("x", 800, 600)]);
        let Some(e::Photo::Photo(photo)) = &mut media.photo else {
            unreachable!()
        };
        (photo.id, photo.file_reference) = (id, vec![reference]);
        of(&media, false).unwrap()
    };
    assert!(page(1, 1) == page(1, 2));
    // Two photographs can look the same without their files.
    assert!(page(1, 1) != page(2, 1));
}
