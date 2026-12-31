// SPDX-License-Identifier: GPL-3.0-or-later
//! The document which describes a notification to Windows. Everything that
//! people wrote is only text in it.

/// One notification. `key` is its name for removal and for the answer.
#[derive(Clone, Debug)]
pub struct Toast {
    pub key: u64,
    pub title: String,
    pub text: String,
    pub more: Option<String>,
    /// Without it only the notification list changes.
    pub popup: bool,
    pub sound: bool,
}

/// XML 1.0 has no way to write most control characters.
fn allowed(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | ' '..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..)
}

fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars().filter(|c| allowed(*c)) {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

pub fn markup(toast: &Toast) -> String {
    let lines = [Some(&toast.title), Some(&toast.text), toast.more.as_ref()];
    let lines: String = lines
        .into_iter()
        .flatten()
        .map(|line| format!("<text>{}</text>", escaped(line)))
        .collect();
    let audio = if toast.sound {
        r#"<audio src="ms-winsoundevent:Notification.IM"/>"#
    } else {
        r#"<audio silent="true"/>"#
    };
    format!(
        r#"<toast><visual><binding template="ToastGeneric">{lines}</binding></visual>{audio}</toast>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_people_write_stays_text() {
        let toast = Toast {
            key: 1,
            title: "<image src='x'/>".into(),
            text: "a & b\u{0}\u{8}\u{ffff}\n\"c\"".into(),
            more: None,
            popup: true,
            sound: false,
        };
        let xml = markup(&toast);
        assert!(xml.contains("<text>&lt;image src=&apos;x&apos;/&gt;</text>"));
        assert!(xml.contains("<text>a &amp; b\n&quot;c&quot;</text>"));
        assert_eq!(xml.matches("<text>").count(), 2);
        assert!(!xml.contains("<image") && !xml.contains("<action"));
    }

    #[test]
    fn sound_is_named_or_forbidden() {
        let mut toast = Toast {
            key: 1,
            title: "Анна".into(),
            text: "Привет".into(),
            more: Some("Новых сообщений: 2".into()),
            popup: true,
            sound: true,
        };
        let loud = markup(&toast);
        assert!(loud.contains("Notification.IM") && !loud.contains("silent"));
        assert_eq!(loud.matches("<text>").count(), 3);
        toast.sound = false;
        assert!(markup(&toast).contains(r#"<audio silent="true"/>"#));
    }
}
