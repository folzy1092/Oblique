// SPDX-License-Identifier: GPL-3.0-or-later
//! OB-QUOTE-SEND-01: an ephemeral, same-chat ordinary quote selection.
//! No RPC, clipboard, persistence, history reads or permission inference.
//! The caller owns an authoritative current per-row revision and admission;
//! this module never turns a visible cached row into a send authorization.

pub(crate) mod guard;
pub mod submit;
pub mod wire;

use crate::{Kind, Message, MessageId, PeerId, Scope};
use grammers_session::types::PeerId as TelegramPeer;
use std::{fmt, ops::Range};
use zeroize::Zeroize;

/// Telegram quote offsets and this conservative client limit count UTF-16.
pub const MAX_QUOTE_UTF16: usize = 1024;
/// Bound our scan before counting UTF-16 units on an arbitrary projected row.
const MAX_SOURCE_BYTES: usize = 64 * 1024;

/// Admission must be false while a chat/row is unknown, locked, protected,
/// expired, deleted, hidden by streamer mode or under update recovery.
/// A revision changes whenever the authoritative timeline row is replaced,
/// edited, invalidated or reloaded; zero is never authoritative.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Context {
    pub scope: Scope,
    pub peer: PeerId,
    pub row_revision: u64,
    pub admitted: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Unauthorized,
    Stale,
    Unsupported,
    InvalidRange,
    TooLong,
}

/// Only the selected text is retained, in memory, for an explicit pending
/// action. Never serialize or log this object. Drop clears this owned copy.
pub struct Selection {
    context: Context,
    id: MessageId,
    range: Range<usize>,
    offset_utf16: i32,
    length_utf16: i32,
    source_bytes: usize,
    date: i32,
    edited: bool,
    text: String,
}

impl fmt::Debug for Selection {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("Selection").finish_non_exhaustive()
    }
}

impl Drop for Selection {
    fn drop(&mut self) {
        self.text.zeroize();
    }
}

/// A checked borrow from the actual current row, not a cached payload.
/// Its lifetime cannot outlive this revalidation.
pub struct Quote<'a> {
    id: MessageId,
    text: &'a str,
    offset_utf16: i32,
    length_utf16: i32,
}

impl Quote<'_> {
    pub fn id(&self) -> MessageId {
        self.id
    }
    pub fn text(&self) -> &str {
        self.text
    }
    pub fn offset_utf16(&self) -> i32 {
        self.offset_utf16
    }
    pub fn length_utf16(&self) -> i32 {
        self.length_utf16
    }
}

fn eligible(context: Context, row: &Message) -> Result<(), Error> {
    if !context.admitted {
        return Err(Error::Unauthorized);
    }
    if context.scope.account.0 == 0
        || context.scope.generation == 0
        || context.row_revision == 0
        || TelegramPeer::from_bot_api_dialog_id(context.peer.0).is_none()
        || context.peer != row.peer
        || row.id.0 <= 0
        || row.date <= 0
    {
        return Err(Error::Stale);
    }
    if row.extra.protected || row.extra.expires.is_some() || row.extra.marks.has_spoiler() {
        return Err(Error::Unauthorized);
    }
    if row.extra.scheduled
        || !row.text_kind.ordinary()
        || !matches!(row.extra.kind, Kind::Text)
        || row.document.is_some()
        || row.extra.inline.is_some()
        || !row.extra.marks.fit(&row.text)
    {
        return Err(Error::Unsupported);
    }
    if row.text.len() > MAX_SOURCE_BYTES {
        return Err(Error::TooLong);
    }
    Ok(())
}

fn span(text: &str, range: Range<usize>) -> Result<(&str, i32, i32), Error> {
    if range.start >= range.end {
        return Err(Error::InvalidRange);
    }
    let quote = text.get(range.clone()).ok_or(Error::InvalidRange)?;
    if quote.trim().is_empty() {
        return Err(Error::InvalidRange);
    }
    let length = quote.encode_utf16().count();
    if length > MAX_QUOTE_UTF16 {
        return Err(Error::TooLong);
    }
    let offset = text[..range.start].encode_utf16().count();
    Ok((
        quote,
        i32::try_from(offset).map_err(|_| Error::TooLong)?,
        i32::try_from(length).map_err(|_| Error::TooLong)?,
    ))
}

impl Selection {
    /// Byte range selected in one current, authoritative visible row.
    /// No trim, normalization, generated quote, or cross-row concatenation.
    pub fn new(context: Context, row: &Message, range: Range<usize>) -> Result<Self, Error> {
        eligible(context, row)?;
        let (text, offset_utf16, length_utf16) = span(&row.text, range.clone())?;
        Ok(Self {
            context,
            id: row.id,
            range,
            offset_utf16,
            length_utf16,
            source_bytes: row.text.len(),
            date: row.date,
            edited: row.edited,
            text: text.to_owned(),
        })
    }

    /// The caller must pass the fresh current row and current admission.
    /// A UI selection alone is never permission to send; wire construction
    /// repeats all checks and only borrows the exact current substring.
    pub fn revalidate<'a>(&self, context: Context, row: &'a Message) -> Result<Quote<'a>, Error> {
        eligible(context, row)?;
        if context != self.context
            || row.id != self.id
            || row.date != self.date
            || row.edited != self.edited
            || row.text.len() != self.source_bytes
        {
            return Err(Error::Stale);
        }
        let (text, offset_utf16, length_utf16) = span(&row.text, self.range.clone())?;
        if text != self.text
            || offset_utf16 != self.offset_utf16
            || length_utf16 != self.length_utf16
        {
            return Err(Error::Stale);
        }
        Ok(Quote {
            id: row.id,
            text,
            offset_utf16,
            length_utf16,
        })
    }
}

/// Explicit transient composer command witness. It owns only the current
/// ordinary text/marks necessary for fresh raw comparison, never persists.
pub struct Request {
    inner: Box<RequestWitness>,
}

struct RequestWitness {
    selection: Selection,
    expected: Message,
}

impl Request {
    pub fn new(context: Context, row: &Message, range: Range<usize>) -> Result<Self, Error> {
        let selection = Selection::new(context, row, range)?;
        let mut expected = row.clone();
        expected.byline = Default::default();
        expected.extra.above = None;
        expected.extra.picture = None;
        expected.extra.delivery = Default::default();
        Ok(Self {
            inner: Box::new(RequestWitness {
                selection,
                expected,
            }),
        })
    }
    pub fn valid_for(&self, scope: Scope, peer: PeerId) -> bool {
        let context = self.context();
        context.scope == scope
            && context.peer == peer
            && peer.0 > 0
            && self
                .selection()
                .revalidate(context, self.expected())
                .is_ok()
    }
    pub fn context(&self) -> Context {
        self.selection().context
    }
    pub fn message_id(&self) -> MessageId {
        self.expected().id
    }
    pub(crate) fn selection(&self) -> &Selection {
        &self.inner.selection
    }
    pub(crate) fn expected(&self) -> &Message {
        &self.inner.expected
    }
}

impl fmt::Debug for Request {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("QuoteRequest").finish_non_exhaustive()
    }
}

impl Drop for RequestWitness {
    fn drop(&mut self) {
        self.expected.text.zeroize();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AccountId, Byline, Extra, Mark, Marks, Style, TextKind};

    pub(super) fn context() -> Context {
        Context {
            scope: Scope {
                account: AccountId(1),
                generation: 2,
            },
            peer: PeerId(42),
            row_revision: 3,
            admitted: true,
        }
    }
    pub(super) fn row(text: &str) -> Message {
        Message {
            peer: PeerId(42),
            id: MessageId(9),
            text: text.into(),
            text_kind: TextKind::Plain,
            outgoing: false,
            date: 1,
            edited: false,
            document: None,
            byline: Byline::default(),
            extra: Extra::default(),
        }
    }

    #[cfg(feature = "lab")]
    #[test]
    fn ordinary_projection_with_inline_payload_is_refused_before_request_clone() {
        let mut row = row("abc");
        row.extra.inline = Some(std::sync::Arc::new(crate::inline_buttons::Keyboard::lab()));
        assert!(matches!(
            Request::new(context(), &row, 0..3),
            Err(Error::Unsupported)
        ));
    }

    #[test]
    fn exact_unicode_substring_and_utf16_offset() {
        let row = row("A😀 Б👋漢!");
        let start = row.text.find('Б').unwrap();
        let end = row.text.find('!').unwrap();
        let selection = Selection::new(context(), &row, start..end).unwrap();
        let quote = selection.revalidate(context(), &row).unwrap();
        assert_eq!(
            (
                quote.id(),
                quote.text(),
                quote.offset_utf16(),
                quote.length_utf16()
            ),
            (MessageId(9), "Б👋漢", 4, 4)
        );
        assert!(matches!(
            Selection::new(context(), &row, 2..end),
            Err(Error::InvalidRange)
        ));
        assert!(matches!(
            Selection::new(context(), &row, 1..2),
            Err(Error::InvalidRange)
        ));
    }

    #[test]
    fn no_reconstruction_strip_or_overlong_selection() {
        let row = row(" a  b ");
        let selection = Selection::new(context(), &row, 0..row.text.len()).unwrap();
        assert_eq!(
            selection.revalidate(context(), &row).unwrap().text(),
            " a  b "
        );
        assert!(matches!(
            Selection::new(context(), &row, 0..1),
            Err(Error::InvalidRange)
        ));
        assert!(matches!(
            Selection::new(context(), &row, 4..4),
            Err(Error::InvalidRange)
        ));
        let boundary = super::tests::row(&"😀".repeat(512));
        assert!(Selection::new(context(), &boundary, 0..boundary.text.len()).is_ok());
        let long = super::tests::row(&"😀".repeat(513));
        assert!(matches!(
            Selection::new(context(), &long, 0..long.text.len()),
            Err(Error::TooLong)
        ));
    }

    #[test]
    fn stale_account_peer_row_revision_and_changed_text_never_build_quote() {
        let mut row = row("one two");
        let s = Selection::new(context(), &row, 4..7).unwrap();
        for changed in [
            Context {
                scope: Scope {
                    account: AccountId(2),
                    generation: 2,
                },
                ..context()
            },
            Context {
                scope: Scope {
                    generation: 3,
                    ..context().scope
                },
                ..context()
            },
            Context {
                peer: PeerId(43),
                ..context()
            },
            Context {
                row_revision: 4,
                ..context()
            },
        ] {
            assert!(s.revalidate(changed, &row).is_err());
        }
        row.text = "one six".into();
        assert!(matches!(s.revalidate(context(), &row), Err(Error::Stale)));
        row.text = "one two".into();
        row.id = MessageId(10);
        assert!(matches!(s.revalidate(context(), &row), Err(Error::Stale)));
    }

    #[test]
    fn rights_ttl_spoiler_media_and_unconfirmed_rows_reject() {
        let mut row = row("secret");
        let s = Selection::new(context(), &row, 0..6).unwrap();
        assert!(matches!(
            s.revalidate(
                Context {
                    admitted: false,
                    ..context()
                },
                &row
            ),
            Err(Error::Unauthorized)
        ));
        row.extra.protected = true;
        assert!(s.revalidate(context(), &row).is_err());
        row.extra.protected = false;
        row.extra.expires = Some(999);
        assert!(s.revalidate(context(), &row).is_err());
        row.extra.expires = None;
        row.extra.marks = Marks::lab(vec![Mark::lab(0..2, Style::Spoiler)]);
        assert!(s.revalidate(context(), &row).is_err());
        row.extra.marks = Marks::default();
        row.extra.kind = Kind::Photo;
        assert!(s.revalidate(context(), &row).is_err());
        row.extra.kind = Kind::Text;
        row.text_kind = TextKind::Acknowledged;
        assert!(s.revalidate(context(), &row).is_err());
        row.text_kind = TextKind::Plain;
        row.extra.scheduled = true;
        assert!(s.revalidate(context(), &row).is_err());
    }
}
