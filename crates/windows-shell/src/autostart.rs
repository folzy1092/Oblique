// SPDX-License-Identifier: GPL-3.0-or-later
//! Start with Windows: one value of the current user, as the reference has it.
use std::path::Path;
use windows_registry::{CURRENT_USER, Result};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// The Task Manager notes here which of them the person has switched off.
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const NAME: &str = "Oblique";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Autostart {
    Off,
    On,
    /// Switched off in Windows itself. Only the person may undo that there.
    Blocked,
}

fn command(program: &Path) -> String {
    format!("\"{}\"", program.display())
}

/// Read from Windows each time, because it can be changed there as well.
pub fn autostart(program: &Path) -> Autostart {
    read(RUN, APPROVED, program)
}

pub fn set_autostart(program: &Path, on: bool) -> std::io::Result<()> {
    write(RUN, program, on).map_err(|e| std::io::Error::from_raw_os_error(e.code().0))
}

fn read(run: &str, approved: &str, program: &Path) -> Autostart {
    let value = CURRENT_USER.open(run).and_then(|key| key.get_string(NAME));
    // Another folder means another copy of the program.
    if !value.is_ok_and(|value| value.eq_ignore_ascii_case(&command(program))) {
        return Autostart::Off;
    }
    let note = CURRENT_USER
        .open(approved)
        .and_then(|key| key.get_value(NAME));
    // An odd first byte says "disabled".
    match note.ok().and_then(|note| note.first().copied()) {
        Some(first) if first & 1 == 1 => Autostart::Blocked,
        _ => Autostart::On,
    }
}

fn write(run: &str, program: &Path, on: bool) -> Result<()> {
    let key = CURRENT_USER.create(run)?;
    if on {
        key.set_string(NAME, command(program))
    } else if key.get_type(NAME).is_ok() {
        key.remove_value(NAME)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_registry::Type;

    /// The real keys of the computer are left alone.
    #[test]
    fn only_this_program_is_switched_on_and_off() {
        let root = format!(r"Software\Oblique-test-{}", std::process::id());
        let (run, approved) = (format!(r"{root}\Run"), format!(r"{root}\Approved"));
        let program = Path::new(r"C:\Program files\Oblique\oblique.exe");
        let state = |program| read(&run, &approved, program);
        assert_eq!(state(program), Autostart::Off);
        write(&run, program, false).unwrap();
        write(&run, program, true).unwrap();
        assert_eq!(state(program), Autostart::On);
        let saved = CURRENT_USER.open(&run).unwrap().get_string(NAME).unwrap();
        assert_eq!(saved, r#""C:\Program files\Oblique\oblique.exe""#);
        assert_eq!(state(Path::new(r"D:\oblique.exe")), Autostart::Off);
        let note = CURRENT_USER.create(&approved).unwrap();
        for (first, expected) in [(2, Autostart::On), (3, Autostart::Blocked)] {
            let mut bytes = [0; 12];
            bytes[0] = first;
            note.set_bytes(NAME, Type::Bytes, &bytes).unwrap();
            assert_eq!(state(program), expected);
        }
        write(&run, program, false).unwrap();
        assert_eq!(state(program), Autostart::Off);
        CURRENT_USER.remove_tree(&root).unwrap();
    }
}
