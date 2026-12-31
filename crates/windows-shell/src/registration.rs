// SPDX-License-Identifier: GPL-3.0-or-later
//! The name of the program for its notifications. Windows shows them only for
//! an identity which it knows. The installer makes it known with the shortcut
//! in the Start menu. An unpacked archive has none, so the program registers
//! itself in the way of Microsoft's toolkit for programs without a package.
use crate::IDENTITY;
use windows_registry::{CURRENT_USER, Result};

const PROGRAMS: &str = r"Software\Classes\AppUserModelId";
const NAME: &str = "DisplayName";
const PROGRAM: &str = "Oblique";

/// Only for the current user. There is no file with the icon alone, so Windows
/// is told only the name.
pub fn register_notifications() -> std::io::Result<()> {
    register(PROGRAMS).map_err(|e| std::io::Error::from_raw_os_error(e.code().0))
}

fn register(programs: &str) -> Result<()> {
    let path = format!(r"{programs}\{IDENTITY}");
    let known = CURRENT_USER
        .open(&path)
        .and_then(|key| key.get_string(NAME));
    if known.is_ok_and(|name| name == PROGRAM) {
        return Ok(());
    }
    CURRENT_USER.create(&path)?.set_string(NAME, PROGRAM)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real key of the computer is left alone.
    #[test]
    fn the_name_is_written_once_and_nothing_else_is_touched() {
        let root = format!(r"Software\Oblique-test-names-{}", std::process::id());
        let path = format!(r"{root}\{IDENTITY}");
        register(&root).unwrap();
        let key = CURRENT_USER.open(&path).unwrap();
        assert_eq!(key.get_string(NAME).unwrap(), PROGRAM);
        assert_eq!(key.values().unwrap().count(), 1);
        // An icon which somebody has chosen, and another program.
        let own = CURRENT_USER.create(&path).unwrap();
        own.set_string("IconUri", r"C:\synthetic.png").unwrap();
        let other = CURRENT_USER.create(format!(r"{root}\Other")).unwrap();
        other.set_string(NAME, "Other").unwrap();
        own.set_string(NAME, "Old").unwrap();
        for _ in 0..2 {
            register(&root).unwrap();
            assert_eq!(key.get_string(NAME).unwrap(), PROGRAM);
        }
        assert_eq!(key.get_string("IconUri").unwrap(), r"C:\synthetic.png");
        assert_eq!(other.get_string(NAME).unwrap(), "Other");
        CURRENT_USER.remove_tree(&root).unwrap();
    }
}
