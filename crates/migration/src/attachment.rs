//! A single explicit text export. This entry point has no session access.
//! The destination comes from a native picker, never a remote file name.
use crate::{
    Error,
    export::{check_destination, publish_bytes_if},
};
use std::path::Path;

/// Everything about the destination that is known before the download.
pub fn check_text_destination(path: &Path) -> Result<(), Error> {
    plain_name(path)?;
    check_destination(path, "txt")
}

fn plain_name(path: &Path) -> Result<(), Error> {
    if !path.is_absolute()
        || !path.file_stem().and_then(|s| s.to_str()).is_some_and(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.trim() == s
                && s.chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ' '))
        })
    {
        return Err(Error::UnsafePath);
    }
    Ok(())
}

pub fn export_text_attachment(
    path: &Path,
    bytes: &[u8],
    allowed: impl Fn() -> bool,
) -> Result<(), Error> {
    plain_name(path)?;
    if bytes.len() > 256 * 1024 {
        return Err(Error::TooLarge);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| Error::Malformed)?;
    if text.is_empty()
        || text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(Error::Malformed);
    }
    publish_bytes_if(path, "txt", bytes, allowed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn text_only_fresh_local_destinations_with_live_consent() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let root = dir.path().canonicalize().unwrap();
        #[cfg(not(unix))]
        let root = dir.path().to_path_buf();
        let path = root.join("Заметки.txt");
        for bad in [
            "a.cmd",
            "a.txt.exe",
            "NUL.txt",
            "../bad.txt",
            "tdata/a.txt",
            "a:stream.txt",
            "bad\u{202e}.txt",
            "a.js.txt",
        ] {
            let bad = root.join(bad);
            let refusal = export_text_attachment(&bad, b"one", || true);
            assert!(refusal.is_err());
            assert_eq!(check_text_destination(&bad), refusal);
        }
        for bad in [b"".as_slice(), &[0xff], &[0], &vec![0; 256 * 1024 + 1]] {
            assert!(export_text_attachment(&path, bad, || true).is_err());
        }
        assert_eq!(
            export_text_attachment(&path, b"a", || false),
            Err(Error::Cancelled)
        );
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        let text = "Строка 1\nСтрока 2\n";
        assert_eq!(check_text_destination(&path), Ok(()));
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        export_text_attachment(&path, text.as_bytes(), || true).unwrap();
        assert_eq!(check_text_destination(&path), Err(Error::ExportExists));
        assert_eq!(
            check_text_destination(&root.join("нет/Заметки.txt")),
            Err(Error::Missing)
        );
        assert_eq!(
            export_text_attachment(&path, b"two", || true),
            Err(Error::ExportExists)
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        #[cfg(unix)]
        {
            let link = root.join("folder");
            std::os::unix::fs::symlink(&root, &link).unwrap();
            assert!(export_text_attachment(&link.join("second.txt"), b"two", || true).is_err());
            assert!(check_text_destination(&link.join("second.txt")).is_err());
            assert!(!root.join("second.txt").exists());
            use std::os::unix::fs::PermissionsExt;
            // A folder without write access. The superuser may still write.
            let closed = root.join("closed");
            fs::create_dir(&closed).unwrap();
            fs::set_permissions(&closed, fs::Permissions::from_mode(0o500)).unwrap();
            let target = closed.join("a.txt");
            let checked = check_text_destination(&target);
            assert_eq!(checked, export_text_attachment(&target, b"a", || true));
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
}
