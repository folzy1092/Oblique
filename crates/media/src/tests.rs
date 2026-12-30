// SPDX-License-Identifier: GPL-3.0-or-later
//! No user files, network, external audio or actual speakers.
use super::*;
use crate::decode::Decoder;
use egui::{Event, Key, Modifiers, RawInput, Rect, vec2};
use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    path::Path,
    time::Instant,
};

fn sandbox() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let path = dir.path().canonicalize().unwrap();
    #[cfg(not(unix))]
    let path = dir.path().to_owned();
    (dir, path)
}

// A non-musical interleaved PCM test pattern with a single level change.
fn wav(channels: u16, frames: u32) -> Vec<u8> {
    let rate: u32 = 8000;
    let bytes = u32::from(channels) * 2 * frames;
    let mut data = Vec::new();
    data.extend(b"RIFF");
    data.extend((36 + bytes).to_le_bytes());
    data.extend(b"WAVEfmt ");
    data.extend(16u32.to_le_bytes());
    data.extend(1u16.to_le_bytes());
    data.extend(channels.to_le_bytes());
    data.extend(rate.to_le_bytes());
    data.extend((rate * u32::from(channels) * 2).to_le_bytes());
    data.extend((channels * 2).to_le_bytes());
    data.extend(16u16.to_le_bytes());
    data.extend(b"data");
    data.extend(bytes.to_le_bytes());
    for i in 0..frames {
        let level: i16 = if i < 8000 { 4096 } else { -8192 };
        for ch in 0..channels {
            data.extend((if ch == 0 { level } else { -level }).to_le_bytes());
        }
    }
    data
}

fn decode(path: &Path, start: u64) -> Result<Decoder, Failure> {
    Decoder::open(path, start, 0, Arc::default())
}

#[test]
fn decode_real_pcm_seek_inside_packet_and_count_exact_frames() {
    let (_dir, root) = sandbox();
    let path = root.join("stereo.WAV");
    fs::write(&path, wav(2, 24000)).unwrap();
    let mut d = decode(&path, 997).unwrap();
    assert_eq!((d.rate, d.channels, d.duration_ms), (8000, 2, Some(3000)));
    let mut count = 997 * 8;
    while let Some(block) = d.next().unwrap() {
        for &pair in block.as_chunks::<2>().0 {
            let level = if count < 8000 { 0.125 } else { -0.25 };
            assert_eq!(pair, [level, -level]);
            count += 1;
        }
    }
    assert_eq!(count, 24000);
    assert!(matches!(decode(&path, 3000), Err(Failure::Seek)));
    fs::write(&path, wav(1, 8000)).unwrap();
    let mut last = decode(&path, 999).unwrap();
    assert_eq!(last.next().unwrap().unwrap(), &[0.125; 8]);
    assert!(last.next().unwrap().is_none());
}

#[test]
fn checked_paths_and_picker_batch_are_atomic() {
    let (_dir, root) = sandbox();
    let good = root.join("ok.wav");
    let mut q = Queue::default();
    for path in [
        PathBuf::from("bad.wav"),
        PathBuf::from("https://example.invalid/test.mp3"),
        root.join("../escape.wav"),
        root.join("evil.mp3.exe"),
        root.join("TData/test.wav"),
        root.join("CON.wav"),
        root.join("x.wav:extra.wav"),
        root.join("demo\u{202E}abc.wav"),
    ] {
        assert!(q.add(vec![good.clone(), path]).is_err());
        assert!(q.items.is_empty());
    }
    q.add(vec![good.clone(); queue::LIMIT]).unwrap();
    assert_eq!(q.add(vec![good]), Err(Failure::QueueFull));
    assert_eq!(q.items.len(), queue::LIMIT);
}

#[cfg(unix)]
#[test]
fn reject_links_fifos_and_devices_before_decode() {
    use std::os::unix::fs::symlink;
    let (_dir, root) = sandbox();
    let file = root.join("test.wav");
    fs::write(&file, wav(1, 24)).unwrap();
    symlink(&file, root.join("link.wav")).unwrap();
    symlink(&root, root.join("links")).unwrap();
    fs::hard_link(&file, root.join("hard.wav")).unwrap();
    rustix::fs::mkfifoat(
        rustix::fs::CWD,
        root.join("fifo.wav"),
        rustix::fs::Mode::RUSR,
    )
    .unwrap();
    for name in ["link.wav", "links/test.wav", "hard.wav", "fifo.wav"] {
        assert!(input::open(&root.join(name)).is_err());
    }
}

#[test]
fn resource_bounds_and_cancellation_are_enforced_by_the_reader() {
    let (_dir, root) = sandbox();
    let path = root.join("too-long.wav");
    fs::File::create(&path)
        .unwrap()
        .set_len(input::MAX_BYTES + 1)
        .unwrap();
    assert!(matches!(input::open(&path), Err(Failure::TooLarge)));
    let length = input::HEADER_BYTES + 42;
    fs::File::create(&path).unwrap().set_len(length).unwrap();
    let active: Arc<AtomicU64> = Arc::default();
    let mut reader =
        input::Source::new(fs::File::open(path).unwrap(), length, 0, 0, active.clone()).unwrap();
    let mut chunk = [0; 8192];
    for _ in 0..input::HEADER_BYTES / 8192 {
        reader.read_exact(&mut chunk).unwrap();
    }
    assert!(reader.read(&mut chunk).is_err());
    reader.streaming.store(true, Ordering::Release);
    assert_eq!(reader.read(&mut chunk).unwrap(), 42);
    assert!(reader.seek(SeekFrom::End(1)).is_err());
    reader.rewind().unwrap();
    active.store(1, Ordering::Release);
    assert!(reader.read(&mut chunk).is_err());
    assert!(reader.rewind().is_err());
}

#[test]
fn bounded_header_mutations_and_truncation_fail_without_panics() {
    let (_dir, root) = sandbox();
    let path = root.join("mutated.wav");
    let original = wav(1, 100);
    for length in 0..original.len() {
        fs::write(&path, &original[..length]).unwrap();
        assert!(decode(&path, 0).is_err());
    }
    for i in 0..44 {
        for byte in [0, 1, 0xff, 0x80] {
            let mut changed = original.clone();
            changed[i] = byte;
            fs::write(&path, changed).unwrap();
            if let Ok(mut d) = decode(&path, 0)
                && let Ok(Some(block)) = d.next()
            {
                assert!(block.len() <= original.len());
                assert!(block.iter().all(|sample| sample.is_finite()));
            }
        }
    }
    for ext in ["mp3", "flac"] {
        let path = root.join(format!("bad.{ext}"));
        fs::write(&path, &original).unwrap();
        assert!(decode(&path, 0).is_err());
    }
}

#[test]
fn rejects_nonfinite_pcm_floats() {
    let (_dir, root) = sandbox();
    let path = root.join("bad-float.wav");
    let mut bad = wav(1, 100);
    bad[20] = 3;
    bad[28..32].copy_from_slice(&32000u32.to_le_bytes());
    bad[32] = 4;
    bad[34] = 32;
    bad[44..48].copy_from_slice(&f32::NAN.to_le_bytes());
    fs::write(&path, &bad).unwrap();
    assert!(decode(&path, 0).unwrap().next().is_err());
}

#[test]
fn reorder_repeat_and_shuffle_preserve_identity_and_history() {
    let (_dir, root) = sandbox();
    let mut q = Queue::default();
    q.add((1..=5).map(|i| root.join(format!("{i}.wav"))).collect())
        .unwrap();
    q.shift(3, -1);
    assert_eq!(q.current, Some(1));
    assert!(q.advance(false));
    assert_eq!(q.current, Some(3));
    assert!(q.previous());
    assert_eq!(q.current, Some(1));
    q.cycle();
    assert!(q.previous());
    assert_eq!(q.current, Some(5));
    assert!(q.advance(true));
    assert_eq!(q.current, Some(1));
    q.cycle();
    assert!(q.advance(true));
    assert_eq!(q.current, Some(1));
    assert!(q.advance(false));
    assert_eq!(q.current, Some(3));
    q.cycle();
    q.toggle_shuffle();
    let mut order = vec![q.current.unwrap()];
    while q.advance(true) {
        assert!(!order.contains(&q.current.unwrap()));
        order.push(q.current.unwrap());
    }
    assert_eq!(order.len(), 5);
    assert!(q.previous());
    assert_eq!(q.current, Some(order[3]));
    assert!(q.advance(false));
    assert_eq!(q.current, Some(order[4]));
    q.remove(order[4]);
    q.remove(order[3]);
    assert!(q.selected().is_some());
    assert!(q.items.iter().all(|item| !order[3..].contains(&item.id)));
}

fn wait(player: &Player, test: impl Fn(&State) -> bool) -> State {
    let start = Instant::now();
    loop {
        let state = player.control.lock().clone();
        if test(&state) {
            return state;
        }
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "player stalled in {:?} at {} ms",
            state.status,
            state.position
        );
        thread::sleep(Duration::from_millis(4));
    }
}

#[test]
fn playback_pause_seek_resume_and_auto_advance_without_ui_polling() {
    let (_dir, root) = sandbox();
    let one = root.join("one.wav");
    let two = root.join("two.wav");
    fs::write(&one, wav(1, 16000)).unwrap();
    fs::write(&two, wav(2, 2400)).unwrap();
    let mut p = Player::default();
    p.backend = Backend::Capture;
    p.add(vec![one, two]);
    assert!(p.worker.is_none());
    p.control.volume.store(50, Ordering::Release);
    p.apply(Action::Toggle);
    wait(&p, |s| s.status == Status::Playing && s.position > 10);
    p.apply(Action::Toggle);
    let paused_at = p.control.lock().position;
    thread::sleep(Duration::from_millis(55));
    assert_eq!(p.control.lock().position, paused_at);
    assert_eq!(p.control.lock().status, Status::Paused);
    let first = oxideav_sysaudio::mock::take_captured();
    assert!(first.as_chunks::<2>().0.contains(&[0.0625, 0.0625]));
    p.apply(Action::Seek(1, 1632));
    p.apply(Action::Seek(2, 0)); // stale request for another track
    assert_eq!(p.control.lock().position, 1632);
    p.apply(Action::Toggle);
    let end = wait(&p, |s| s.status == Status::Finished);
    assert_eq!((end.queue.current, end.position), (Some(2), 300));
    let rest = oxideav_sysaudio::mock::take_captured();
    let frames: Vec<_> = rest
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .filter(|pair| pair[0] != 0.)
        .collect();
    assert_eq!(frames.len(), 368 * 8 + 2400);
    assert!(frames[..368 * 8].iter().all(|x| *x == [-0.125, -0.125]));
    assert!(frames[368 * 8..].iter().all(|x| *x == [0.0625, -0.0625]));
    p.apply(Action::Previous);
    wait(&p, |s| {
        s.status == Status::Playing && s.queue.current == Some(1)
    });
    p.apply(Action::Next);
    assert_eq!(p.control.lock().queue.current, Some(2));
    p.apply(Action::Clear);
    assert_eq!(p.control.lock().status, Status::Ready);
    drop(p);
    oxideav_sysaudio::mock::take_captured();
    thread::sleep(Duration::from_millis(25));
    assert!(oxideav_sysaudio::mock::take_captured().is_empty());
}

#[test]
fn failed_device_retries_and_cancellation_never_resurrects_old_track() {
    let (_dir, root) = sandbox();
    let file = root.join("test.wav");
    fs::write(&file, wav(1, 5000)).unwrap();
    let mut p = Player::default();
    p.backend = Backend::Unavailable;
    p.add(vec![file.clone()]);
    p.apply(Action::Toggle);
    wait(&p, |s| s.status == Status::Failed(Failure::Device));
    fs::write(&file, [0; 52]).unwrap();
    p.apply(Action::Toggle);
    wait(&p, |s| s.status == Status::Failed(Failure::Format));
    for _ in 0..1000 {
        p.apply(Action::Select(1));
    }
    p.apply(Action::Clear);
    thread::sleep(Duration::from_millis(20));
    assert!(p.control.lock().queue.current.is_none());
    assert_eq!(p.control.lock().status, Status::Ready);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires the system's libasound.so.2 and ALSA null PCM"]
fn linux_alsa_null_native_stream() {
    let (_dir, root) = sandbox();
    let file = root.join("test.wav");
    fs::write(&file, wav(2, 3600)).unwrap();
    let mut p = Player::default();
    p.backend = Backend::AlsaNull;
    p.add(vec![file]);
    p.apply(Action::Toggle);
    let end = wait(&p, |s| !s.status.active());
    assert_eq!((end.status, end.position), (Status::Finished, 450));
}

#[test]
fn focused_player_shortcuts_do_not_consume_composer_input() {
    let (_dir, root) = sandbox();
    let ctx = egui::Context::default();
    let mut p = Player::default();
    p.add(vec![root.join("файл.wav")]);
    {
        let mut s = p.control.lock();
        s.status = Status::Paused;
        s.position = 40000;
        s.duration = Some(95000);
    }
    let mut draw = |mode: u8, modifiers: Modifiers| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(348., 650.))),
            events: vec![Event::Key {
                key: Key::ArrowRight,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            focused: true,
            ..Default::default()
        };
        let mut text = String::new();
        let mut output = ctx.run_ui(input, |ui| {
            if mode == 1 {
                p.compact_ui(ui);
            } else {
                if mode == 2 {
                    ui.text_edit_singleline(&mut text).request_focus();
                }
                p.ui(ui);
            }
        });
        output.textures_delta.clear();
        p.control.lock().position
    };
    assert_eq!(draw(0, Modifiers::NONE), 45000);
    assert_eq!(draw(0, Modifiers::SHIFT), 60000);
    assert_eq!(draw(0, Modifiers::CTRL), 90000);
    assert_eq!(draw(1, Modifiers::NONE), 90000);
    assert_eq!(draw(2, Modifiers::NONE), 90000);
    assert!(p.worker.is_none());
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "optional local encoder check with /usr/bin/ffmpeg, FLAC and libmp3lame"]
fn transcodes_of_generated_pcm_are_decoded_and_seekable() {
    // No bundled audio, network inputs, shell, or player dependency on FFmpeg.
    let (_dir, root) = sandbox();
    let input = root.join("generated.wav");
    fs::write(&input, wav(2, 24000)).unwrap();
    for (suffix, codec) in [("mp3", "libmp3lame"), ("flac", "flac")] {
        let path = root.join(format!("test.{suffix}"));
        let status = std::process::Command::new("/usr/bin/ffmpeg")
            .args([
                "-v",
                "error",
                "-nostdin",
                "-protocol_whitelist",
                "file",
                "-i",
            ])
            .arg(&input)
            .args([
                "-map_metadata",
                "-1",
                "-metadata",
                "title=Generated",
                "-c:a",
                codec,
            ])
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        for start in [0, 997, 2021] {
            let mut decoder = decode(&path, start).unwrap();
            assert_eq!(decoder.tags.title, "Generated");
            assert_eq!(decoder.duration_ms, Some(3000));
            let mut count = 0;
            let mut max = 0f32;
            while let Some(samples) = decoder.next().unwrap() {
                count += samples.len() / 2;
                max = samples.iter().map(|s| s.abs()).fold(max, f32::max);
            }
            assert!(max > 0.01);
            assert_eq!(count, (3000 - start as usize) * 8, "{suffix} start={start}");
        }
    }
}

#[test]
fn native_queue_buttons_and_compact_title_are_live() {
    use egui::{PointerButton, Pos2, Shape};
    let (_dir, root) = sandbox();
    let mut player = Player::default();
    player.add(vec![root.join("first.wav"), root.join("second.wav")]);
    let ctx = egui::Context::default();
    let draw = |p: &mut Player, compact: bool, events: Vec<Event>| {
        let mut open = false;
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(348., 620.))),
                events,
                ..Default::default()
            },
            |ui| {
                if compact {
                    open = p.compact_ui(ui);
                } else {
                    p.ui(ui);
                }
            },
        );
        out.textures_delta.clear();
        (out.shapes, open)
    };
    let click = |p: &mut Player, compact: bool, label: &str| {
        draw(p, compact, vec![]);
        let (shapes, _) = draw(p, compact, vec![]);
        let pos = shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(text) if text.galley.text() == label => {
                    Some(text.pos + text.galley.rect.center().to_vec2())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing player control {label}"));
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        draw(p, compact, vec![Event::PointerMoved(pos), button(true)]);
        draw(p, compact, vec![button(false)]).1
    };
    player.picker = Some(Box::pin(async {
        panic!("compact mode polled a native dialog")
    }));
    assert!(click(&mut player, true, "first.wav"));
    player.cancel_picker();
    assert!(player.picker.is_none());
    assert_eq!(player.control.lock().queue.items.len(), 2);
    click(&mut player, false, "Без повтора");
    assert_eq!(player.control.lock().queue.repeat, queue::Repeat::All);
    click(&mut player, false, "Вразброс");
    assert!(player.control.lock().queue.shuffle);
    click(&mut player, false, "Очистить");
    assert!(player.control.lock().queue.items.is_empty());
    assert!(player.worker.is_none());
    assert!(!draw(&mut player, true, vec![]).1);
}
