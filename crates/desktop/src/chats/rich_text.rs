// SPDX-License-Identifier: GPL-3.0-or-later
//! A text with the look which its author has given it. The rows of a history
//! stay one galley: a mark changes the ink, and a quotation, code and a cover
//! are painted around the letters. MawGram 005e8da8, Ui::Text::String.
use crate::theme::Bubble;
use eframe::egui::{
    Color32, CornerRadius, FontId, Galley, Painter, Pos2, Rect, Stroke, Ui, Vec2, pos2,
    text::{ByteIndex, CharIndex, LayoutJob, LayoutSection, TextFormat},
    vec2,
};
use oblique_telegram::{Mark, Marks, Style};
use std::{ops::Range, sync::Arc};

pub(super) const SIZE: f32 = 15.;
/// The inner edge of a bubble. A quotation reaches into it.
const MARGIN: f32 = 8.;

/// What lies at a point of the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Spot {
    /// The number of its mark.
    Link(usize),
    Spoiler,
}

pub(super) struct Text {
    pub galley: Arc<Galley>,
    /// The bold letters alone, in the same places. No font here has them.
    bold: Option<Arc<Galley>>,
    marks: Marks,
    /// The letters of each mark in the galley.
    letters: Vec<Range<usize>>,
    /// Somebody has asked to see what is covered.
    open: bool,
}

pub(super) fn is_link(style: &Style) -> bool {
    matches!(style, Style::Address | Style::Email | Style::Hidden(_))
}

/// How many marks of each kind cover the letters.
#[derive(Clone, Copy, Default, PartialEq)]
struct Look {
    bold: u16,
    italic: u16,
    under: u16,
    strike: u16,
    code: u16,
    block: u16,
    link: u16,
    spoiler: u16,
}

impl Look {
    fn of(&mut self, style: &Style) -> Option<&mut u16> {
        Some(match style {
            Style::Bold => &mut self.bold,
            Style::Italic => &mut self.italic,
            Style::Underline => &mut self.under,
            Style::Strike => &mut self.strike,
            Style::Code => &mut self.code,
            Style::Block => &mut self.block,
            Style::Spoiler => &mut self.spoiler,
            Style::Quote => return None,
            Style::Address | Style::Email | Style::Hidden(_) => &mut self.link,
        })
    }
}

/// The text in pieces of one look. Every mark begins and ends with a piece.
fn pieces(text: &str, marks: &Marks) -> Vec<(Range<usize>, Look)> {
    let mut turns: Vec<(usize, bool, &Style)> = Vec::new();
    for mark in marks.iter() {
        let Range { start, end } = mark.range();
        turns.push((start, true, &mark.style));
        turns.push((end, false, &mark.style));
    }
    turns.sort_by_key(|turn| turn.0);
    let mut result: Vec<(Range<usize>, Look)> = Vec::new();
    let (mut at, mut look) = (0, Look::default());
    let mut piece = |part: Range<usize>, look: Look| {
        if !part.is_empty() {
            result.push((part, look));
        }
    };
    for (place, begins, style) in turns {
        piece(at..place, look);
        at = place;
        if let Some(count) = look.of(style) {
            if begins {
                *count += 1;
            } else {
                *count -= 1;
            }
        }
    }
    piece(at..text.len(), look);
    result
}

fn glyphs(galley: &Galley) -> usize {
    let rows = galley.rows.iter();
    rows.map(|row| row.char_count_including_newline().0).sum()
}

/// The marks in glyphs of the galley. `first` is the place of the text in it.
/// Words from right to left take more glyphs than letters, so their pieces are
/// laid out alone and counted. If that fails too, no mark has a place: a click
/// must not find another link than the one which it shows.
fn letters(
    painter: &Painter,
    job: &LayoutJob,
    galley: &Galley,
    marks: &Marks,
    first: usize,
) -> Vec<Range<usize>> {
    let whole = glyphs(galley);
    let equal = whole == job.text.chars().count();
    let (mut at, mut starts) = (0, Vec::with_capacity(job.sections.len() + 1));
    for section in &job.sections {
        let Range { start, end } = section.byte_range;
        starts.push((start.0, at));
        let part = &job.text[start.0..end.0];
        at += if equal {
            part.chars().count()
        } else {
            let alone = LayoutJob::single_section(part.to_owned(), section.format.clone());
            glyphs(&painter.layout_job(alone))
        };
    }
    starts.push((job.text.len(), at));
    let place = |byte| {
        let found = starts.binary_search_by_key(&(first + byte), |start| start.0);
        Some(starts[found.ok()?].1)
    };
    let ranges = marks.iter().map(Mark::range);
    ranges
        .map(|range| Some(place(range.start)?..place(range.end)?))
        .map(|range| range.filter(|_| at == whole).unwrap_or_default())
        .collect()
}

fn tint(ink: Color32) -> Color32 {
    ink.gamma_multiply(0.12)
}

impl Text {
    /// `line` is what Oblique itself says about the message, in the ink `own`.
    pub fn lay(
        ui: &Ui,
        (line, own): (&str, Color32),
        (text, marks, open): (&str, &Marks, bool),
        colors: Bubble,
        width: f32,
    ) -> Self {
        let plain = |ink| TextFormat::simple(FontId::proportional(SIZE), ink);
        let mut job = LayoutJob::default();
        job.wrap.max_width = width.max(70.);
        if !line.is_empty() {
            let line = if text.is_empty() {
                line.to_owned()
            } else {
                format!("{line}\n")
            };
            job.append(&line, 0., plain(own));
        }
        if marks.is_empty() {
            if !text.is_empty() {
                job.append(text, 0., plain(colors.text));
            }
            return Self::plain(ui.painter().layout_job(job));
        }
        let first = job.text.len();
        let pieces = pieces(text, marks);
        for (range, look) in &pieces {
            let covered = look.spoiler > 0 && !open;
            let mono = look.code + look.block > 0;
            let mut format = plain(if covered {
                Color32::TRANSPARENT
            } else if look.link > 0 {
                colors.link
            } else {
                colors.text
            });
            if mono {
                format.font_id = FontId::monospace(SIZE - 1.5);
            }
            format.italics = look.italic > 0;
            if !covered {
                let line = Stroke::new(1., format.color);
                if look.under > 0 || look.link > 0 && colors.lines_links() {
                    format.underline = line;
                }
                if look.strike > 0 {
                    format.strikethrough = line;
                }
                if look.code > 0 {
                    format.background = tint(colors.text);
                }
            }
            // Not `append`, which joins neighbours of one look. The bold copy
            // needs the same sections to keep every letter in its place.
            let start = ByteIndex(job.text.len());
            job.text.push_str(&text[range.clone()]);
            let section = start..ByteIndex(job.text.len());
            job.sections.push(LayoutSection::new(section, format));
        }
        let bold = pieces.iter().any(|(_, look)| look.bold > 0).then(|| {
            let mut strong = job.clone();
            let own = usize::from(first > 0);
            for (index, section) in strong.sections.iter_mut().enumerate() {
                let format = &mut section.format;
                format.background = Color32::TRANSPARENT;
                format.underline = Stroke::NONE;
                format.strikethrough = Stroke::NONE;
                let look = index.checked_sub(own).map(|i| pieces[i].1);
                if look.is_none_or(|look| look.bold == 0) {
                    format.color = Color32::TRANSPARENT;
                }
            }
            ui.painter().layout_job(strong)
        });
        let galley = ui.painter().layout_job(job.clone());
        Self {
            letters: letters(ui.painter(), &job, &galley, marks, first),
            galley,
            bold,
            marks: marks.clone(),
            open,
        }
    }

    pub fn plain(galley: Arc<Galley>) -> Self {
        Self {
            galley,
            bold: None,
            letters: Vec::new(),
            marks: Marks::default(),
            open: false,
        }
    }

    /// The places of a mark, one for each line, from the corner of the text.
    fn places(&self, index: usize) -> Vec<Rect> {
        let Range { start, end } = self.letters[index].clone();
        let (mut first, mut result) = (0, Vec::new());
        for line in &self.galley.rows {
            let count = line.char_count_excluding_newline().0;
            let (from, to) = (start.max(first), end.min(first + count));
            if from < to {
                let at = |letter: usize| line.pos.x + line.x_offset(CharIndex(letter - first));
                let (left, right) = (at(from), at(to));
                result.push(Rect::from_x_y_ranges(
                    left..=right,
                    line.min_y()..=line.max_y(),
                ));
            }
            first += line.char_count_including_newline().0;
            if first >= end {
                break;
            }
        }
        result
    }

    /// `at` is measured from the corner of the text. A cover lies above the
    /// links below it, and nobody has seen the whole of such a link.
    pub fn spot(&self, at: Vec2) -> Option<Spot> {
        let hit = |index| {
            let places = self.places(index);
            places.iter().any(|place| place.contains(at.to_pos2()))
        };
        let covers = |mark: &Mark| mark.style == Style::Spoiler && !self.open;
        let mut link = None;
        for (index, mark) in self.marks.iter().enumerate() {
            if (covers(mark) || is_link(&mark.style)) && hit(index) {
                if covers(mark) {
                    return Some(Spot::Spoiler);
                }
                // The later one is the shorter one.
                link = Some((index, mark.range()));
            }
        }
        let (index, range) = link?;
        let covered = self.marks.iter().filter(|mark| covers(mark)).any(|mark| {
            let cover = mark.range();
            cover.start < range.end && range.start < cover.end
        });
        Some(if covered {
            Spot::Spoiler
        } else {
            Spot::Link(index)
        })
    }

    pub fn paint(&self, painter: &Painter, origin: Pos2, colors: Bubble, spot: Option<Spot>) {
        let shift = origin.to_vec2();
        let right = self.galley.rect.right() + MARGIN * 0.5;
        for (index, mark) in self.marks.iter().enumerate() {
            let quote = mark.style == Style::Quote;
            if !quote && mark.style != Style::Block {
                continue;
            }
            let places = self.places(index);
            let (Some(top), Some(bottom)) = (places.first(), places.last()) else {
                continue;
            };
            let area = Rect::from_min_max(pos2(-MARGIN, top.top()), pos2(right, bottom.bottom()));
            let area = area.translate(shift);
            painter.rect_filled(area, 4., tint(colors.text));
            if quote {
                let mut bar = area;
                bar.set_width(3.);
                let round = CornerRadius {
                    nw: 4,
                    sw: 4,
                    ..Default::default()
                };
                painter.rect_filled(bar, round, colors.stamp);
            }
        }
        painter.galley(origin, self.galley.clone(), colors.text);
        if let Some(bold) = &self.bold {
            let pixel = vec2(1. / painter.pixels_per_point(), 0.);
            painter.galley(origin + pixel, bold.clone(), colors.text);
        }
        if let Some(Spot::Link(index)) = spot {
            for place in self.places(index) {
                let place = place.translate(shift);
                let ink = Stroke::new(1., colors.text);
                painter.hline(place.x_range(), place.bottom() - 2., ink);
            }
        }
        if !self.open && self.marks.has_spoiler() {
            let cover = cover(colors);
            for (index, mark) in self.marks.iter().enumerate() {
                if mark.style != Style::Spoiler {
                    continue;
                }
                for place in self.places(index) {
                    painter.rect_filled(place.translate(shift).expand2(vec2(1., 0.)), 4., cover);
                }
            }
        }
    }
}

/// Never transparent, whatever the bubble is.
fn cover(colors: Bubble) -> Color32 {
    let solid = |color: Color32| {
        let [r, g, b, _] = color.to_srgba_unmultiplied();
        Color32::from_rgb(r, g, b)
    };
    solid(colors.fill).lerp_to_gamma(solid(colors.text), 0.45)
}

#[cfg(all(test, feature = "lab"))]
mod tests;
