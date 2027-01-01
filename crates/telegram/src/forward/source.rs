// SPDX-License-Identifier: GPL-3.0-or-later
//! Which messages may be forwarded (OB-FORWARD-01). MawGram 005e8da8,
//! `HistoryItem::allowsForward` in history/history_item.cpp and
//! `Media::allowsForward` in data/data_media_types.cpp. Stricter than there for
//! messages with a timer, paid ones and stories. Only rules, no requests.
use std::hash::{BuildHasher, DefaultHasher, Hash, Hasher, RandomState};
use std::sync::OnceLock;

use grammers_client::tl::{Serializable, enums as e, types as t};

use crate::{Extra, GroupInfo, Kind, MessageId, actions, content};

/// One message as the window has shown it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seen {
    pub id: MessageId,
    /// `Extra::mark`.
    pub mark: u64,
}

/// Why a message or a whole chat may not be forwarded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceBar {
    /// It is gone, or no longer what the person has seen.
    Changed,
    /// Its author or one of the two people does not allow copies.
    Protected,
    /// It disappears by itself. A copy would stay.
    Timer,
    Once,
    Paid,
    Story,
    /// Telegram does not show it to this account.
    Unavailable,
    /// A line which says what has happened, or a call.
    Service,
    /// Nobody here can say what would go out.
    Unknown,
}

/// How a message was when the person confirmed its forward.
#[derive(Clone, Copy)]
pub(crate) enum Known {
    /// Zero for an own text which Telegram has confirmed but not shown yet.
    Mark(u64),
    /// The same, and the text is still what this account has sent.
    Sent,
    /// What the outbox holds of it, and the number of its line.
    Stored(i64, u64),
}

/// A fresh message which may be forwarded.
pub(crate) struct Fresh {
    pub(crate) raw: t::Message,
    pub(crate) extra: Extra,
}

/// None if nobody sees that the message was edited.
fn edited(m: &t::Message) -> Option<i32> {
    m.edit_date.filter(|_| !m.edit_hide)
}

impl Fresh {
    pub(crate) fn new(raw: e::Message, id: MessageId, known: Known) -> Result<Self, SourceBar> {
        let raw = match raw {
            e::Message::Message(raw) => raw,
            e::Message::Service(_) => return Err(SourceBar::Service),
            e::Message::Empty(_) => return Err(SourceBar::Changed),
        };
        let (extra, _) = content::extra(&raw);
        let same = match known {
            Known::Mark(0) => raw.edit_date.is_none(),
            Known::Sent => edited(&raw).is_none(),
            Known::Mark(mark) => extra.mark == mark,
            Known::Stored(line, kept) => stored(line, &raw, &extra) == kept,
        };
        if let Some(bar) = barred(&raw, &extra) {
            Err(bar)
        } else if raw.id != id.0 || !same {
            Err(SourceBar::Changed)
        } else {
            Ok(Self { raw, extra })
        }
    }

    /// What the outbox keeps of it, see `stored`.
    pub(crate) fn stored(&self, line: i64) -> u64 {
        stored(line, &self.raw, &self.extra)
    }

    /// Whether the copy can leave out whose message it is. MawGram offers it for
    /// a rich page only with Premium.
    pub(crate) fn hides(&self) -> bool {
        !self.extra.rich
    }
}

impl Extra {
    /// Why this message is not forwarded, as far as its row can say. The worker
    /// looks at the message itself before it writes.
    #[must_use]
    pub fn bar(&self) -> Option<SourceBar> {
        let bar = kept(&self.kind);
        let protected = self.protected.then_some(SourceBar::Protected);
        let timer = self.expires.map(|_| SourceBar::Timer);
        bar.or(protected).or(timer)
    }
}

/// Without a wildcard, so that a new kind needs a decision.
fn kept(kind: &Kind) -> Option<SourceBar> {
    Some(match kind {
        Kind::Once { .. } => SourceBar::Once,
        Kind::Paid => SourceBar::Paid,
        // A live video belongs to a story.
        Kind::Story | Kind::Stream => SourceBar::Story,
        Kind::Unavailable => SourceBar::Unavailable,
        Kind::Call(_) | Kind::Service(_) => SourceBar::Service,
        Kind::Empty | Kind::Unsupported => SourceBar::Unknown,
        Kind::Text
        | Kind::Photo
        | Kind::Video { .. }
        | Kind::Gif
        | Kind::Voice { .. }
        | Kind::Round { .. }
        | Kind::Audio { .. }
        | Kind::Sticker { .. }
        | Kind::File { .. }
        | Kind::Link { .. }
        | Kind::Location
        | Kind::LiveLocation
        | Kind::Venue { .. }
        | Kind::Contact { .. }
        | Kind::Poll { .. }
        | Kind::Checklist { .. }
        | Kind::Dice { .. }
        | Kind::Game { .. }
        | Kind::Invoice { .. }
        | Kind::Giveaway
        | Kind::GiveawayResults => return None,
    })
}

fn barred(m: &t::Message, extra: &Extra) -> Option<SourceBar> {
    if let Some(bar) = extra.bar() {
        Some(bar)
    } else if m.ttl_period.is_some() {
        Some(SourceBar::Timer)
    } else {
        let paid = m.paid_message_stars.is_some()
            || m.paid_suggested_post_stars
            || m.paid_suggested_post_ton;
        paid.then_some(SourceBar::Paid)
    }
}

/// What the full record of a person says about everything in the private chat.
pub(crate) fn private(info: &t::UserFull, user: &t::User) -> Result<(), SourceBar> {
    if info.noforwards_my_enabled || info.noforwards_peer_enabled {
        Err(SourceBar::Protected)
    } else if info.ttl_period.is_some() {
        Err(SourceBar::Timer)
    } else if user.restricted {
        Err(SourceBar::Unavailable)
    } else {
        Ok(())
    }
}

pub(crate) fn group(info: &GroupInfo) -> Result<(), SourceBar> {
    match info {
        info if info.may_copy() => Ok(()),
        GroupInfo::Active(_) => Err(SourceBar::Protected),
        GroupInfo::Partial => Err(SourceBar::Unknown),
        _ => Err(SourceBar::Unavailable),
    }
}

/// One key for as long as the program runs. After a new connection the rows on
/// the screen still have their numbers, and outside nobody can look for two
/// messages with the same one.
pub(crate) fn mark(m: &t::Message, extra: &Extra) -> u64 {
    static KEY: OnceLock<RandomState> = OnceLock::new();
    digest(KEY.get_or_init(RandomState::new).build_hasher(), m, extra)
}

/// The same for the disk. The key is the random number of the line, which never
/// leaves the encrypted outbox. Nothing promises that a later version of Rust
/// or of `Kind` counts alike. Then a waiting forward is refused as changed.
fn stored(line: i64, m: &t::Message, extra: &Extra) -> u64 {
    let mut hasher = DefaultHasher::new();
    line.hash(&mut hasher);
    digest(hasher, m, extra)
}

/// One number for what a row shows of its message, and for the pictures, files
/// and pages which go with it, and for where its buttons lead. A message where
/// one of these has changed has another number, even if nobody sees that it was
/// edited. Views, reactions, votes, the words on buttons, a page which has
/// finished loading and the page of a link in the text do not count.
fn digest(mut hasher: impl Hasher, m: &t::Message, extra: &Extra) -> u64 {
    // Telegram finds the page of a link by itself, and without an edit.
    let named = extra.kind == Kind::Text && !actions::hides_page(m);
    let own = m.media.iter().filter(|_| !named);
    let media: Vec<_> = own
        .chain(content::poll_media(m))
        .filter_map(number)
        .collect();
    let kind = match &extra.kind {
        Kind::Link { .. } => &Kind::Link { page: "".into() },
        kind => kind,
    };
    let look = m.entities.as_ref().filter(|list| !list.is_empty());
    let look = look.map(|list| list.to_bytes());
    let shown = (&m.message, look, kind, extra.more, extra.album);
    (shown, media, edited(m)).hash(&mut hasher);
    for aim in aims(m) {
        aim.hash(&mut hasher);
    }
    hasher.finish()
}

/// What the buttons below a message open or copy. Their words do not count,
/// because bots keep numbers of comments or votes there.
fn aims(m: &t::Message) -> Vec<&str> {
    let Some(e::ReplyMarkup::ReplyInlineMarkup(markup)) = &m.reply_markup else {
        return vec![];
    };
    let mut aims = vec![];
    for row in &markup.rows {
        let e::KeyboardInlineButtonRow::Row(row) = row;
        for button in &row.buttons {
            use e::InlineButtonType as B;
            let e::KeyboardInlineButton::Button(button) = button;
            match &button.r#type {
                B::Url(to) => aims.push(to.url.as_str()),
                B::UrlAuth(to) => aims.push(&to.url),
                B::WebView(to) => aims.push(&to.url),
                B::Copy(to) => aims.push(&to.copy_text),
                _ => (),
            }
        }
    }
    aims
}

/// A page keeps its number while it loads.
fn number(media: &e::MessageMedia) -> Option<i64> {
    match media {
        e::MessageMedia::Photo(media) => media.photo.as_ref().map(e::Photo::id),
        e::MessageMedia::Document(media) => media.document.as_ref().map(e::Document::id),
        e::MessageMedia::WebPage(media) => match &media.webpage {
            e::WebPage::Page(page) => Some(page.id),
            e::WebPage::Pending(page) => Some(page.id),
            e::WebPage::Empty(page) => Some(page.id),
            e::WebPage::NotModified(_) => None,
        },
        _ => None,
    }
}
