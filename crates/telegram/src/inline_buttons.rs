// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded presentation of a currently received inline keyboard.
//! No RPC address or auth payload in the display projection. Ordinary text callback bytes are retained
//! only in bounded zeroizing row memory for an explicit local copy action.
use crate::{
    MessageId, PeerId,
    bot_callback::{self, Intent, Key, Seal},
    content::Restriction,
};
use grammers_client::tl::{enums as e, types as t};
use std::sync::Arc;
use zeroize::Zeroizing;

const ROWS: usize = 8;
const BUTTONS: usize = 6;
const LABEL: usize = 120;
const URL: usize = 512;

#[derive(Clone, PartialEq, Eq)]
pub struct Keyboard {
    rows: Box<[Box<[Button]>]>,
    partial: bool,
}

impl Keyboard {
    /// Offline synthetic fixture for the actual desktop lab, not a network fallback.
    #[cfg(feature = "lab")]
    pub fn lab() -> Self {
        Self {
            rows: vec![
                vec![
                    Button {
                        label: "Открыть".into(),
                        effect: Effect::WebLink {
                            target: "example.test".into(),
                            redacted: true,
                        },
                        copy: CallbackCopy::None,
                        action: None,
                    },
                    Button {
                        label: "Далее".into(),
                        effect: Effect::HiddenCallback,
                        copy: CallbackCopy::Text(CallbackText(Zeroizing::new(
                            b"confirm:123".to_vec(),
                        ))),
                        action: None,
                    },
                ]
                .into_boxed_slice(),
            ]
            .into_boxed_slice(),
            partial: false,
        }
    }

    /// Synthetic ordinary callback with a real typed opaque seal; no RPC.
    #[cfg(feature = "lab")]
    pub fn lab_callback(peer: PeerId, message: MessageId) -> Self {
        let buttons = [
            ("Далее", b"confirm:123".as_slice()),
            ("Назад", b"page:back".as_slice()),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, (title, data))| {
            let raw = t::KeyboardInlineButton {
                style: None,
                text: title.into(),
                r#type: e::InlineButtonType::Callback(t::InlineButtonTypeCallback {
                    requires_password: false,
                    data: data.to_vec(),
                }),
            };
            button_at(&raw, 0, index, Some((peer, message)))
        })
        .collect::<Vec<_>>()
        .into_boxed_slice();
        Self {
            rows: vec![buttons].into_boxed_slice(),
            partial: false,
        }
    }

    pub fn rows(&self) -> &[Box<[Button]>] {
        &self.rows
    }

    pub fn partial(&self) -> bool {
        self.partial
    }

    /// Account for all bounded allocations in the existing timeline budget.
    pub(crate) fn heap_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + std::mem::size_of_val(&*self.rows)
            + self
                .rows
                .iter()
                .map(|row| {
                    std::mem::size_of_val(&**row)
                        + row
                            .iter()
                            .map(|button| {
                                button.label.len()
                                    + button.copy.heap_bytes()
                                    + match &button.effect {
                                        Effect::WebLink { target, .. }
                                        | Effect::CallbackCommand(target) => target.len(),
                                        _ => 0,
                                    }
                            })
                            .sum::<usize>()
                })
                .sum::<usize>()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Button {
    label: Box<str>,
    effect: Effect,
    copy: CallbackCopy,
    action: Option<Seal>,
}

/// Private transient callback text. No Debug/Serde or raw value in hover.
#[derive(Clone)]
struct CallbackText(Zeroizing<Vec<u8>>);
impl PartialEq for CallbackText {
    fn eq(&self, other: &Self) -> bool {
        self.0.as_slice() == other.0.as_slice()
    }
}
impl Eq for CallbackText {}

#[derive(Clone, PartialEq, Eq)]
enum CallbackCopy {
    None,
    Text(CallbackText),
    Unsupported,
}
impl CallbackCopy {
    fn heap_bytes(&self) -> usize {
        match self {
            Self::Text(t) => t.0.capacity(),
            _ => 0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CallbackCopyKind {
    None,
    Text,
    Unsupported,
}

impl Button {
    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn effect(&self) -> &Effect {
        &self.effect
    }

    pub fn callback_copy_kind(&self) -> CallbackCopyKind {
        match &self.copy {
            CallbackCopy::None => CallbackCopyKind::None,
            CallbackCopy::Text(_) => CallbackCopyKind::Text,
            CallbackCopy::Unsupported => CallbackCopyKind::Unsupported,
        }
    }

    /// An exact ordinary action exists independently of local UTF-8 copying.
    /// Password, URL, payment, game and all other button variants have none.
    pub fn callback_available(&self) -> bool {
        self.action.is_some()
    }

    pub fn callback_intent(&self, key: Key) -> Option<Intent> {
        Intent::new(key, self.action.as_ref()?)
    }

    /// Local clipboard only after an explicit current-row UI authorization.
    /// No replacement characters or Base64 presented as original data.
    pub fn callback_copy_text(&self) -> Option<&str> {
        match &self.copy {
            CallbackCopy::Text(t) => std::str::from_utf8(&t.0).ok(),
            _ => None,
        }
    }
}

/// A display description, not a clickable URL or a serializable bot request.
/// In particular, auth, copy and other sensitive actions contain no underlying
/// payload in the display description; ordinary callback copy is separate.
#[derive(Clone, PartialEq, Eq)]
pub enum Effect {
    WebLink { target: Box<str>, redacted: bool },
    HiddenLink,
    CallbackCommand(Box<str>),
    HiddenCallback,
    Authorization,
    MiniApp,
    InlineQuery,
    Copy,
    Game,
    Payment,
    UserProfile,
    Disabled,
}

fn label(value: &str) -> Box<str> {
    let mut out = String::new();
    for ch in value.chars() {
        let c = if ch.is_control()
            || matches!(ch, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        {
            '�'
        } else {
            ch
        };
        if out.len() + c.len_utf8() > LABEL {
            break;
        }
        out.push(c);
    }
    if out.trim().is_empty() {
        return "Кнопка".into();
    }
    out.into_boxed_str()
}

/// A conservative deny-list in addition to the allow-list below. Do not
/// infer that an arbitrary callback or URL path is non-sensitive.
fn sensitive(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    [
        "auth",
        "token",
        "secret",
        "password",
        "passwd",
        "session",
        "otp",
        "login",
        "signin",
        "sign-in",
        "reset",
        "verify",
        "verification",
        "credential",
        "apikey",
        "api_key",
        "code=",
        "signature",
        "sig=",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn opaque(part: &str) -> bool {
    part.len() > 24
        || (part.len() >= 5 && part.bytes().all(|c| c.is_ascii_digit()))
        || (part.len() >= 12
            && part.bytes().any(|c| c.is_ascii_digit())
            && part.bytes().all(|c| c.is_ascii_alphanumeric()))
        || sensitive(part)
}

/// Project only a bounded HTTP/S domain suffix, not a navigable URL.
/// All paths, query/fragment values, port and subdomains are omitted. No
/// credentials, unusual schemes, non-ASCII authorities or opaque tail labels.
/// The result is not passed to an external browser.
fn link(value: &str) -> Effect {
    if value.len() > URL
        || !value.is_ascii()
        || value
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace() || b == b'\\')
    {
        return Effect::HiddenLink;
    }
    let Some((scheme, rest)) = value.split_once("://") else {
        return Effect::HiddenLink;
    };
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return Effect::HiddenLink;
    }
    let boundary = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..boundary];
    if authority.is_empty()
        || authority.len() > 253
        || !authority
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b':'))
        || authority.matches(':').count() > 1
    {
        return Effect::HiddenLink;
    }
    let (host, port) = authority
        .split_once(':')
        .map_or((authority, None), |(h, p)| (h, Some(p)));
    if port.is_some_and(|p| p.is_empty() || p.parse::<u16>().is_err()) {
        return Effect::HiddenLink;
    }
    let labels: Vec<_> = host.split('.').collect();
    if labels.len() < 2
        || labels
            .iter()
            .any(|p| p.is_empty() || p.starts_with('-') || p.ends_with('-'))
        || !labels
            .last()
            .is_some_and(|p| p.bytes().all(|b| b.is_ascii_alphabetic()))
    {
        return Effect::HiddenLink;
    }
    // Never project a bearer path, query, fragment, credentials or opaque
    // subdomain. Without a trusted public-suffix database this is explicitly
    // a domain suffix, not a verified registrable domain or full origin.
    let tail = &labels[labels.len() - 2..];
    if tail.iter().any(|p| {
        opaque(p)
            || p.to_ascii_lowercase().starts_with("xn--")
            || p.bytes().any(|b| b.is_ascii_digit())
    }) {
        return Effect::HiddenLink;
    }
    let target = format!(
        "{}.{}",
        tail[0].to_ascii_lowercase(),
        tail[1].to_ascii_lowercase()
    );
    let redacted = labels.len() > 2 || port.is_some() || !matches!(&rest[boundary..], "" | "/");
    Effect::WebLink {
        target: target.into_boxed_str(),
        redacted,
    }
}

fn callback(data: &[u8], password: bool) -> Effect {
    if password {
        return Effect::HiddenCallback;
    }
    // Exact, finite human-control vocabulary; no arbitrary suffix, numeric
    // ID, protocol payload, binary bytes, token or account information.
    const COMMANDS: &[&[u8]] = &[
        b"menu",
        b"next",
        b"prev",
        b"previous",
        b"back",
        b"cancel",
        b"yes",
        b"no",
        b"help",
        b"stop",
        b"skip",
        b"info",
        b"settings",
        b"close",
        b"more",
        b"less",
        b"up",
        b"down",
        b"refresh",
        b"home",
        b"menu:next",
        b"menu:back",
        b"page:next",
        b"page:prev",
        b"page:back",
    ];
    let Some(command) = COMMANDS.iter().find(|c| **c == data) else {
        return Effect::HiddenCallback;
    };
    let text = std::str::from_utf8(command).expect("fixed ASCII control");
    Effect::CallbackCommand(text.into())
}

fn copy_callback(data: &[u8], password: bool) -> CallbackCopy {
    if password || data.is_empty() || data.len() > 64 {
        return CallbackCopy::None;
    }
    // Windows UTF-16 clipboard strings cannot faithfully carry embedded NUL.
    if std::str::from_utf8(data).is_err() || data.contains(&0) {
        return CallbackCopy::Unsupported;
    }
    CallbackCopy::Text(CallbackText(Zeroizing::new(data.to_vec())))
}

fn button(raw: &t::KeyboardInlineButton) -> Button {
    use e::InlineButtonType as B;
    let effect = match &raw.r#type {
        B::Url(u) => link(&u.url),
        B::Callback(c) => callback(&c.data, c.requires_password),
        B::UrlAuth(_) | B::InputInlineButtonTypeUrlAuth(_) => Effect::Authorization,
        B::WebView(_) => Effect::MiniApp,
        B::SwitchInline(_) => Effect::InlineQuery,
        B::Copy(_) => Effect::Copy,
        B::Game => Effect::Game,
        B::Buy => Effect::Payment,
        B::UserProfile(_) | B::InputInlineButtonTypeUserProfile(_) => Effect::UserProfile,
        B::Disabled => Effect::Disabled,
    };
    let copy = match &raw.r#type {
        B::Callback(c) => copy_callback(&c.data, c.requires_password),
        _ => CallbackCopy::None,
    };
    Button {
        label: label(&raw.text),
        effect,
        copy,
        action: None,
    }
}

fn button_at(
    raw: &t::KeyboardInlineButton,
    row: usize,
    column: usize,
    source: Option<(PeerId, MessageId)>,
) -> Button {
    let mut button = button(raw);
    if let Some((peer, message)) = source {
        button.action = Seal::new(peer, message, row, column, raw);
    }
    button
}

/// Call while projecting the currently authorized raw message. No markup is
/// retained for protected/withheld/TTL/scheduled/forwarded/spoiler content.
/// Group visibility and streamer/active current-pane checks remain a separate
/// required desktop gate before any tooltip can be drawn.
pub(crate) fn project(m: &t::Message) -> Option<Arc<Keyboard>> {
    if Restriction::of(m).any()
        || m.from_scheduled
        || m.fwd_from.is_some()
        || m.restriction_reason.is_some()
        || m.entities.as_ref().is_some_and(|entities| {
            entities
                .iter()
                .any(|e| matches!(e, e::MessageEntity::Spoiler(_)))
        })
    {
        return None;
    }
    let Some(e::ReplyMarkup::ReplyInlineMarkup(markup)) = &m.reply_markup else {
        return None;
    };
    let source = bot_callback::direct_row(m)
        .filter(|_| !markup.force_reply)
        .map(|peer| (peer, MessageId(m.id)));
    let mut partial = markup.rows.len() > ROWS;
    let rows: Vec<_> = markup
        .rows
        .iter()
        .enumerate()
        .take(ROWS)
        .filter_map(|(raw_row, row)| {
            let e::KeyboardInlineButtonRow::Row(row) = row;
            partial |= row.buttons.len() > BUTTONS;
            let buttons: Vec<_> = row
                .buttons
                .iter()
                .enumerate()
                .take(BUTTONS)
                .map(|(raw_column, b)| {
                    let e::KeyboardInlineButton::Button(b) = b;
                    button_at(b, raw_row, raw_column, source)
                })
                .collect();
            (!buttons.is_empty()).then(|| buttons.into_boxed_slice())
        })
        .collect();
    (!rows.is_empty()).then(|| {
        Arc::new(Keyboard {
            rows: rows.into_boxed_slice(),
            partial,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use grammers_client::tl::{Deserializable, Serializable};

    fn raw(kind: e::InlineButtonType, text: &str) -> e::KeyboardInlineButton {
        t::KeyboardInlineButton {
            style: None,
            text: text.into(),
            r#type: kind,
        }
        .into()
    }
    fn message(rows: Vec<e::KeyboardInlineButtonRow>) -> t::Message {
        let mut bare = vec![0; 8];
        bare.extend_from_slice(&7i32.to_le_bytes());
        let peer: e::Peer = t::PeerUser { user_id: 6 }.into();
        bare.extend_from_slice(&peer.to_bytes());
        bare.extend_from_slice(&123i32.to_le_bytes());
        bare.extend_from_slice(&"fixture".to_owned().to_bytes());
        let mut m = t::Message::from_bytes(&bare).unwrap();
        m.reply_markup = Some(
            t::ReplyInlineMarkup {
                force_reply: false,
                rows,
            }
            .into(),
        );
        m
    }
    fn url(value: &str) -> e::InlineButtonType {
        t::InlineButtonTypeUrl { url: value.into() }.into()
    }
    fn row(buttons: Vec<e::KeyboardInlineButton>) -> e::KeyboardInlineButtonRow {
        t::KeyboardInlineButtonRow { buttons }.into()
    }

    #[test]
    fn ordinary_destinations_are_bounded_and_redacted() {
        assert!(
            matches!(link("https://example.test"),Effect::WebLink{target,redacted:false} if &*target=="example.test")
        );
        assert!(
            matches!(link("https://example.test?token=private#hidden"),Effect::WebLink{target,redacted:true} if &*target=="example.test")
        );
        assert!(
            matches!(link("https://example.test/login/secret"),Effect::WebLink{target,redacted:true} if &*target=="example.test")
        );
        assert!(
            matches!(link("https://example.test/a%40b"),Effect::WebLink{target,redacted:true} if &*target=="example.test")
        );
        assert!(
            matches!(link("https://example.co.uk/private"),Effect::WebLink{target,redacted:true} if &*target=="co.uk")
        );
        for invite in [
            "https://t.me/+Alpha",
            "https://t.me/joinchat/Alpha",
            "https://example.test/shortbearer",
            "https://privatealpha.example.test/",
        ] {
            let expected = if invite.contains("t.me") {
                "t.me"
            } else {
                "example.test"
            };
            assert!(
                matches!(link(invite),Effect::WebLink{target,redacted:true} if &*target==expected)
            );
        }
        for value in [
            "https://secret123.test",
            "https://xn--hidden.test",
            "https://127.0.0.1",
            "javascript:alert(1)",
            "https://a@evil.test/",
            "https://a.test/\nabc",
            "https://a.test\\evil.test",
            "https://a.test:99999/",
            "https://a.test../",
        ] {
            assert!(matches!(link(value), Effect::HiddenLink));
        }
    }

    #[test]
    fn simple_callbacks_not_auth_binary_or_opaque_are_described() {
        assert!(
            matches!(callback(b"menu:next",false),Effect::CallbackCommand(c) if &*c=="menu:next")
        );
        assert!(
            matches!(callback(b"page:next",false),Effect::CallbackCommand(c) if &*c=="page:next")
        );
        for data in [
            b"menu:next".as_slice(),
            b"confirm:123",
            b"select:777",
            b"page:123",
            b"menu:yes:next",
            b"auth:secret",
            b"secret-token",
            b"token=abc",
            b"123456",
            b"ab12cd34ef56",
            b"\xff",
            b"run\n",
        ] {
            assert!(matches!(
                callback(data, data == b"menu:next"),
                Effect::HiddenCallback
            ));
        }
    }

    #[test]
    fn exact_copy_text_is_separate_from_hidden_hover_and_bounded() {
        let callback = |data: &[u8], password| t::KeyboardInlineButton {
            style: None,
            text: "Test".into(),
            r#type: t::InlineButtonTypeCallback {
                requires_password: password,
                data: data.to_vec(),
            }
            .into(),
        };
        let b = button(&callback("confirm:123 / точно".as_bytes(), false));
        assert!(matches!(b.effect(), Effect::HiddenCallback));
        assert!(b.callback_copy_kind() == CallbackCopyKind::Text);
        assert_eq!(b.callback_copy_text(), Some("confirm:123 / точно"));
        for data in [b"\xff".as_slice(), b"nul\0text"] {
            let b = button(&callback(data, false));
            assert!(b.callback_copy_kind() == CallbackCopyKind::Unsupported);
            assert!(b.callback_copy_text().is_none());
        }
        let b = button(&callback(b"menu:next", true));
        assert!(b.callback_copy_kind() == CallbackCopyKind::None);
        assert!(b.callback_copy_text().is_none());
        let b = button(&callback(&[b'x'; 65], false));
        assert!(b.callback_copy_kind() == CallbackCopyKind::None);
        assert!(b.callback_copy_text().is_none());
    }

    #[test]
    fn typed_projection_hides_auth_copy_and_sensitive_message() {
        let mut m = message(vec![row(vec![
            raw(url("https://example.test"), " Help"),
            raw(
                t::InlineButtonTypeUrlAuth {
                    fwd_text: Some("private".into()),
                    url: "https://private.test/?token=abc".into(),
                    button_id: 23,
                }
                .into(),
                "Sign in",
            ),
            raw(
                t::InlineButtonTypeCopy {
                    copy_text: "private-otp".into(),
                }
                .into(),
                "Copy",
            ),
            raw(
                t::InlineButtonTypeCallback {
                    requires_password: false,
                    data: b"menu:next".to_vec(),
                }
                .into(),
                "Next",
            ),
        ])]);
        let k = project(&m).unwrap();
        assert_eq!(k.rows()[0].len(), 4);
        assert!(matches!(k.rows()[0][1].effect(), Effect::Authorization));
        assert!(matches!(k.rows()[0][2].effect(), Effect::Copy));
        assert!(matches!(k.rows()[0][3].effect(),Effect::CallbackCommand(c) if &**c=="menu:next"));
        m.noforwards = true;
        assert!(project(&m).is_none());
        m.noforwards = false;
        m.ttl_period = Some(0);
        assert!(project(&m).is_none());
        m.ttl_period = None;
        m.from_scheduled = true;
        assert!(project(&m).is_none());
        m.from_scheduled = false;
        m.restriction_reason = Some(vec![]);
        assert!(project(&m).is_none());
    }

    #[test]
    fn actual_message_extra_carries_and_accounts_safe_keyboard() {
        let mut m = message(vec![row(vec![raw(url("https://example.test"), "Open")])]);
        let (extra, _) = crate::content::extra(&m);
        assert!(extra.inline.is_some());
        assert!(extra.heap_bytes() >= extra.inline.as_ref().unwrap().heap_bytes());
        m.noforwards = true;
        let (extra, _) = crate::content::extra(&m);
        assert!(extra.inline.is_none());
    }

    #[test]
    fn large_keyboards_and_control_labels_are_bounded() {
        let m = message(vec![
            row(vec![
                raw(url("https://example.test/"), "\u{202e}\n");
                BUTTONS + 1
            ]);
            ROWS + 1
        ]);
        let k = project(&m).unwrap();
        assert!(k.partial());
        assert_eq!(k.rows().len(), ROWS);
        assert_eq!(k.rows()[0].len(), BUTTONS);
        assert_eq!(k.rows()[0][0].label(), "��");
        assert!(label(&"я".repeat(200)).len() <= LABEL);
    }
}

#[cfg(test)]
mod callback_binding_tests {
    use super::*;
    use crate::{AccountId, Scope};
    use grammers_client::tl::{Deserializable, Serializable};
    fn keyboard(peer: PeerId, message: MessageId) -> Arc<Keyboard> {
        let mut bare = vec![0; 8];
        bare.extend_from_slice(&message.0.to_le_bytes());
        let raw_peer: e::Peer = t::PeerUser { user_id: peer.0 }.into();
        bare.extend_from_slice(&raw_peer.to_bytes());
        bare.extend_from_slice(&123i32.to_le_bytes());
        bare.extend_from_slice(&"fixture".to_owned().to_bytes());
        let mut m = t::Message::from_bytes(&bare).unwrap();
        m.reply_markup = Some(
            t::ReplyInlineMarkup {
                force_reply: false,
                rows: vec![
                    t::KeyboardInlineButtonRow {
                        buttons: vec![
                            t::KeyboardInlineButton {
                                style: None,
                                text: "Next".into(),
                                r#type: e::InlineButtonType::Callback(
                                    t::InlineButtonTypeCallback {
                                        requires_password: false,
                                        data: b"identical".to_vec(),
                                    },
                                ),
                            }
                            .into(),
                        ],
                    }
                    .into(),
                ],
            }
            .into(),
        );
        project(&m).unwrap()
    }
    #[test]
    fn actual_projection_cannot_rebind_identical_callback_to_another_peer_or_message() {
        let key = Key {
            scope: Scope {
                account: AccountId(1),
                generation: 3,
            },
            owner: 77,
            peer: PeerId(6),
            message: MessageId(7),
            secondary: false,
            mark: 91,
        };
        let projected = keyboard(key.peer, key.message);
        let button = &projected.rows()[0][0];
        let exact = button.callback_intent(key).unwrap();
        for other in [
            Key {
                peer: PeerId(8),
                ..key
            },
            Key {
                message: MessageId(9),
                ..key
            },
        ] {
            assert!(button.callback_intent(other).is_none());
            let other_keyboard = keyboard(other.peer, other.message);
            let other_button = &other_keyboard.rows()[0][0];
            assert!(other_button.callback_intent(key).is_none());
            let other_action = other_button.callback_intent(other).unwrap();
            assert!(!exact.witness().matches(&other_action));
        }
    }
}
