// SPDX-License-Identifier: GPL-3.0-or-later
//! How a text is marked. Telegram counts in UTF-16 units and sends whatever
//! another program has written there, so each mark is checked against the text.
//! A wrong one is dropped, never the message.
use grammers_client::tl::enums::MessageEntity as E;
use std::{collections::HashMap, ops::Range, sync::Arc};

/// An ordinary message has at most 100. Long posts can have more.
const MARKS: usize = 1000;
/// Telegram itself allows less for a link in a message.
const ADDRESS: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Style {
    Bold,
    Italic,
    Underline,
    Strike,
    Spoiler,
    Code,
    /// Lines of code.
    Block,
    Quote,
    /// The text is the address of a page.
    Address,
    /// The text is an e-mail address.
    Email,
    /// The text hides this address.
    Hidden(Box<str>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    start: u32,
    end: u32,
    pub style: Style,
}

impl Mark {
    /// In bytes of the text of its message, on the boundaries of characters.
    pub fn range(&self) -> Range<usize> {
        self.start as usize..self.end as usize
    }

    #[cfg(any(test, feature = "lab"))]
    pub fn lab(range: Range<usize>, style: Style) -> Self {
        Self {
            start: range.start as u32,
            end: range.end as u32,
            style,
        }
    }
}

/// In the order of their beginnings, the longer one first.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Marks(Option<Arc<[Mark]>>);

impl Marks {
    fn new(mut marks: Vec<Mark>) -> Self {
        marks.sort_by_key(|mark| (mark.start, std::cmp::Reverse(mark.end)));
        Self((!marks.is_empty()).then(|| marks.into()))
    }

    #[cfg(any(test, feature = "lab"))]
    pub fn lab(marks: Vec<Mark>) -> Self {
        Self::new(marks)
    }

    pub fn iter(&self) -> std::slice::Iter<'_, Mark> {
        self.0.as_deref().unwrap_or_default().iter()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    /// Whether they can belong to this text.
    pub fn fit(&self, text: &str) -> bool {
        self.iter().all(|mark| text.get(mark.range()).is_some())
    }

    pub fn has_spoiler(&self) -> bool {
        self.iter().any(|mark| mark.style == Style::Spoiler)
    }

    /// The text without what its author has covered. The length of the cover
    /// tells nothing.
    pub fn covered(&self, text: &str) -> String {
        let mut result = String::with_capacity(text.len());
        let mut at = 0;
        for mark in self.iter().filter(|mark| mark.style == Style::Spoiler) {
            let Range { start, end } = mark.range();
            if end <= at {
                continue;
            }
            if start >= at {
                result.push_str(text.get(at..start).unwrap_or_default());
                result.push_str(COVER);
            }
            at = end;
        }
        result.push_str(text.get(at..).unwrap_or_default());
        result
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        self.iter()
            .map(|mark| {
                let hidden = match &mark.style {
                    Style::Hidden(address) => address.len(),
                    _ => 0,
                };
                size_of::<Mark>() + hidden
            })
            .sum()
    }
}

pub const COVER: &str = "•••";

/// What Telegram finds in a text by itself, and finds again after an edit.
fn found(entity: &E) -> bool {
    matches!(
        entity,
        E::Url(_)
            | E::Email(_)
            | E::Phone(_)
            | E::Mention(_)
            | E::Hashtag(_)
            | E::Cashtag(_)
            | E::BotCommand(_)
            | E::BankCard(_)
            | E::TonAddress(_)
    )
}

/// Whether the author has given the text a look which would be lost with the
/// marks.
pub(crate) fn formatted(entities: Option<&Vec<E>>) -> bool {
    entities.is_some_and(|list| !list.iter().all(found))
}

pub(crate) fn links(entities: Option<&Vec<E>>) -> bool {
    entities.is_some_and(|list| list.iter().any(|entity| matches!(entity, E::Url(_))))
}

/// What Oblique shows of it: the beginning and the length, and how.
fn shown(entity: &E) -> Option<(i32, i32, Style)> {
    Some(match entity {
        E::Bold(m) => (m.offset, m.length, Style::Bold),
        E::Italic(m) => (m.offset, m.length, Style::Italic),
        E::Underline(m) => (m.offset, m.length, Style::Underline),
        E::Strike(m) => (m.offset, m.length, Style::Strike),
        E::Spoiler(m) => (m.offset, m.length, Style::Spoiler),
        E::Code(m) => (m.offset, m.length, Style::Code),
        E::Pre(m) => (m.offset, m.length, Style::Block),
        E::Blockquote(m) => (m.offset, m.length, Style::Quote),
        E::Url(m) => (m.offset, m.length, Style::Address),
        E::Email(m) => (m.offset, m.length, Style::Email),
        E::TextUrl(m) if m.url.len() <= ADDRESS => {
            (m.offset, m.length, Style::Hidden(m.url.as_str().into()))
        }
        _ => return None,
    })
}

pub(crate) fn marks(text: &str, entities: Option<&Vec<E>>) -> Marks {
    let entities = entities.map(Vec::as_slice).unwrap_or_default();
    let raw: Vec<_> = entities
        .iter()
        .filter_map(|entity| {
            let (start, length, style) = shown(entity)?;
            let start = usize::try_from(start).ok()?;
            Some((start, start + usize::try_from(length).ok()?, style))
        })
        .filter(|(start, end, _)| start < end)
        // Those without a look of their own take no place.
        .take(MARKS)
        .collect();
    if raw.is_empty() {
        return Marks::default();
    }
    // One walk through the text finds all the boundaries.
    let ends = raw.iter().flat_map(|(start, end, _)| [*start, *end]);
    let mut places: HashMap<usize, Option<usize>> = ends.map(|unit| (unit, None)).collect();
    let mut units = 0;
    for (byte, c) in text.char_indices() {
        if let Some(place) = places.get_mut(&units) {
            *place = Some(byte);
        }
        units += c.len_utf16();
    }
    let place = |unit: usize| {
        // A mark which is too long ends with the text.
        if unit >= units {
            Some(text.len())
        } else {
            places.get(&unit).copied().flatten()
        }
    };
    let marks = raw.into_iter().filter_map(|(start, end, style)| {
        let (start, end) = (place(start)?, place(end)?);
        (start < end).then_some(Mark {
            start: start as u32,
            end: end as u32,
            style,
        })
    });
    Marks::new(marks.collect())
}

#[cfg(test)]
mod tests;
