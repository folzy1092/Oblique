// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic Layer III frames with zero spectral coefficients. No external
//! audio, encoder installation, recordings or device are required.
use super::*;

fn silence(bitrate_index: u8, kbps: usize) -> Vec<u8> {
    let mut frame = vec![0u8; 144_000 * kbps / 44_100];
    frame[..4].copy_from_slice(&[0xff, 0xfb, bitrate_index << 4, 0xc0]);
    frame
}

fn fixture(bytes: &[u8]) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("synthetic.mp3");
    std::fs::write(&path, bytes).unwrap();
    (dir, path)
}

fn decoded(path: &Path, seek: u64) -> Result<u64, Failure> {
    let mut d = Decoder::open(path, seek, 0, Arc::default())?;
    let mut n = 0;
    while let Some(block) = d.next()? {
        assert!(block.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
        n += block.len() as u64;
        assert!(block.len() <= 2 * PACKET_FRAMES);
    }
    assert!(d.next()?.is_none());
    Ok(n)
}

fn info(count: u32, trim: Option<(u32, u32)>) -> Vec<u8> {
    let mut frame = silence(9, 128);
    frame[21..25].copy_from_slice(b"Info");
    frame[25..29].copy_from_slice(&1u32.to_be_bytes());
    frame[29..33].copy_from_slice(&count.to_be_bytes());
    if let Some((delay, padding)) = trim {
        frame[33..42].copy_from_slice(b"LAME3.100");
        frame[54..57].copy_from_slice(&((delay << 12) | padding).to_be_bytes()[1..]);
    }
    frame
}

#[test]
fn review_vbr_without_info_reaches_real_end_and_seeks_past_estimate() {
    let mut data = silence(14, 320).repeat(20);
    data.extend(silence(1, 32).repeat(1000));
    let (_dir, path) = fixture(&data);
    let d = Decoder::open(&path, 0, 0, Arc::default()).unwrap();
    let estimate = d.duration_ms.unwrap();
    let total = 1020 * 1152;
    assert!(estimate * 44_100 / 1000 < total);
    assert_eq!(decoded(&path, 0), Ok(total));
    drop(d);
    let seek = estimate + 1000;
    assert_eq!(decoded(&path, seek), Ok(total - seek * 44_100 / 1000));
}

#[test]
fn review_joined_mp3_stale_count_does_not_trim_audio() {
    let mut data = info(50, None);
    data.extend(silence(9, 128).repeat(200));
    data.extend(info(40, None));
    data.extend(silence(9, 128).repeat(300));
    let (_dir, path) = fixture(&data);
    assert_eq!(decoded(&path, 0), Ok(500 * 1152));
    assert_eq!(decoded(&path, 10_000), Ok(500 * 1152 - 441_000));
}

#[test]
fn review_lame_exact_trim_and_stale_padding() {
    let delay = 576;
    let pad = 3000;
    // Symphonia includes 529 decoder-delay samples in start trim and
    // subtracts those from end padding. Here end padding spans 3 packets.
    let mut data = info(20, Some((delay, pad)));
    data.extend(silence(9, 128).repeat(20));
    let (_dir, path) = fixture(&data);
    let d = Decoder::open(&path, 0, 0, Arc::default()).unwrap();
    let total = 20 * 1152 - u64::from(delay + pad);
    assert_eq!(d.duration_ms, Some((total * 1000).div_ceil(44_100)));
    assert_eq!(decoded(&path, 0), Ok(total));
    assert_eq!(decoded(&path, 300), Ok(total - 13_230));
    assert_eq!(
        decoded(&path, (total * 1000).div_ceil(44_100)),
        Err(Failure::Seek)
    );
    // Stale count cannot be the end trim boundary.
    data.extend(silence(9, 128).repeat(40));
    std::fs::write(&path, data).unwrap();
    assert_eq!(decoded(&path, 0), Ok(60 * 1152 - u64::from(delay + 529)));
}

#[test]
fn review_one_damaged_frame_preserves_clock_but_bad_runs_fail() {
    let frame = silence(9, 128);
    let mut data = frame.repeat(400);
    let damage = |bytes: &mut [u8], i: usize| {
        let at = i * frame.len();
        bytes[at + 4..at + 21].fill(0xff);
    };
    damage(&mut data, 200);
    let (_dir, path) = fixture(&data);
    assert_eq!(decoded(&path, 0), Ok(400 * 1152));
    for i in 201..=200 + MP3_CONSECUTIVE_ERRORS as usize {
        damage(&mut data, i);
    }
    std::fs::write(&path, &data).unwrap();
    assert_eq!(decoded(&path, 0), Err(Failure::Format));
    let mut all_bad = frame.repeat(400);
    for i in 0..400 {
        damage(&mut all_bad, i);
    }
    std::fs::write(&path, all_bad).unwrap();
    assert_eq!(decoded(&path, 0), Err(Failure::Format));
    // Sporadic errors cannot consume unlimited recovery budget either.
    let mut scattered = frame.repeat(400);
    for i in 1..=MP3_TOTAL_ERRORS as usize + 1 {
        damage(&mut scattered, i * 4);
    }
    std::fs::write(&path, scattered).unwrap();
    assert_eq!(decoded(&path, 0), Err(Failure::Format));
}

#[test]
fn review_cancelled_cached_packet_and_signal_change_fail() {
    let frame = silence(9, 128);
    let mut data = frame.repeat(400);
    let (_dir, path) = fixture(&data);
    let ticket = Arc::new(AtomicU64::new(1));
    let mut d = Decoder::open(&path, 10, 1, ticket.clone()).unwrap();
    ticket.store(2, Ordering::Release);
    assert_eq!(d.next(), Err(Failure::Cancelled));
    drop(d);
    // Header's stereo mode differs from the original mono specification.
    data[200 * frame.len() + 3] = 0;
    std::fs::write(&path, data).unwrap();
    assert_eq!(decoded(&path, 0), Err(Failure::Format));
}
