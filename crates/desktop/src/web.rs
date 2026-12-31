// SPDX-License-Identifier: GPL-3.0-or-later
//! Addresses from messages. Another person has written them, so only pages and
//! e-mail leave Oblique, in the encoded form, and only after a click.
use std::{io, sync::mpsc};
use url::{Host, Url};

/// Windows takes no longer one.
const LONGEST: usize = 2048;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Address {
    url: Url,
    /// Its look can hide where it leads.
    pub doubtful: bool,
}

/// Letters which look like Latin ones.
const LIKE_LATIN: &str = "асеорхуіѕјӏһԁԛԝ";

fn foreign(label: &str) -> bool {
    label.starts_with("xn--")
}

/// The alphabet of a letter. None for a sign which can look like the end of
/// a name, also if it counts as a letter, and for whatever is not known here.
fn alphabet(c: char) -> Option<u8> {
    Some(match c {
        // Vowels of Hindi and Thai are not letters by themselves.
        '\u{900}'..='\u{963}' | '\u{966}'..='\u{96f}' | '\u{971}'..='\u{97f}' => 6,
        '\u{e01}'..='\u{e3a}' | '\u{e40}'..='\u{e4e}' | '\u{e50}'..='\u{e59}' => 7,
        // The apostrophe inside of Ukrainian words.
        '\u{2bc}' => 2,
        // These two look like a slash.
        'ノ' | '丿' => return None,
        c if !c.is_alphanumeric() => return None,
        ..='\u{24f}' | '\u{1e00}'..='\u{1eff}' => 0,
        '\u{370}'..='\u{3ff}' | '\u{1f00}'..='\u{1fff}' => 1,
        '\u{400}'..='\u{52f}' => 2,
        '\u{530}'..='\u{58f}' => 3,
        '\u{590}'..='\u{5ff}' => 4,
        '\u{600}'..='\u{6ff}' | '\u{750}'..='\u{77f}' => 5,
        '\u{10a0}'..='\u{10ff}' => 8,
        '\u{ac00}'..='\u{d7a3}' => 9,
        '々' | '\u{3041}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' => 10,
        _ => return None,
    })
}

/// Whether the name on the screen is the one which opens. The standard drops
/// blank letters without a word and turns others into new ones.
fn written(named: &str, host: &str) -> bool {
    let typed = named.rsplit('@').next().unwrap_or(named);
    let typed = typed.split(':').next().unwrap_or(typed);
    // A capital I among small letters is a small l for everybody who reads it.
    let mixed =
        |label: &str| label.contains(char::is_lowercase) && label.chars().skip(1).any(|c| c == 'I');
    let lower = typed.to_lowercase();
    !typed.split('.').any(mixed) && (lower == host || lower == idna::domain_to_unicode(host).0)
}

/// Whether a part of a name has only letters of one alphabet.
fn plain(label: &str) -> bool {
    let label = idna::domain_to_unicode(label).0;
    let neutral = |c: &char| c.is_ascii_digit() || matches!(c, '-' | '_');
    let mut letters = label.chars().filter(|c| !neutral(c)).map(alphabet);
    match letters.next() {
        Some(first) => first.is_some() && letters.all(|next| next == first),
        None => true,
    }
}

/// Whether a host in the encoded form can be taken for another one.
fn imitates(host: &str) -> bool {
    let labels = || host.trim_end_matches('.').rsplit('.');
    if !labels().all(plain) {
        return true;
    }
    let country = labels().next().unwrap_or_default();
    if !foreign(country) {
        return labels().any(foreign);
    }
    // A country with its own letters has names in these letters. In other
    // places they can imitate a known name.
    let shown = idna::domain_to_unicode(country).0;
    shown.chars().all(|c| LIKE_LATIN.contains(c))
}

impl Address {
    /// None if Oblique does not open it.
    pub fn page(text: &str) -> Option<Self> {
        let text = text.trim();
        // The parser would drop line breaks and tabs without a word.
        if text.is_empty() || text.contains(|c: char| c.is_control() || c.is_whitespace()) {
            return None;
        }
        // Another address can stand in the later parts of this one.
        let scheme = text.find("://").map(|end| &text[..end]);
        let whole = scheme.is_some_and(|scheme| !scheme.contains(['/', '?', '#']));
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
        // A computer can be written as one number, which tells nobody anything.
        let named = scheme
            .filter(|_| whole)
            .map_or(text, |scheme| &text[scheme.len() + 3..]);
        let named = named.split(['/', '?', '#', '\\']).next()?;
        let unclear = match url.host()? {
            Host::Ipv4(ip) => !named.contains(&ip.to_string()),
            Host::Ipv6(_) => false,
            Host::Domain(_) => imitates(host) || !written(named, host),
        };
        let doubtful = unclear || !url.username().is_empty() || url.password().is_some();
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

    /// The site as a person reads it, or nothing for e-mail. One which can
    /// mislead stays in the encoded form.
    pub fn site(&self) -> Option<String> {
        let host = self.url.host_str()?;
        Some(match idna::domain_to_unicode(host) {
            (shown, Ok(())) if !self.doubtful => shown,
            _ => host.to_owned(),
        })
    }

    /// Whether a text shows this address and no other one. A date can be read
    /// as a number of a computer.
    pub fn is(&self, text: &str) -> bool {
        Self::page(text).is_some_and(|shown| !shown.doubtful && shown.url == self.url)
    }
}

/// Whether an address is meant for neither a browser nor a mail program.
pub(crate) fn elsewhere(text: &str) -> bool {
    let Some((scheme, _)) = text.trim().split_once(':') else {
        return false;
    };
    let own = ["http", "https", "mailto"];
    scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-".contains(c))
        && !own.iter().any(|own| scheme.eq_ignore_ascii_case(own))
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
            (
                "example.org/login?next=https://example.com/a",
                "https://example.org/login?next=https://example.com/a",
            ),
            ("http://127.0.0.1:8080/", "http://127.0.0.1:8080/"),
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
            "javascript:alert(1)//://",
            "example.org:x/https://",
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
            // The same in the last part.
            "https://google.соm/",
            "https://google.со/",
            "https://gооgle.рф/",
            "http://2130706433/",
            "http://2130706433/?127.0.0.1",
            "http://0x7f.1/",
            "2130706433/?u=https://127.0.0.1/",
            // Blank letters, which the name of the site loses.
            "https://bank.ru\u{3164}\u{3164}.example.org/",
            "https://bank.ru\u{ffa0}\u{ffa0}.example.org/",
            "https://bank.ru\u{115f}\u{1160}.example.org/",
            "https://банк.рф\u{3164}\u{3164}.пример.рф/",
            "https://bank.ru\u{ad}.example.org/",
            // Letters which become other ones.
            "https://ſacebook.com/login",
            "https://bank.ru。example.org/",
            "https://%65xample.org/",
            // They look like a slash.
            "https://银行.中国ⳇ登录.例子.中国/",
            "https://银行.中国ノ登录.例子.中国/",
            // A capital I looks like a small l.
            "https://www.paypaI.com/",
            // Letters of two alphabets.
            "https://сбербαнк.рф/",
            "https://bank.example=login.example.org/",
        ] {
            assert!(page(text).unwrap().1, "{text}");
        }
        // Whatever looks like a slash here does not end the name of the site.
        for sign in
            "\u{2215}\u{2044}\u{29f8}\u{2571}\u{27cb}\u{3033}ノ丿\u{a7f7}\u{338}\u{337}".chars()
        {
            for (name, site) in [("банк.рф", "пример.рф"), ("банк.онлайн", "пример.онлайн")]
            {
                let text = format!("https://{name}{sign}вход.{site}/");
                assert!(page(&text).is_none_or(|(_, doubtful)| doubtful), "{text}");
            }
        }
        for text in [
            "https://xn--80aesfpebagmfblc0a.xn--p1ai/",
            "https://www.пример.укр/",
            "https://пример.онлайн/",
            "https://банк-24.рф/",
            "https://Example.ORG:443/",
            "https://Instagram.com/a",
            "https://IBM.com/",
            "https://ПРИМЕР.РФ/",
            "https://обʼєкт.укр/",
            "https://παράδειγμα.ελ/",
            "https://דוגמה.קום/",
            "https://مثال.مصر/",
            "https://हिन्दी.भारत/",
            "https://รถยนต์.ไทย/",
            "https://例子.中国/",
            "https://例え.コム/",
            "https://예시.한국/",
            "https://my_site.example.org/",
            "http://[::1]/",
        ] {
            assert!(!page(text).unwrap().1, "{text}");
        }
    }

    #[test]
    fn a_site_is_named_as_it_is_read() {
        let site = |text| Address::page(text).unwrap().site().unwrap();
        assert_eq!(site("https://WWW.Пример.рф/a"), "www.пример.рф");
        assert_eq!(site("https://gооgle.com/"), "xn--ggle-55da.com");
        assert_eq!(site("http://[::1]:80/"), "[::1]");
        for (text, wanted) in [
            ("tg://x", true),
            ("C:\\a", true),
            ("https://a b", false),
            ("MailTo:x", false),
            ("example.org:8080/x y", false),
            ("example.org/a b", false),
        ] {
            assert_eq!(elsewhere(text), wanted, "{text}");
        }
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
