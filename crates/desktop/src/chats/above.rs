// SPDX-License-Identifier: GPL-3.0-or-later
//! What stands in a bubble between the name of its author and its text: from
//! whom the message was forwarded and which message it answers. MawGram
//! 005e8da8, history/view/history_view_reply.cpp and history_view_message.cpp.
//! The height is known before the answered message is, so that nothing moves
//! when it comes.
use crate::{
    model::{
        Timeline,
        answered::{Gone, Original},
    },
    streamer::HIDDEN,
    theme::{Bubble, Palette},
};
use eframe::egui::{
    Color32, FontId, Galley, Painter, Rect, Stroke, StrokeKind, Ui, Vec2, pos2,
    text::{LayoutJob, TextFormat, TextWrapping},
    vec2,
};
use oblique_telegram::{Answered, Author, Message, MessageId, Target};
use std::sync::Arc;

const FONT: FontId = FontId::proportional(13.);
const BAR: f32 = 3.;
/// From the left edge of the bar to the words.
const INDENT: f32 = 10.;
/// Above the first line and below the last one.
const SKIP: f32 = 2.;
const GAP: f32 = 5.;
const GONE: &str = "Удалённое сообщение";
const WAITING: &str = "Загрузка…";
const YOU: &str = "Вы";

/// Besides the message, what decides about the words.
#[derive(Clone, Copy)]
pub(super) struct View<'a> {
    /// The other person of a direct chat, or empty.
    pub title: &'a str,
    pub hide_text: bool,
    pub palette: &'a Palette,
}

/// An answered message in words.
pub(super) struct Words {
    pub name: Option<String>,
    pub line: String,
    /// The author's, or none for the color of the time.
    color: Option<u8>,
    /// Not the words of a person.
    neutral: bool,
}

impl Words {
    /// Everything in one line.
    pub fn whole(&self) -> String {
        match &self.name {
            Some(name) => format!("{name}: {}", self.line),
            None => self.line.clone(),
        }
    }
}

impl View<'_> {
    pub fn original(&self, original: Original) -> Words {
        let neutral = |line: &str| Words {
            name: None,
            line: line.into(),
            color: None,
            neutral: true,
        };
        match original {
            Original::Unknown => neutral(WAITING),
            Original::Gone(_) => neutral(GONE),
            Original::Found(answered) => self.answered(answered, self.title),
        }
    }

    /// `title` is the name of an author whom Telegram has not described.
    fn answered(&self, answered: Answered, title: &str) -> Words {
        let hidden = self.palette.streamer.authors();
        let name = answered.author.as_ref().and_then(|author| {
            let name = match (&*author.name, answered.outgoing) {
                ("", true) => YOU,
                ("", false) => title,
                (name, _) => name,
            };
            (!name.is_empty()).then(|| if hidden { HIDDEN } else { name }.to_owned())
        });
        let line = if self.hide_text || answered.people && hidden {
            HIDDEN.into()
        } else {
            answered.line.into()
        };
        Words {
            color: name
                .as_ref()
                .and(answered.author)
                .map(|author| author.color),
            name,
            line,
            neutral: false,
        }
    }

    /// Of whom the message is a copy. None for one which was not forwarded.
    pub fn origin(&self, row: &Message) -> Option<(String, &'static str)> {
        let author = row.extra.above.as_ref()?.forward.as_ref()?;
        Some(if author.name.is_empty() {
            (String::new(), "Пересланное сообщение")
        } else if self.palette.streamer.authors() {
            (HIDDEN.into(), "Переслано от ")
        } else {
            (author.name.to_string(), "Переслано от ")
        })
    }
}

pub(super) struct Above {
    forward: Option<Arc<Galley>>,
    reply: Option<Reply>,
    line: f32,
    /// With the gap below it. The width is that of the words.
    pub size: Vec2,
}

struct Reply {
    /// None in another chat.
    to: Option<MessageId>,
    name: Option<Arc<Galley>>,
    words: Arc<Galley>,
    tone: Color32,
    lines: f32,
    label: String,
}

/// A color of an author which this bubble does not hide.
fn tone(row: &Message, p: &Palette, color: u8) -> Color32 {
    let names = if super::portraits::own(row) {
        &p.own_names
    } else {
        &p.names
    };
    names[usize::from(color) % names.len()]
}

fn one_line(ui: &Ui, parts: &[(&str, Color32)], width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::default();
    for (text, ink) in parts {
        job.append(text, 0., TextFormat::simple(FONT, *ink));
    }
    job.break_on_newline = false;
    job.wrap = TextWrapping::truncate_at_width(width);
    ui.painter().layout_job(job)
}

/// None for a message which has nothing above its text. `width` is the room
/// for the words.
pub(super) fn lay(
    ui: &Ui,
    t: &Timeline,
    row: &Message,
    colors: Bubble,
    width: f32,
    view: View<'_>,
) -> Option<Above> {
    let above = row.extra.above.as_ref()?;
    let line = ui.fonts_mut(|fonts| fonts.row_height(&FONT)).ceil();
    let forward = view.origin(row).map(|(name, before)| {
        let ink = above.forward.as_ref().map(|author: &Author| author.color);
        let ink = tone(row, view.palette, ink.unwrap_or_default());
        one_line(ui, &[(before, colors.stamp), (&name, ink)], width)
    });
    let reply = above.reply.as_ref().map(|reply| {
        // In another chat nobody can look for the message itself.
        let mut missing = true;
        let (to, mut words) = match &reply.to {
            Target::Here(id) => {
                let mut original = t.original(*id);
                missing = matches!(original, Original::Gone(Gone::Missing));
                if above.copied
                    && let Original::Found(answered) = &mut original
                {
                    answered.credit_origin();
                }
                (Some(*id), view.original(original))
            }
            Target::Elsewhere(answered) => (None, view.answered(answered.clone(), "")),
        };
        let width = width - INDENT;
        let mut lines = 2.;
        let mut quoted = None;
        if let Some(quote) = reply.quote.as_ref().filter(|_| missing || !reply.spare) {
            let mut job = LayoutJob::simple(quote.to_string(), FONT, colors.text, width);
            job.wrap.max_rows = 2;
            let galley = ui.painter().layout_job(job);
            lines = 1. + galley.rows.len().clamp(1, 2) as f32;
            // Without an author there is still something to say about it.
            if words.neutral {
                words.name = Some(std::mem::take(&mut words.line));
            }
            words.line = if view.hide_text {
                HIDDEN
            } else {
                quote.as_ref()
            }
            .to_owned();
            quoted = (!view.hide_text).then_some(galley);
        }
        let tone = words
            .color
            .map_or(colors.stamp, |color| tone(row, view.palette, color));
        let ink = if words.neutral {
            colors.stamp
        } else {
            colors.text
        };
        let line = &words.line;
        Reply {
            to,
            name: words
                .name
                .as_deref()
                .map(|name| one_line(ui, &[(name, tone)], width)),
            words: quoted.unwrap_or_else(|| one_line(ui, &[(line, ink)], width)),
            tone,
            lines,
            label: format!("Ответ на сообщение. {}", words.whole()),
        }
    });
    let wide = |galley: Option<&Arc<Galley>>| galley.map_or(0., |galley| galley.size().x);
    let replied = reply.as_ref().map_or(0., |reply| {
        INDENT + wide(reply.name.as_ref()).max(wide(Some(&reply.words)))
    });
    let lines = reply.as_ref().map_or(0., |reply| reply.lines);
    let lines = lines + if forward.is_some() { 1. } else { 0. };
    let between = if forward.is_some() && reply.is_some() {
        SKIP
    } else {
        0.
    };
    Some(Above {
        size: vec2(
            replied.max(wide(forward.as_ref())),
            SKIP + lines * line + between + GAP,
        ),
        forward,
        reply,
        line,
    })
}

/// The part of a header which leads to the answered message.
pub(super) struct Link<'a> {
    pub rect: Rect,
    pub to: Option<MessageId>,
    pub label: &'a str,
}

impl Above {
    /// `top` is the lower edge of the name in this bubble.
    pub fn link(&self, bubble: Rect, top: f32) -> Option<Link<'_>> {
        let reply = self.reply.as_ref()?;
        let forward = self.forward.as_ref().map_or(0., |_| self.line + SKIP);
        let top = top + SKIP + forward;
        Some(Link {
            rect: Rect::from_min_max(
                pos2(bubble.left() + 13., top),
                pos2(bubble.right() - 13., top + reply.lines * self.line),
            ),
            to: reply.to,
            label: &reply.label,
        })
    }

    pub fn paint(&self, painter: &Painter, bubble: Rect, top: f32, colors: Bubble, focused: bool) {
        if let Some(forward) = &self.forward {
            let at = pos2(bubble.left() + 13., top + SKIP);
            painter.galley(at, forward.clone(), colors.text);
        }
        let (Some(reply), Some(link)) = (&self.reply, self.link(bubble, top)) else {
            return;
        };
        let bar = Rect::from_min_size(link.rect.min, vec2(BAR, link.rect.height()));
        painter.rect_filled(bar, 1.5, reply.tone);
        let mut at = link.rect.min + vec2(INDENT, 0.);
        if let Some(name) = &reply.name {
            painter.galley(at, name.clone(), colors.text);
            at.y += self.line;
        } else {
            at.y += (link.rect.height() - reply.words.size().y) * 0.5;
        }
        painter.galley(at, reply.words.clone(), colors.text);
        if focused {
            let around = link.rect.expand(2.);
            let line = Stroke::new(1., colors.text);
            painter.rect_stroke(around, 4., line, StrokeKind::Inside);
        }
    }
}

#[cfg(all(test, feature = "lab"))]
mod tests;
