// SPDX-License-Identifier: GPL-3.0-or-later
//! CR-P2/P6: synthetic metadata and path fixtures, never user audio.
use super::*;
use crate::{decode::Decoder, tags::Tags};
use std::{fs, path::PathBuf};

fn sandbox() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let root = dir.path().canonicalize().unwrap();
    #[cfg(not(unix))]
    let root = dir.path().to_owned();
    (dir, root)
}

fn samples(path: &Path, start: u64) -> Result<usize, Failure> {
    let mut decoder = Decoder::open(path, start, 0, Arc::default())?;
    let mut count = 0;
    while let Some(block) = decoder.next()? {
        assert!(block.iter().all(|&s| s == 0.0));
        count += block.len();
    }
    Ok(count)
}

// Same fixed-size silence frame structure as independent repro 0b5e096.
fn flac(picture: usize, following: bool) -> Vec<u8> {
    fn crc(data: &[u8], width: u32, poly: u32) -> u32 {
        let mut value = 0u32;
        for &byte in data {
            value ^= u32::from(byte) << (width - 8);
            for _ in 0..8 {
                let carry = value & (1 << (width - 1)) != 0;
                value = (value << 1) & ((1u32 << width) - 1);
                if carry {
                    value ^= poly;
                }
            }
        }
        value
    }
    let frames = 20u8;
    let total = u64::from(frames) * 4096;
    let mut out = b"fLaC\0\0\0\x22".to_vec();
    out.extend([0x10, 0, 0x10, 0, 0, 0, 0, 0, 0, 0]);
    out.extend(((44_100u64 << 44) | (15u64 << 36) | total).to_be_bytes());
    out.extend([0; 16]);
    let mut body = Vec::new();
    body.extend(3u32.to_be_bytes());
    body.extend(10u32.to_be_bytes());
    body.extend(b"image/jpeg");
    body.extend([0u8; 20]);
    body.extend((picture as u32).to_be_bytes());
    body.resize(body.len() + picture, 0x55);
    out.push(if following { 6 } else { 0x86 });
    out.extend(&(body.len() as u32).to_be_bytes()[1..]);
    out.extend(body);
    if following {
        // Valid VORBIS_COMMENT after the skipped picture must survive.
        let tag = b"TITLE=After picture";
        let mut comment = vec![0, 0, 0, 0, 1, 0, 0, 0];
        comment.extend((tag.len() as u32).to_le_bytes());
        comment.extend(tag);
        out.push(0x84);
        out.extend(&(comment.len() as u32).to_be_bytes()[1..]);
        out.extend(comment);
    }
    for number in 0..frames {
        let mut frame = vec![0xff, 0xf8, 0xc0, 0x08, number];
        frame.push(crc(&frame, 8, 0x07) as u8);
        frame.extend([0, 0, 0]);
        frame.extend((crc(&frame, 16, 0x8005) as u16).to_be_bytes());
        out.extend(frame);
    }
    out
}

#[test]
fn review_large_flac_picture_is_skipped_without_losing_audio_or_following_tags() {
    let (_dir, root) = sandbox();
    let path = root.join("cover.flac");
    for size in [1000, HEADER_BYTES as usize + 1] {
        for following in [false, true] {
            fs::write(&path, flac(size, following)).unwrap();
            assert_eq!(samples(&path, 0), Ok(20 * 4096));
            assert_eq!(samples(&path, 500), Ok(20 * 4096 - 22_050));
            let decoder = Decoder::open(&path, 0, 0, Arc::default()).unwrap();
            if following {
                assert_eq!(decoder.tags.title, "After picture");
            }
            if size > HEADER_BYTES as usize {
                assert!(decoder.tags.cover.is_none());
            }
        }
    }
}

#[test]
fn review_flac_logical_seek_cancel_and_metadata_error_bounds() {
    let (_dir, root) = sandbox();
    let path = root.join("source.flac");
    let data = flac(HEADER_BYTES as usize + 1, false);
    fs::write(&path, &data).unwrap();
    let active: Arc<AtomicU64> = Arc::default();
    let mut source = Source::new(
        File::open(&path).unwrap(),
        data.len() as u64,
        0,
        0,
        active.clone(),
    )
    .unwrap();
    let logical = source.byte_len().unwrap();
    assert!(logical < 512);
    assert_eq!(source.seek(SeekFrom::Start(4)).unwrap(), 4);
    let mut metadata = [0; 4];
    source.read_exact(&mut metadata).unwrap();
    assert_eq!(metadata, [0x80, 0, 0, 34]);
    // First frame starts immediately after the retained streaminfo.
    source.seek(SeekFrom::Start(42)).unwrap();
    let mut frame = [0; 2];
    source.read_exact(&mut frame).unwrap();
    assert_eq!(frame, [0xff, 0xf8]);
    // A buffered reader may request metadata and audio in one logical read.
    source.seek(SeekFrom::Start(40)).unwrap();
    let mut crossing = [0; 4];
    source.read_exact(&mut crossing).unwrap();
    assert_eq!(crossing, [0, 0, 0xff, 0xf8]);
    assert!(source.seek(SeekFrom::End(1)).is_err());
    active.store(1, Ordering::Release);
    assert!(source.seek(SeekFrom::Start(42)).is_err());
    assert!(source.read(&mut frame).is_err());
    let mut malformed = data;
    malformed[42] = 0x84; // large, mandatory comment is not an optional picture
    fs::write(&path, &malformed).unwrap();
    assert!(matches!(
        Source::new(
            File::open(&path).unwrap(),
            malformed.len() as u64,
            0,
            0,
            Arc::default()
        ),
        Err(Failure::TooLarge)
    ));
    malformed.truncate(100);
    fs::write(&path, &malformed).unwrap();
    assert!(matches!(
        Source::new(
            File::open(&path).unwrap(),
            malformed.len() as u64,
            0,
            0,
            Arc::default()
        ),
        Err(Failure::Format)
    ));
}

#[test]
fn review_consecutive_large_flac_pictures_preserve_seek_table_offsets() {
    let (_dir, root) = sandbox();
    let path = root.join("multiple.flac");
    let mut data = flac(HEADER_BYTES as usize + 1, true);
    let picture_end = 46 + u32::from_be_bytes([0, data[43], data[44], data[45]]) as usize;
    let picture = data[42..picture_end].to_vec();
    data.splice(picture_end..picture_end, picture);
    // Two seek points within the original *audio*, independent of metadata lengths.
    let mut seektable = vec![3, 0, 0, 36];
    for number in [0u64, 10] {
        seektable.extend((number * 4096).to_be_bytes());
        seektable.extend((number * 11).to_be_bytes());
        seektable.extend(4096u16.to_be_bytes());
    }
    data.splice(42..42, seektable);
    fs::write(&path, data).unwrap();
    assert_eq!(samples(&path, 0), Ok(81920));
    assert_eq!(samples(&path, 930), Ok(81920 - 41013));
    let decoder = Decoder::open(&path, 0, 0, Arc::default()).unwrap();
    assert_eq!(decoder.tags.title, "After picture");
    assert!(decoder.tags.cover.is_none());
}

fn id3_frame(id: &[u8; 4], bytes: &[u8]) -> Vec<u8> {
    let mut frame = id.to_vec();
    frame.extend((bytes.len() as u32).to_be_bytes());
    frame.extend([0, 0]);
    frame.extend(bytes);
    frame
}

#[test]
fn review_large_mp3_tag_skips_cover_and_retains_small_display_frames() {
    let (_dir, root) = sandbox();
    let path = root.join("cover.mp3");
    let mut audio = vec![0; 144_000 * 128 / 44_100];
    audio[..4].copy_from_slice(&[0xff, 0xfb, 9 << 4, 0xc0]);
    let audio = audio.repeat(20);
    fs::write(&path, &audio).unwrap();
    let expected = samples(&path, 0).unwrap();
    let mut tag = id3_frame(b"TIT2", b"\x03Before");
    let mut art = b"\x03image/jpeg\0\x03\0".to_vec();
    art.resize(HEADER_BYTES as usize + 1, 0x55);
    tag.extend(id3_frame(b"APIC", &art));
    tag.extend(id3_frame(b"TPE1", b"\x03After"));
    let len = tag.len() as u32;
    let mut data = b"ID3\x03\0\0".to_vec();
    data.extend([21, 14, 7, 0].map(|shift| ((len >> shift) & 127) as u8));
    data.extend(tag);
    let start = data.len();
    data.extend(&audio);
    fs::write(&path, &data).unwrap();
    let mut file = File::open(&path).unwrap();
    let mut header = [0; 12];
    file.read_exact(&mut header).unwrap();
    let mut tags = Tags::default();
    assert_eq!(
        tags.read_mp3(&mut file, &header, data.len() as u64),
        Ok(start as u64)
    );
    assert_eq!((&*tags.title, &*tags.artist), ("Before", "After"));
    assert!(tags.cover.is_none());
    assert_eq!(samples(&path, 0), Ok(expected));
    assert_eq!(
        tags.read_mp3(&mut file, &header, start as u64),
        Err(Failure::Format)
    );
}

#[cfg(unix)]
#[test]
fn review_safe_unix_paths_and_redacted_labels() {
    let (_dir, root) = sandbox();
    let folder = root.join("R.E.M.");
    fs::create_dir(&folder).unwrap();
    for name in ["Song.mp3", "می\u{200c}خواهم.mp3", "👩\u{200d}🎤.mp3"] {
        let path = folder.join(name);
        fs::write(&path, [0; 12]).unwrap();
        assert!(open(&path).is_ok());
        let mut queue = crate::queue::Queue::default();
        queue.add(vec![path]).unwrap();
        let item = queue.selected().unwrap();
        assert_eq!(item.name, label(name));
        assert!(!item.name.contains(['\u{200c}', '\u{200d}']));
        assert!(!item.name.contains("R.E.M."));
    }
    for name in [
        "TData/Song.mp3",
        "TData./Song.mp3",
        "t\u{200d}data /Song.mp3",
        "CON.wav",
        "LPT¹.wav",
        "x:y.mp3",
        "demo\u{202e}.mp3",
        "../escape.mp3",
    ] {
        assert_eq!(validate(&root.join(name), AUDIO), Err(Failure::Path));
    }
}

#[cfg(windows)]
#[test]
fn review_windows_unsafe_and_reserved_names_remain_rejected() {
    let (_dir, root) = sandbox();
    for name in [
        "R.E.M./Song.mp3",
        "CON.wav",
        "LPT¹.wav",
        "x:y.mp3",
        "TData/Song.mp3",
        "demo\u{202e}.mp3",
    ] {
        assert_eq!(validate(&root.join(name), AUDIO), Err(Failure::Path));
    }
}
