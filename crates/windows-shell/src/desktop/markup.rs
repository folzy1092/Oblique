// SPDX-License-Identifier: GPL-3.0-or-later
//! The document which describes a notification to Windows. Everything that
//! people wrote is only text in it.

/// One notification. `key` is its name for removal and for the answer, `turn`
/// the version of it which the answer is about.
#[derive(Clone, Debug)]
pub struct Toast {
    pub key: u64,
    pub turn: u64,
    pub title: String,
    pub text: String,
    pub more: Option<String>,
    /// Without it only the notification list changes.
    pub popup: bool,
    pub sound: bool,
    /// Seconds after which Windows removes it, even without this program.
    pub expires: Option<u32>,
    /// The time to show with it, written as in RFC 3339. Without it Windows
    /// takes the time of the last correction.
    pub sent: Option<String>,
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
    let sent = toast.sent.as_deref().map(escaped).unwrap_or_default();
    let sent = match sent.as_str() {
        "" => String::new(),
        sent => format!(r#" displayTimestamp="{sent}""#),
    };
    format!(
        r#"<toast{sent}><visual><binding template="ToastGeneric">{lines}</binding></visual>{audio}</toast>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_people_write_stays_text() {
        let toast = Toast {
            key: 1,
            turn: 1,
            title: "<image src='x'/>".into(),
            text: "a & b\u{0}\u{8}\u{ffff}\n\"c\"".into(),
            more: None,
            popup: true,
            sound: false,
            expires: None,
            sent: None,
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
            turn: 1,
            title: "Анна".into(),
            text: "Привет".into(),
            more: Some("Новых сообщений: 2".into()),
            popup: true,
            sound: true,
            expires: None,
            sent: None,
        };
        let loud = markup(&toast);
        assert!(loud.contains("Notification.IM") && !loud.contains("silent"));
        assert_eq!(loud.matches("<text>").count(), 3);
        toast.sound = false;
        assert!(markup(&toast).contains(r#"<audio silent="true"/>"#));
    }

    #[test]
    fn a_correction_keeps_the_time_of_the_message() {
        let mut toast = Toast {
            key: 1,
            turn: 2,
            title: "Анна".into(),
            text: "Привет".into(),
            more: None,
            popup: false,
            sound: false,
            expires: None,
            sent: Some("2026-12-31T10:00:00Z".into()),
        };
        let start = r#"<toast displayTimestamp="2026-12-31T10:00:00Z"><visual>"#;
        assert!(markup(&toast).starts_with(start));
        toast.sent = None;
        assert!(markup(&toast).starts_with("<toast><visual>"));
    }
}
