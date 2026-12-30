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
    #[cfg(unix)]
    let root = dir.path().canonicalize().unwrap();
    #[cfg(not(unix))]
    let root = dir.path().to_owned();
    let path = root.join("synthetic.mp3");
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
    // At baseline these bitrates yield a 18.7 s estimate for a 30 s stream.
    let mut data = silence(9, 128).repeat(17);
    data.extend(silence(5, 64).repeat(69));
    data.extend(silence(6, 80).repeat(1062));
    let (_dir, path) = fixture(&data);
    let total = 1148 * 1152;
    let duration = (total * 1000_u64).div_ceil(44_100);
    let seek = 25_000;
    let d = Decoder::open(&path, seek, 0, Arc::default()).unwrap();
    assert_eq!(d.duration_ms, Some(duration));
    drop(d);
    assert_eq!(decoded(&path, 0), Ok(total));
    assert_eq!(decoded(&path, seek), Ok(total - seek * 44_100 / 1000));
}

#[test]
fn review_overestimated_vbr_and_headerless_cbr_stop_at_physical_end() {
    // The leading low-bitrate frames previously made the UI report 13 s.
    let mut vbr = silence(5, 64).repeat(155);
    vbr.extend(silence(7, 96).repeat(228));
    for (data, frame_count) in [(vbr, 383_u64), (silence(9, 128).repeat(98), 98)] {
        let (_dir, path) = fixture(&data);
        let frames = frame_count * 1152;
        let duration = (frames * 1000).div_ceil(44_100);
        let d = Decoder::open(&path, 0, 0, Arc::default()).unwrap();
        assert_eq!(d.duration_ms, Some(duration));
        assert_eq!(decoded(&path, 0), Ok(frames));
        assert_eq!(decoded(&path, duration), Err(Failure::Seek));
        assert_eq!(decoded(&path, 13_000), Err(Failure::Seek));
    }
}

#[test]
fn review_joined_mp3_stale_count_does_not_trim_audio() {
    let mut data = info(50, None);
    data.extend(silence(9, 128).repeat(200));
    data.extend(info(40, None));
    data.extend(silence(9, 128).repeat(300));
    let (_dir, path) = fixture(&data);
    let d = Decoder::open(&path, 0, 0, Arc::default()).unwrap();
    assert_eq!(
        d.duration_ms,
        Some((500 * 1152_u64 * 1000).div_ceil(44_100))
    );
    assert_eq!(decoded(&path, 0), Ok(500 * 1152));
    assert_eq!(decoded(&path, 10_000), Ok(500 * 1152 - 441_000));
}

#[test]
fn review_lame_exact_trim_and_stale_padding() {
    let delay = 576;
    let pad = 3000;
    // Symphonia includes 529 decoder-delay samples in start trim and
    // subtracts those from end padding. Here end padding spans 3 packets.
    let total = 20 * 1152 - u64::from(delay + pad);
    let duration = (total * 1000).div_ceil(44_100);
    for tag in [b"Info", b"Xing"] {
        let mut data = info(20, Some((delay, pad)));
        data[21..25].copy_from_slice(tag);
        data.extend(silence(9, 128).repeat(20));
        let (_dir, path) = fixture(&data);
        let d = Decoder::open(&path, 0, 0, Arc::default()).unwrap();
        assert_eq!(d.duration_ms, Some(duration));
        assert_eq!(decoded(&path, 0), Ok(total));
        assert_eq!(decoded(&path, 300), Ok(total - 13_230));
        assert_eq!(decoded(&path, duration), Err(Failure::Seek));
        drop(d);
        // Reopening a longer file recalculates the duration and only drops
        // the start delay when the old count no longer matches.
        data.extend(silence(9, 128).repeat(40));
        std::fs::write(&path, &data).unwrap();
        let frames = 60 * 1152 - u64::from(delay + 529);
        let d = Decoder::open(&path, 0, 0, Arc::default()).unwrap();
        assert_eq!(d.duration_ms, Some((frames * 1000).div_ceil(44_100)));
        assert_eq!(decoded(&path, 0), Ok(frames));
    }
}

#[test]
fn review_stale_xing_over_limit_does_not_reject_a_short_mp3() {
    let mut data = info(u32::MAX, None);
    data[21..25].copy_from_slice(b"Xing");
    data.extend(silence(9, 128).repeat(98));
    let (_dir, path) = fixture(&data);
    let d = Decoder::open(&path, 0, 0, Arc::default()).unwrap();
    assert_eq!(d.duration_ms, Some(2560));
    assert_eq!(decoded(&path, 0), Ok(98 * 1152));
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
    let d = Decoder::open(&path, 0, 0, Arc::default()).unwrap();
    assert_eq!(
        d.duration_ms,
        Some((400 * 1152_u64 * 1000).div_ceil(44_100))
    );
    assert_eq!(decoded(&path, 0), Ok(400 * 1152));
    drop(d);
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
    assert!(matches!(
        Decoder::open(&path, 0, 1, ticket.clone()),
        Err(Failure::Cancelled)
    ));
    let reopened = Decoder::open(&path, 10, 2, ticket).unwrap();
    assert_eq!(
        reopened.duration_ms,
        Some((400 * 1152_u64 * 1000).div_ceil(44_100))
    );
    drop(reopened);
    // Header's stereo mode differs from the original mono specification.
    data[200 * frame.len() + 3] = 0;
    std::fs::write(&path, data).unwrap();
    assert_eq!(decoded(&path, 0), Err(Failure::Format));
}

fn accept_first(d: &mut Decoder) -> Option<Mp3Analysis> {
    let analysis = d.analysis.take();
    assert!(d.next().unwrap().is_some());
    analysis.map(|(entry, guard)| {
        assert!(guard.stable(), "first PCM must match the held file version");
        entry
    })
}

#[test]
fn timeline_reopens_same_size_edit_and_replacement_with_exact_duration() {
    let longer = silence(1, 32).repeat(196);
    let shorter = silence(5, 64).repeat(98);
    assert_eq!(longer.len(), shorter.len());
    let (_dir, path) = fixture(&longer);
    let open = |path: &Path, seek, previous| {
        Decoder::open_with_analysis(path, seek, 0, Arc::default(), previous)
    };

    let mut original = open(&path, 0, None).unwrap();
    assert_eq!(original.duration_ms, Some(5120));
    let previous = accept_first(&mut original);
    drop(original);
    #[cfg(not(windows))]
    assert!(previous.is_none(), "unsupported platforms must rescan");
    let mut repeated = open(&path, 5000, previous).unwrap();
    assert_eq!(repeated.duration_ms, Some(5120));
    assert_eq!(
        repeated.cache_hit,
        previous.is_some(),
        "positive cache hit or explicit fallback"
    );
    if previous.is_none() {
        eprintln!("media cache unsupported on this filesystem; full scan verified");
    }
    let _ = accept_first(&mut repeated);
    drop(repeated);
    assert!(matches!(open(&path, 5120, previous), Err(Failure::Seek)));

    let old_mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
    std::fs::write(&path, &shorter).unwrap();
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(old_mtime)
        .unwrap();
    assert!(matches!(open(&path, 5000, previous), Err(Failure::Seek)));
    let mut edited = open(&path, 0, previous).unwrap();
    assert_eq!(edited.duration_ms, Some(2560));
    assert!(
        !edited.cache_hit,
        "same-size file edit must not reuse duration"
    );
    let edited_entry = accept_first(&mut edited);
    drop(edited);

    let renamed = path.with_file_name("renamed.mp3");
    std::fs::rename(&path, &renamed).unwrap();
    std::fs::write(&path, &longer).unwrap();
    assert_eq!(
        open(&renamed, 0, edited_entry).unwrap().duration_ms,
        Some(2560)
    );
    let replacement = open(&path, 5000, edited_entry).unwrap();
    assert!(!replacement.cache_hit);
    assert_eq!(replacement.duration_ms, Some(5120));
    drop(replacement);
    std::fs::hard_link(&renamed, path.with_file_name("linked.mp3")).unwrap();
    assert!(matches!(
        open(&renamed, 0, edited_entry),
        Err(Failure::Path)
    ));
}

#[test]
fn timeline_exact_eof_disagreement_is_observable() {
    let (_dir, path) = fixture(&silence(9, 128).repeat(20));
    let mut d = Decoder::open(&path, 0, 0, Arc::default()).unwrap();
    d.timeline_frames = d.timeline_frames.map(|n| n + 1);
    while d.next().unwrap().is_some() {}
    assert!(d.physical_reads.load(Ordering::Relaxed) > 0);
    assert!(
        !d.eof_matches_timeline(),
        "one PCM frame, even within rounding, must invalidate the cache"
    );
    d.timeline_frames = Some(d.frame_count);
    assert!(d.eof_matches_timeline());
}

#[cfg(not(windows))]
#[test]
fn stale_failure_never_invalidates_a_later_accepted_analysis() {
    let mut state = crate::State {
        analysis: Some(Mp3Analysis {
            version: MediaFileVersion,
            frames: 123,
        }),
        analysis_owner: 8,
        ..Default::default()
    };
    state.invalidate_analysis(7);
    assert!(state.analysis.is_some());
    state.invalidate_analysis(8);
    assert!(state.analysis.is_none());
}

#[cfg(windows)]
#[test]
#[ignore = "Windows fixed NTFS USN cache capability and release A/B; no audio device"]
fn cache_hit_pair_release_windows() {
    use std::{
        hash::{DefaultHasher, Hash, Hasher},
        time::{Duration, Instant},
    };
    fn pcm_hash(samples: &[f32]) -> u64 {
        let mut h = DefaultHasher::new();
        samples.iter().for_each(|s| s.to_bits().hash(&mut h));
        h.finish()
    }
    struct Probe {
        elapsed: Duration,
        bytes: u64,
        digest: u64,
        frames: u64,
        hit: bool,
        accepted: Option<Mp3Analysis>,
    }
    fn probe(path: &Path, seek: u64, previous: Option<Mp3Analysis>) -> Probe {
        let before = Instant::now();
        let mut d = Decoder::open_with_analysis(path, seek, 0, Arc::default(), previous).unwrap();
        let physical = d.physical_reads.clone();
        let hit = d.cache_hit;
        let frames = d.timeline_frames.unwrap();
        let candidate = d.analysis.take();
        let pcm = d.next().unwrap().unwrap();
        let accepted = candidate.map(|(entry, guard)| {
            assert!(guard.stable(), "NTFS version changed before first PCM");
            entry
        });
        let elapsed = before.elapsed();
        Probe {
            elapsed,
            bytes: physical.load(Ordering::Relaxed),
            digest: pcm_hash(pcm),
            frames,
            hit,
            accepted,
        }
    }
    fn drain(path: &Path, seek: u64, previous: Option<Mp3Analysis>) -> (u64, u64) {
        let mut d = Decoder::open_with_analysis(path, seek, 0, Arc::default(), previous).unwrap();
        let mut analysis = d.analysis.take();
        let mut h = DefaultHasher::new();
        let mut n = 0;
        while let Some(pcm) = d.next().unwrap() {
            if let Some((_, guard)) = analysis.take() {
                assert!(guard.stable());
                // Match production: release before draining the track.
                drop(guard);
            }
            pcm.iter().for_each(|s| s.to_bits().hash(&mut h));
            n += pcm.len() as u64;
        }
        assert!(d.eof_matches_timeline());
        (n, h.finish())
    }
    fn stats(mut times: Vec<Duration>) -> (Duration, Duration) {
        times.sort_unstable();
        (
            times[times.len() / 2],
            times[(times.len() * 95).div_ceil(100) - 1],
        )
    }
    let cbr = silence(9, 128).repeat(6000);
    let mut vbr = silence(14, 320).repeat(1000);
    vbr.extend(silence(1, 32).repeat(5000));
    for (name, data) in [("CBR", cbr), ("VBR", vbr)] {
        let (_dir, path) = fixture(&data);
        let seed = probe(&path, 0, None);
        let entry = seed.accepted.expect("CAPABILITY UNAVAILABLE: fixed local NTFS + deny-write + USN required; no speedup claimed");
        let duration = (seed.frames * 1000).div_ceil(44_100);
        assert!(!seed.hit);
        for seek in [0, duration / 2, duration * 9 / 10] {
            let mut cold = Vec::new();
            let mut hot = Vec::new();
            let mut cold_bytes = Vec::new();
            let mut hot_bytes = Vec::new();
            let mut wins = 0;
            for i in 0..20 {
                let (a, b) = if i % 2 == 0 {
                    (probe(&path, seek, None), probe(&path, seek, Some(entry)))
                } else {
                    let b = probe(&path, seek, Some(entry));
                    (probe(&path, seek, None), b)
                };
                assert!(
                    !a.hit && b.hit && a.accepted.is_some() && b.accepted.is_some(),
                    "cache hit must be real in every pair"
                );
                assert_eq!(
                    (a.digest, a.frames),
                    (b.digest, b.frames),
                    "first PCM and exact duration changed"
                );
                assert!(
                    b.bytes < a.bytes,
                    "cache hit did not reduce compressed source bytes"
                );
                wins += usize::from(b.elapsed < a.elapsed);
                cold.push(a.elapsed);
                hot.push(b.elapsed);
                cold_bytes.push(a.bytes);
                hot_bytes.push(b.bytes);
            }
            let a = drain(&path, seek, None);
            let b = drain(&path, seek, Some(entry));
            assert_eq!(a, b, "complete PCM sample count/digest must match");
            assert_eq!(a.0, seed.frames - seek * 44_100 / 1000);
            let (cm, cp) = stats(cold);
            let (hm, hp) = stats(hot);
            println!(
                "CACHE_AB {name} seek_ms={seek} pairs=20 hits=20 wins={wins} cold_median_us={} cold_p95_us={} warm_median_us={} warm_p95_us={} cold_bytes={:?} warm_bytes={:?} samples={} digest={:016x}",
                cm.as_micros(),
                cp.as_micros(),
                hm.as_micros(),
                hp.as_micros(),
                cold_bytes,
                hot_bytes,
                a.0,
                a.1
            );
        }
        for prior in [None, Some(entry)] {
            assert!(matches!(
                Decoder::open_with_analysis(&path, duration, 0, Arc::default(), prior),
                Err(Failure::Seek)
            ));
        }
    }
}
