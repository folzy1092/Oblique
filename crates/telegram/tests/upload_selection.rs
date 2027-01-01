// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline synthetic files only; this does not register an upload or send RPC.
#[path = "../src/upload_plan/selection.rs"]
mod selection;
use selection::{SelectionError as E, read_selected};
use std::{
    fs::{self, File, OpenOptions},
    io::{Seek, SeekFrom, Write},
    path::Path,
};
use tempfile::tempdir;

const LIMIT: usize = 256 * 1024;

fn source(directory: &Path, bytes: &[u8]) -> File {
    let path = directory.join("sample");
    fs::write(&path, bytes).unwrap();
    File::open(path).unwrap()
}

#[test]
fn reads_the_whole_selection_from_any_initial_position_up_to_the_limit() {
    for size in [1, 8191, 8192, 8193, LIMIT] {
        let directory = tempdir().unwrap();
        let data = (0..size).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        let mut file = source(directory.path(), &data);
        file.seek(SeekFrom::End(0)).unwrap();
        let snapshot = read_selected(file, || true).unwrap();
        assert_eq!(snapshot.as_slice(), &data);
    }
}

#[test]
fn empty_and_oversize_selections_do_not_yield_a_partial_buffer() {
    for (size, error) in [(0, E::Empty), (LIMIT + 1, E::TooLarge)] {
        let directory = tempdir().unwrap();
        let file = source(directory.path(), &vec![0; size]);
        assert_eq!(read_selected(file, || true).unwrap_err(), error);
    }
}

#[cfg(unix)]
#[test]
fn a_directory_handle_is_not_a_file_selection() {
    let directory = tempdir().unwrap();
    let handle = File::open(directory.path()).unwrap();
    assert_eq!(read_selected(handle, || true).unwrap_err(), E::NotRegular);
}

#[test]
fn revoking_permission_before_opened_bytes_or_during_either_pass_yields_nothing() {
    for limit in [0, 3, 10] {
        let directory = tempdir().unwrap();
        let input = source(directory.path(), &vec![13; 2 * 8192 + 1]);
        let mut calls = 0;
        let result = read_selected(input, || {
            calls += 1;
            calls <= limit
        });
        assert_eq!(result.unwrap_err(), E::NoLongerAllowed);
        assert_eq!(calls, limit + 1);
    }
}

#[test]
fn the_selected_open_handle_wins_over_a_replacement_at_the_same_name() {
    let directory = tempdir().unwrap();
    let file = source(directory.path(), b"selected");
    let path = directory.path().join("sample");
    fs::rename(&path, directory.path().join("original")).unwrap();
    fs::write(&path, b"unselected").unwrap();
    let bytes = read_selected(file, || true).unwrap();
    assert_eq!(format!("{bytes:?}"), "SelectedBytes([redacted])");
    assert_eq!(&bytes.into_buffer()[..], b"selected");
    assert_eq!(fs::read(path).unwrap(), b"unselected");
}

#[test]
fn a_growing_truncated_or_same_length_changed_file_is_not_published() {
    let data = vec![3; 3 * 8192];
    for new_length in [0, data.len(), data.len() + 1] {
        let directory = tempdir().unwrap();
        let file = source(directory.path(), &data);
        let mut position = file.try_clone().unwrap();
        let mut writer = OpenOptions::new()
            .write(true)
            .open(directory.path().join("sample"))
            .unwrap();
        let modified = writer.metadata().unwrap().modified().unwrap();
        let mut changed = false;
        let result = read_selected(file, || {
            if !changed && position.stream_position().unwrap() >= 8192 {
                changed = true;
                if new_length == data.len() {
                    // Alter bytes that have already been read, not bytes ahead.
                    writer.write_all(b"changed").unwrap();
                    // The byte comparison must not depend on clock resolution.
                    writer.set_modified(modified).unwrap();
                } else {
                    writer.set_len(new_length as u64).unwrap();
                }
            }
            true
        });
        assert!(changed);
        assert_eq!(result.unwrap_err(), E::Changed);
    }
}
