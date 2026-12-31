// SPDX-License-Identifier: GPL-3.0-or-later
//! Whoever sends a file also chooses its name. It must not lead to another
//! folder, hide what the file is, or act by itself in the folder.
use unicode_segmentation::UnicodeSegmentation;

/// A system allows 255 bytes or 255 units of UTF-16, and « (99)» comes on top.
const CHARS: usize = 120;
const BYTES: usize = 200;
/// More letters behind the last dot are no extension.
const EXTENSION: usize = 16;

/// Explorer may read these, and an address in them, when it shows the folder.
/// Of others, such as `pif`, it never shows the ending, and `pif` is a program.
const LURES: &str = "lnk scf url library-ms searchconnector-ms search-ms theme themepack \
    deskthemepack pif website appref-ms shb shs";

/// Pictures, films, music, archives and documents. Everything else is only
/// shown in its folder: a list of programs would never be complete.
const OPENS: &str = "jpg jpeg jfif png gif webp bmp heic avif tif tiff \
    mp4 m4v mov mkv webm avi wmv mpg mpeg 3gp mp3 m4a ogg opus flac wav aac wma \
    zip 7z rar tar gz bz2 xz zst pdf txt csv log docx xlsx pptx odt ods odp rtf \
    epub fb2 djvu doc xls ppt";

fn listed(list: &str, end: &str) -> bool {
    list.split(' ').any(|known| known.eq_ignore_ascii_case(end))
}

/// Whether a click may open a file with this name on the disk. The type which
/// the sender names does not count.
pub fn opens(name: &str) -> bool {
    split(name).is_some_and(|(_, end)| listed(OPENS, end))
}

fn split(name: &str) -> Option<(&str, &str)> {
    name.rsplit_once('.')
        .filter(|(stem, end)| !stem.is_empty() && end.chars().count() <= EXTENSION)
}

/// The name which the disk gets. A second pass changes nothing.
pub fn stored_name(name: &str) -> String {
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = name
        .chars()
        .filter(|c| {
            // They turn the order of letters, so «gpj.exe» looks like «exe.jpg».
            !matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}')
        })
        .map(|c| match c {
            ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            // Letters which are as wide as a space and show as little.
            '\u{115f}' | '\u{1160}' | '\u{2800}' | '\u{3164}' | '\u{ffa0}' => ' ',
            c if c.is_control() || c.is_whitespace() => ' ',
            c => c,
        })
        .collect();
    let words: Vec<_> = name.split(' ').filter(|word| !word.is_empty()).collect();
    let name = words.join(" ");
    let mut name = match name.trim_matches(['.', ' ']) {
        "" => "file".to_owned(),
        name if device(name) => format!("_{name}"),
        name => name.to_owned(),
    };
    let end = name.rsplit_once('.').map_or("", |(_, end)| end);
    if listed(LURES, end) || class(end) || listed("desktop.ini autorun.inf", &name) {
        name.push_str(".download");
    }
    cut(name)
}

/// `{3050F4D8-…}`: Explorer may hide it and open the file as it says.
fn class(end: &str) -> bool {
    let number = end.strip_prefix('{').and_then(|end| end.strip_suffix('}'));
    number.is_some_and(|n| n.chars().all(|c| c == '-' || c.is_ascii_hexdigit()))
}

/// Windows takes these for devices, whatever follows the first dot. The same
/// list as in crates/migration/src/paths.rs.
fn device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default();
    let stem = stem.trim_end().to_uppercase();
    let port = |kind: &str| {
        let number = stem.strip_prefix(kind).unwrap_or_default();
        number.chars().count() == 1 && number.chars().all(|c| "0123456789¹²³".contains(c))
    };
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || port("COM")
        || port("LPT")
}

/// Leave out the middle, so that the last extension always shows.
fn cut(name: String) -> String {
    if name.chars().count() <= CHARS && name.len() <= BYTES {
        return name;
    }
    const MARK: char = '…';
    fn half<'a>(letters: impl Iterator<Item = &'a str>) -> usize {
        let (mut chars, mut bytes) = (0, 0);
        for letter in letters {
            chars += letter.chars().count();
            if chars > (CHARS - 1) / 2 || bytes + letter.len() > (BYTES - MARK.len_utf8()) / 2 {
                break;
            }
            bytes += letter.len();
        }
        bytes
    }
    let head = half(name.graphemes(true));
    let tail = name.len() - half(name.graphemes(true).rev());
    format!("{}{MARK}{}", &name[..head], &name[tail..])
}

/// `имя (2).pdf`, the same form as in MawGram. The first one is the name itself.
pub(crate) fn numbered(name: &str, number: u32) -> String {
    match split(name) {
        _ if number == 1 => name.to_owned(),
        Some((stem, end)) => format!("{stem} ({number}).{end}"),
        None => format!("{name} ({number})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every name must also survive a second pass unchanged.
    fn stored(name: &str) -> String {
        let once = stored_name(name);
        assert_eq!(stored_name(&once), once);
        assert!(once.chars().count() <= CHARS && once.len() <= BYTES);
        once
    }

    #[test]
    fn a_name_never_leads_to_another_folder() {
        for name in r"../../a.txt C:\Windows\a.txt /etc/a.txt x/..\a.txt".split(' ') {
            assert_eq!(stored(name), "a.txt");
        }
        for name in ["..", "a/", r"a\..", "", " . ", "\u{202e}\n"] {
            assert_eq!(stored(name), "file");
        }
    }

    #[test]
    fn letters_cannot_change_their_order_or_their_line() {
        assert_eq!(stored("Фото\u{202e}gpj.exe"), "Фотоgpj.exe");
        let marks = ['\u{61c}', '\u{200e}', '\u{200f}'].into_iter();
        for mark in marks
            .chain('\u{202a}'..='\u{202e}')
            .chain('\u{2066}'..='\u{2069}')
        {
            assert_eq!(stored(&format!("a{mark}b.txt")), "ab.txt");
        }
        assert_eq!(stored("a\r\nb\0\tc\u{2028}d\u{85}e.txt"), "a b c d e.txt");
        // Persian words and joined emoji need these.
        for name in ["می\u{200c}خواهم.txt", "👩\u{200d}💻\u{fe0f}.txt"] {
            assert_eq!(stored(name), name);
        }
    }

    #[test]
    fn signs_which_windows_refuses_become_an_underscore() {
        assert_eq!(stored(r#"a:b*c?d"e<f>g|h.txt"#), "a_b_c_d_e_f_g_h.txt");
    }

    #[test]
    fn dots_and_spaces_go_from_both_ends() {
        for name in [
            " . a.txt. . ",
            "a.txt\u{a0}",
            "...a.txt...",
            "\u{3000}a.txt ",
        ] {
            assert_eq!(stored(name), "a.txt");
        }
    }

    #[test]
    fn a_name_of_a_device_gets_an_underscore() {
        for name in "CON|nul.txt|COM¹|Prn.a.b|aux .txt|lpt0.x|conin$|CONOUT$.x".split('|') {
            assert_eq!(stored(name), format!("_{name}"));
        }
        for name in "COM COM10 CONTRACT.txt a.CON COMa.txt".split(' ') {
            assert_eq!(stored(name), name);
        }
    }

    #[test]
    fn spaces_do_not_push_the_extension_away() {
        for space in " \u{a0}\u{3000}\u{2800}\u{3164}\u{115f}\u{1160}\u{ffa0}\t".chars() {
            let name = format!("отчёт.pdf{}.exe", String::from(space).repeat(80));
            assert_eq!(stored(&name), "отчёт.pdf .exe");
        }
    }

    #[test]
    fn a_long_name_loses_its_middle_and_never_its_extension() {
        let fits = format!("{}.pdf", "a".repeat(116));
        assert_eq!(stored(&fits), fits);
        let name = stored(&format!("отчёт.pdf{}.exe", "a".repeat(112)));
        assert_eq!(name.chars().count(), 119);
        assert!(name.starts_with("отчёт.pdfa") && name.ends_with("a.exe"));
        // 120 letters, but 236 bytes.
        let name = stored(&format!("{}.pdf", "я".repeat(116)));
        assert!(name.contains("я…я") && name.ends_with("я.pdf") && name.len() > 190);
        let end = "🟡".repeat(16);
        assert!(stored(&format!("{}.{end}", "ю".repeat(300))).ends_with(&format!("ю.{end}")));
    }

    #[test]
    fn a_letter_is_never_cut_in_two() {
        for letter in ["и\u{306}", "👩\u{200d}👩\u{200d}👧", "🇺🇦", "🟡"] {
            for before in 0..4 {
                let name = format!("{}{}.pdf", "b".repeat(before), letter.repeat(90));
                let name = stored(&name);
                let (head, tail) = name.split_once('…').unwrap();
                assert_eq!(head[before..].replace(letter, ""), "");
                assert_eq!(tail.replace(letter, ""), ".pdf");
                assert!(head.len() > 70 && tail.len() > 70);
            }
        }
        // One letter with 300 accents. Nothing of it can stay.
        assert_eq!(stored(&format!("a{}", "\u{301}".repeat(300))), "…");
    }

    #[test]
    fn files_which_act_in_the_folder_are_put_to_sleep() {
        let names = "a.lnk a.SCF a.url a.library-ms a.searchConnector-ms a.search-ms a.theme \
            a.themepack a.deskthemepack договор.pdf.pif a.website a.appref-ms a.shb a.shs \
            a.txt.{3050F4D8-98B5-11cf-BB82-00AA00BDCE0B}";
        for name in names.split(' ').chain(["Desktop.INI", "autorun.inf"]) {
            assert_eq!(stored(name), format!("{name}.download"));
        }
        for name in [
            "a.lnk.txt",
            "my desktop.ini",
            "lnk",
            "a.ini",
            "a.{draft}",
            "{1}",
        ] {
            assert_eq!(stored(name), name);
        }
        for end in ["lnk", "{3050F4D8-98B5-11cf-BB82-00AA00BDCE0B}"] {
            let long = stored(&format!("{}.{end}", "я".repeat(300)));
            assert!(long.ends_with(&format!("я.{end}.download")));
        }
    }

    #[test]
    fn the_number_stands_before_the_extension() {
        for (name, second) in [
            ("имя.pdf", "имя (2).pdf"),
            ("a.tar.gz", "a.tar (2).gz"),
            ("имя", "имя (2)"),
            ("a.1234567890123456", "a (2).1234567890123456"),
            ("a.12345678901234567", "a.12345678901234567 (2)"),
        ] {
            assert_eq!(numbered(name, 1), name);
            assert_eq!(numbered(name, 2), second);
        }
        // Units of UTF-16 and bytes: no system allows more than 255.
        assert!(CHARS * 2 + " (99)".len() <= 255 && BYTES + " (99)".len() <= 255);
    }

    #[test]
    fn only_known_harmless_kinds_open() {
        for end in OPENS.split(' ') {
            assert!(opens(&format!("a.exe.{}", end.to_uppercase())), "{end}");
        }
        let names = "a.exe a.pdf.exe a.EXE a pdf a. a.pdf. a.html a.svg a.xml a.m3u a.iso a.docm \
            a.lnk a.js a.pdf.download";
        for name in names.split(' ').chain(["", "a.pdf "]) {
            assert!(!opens(name), "{name}");
        }
    }
}
