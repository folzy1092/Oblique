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
    q.swap(3, 2);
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

#[test]
fn queue_controls_move_next_without_restarting_or_losing_history() {
    let (_dir, root) = sandbox();
    let mut state = State::default();
    state
        .queue
        .add(
            ["zero.wav", "one.wav", "two.wav", "three.wav", "four.wav"]
                .map(|name| root.join(name))
                .into(),
        )
        .unwrap();
    assert!(state.queue.select(3));
    state.status = Status::Playing;
    state.position = 1234;
    let order = |s: &State| s.queue.items.iter().map(|item| item.id).collect::<Vec<_>>();
    // Both sides of the cursor, a stale row, and the current row itself.
    for (id, expected) in [
        (1, [2, 3, 1, 4, 5]),
        (5, [2, 3, 5, 1, 4]),
        (3, [2, 3, 5, 1, 4]),
        (99, [2, 3, 5, 1, 4]),
    ] {
        assert!(!state.apply(Action::PlayNext(id)));
        assert_eq!(order(&state), expected);
        assert_eq!(
            (state.queue.current, state.status, state.position),
            (Some(3), Status::Playing, 1234)
        );
    }
    assert_eq!(state.queue.up_next(), Some(5));
    state.queue.repeat = queue::Repeat::One;
    assert!(state.queue.advance(true));
    assert_eq!(state.queue.current, Some(3));
    assert!(state.apply(Action::Next));
    assert_eq!(state.queue.current, Some(5));
    assert!(state.apply(Action::Previous));
    assert_eq!(state.queue.current, Some(3));
    assert!(state.apply(Action::Previous));
    assert_eq!(state.queue.current, Some(1));
}

#[test]
fn queue_controls_shuffle_priority_survives_back_and_skips_removed_rows() {
    let (_dir, root) = sandbox();
    let mut q = Queue::default();
    q.add((1..=4).map(|i| root.join(format!("{i}.wav"))).collect())
        .unwrap();
    q.toggle_shuffle();
    q.play_next(2);
    q.play_next(4);
    q.play_next(4);
    assert_eq!(q.up_next(), Some(4));
    assert!(q.advance(true));
    assert_eq!(q.current, Some(4));
    assert!(q.previous());
    assert_eq!(q.up_next(), Some(4));
    q.remove(4);
    assert_eq!(q.up_next(), Some(2));
    assert!(q.advance(true));
    assert_eq!(q.up_next(), Some(3));
    assert!(q.advance(true));
    assert!(!q.can_advance());
    // Requesting a played track makes it eligible exactly once.
    q.play_next(1);
    assert!(q.advance(true));
    assert_eq!(q.current, Some(1));
    assert!(!q.advance(true));
    q.repeat = queue::Repeat::All;
    assert!(q.advance(true));
    assert_ne!(q.current, Some(1));
    q.play_next(1);
    q.add((5..=64).map(|i| root.join(format!("{i}.wav"))).collect())
        .unwrap();
    q.swap(1, 5);
    assert_eq!(q.up_next(), Some(1));
    assert!(q.advance(true));
    assert_eq!(q.current, Some(1));
}

fn queue_frame(ctx: &egui::Context, p: &mut Player, events: Vec<Event>) -> egui::FullOutput {
    let mut output = ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(288., 650.))),
            events,
            focused: true,
            ..Default::default()
        },
        |ui| p.ui(ui),
    );
    output.textures_delta.clear();
    output
}

fn queue_key(key: Key, modifiers: Modifiers) -> Vec<Event> {
    [true, false]
        .map(|pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        })
        .to_vec()
}

#[test]
fn queue_controls_search_and_shortcuts_respect_focus_and_visible_names() {
    let (_dir, root) = sandbox();
    let mut p = Player::default();
    p.add(vec![
        root.join("first.wav"),
        root.join("private-folder").join("ignored.wav"),
        root.join("БЕРЁЗА.wav"),
    ]);
    {
        let state = p.control.lock();
        assert_eq!(state.queue.matching_indices("  "), None);
        assert_eq!(state.queue.matching_indices("private-folder"), Some(vec![]));
        assert_eq!(state.queue.matching_indices(" берёза "), Some(vec![2]));
    }
    let ctx = egui::Context::default();
    let draw = |p: &mut Player, events: Vec<Event>| {
        queue_frame(&ctx, p, events)
            .shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    draw(&mut p, queue_key(Key::R, Modifiers::NONE));
    draw(&mut p, queue_key(Key::S, Modifiers::NONE));
    draw(&mut p, queue_key(Key::R, Modifiers::ALT));
    assert_eq!(p.control.lock().queue.repeat, queue::Repeat::All);
    assert!(p.control.lock().queue.shuffle);
    draw(
        &mut p,
        queue_key(Key::F, Modifiers::COMMAND | Modifiers::CTRL),
    );
    let visible = draw(&mut p, vec![Event::Text("берёза".into())]);
    assert_eq!(p.queue_query, "берёза");
    assert!(visible.iter().any(|text| text == "БЕРЁЗА.wav"));
    assert!(!visible.iter().any(|text| text == "ignored.wav"));
    draw(&mut p, queue_key(Key::R, Modifiers::NONE));
    draw(&mut p, queue_key(Key::S, Modifiers::NONE));
    draw(&mut p, queue_key(Key::L, Modifiers::NONE));
    let empty = draw(&mut p, vec![Event::Text("xyz".into())]);
    assert!(
        empty
            .iter()
            .any(|text| text == "В очереди ничего не найдено")
    );
    assert_eq!(p.control.lock().queue.repeat, queue::Repeat::All);
    assert!(p.control.lock().queue.shuffle);
    assert_eq!(p.control.lock().queue.current, Some(1));
    assert!(p.worker.is_none());
    p.apply(Action::Clear);
    assert!(p.queue_query.is_empty());
}

#[test]
fn playback_keys_are_idempotent_and_stop_keeps_the_queue() {
    let (_dir, root) = sandbox();
    let mut p = Player::default();
    p.backend = Backend::Unavailable;
    p.add(vec![root.join("a.wav"), root.join("b.wav")]);
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let key = |p: &mut Player, key| queue_frame(&ctx, p, queue_key(key, Modifiers::NONE));
    {
        let mut state = p.control.lock();
        state.status = Status::Loading;
        state.position = 1234;
        state.duration = Some(5000);
    }
    key(&mut p, Key::L);
    assert_eq!(p.control.lock().revision, 0);
    key(&mut p, Key::K);
    key(&mut p, Key::K);
    queue_frame(&ctx, &mut p, queue_key(Key::X, Modifiers::CTRL));
    {
        let state = p.control.lock();
        assert_eq!(
            (state.status, state.position, state.revision),
            (Status::Paused, 1234, 1)
        );
    }
    key(&mut p, Key::X);
    let frame = key(&mut p, Key::X);
    let nodes = frame.platform_output.accesskit_update.unwrap().nodes;
    assert!(
        nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Остановить (X)") && node.is_disabled())
    );
    let state = p.control.lock();
    assert_eq!(
        (state.status, state.position, state.revision),
        (Status::Ready, 0, 2)
    );
    assert_eq!(
        (state.queue.current, state.queue.up_next()),
        (Some(1), Some(2))
    );
    assert_eq!(state.duration, Some(5000));
    assert!(p.worker.is_none());
}

#[test]
fn queue_controls_filtered_pointer_edit_preserves_the_hidden_rows() {
    let (_dir, root) = sandbox();
    let mut p = Player::default();
    p.add(vec![
        root.join("first.wav"),
        root.join("middle.wav"),
        root.join("last.wav"),
    ]);
    p.queue_query = "last".into();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut draw = |events| {
        queue_frame(&ctx, &mut p, events)
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
    };
    draw(vec![]);
    let nodes = draw(vec![]);
    let find = |name: &str| {
        nodes
            .iter()
            .find(|(_, n)| n.label() == Some(name))
            .map(|(_, n)| n)
    };
    assert!(find("Очистить").unwrap().is_disabled());
    assert!(find("Поднять").unwrap().is_disabled());
    assert!(find("Опустить").unwrap().is_disabled());
    let bounds = find("Поставить следующей").unwrap().bounds().unwrap();
    let pos = egui::pos2(
        ((bounds.x0 + bounds.x1) * 0.5) as f32,
        ((bounds.y0 + bounds.y1) * 0.5) as f32,
    );
    let button = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    draw(vec![Event::PointerMoved(pos), button(true)]);
    draw(vec![button(false)]);
    let state = p.control.lock();
    assert_eq!(state.queue.current, Some(1));
    assert_eq!(state.queue.up_next(), Some(3));
    assert_eq!(state.queue.items[2].id, 2);
    assert_eq!(state.revision, 0);
    assert!(p.worker.is_none());
}

#[test]
fn queue_controls_reorder_visible_neighbors_and_keep_keyboard_focus() {
    use egui::accesskit::{Action as AccessAction, ActionRequest, TreeId};
    let (_dir, root) = sandbox();
    let mut p = Player::default();
    p.add(vec![
        root.join("hit-a.wav"),
        root.join("hidden.wav"),
        root.join("hit-b.wav"),
    ]);
    {
        let mut state = p.control.lock();
        assert!(state.queue.select(2));
        state.status = Status::Playing;
        state.position = 1234;
    }
    let order = |p: &Player| {
        p.control
            .lock()
            .queue
            .items
            .iter()
            .map(|item| item.id)
            .collect::<Vec<_>>()
    };
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    p.queue_query = "hit-".into();
    let draw = |p: &mut Player, events| {
        queue_frame(&ctx, p, events)
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
    };
    draw(&mut p, vec![]);
    let nodes = draw(&mut p, vec![]);
    let focus = nodes
        .iter()
        .find(|(_, n)| n.label() == Some("hit-a.wav"))
        .unwrap()
        .0;
    draw(
        &mut p,
        vec![Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Focus,
            target_tree: TreeId::ROOT,
            target_node: focus,
            data: None,
        })],
    );
    draw(&mut p, queue_key(Key::ArrowDown, Modifiers::ALT));
    assert_eq!(order(&p), [3, 2, 1]);
    assert_eq!(p.control.lock().queue.up_next(), Some(1));
    draw(&mut p, queue_key(Key::ArrowUp, Modifiers::ALT));
    assert_eq!(order(&p), [1, 2, 3]);
    p.queue_query = "  ".into();
    let nodes = draw(&mut p, queue_key(Key::ArrowDown, Modifiers::ALT));
    assert!(
        nodes
            .iter()
            .any(|(_, n)| n.label() == Some("Очистить") && !n.is_disabled())
    );
    assert_eq!(order(&p), [2, 1, 3]);
    let mut state = p.control.lock();
    assert_eq!(state.queue.current, Some(2));
    assert_eq!(
        (state.status, state.position, state.revision),
        (Status::Playing, 1234, 0)
    );
    assert!(state.queue.previous());
    assert_eq!(state.queue.current, Some(1));
    assert!(p.worker.is_none());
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
    let ctx = egui::Context::default();
    let ticket = p.control.lock().revision;
    queue_frame(&ctx, &mut p, queue_key(Key::X, Modifiers::NONE));
    assert_eq!(p.control.check(ticket), Err(Failure::Cancelled));
    assert_eq!(p.control.lock().status, Status::Ready);
    queue_frame(&ctx, &mut p, queue_key(Key::L, Modifiers::NONE));
    wait(&p, |s| s.status == Status::Playing && s.position > 0);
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

// ---- independent review reproductions ----

/// One MPEG-1 Layer III mono 44.1 kHz frame of digital silence.
fn mp3_silence(bitrate_index: u8, kbps: usize) -> Vec<u8> {
    let mut frame = vec![0u8; 144_000 * kbps / 44_100];
    frame[..4].copy_from_slice(&[0xff, 0xfb, bitrate_index << 4, 0xc0]);
    frame
}

fn mp3_total_frames(path: &Path) -> Result<usize, (usize, Failure)> {
    let mut decoder = decode(path, 0).map_err(|e| (0, e))?;
    let mut count = 0;
    loop {
        match decoder.next() {
            Ok(Some(samples)) => count += samples.len(),
            Ok(None) => return Ok(count),
            Err(e) => return Err((count, e)),
        }
    }
}

#[test]
fn review_vbr_mp3_without_xing_header_plays_to_its_real_end() {
    let (_dir, root) = sandbox();
    let path = root.join("vbr.mp3");
    let mut data = mp3_silence(14, 320).repeat(20);
    data.extend(mp3_silence(1, 32).repeat(1000));
    fs::write(&path, data).unwrap();
    assert_eq!(mp3_total_frames(&path), Ok(1020 * 1152));
}

#[test]
#[ignore = "run alone, the mock capture device is shared by the test process"]
fn review_vbr_mp3_failure_stops_the_queue() {
    let (_dir, root) = sandbox();
    let (one, two) = (root.join("one.mp3"), root.join("two.wav"));
    let mut data = mp3_silence(14, 320).repeat(20);
    data.extend(mp3_silence(1, 32).repeat(1000));
    fs::write(&one, data).unwrap();
    fs::write(&two, wav(1, 2400)).unwrap();
    let mut p = Player::default();
    p.backend = Backend::Capture;
    p.add(vec![one, two]);
    p.apply(Action::Play);
    wait(&p, |s| s.status == Status::Playing);
    let end = wait(&p, |s| !s.status.active());
    assert_eq!((end.queue.current, end.status), (Some(2), Status::Finished));
}

#[test]
fn review_joined_mp3_with_stale_info_frame_count_plays_to_its_real_end() {
    let (_dir, root) = sandbox();
    let path = root.join("joined.mp3");
    // An Info header describing the first 50 frames of a longer stream.
    let mut data = mp3_silence(9, 128);
    data[21..25].copy_from_slice(b"Info");
    data[25..29].copy_from_slice(&1u32.to_be_bytes());
    data[29..33].copy_from_slice(&50u32.to_be_bytes());
    data.extend(mp3_silence(9, 128).repeat(500));
    fs::write(&path, data).unwrap();
    assert_eq!(mp3_total_frames(&path), Ok(500 * 1152));
}

#[test]
fn review_one_damaged_mp3_frame_does_not_end_the_track() {
    let (_dir, root) = sandbox();
    let path = root.join("damaged.mp3");
    let frame = mp3_silence(9, 128);
    let mut data = frame.repeat(400);
    // Corrupt only the side information of frame 200. Headers stay intact.
    let at = 200 * frame.len();
    data[at + 4..at + 21].fill(0xff);
    fs::write(&path, data).unwrap();
    let decoded = mp3_total_frames(&path);
    assert!(decoded.is_ok_and(|n| n >= 399 * 1152), "{decoded:?}");
}

#[test]
fn review_truncated_tail_and_id3v1_are_harmless() {
    let (_dir, root) = sandbox();
    let path = root.join("tail.mp3");
    let mut data = mp3_silence(9, 128).repeat(400);
    data.truncate(data.len() - 100);
    fs::write(&path, &data).unwrap();
    assert_eq!(mp3_total_frames(&path), Ok(399 * 1152));
    let mut data = mp3_silence(9, 128).repeat(400);
    data.extend(b"TAG");
    data.extend([0; 125]);
    fs::write(&path, &data).unwrap();
    assert_eq!(mp3_total_frames(&path), Ok(400 * 1152));
}

fn flac_with_picture(picture: usize) -> Vec<u8> {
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
    // 44.1 kHz, one channel, 16 bits, total samples, unknown MD5.
    out.extend(((44_100u64 << 44) | (15u64 << 36) | total).to_be_bytes());
    out.extend([0; 16]);
    let mut body = Vec::new();
    body.extend(3u32.to_be_bytes());
    body.extend(10u32.to_be_bytes());
    body.extend(b"image/jpeg");
    body.extend([0u8; 20]);
    body.extend((picture as u32).to_be_bytes());
    body.resize(body.len() + picture, 0x55);
    out.push(0x86);
    out.extend(&(body.len() as u32).to_be_bytes()[1..]);
    out.extend(body);
    for number in 0..frames {
        // Fixed 4096-sample block, stream rate, mono, 16-bit constant zero.
        let mut frame = vec![0xff, 0xf8, 0xc0, 0x08, number];
        frame.push(crc(&frame, 8, 0x07) as u8);
        frame.extend([0, 0, 0]);
        let check = crc(&frame, 16, 0x8005) as u16;
        frame.extend(check.to_be_bytes());
        out.extend(frame);
    }
    out
}

#[test]
fn review_flac_with_large_cover_still_plays() {
    let (_dir, root) = sandbox();
    let path = root.join("cover.flac");
    for size in [1000, 2 * 1024 * 1024 + 1] {
        fs::write(&path, flac_with_picture(size)).unwrap();
        assert_eq!(mp3_total_frames(&path), Ok(20 * 4096), "picture {size}");
    }
}

#[test]
fn review_removing_current_in_shuffle_never_offers_current_as_next() {
    let mut q = Queue::default();
    q.add(
        (1..=4)
            .map(|i| std::env::temp_dir().join(format!("{i}.wav")))
            .collect(),
    )
    .unwrap();
    q.toggle_shuffle();
    // Listen to 3, then 2. Remove 2 while it is current: 3 becomes current.
    q.select(3);
    q.select(2);
    q.remove(2);
    assert_eq!(q.current, Some(3));
    q.previous();
    assert_ne!(q.current, Some(3), "Previous restarted the current track");
    assert_ne!(
        q.up_next(),
        q.current,
        "the current track is queued as next"
    );
}

#[test]
#[ignore = "REVIEW_AUDIO=directory with locally encoded synthetic files"]
fn review_locally_encoded_files() {
    let dir = std::env::var_os("REVIEW_AUDIO").unwrap();
    let mut files: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    for path in files {
        let opened =
            decode(&path, 0).map(|d| (d.rate as usize, d.duration_ms, d.tags.title.clone()));
        let (rate, shown, title) = match opened {
            Ok(v) => v,
            Err(e) => {
                eprintln!("{:?}: open failed {e:?}", path.file_name().unwrap());
                continue;
            }
        };
        let result = mp3_total_frames(&path);
        let frames = result.as_ref().map_or_else(|e| e.0, |n| *n);
        eprintln!(
            "{:?}: title {title:?}, shown {shown:?} ms, played {} ms, {result:?}",
            path.file_name().unwrap(),
            frames * 1000 / rate
        );
    }
}

#[cfg(unix)]
#[test]
fn review_ordinary_unix_music_paths_are_accepted() {
    for path in [
        "/Users/lab/Music/R.E.M./Song.mp3",
        "/Users/lab/Music/Con/Song.mp3",
        "/Users/lab/Music/می\u{200c}خواهم.mp3",
        "/Users/lab/Music/👩\u{200d}🎤.mp3",
    ] {
        let result = input::validate(Path::new(path), input::AUDIO);
        eprintln!("{path}: {result:?}");
    }
    for path in [
        "/Users/lab/Music/R.E.M./Song.mp3",
        "/Users/lab/Music/می\u{200c}خواهم.mp3",
    ] {
        assert_eq!(input::validate(Path::new(path), input::AUDIO), Ok(()));
    }
}

#[test]
#[ignore = "REVIEW_AUDIO=directory with short synthetic files, runs for about 80 seconds"]
fn review_mutated_files_never_panic_or_stall() {
    let (_dir, root) = sandbox();
    let mut rng = fastrand::Rng::with_seed(7);
    let seeds: Vec<_> = fs::read_dir(std::env::var_os("REVIEW_AUDIO").unwrap())
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    let (mut runs, mut opened, mut panics) = (0, 0, 0);
    let mut slowest = Duration::ZERO;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(80) {
        let seed = &seeds[rng.usize(..seeds.len())];
        let mut data = fs::read(seed).unwrap();
        let header = rng.bool();
        for _ in 0..rng.usize(1..12) {
            let range = if header {
                data.len().min(400)
            } else {
                data.len()
            };
            let at = rng.usize(..range);
            data[at] = if rng.bool() { rng.u8(..) } else { 0xff };
        }
        let path = root.join(format!(
            "fuzz.{}",
            seed.extension().unwrap().to_str().unwrap()
        ));
        fs::write(&path, &data).unwrap();
        let at = Instant::now();
        let ms = if rng.bool() { 0 } else { rng.u64(..12_000) };
        let result = std::panic::catch_unwind(|| {
            let Ok(mut d) = decode(&path, ms) else {
                return false;
            };
            while let Ok(Some(_)) = d.next() {}
            true
        });
        slowest = slowest.max(at.elapsed());
        runs += 1;
        match result {
            Ok(ok) => opened += usize::from(ok),
            Err(_) => {
                panics += 1;
                fs::copy(
                    &path,
                    std::env::temp_dir().join(format!("review-panic-{panics}")),
                )
                .unwrap();
            }
        }
    }
    eprintln!("runs {runs} opened {opened} panics {panics} slowest {slowest:?}");
    assert_eq!(panics, 0);
}
