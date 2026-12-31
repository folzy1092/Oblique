// SPDX-License-Identifier: GPL-3.0-or-later
//! Addresses from messages. Another person has written them, so only pages and
//! e-mail leave Oblique, in the encoded form, and only after a click.
use std::{io, sync::mpsc};
use url::Url;

/// Windows takes no longer one.
const LONGEST: usize = 2048;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Address {
    url: Url,
    /// Its look can hide where it leads.
    pub doubtful: bool,
}

impl Address {
    /// None if Oblique does not open it.
    pub fn page(text: &str) -> Option<Self> {
        let text = text.trim();
        // The parser would drop line breaks and tabs without a word.
        if text.is_empty() || text.contains(|c: char| c.is_control() || c.is_whitespace()) {
            return None;
        }
        let whole = text.contains("://");
        let url = if whole {
            Url::parse(text)
        } else if let Some(mail) = strip(text, "mailto:") {
            return Self::mail(mail.split('?').next()?);
        } else {
            // Without a scheme, as Telegram also finds them in a text.
            Url::parse(&format!("https://{text}"))
        }
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))?;
        // A single name without a scheme is a word, or a drive of Windows.
        let host = url
            .host_str()
            .filter(|host| !host.is_empty() && (whole || host.contains('.')))?;
        // A country with its own letters has only names in these letters. In
        // other places they can imitate a known name.
        let foreign = |label: &str| label.starts_with("xn--");
        let mut labels = host.trim_end_matches('.').rsplit('.');
        let country = labels.next().is_some_and(foreign);
        let doubtful = !country && labels.any(foreign)
            || !url.username().is_empty()
            || url.password().is_some();
        Self::short(url, doubtful)
    }

    pub fn mail(text: &str) -> Option<Self> {
        let (name, host) = text.trim().split_once('@')?;
        let simple = |part: &str, more: &str| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || more.contains(c))
        };
        if !simple(name, "._%+-") || !simple(host, ".-") {
            return None;
        }
        let url = Url::parse(&format!("mailto:{name}@{host}")).ok()?;
        Self::short(url, false)
    }

    fn short(mut url: Url, doubtful: bool) -> Option<Self> {
        // The standard leaves these two in the later parts of an address.
        let rest = |part: &str| part.replace('`', "%60").replace('\\', "%5C");
        if let Some(query) = url.query().map(rest) {
            url.set_query(Some(&query));
        }
        if let Some(fragment) = url.fragment().map(rest) {
            url.set_fragment(Some(&fragment));
        }
        // The parser lets a quotation mark into the name of a site.
        let encoded = |b: u8| b.is_ascii_graphic() && !b"\"<>`\\".contains(&b);
        let fits = url.as_str().len() <= LONGEST && url.as_str().bytes().all(encoded);
        fits.then_some(Self { url, doubtful })
    }

    pub fn as_str(&self) -> &str {
        self.url.as_str()
    }

    /// The site, or nothing for e-mail.
    pub fn site(&self) -> Option<&str> {
        self.url.host_str()
    }

    /// Whether a text shows this address and no other one.
    pub fn is(&self, text: &str) -> bool {
        Self::page(text).is_some_and(|shown| shown.url == self.url)
    }
}

fn strip<'a>(text: &'a str, scheme: &str) -> Option<&'a str> {
    let head = text.get(..scheme.len())?;
    head.eq_ignore_ascii_case(scheme)
        .then(|| &text[scheme.len()..])
}

/// Hands the address to the program which the person has chosen in the system.
/// This can take a while, so the answer comes later.
pub(crate) fn open(address: &Address, wake: impl FnOnce() + Send + 'static) -> Opening {
    let (tx, answer) = mpsc::channel();
    let address = address.as_str().to_owned();
    std::thread::spawn(move || {
        let _ = tx.send(launch(&address).is_ok());
        wake();
    });
    Opening(answer)
}

pub(crate) struct Opening(mpsc::Receiver<bool>);

impl Opening {
    /// None while the system still works on it.
    pub fn done(&self) -> Option<bool> {
        match self.0.try_recv() {
            Ok(done) => Some(done),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(false),
        }
    }
}

#[cfg(windows)]
fn launch(address: &str) -> io::Result<()> {
    oblique_windows_shell::open_address(address)
}

#[cfg(not(windows))]
fn launch(address: &str) -> io::Result<()> {
    use std::process::{Command, Stdio};
    let program = if cfg!(target_os = "macos") {
        "/usr/bin/open"
    } else {
        "xdg-open"
    };
    // The address begins with its scheme, so it is never an option.
    let status = Command::new(program)
        .arg(address)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::ErrorKind::Other.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(text: &str) -> Option<(String, bool)> {
        Address::page(text).map(|a| (a.as_str().to_owned(), a.doubtful))
    }

    #[test]
    fn only_pages_and_mail_are_opened() {
        for (text, wanted) in [
            ("https://example.org/a?b=c#d", "https://example.org/a?b=c#d"),
            ("HTTP://Example.ORG", "http://example.org/"),
            (
                "example.org/путь",
                "https://example.org/%D0%BF%D1%83%D1%82%D1%8C",
            ),
            ("example.org:8080/x", "https://example.org:8080/x"),
            ("www.пример.рф", "https://www.xn--e1afmkfd.xn--p1ai/"),
            ("t.me/durov", "https://t.me/durov"),
            ("mailto:name@example.org", "mailto:name@example.org"),
            (
                "MAILTO:a@b.org?subject=x&attach=/etc/passwd",
                "mailto:a@b.org",
            ),
        ] {
            assert_eq!(page(text), Some((wanted.to_owned(), false)), "{text}");
        }
        for text in [
            "",
            " ",
            "javascript:alert(1)",
            "file:///C:/Windows/System32/calc.exe",
            "file://server/share/run.exe",
            "data:text/html,x",
            "tg://resolve?domain=durov",
            "ms-settings:privacy",
            "search-ms:query=x",
            "vscode://file/x",
            "https://",
            "https:///",
            "https://exa mple.org",
            "https://example.org/\nx",
            "https://exam\tple.org/",
            "https://[::1",
            "mailto:",
            "mailto:a b@example.org",
            "mailto:\"x\"@example.org",
            "C:\\Windows\\calc.exe",
            "\\\\server\\share",
        ] {
            assert_eq!(page(text), None, "{text}");
        }
        assert_eq!(page(&format!("example.org/{}", "a".repeat(LONGEST))), None);
    }

    /// The program for pages gets the address between quotation marks.
    #[test]
    fn nothing_in_an_address_ends_a_quotation() {
        for part in ["/", "?", "#"] {
            let text = format!("https://example.org{part}a\"--run=\"calc<>`\\b");
            let (url, _) = page(&text).unwrap();
            assert!(!url.contains(['"', '<', '>', '`', ' ', '\\']), "{url}");
        }
        assert_eq!(page("https://exam\"ple.org/"), None);
    }

    #[test]
    fn an_address_which_can_mislead_is_doubtful() {
        for text in [
            "https://google.com@example.org/",
            "https://user:word@example.org/",
            // Cyrillic letters in a Latin name.
            "https://gооgle.com/",
            "https://аррӏе.com/",
            "https://sub.пример.com/",
        ] {
            assert!(page(text).unwrap().1, "{text}");
        }
        assert!(!page("https://xn--80aesfpebagmfblc0a.xn--p1ai/").unwrap().1);
    }

    #[test]
    fn mail_is_only_a_simple_name() {
        let mail = |text| Address::mail(text).map(|a| a.as_str().to_owned());
        assert_eq!(
            mail("a.b+c@example.org").unwrap(),
            "mailto:a.b+c@example.org"
        );
        for text in [
            "a",
            "@",
            "a@",
            "@b",
            "a@b?cc=c@d",
            "a@b&x",
            "a@b c",
            "a@b@c",
            "а@b",
        ] {
            assert_eq!(mail(text), None, "{text}");
        }
        assert_eq!(Address::mail("a@b.org").unwrap().site(), None);
    }

    #[test]
    fn a_text_is_compared_with_the_address_behind_it() {
        let a = Address::page("https://example.org/a").unwrap();
        assert!(a.is("example.org/a") && a.is("https://example.org/a"));
        for other in [
            "example.org",
            "http://example.org/a",
            "example.com/a",
            "here",
        ] {
            assert!(!a.is(other), "{other}");
        }
    }
}
