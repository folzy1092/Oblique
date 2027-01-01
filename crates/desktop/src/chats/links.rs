// SPDX-License-Identifier: GPL-3.0-or-later
//! Links and covers in the texts of messages. An address which the text shows
//! opens at once. One which is hidden behind other words, or which can mislead,
//! is shown first. MawGram 005e8da8, core/click_handler_types.cpp.
use super::{content, rich_text};
use crate::{
    model::Model,
    theme::Palette,
    web::{self, Address, Opening},
};
use eframe::egui::{self, Context, Id, RichText, ScrollArea};
use oblique_telegram::{Mark, Message, MessageId, PeerId, Scope, Style};
use std::{
    collections::HashMap,
    hash::{BuildHasher, RandomState},
};

const FAILED: &str = "Не удалось открыть ссылку. Скопируйте её и откройте сами.";
const COVERS: usize = 512;
/// Telegram itself takes no more marks of an ordinary message.
const LISTED: usize = 100;

#[derive(Default)]
pub(crate) struct Links {
    question: Option<Question>,
    /// Addresses which the person has chosen to open.
    chosen: Vec<Address>,
    opening: Vec<Opening>,
    covers: Covers,
    /// When the last spoiler has been opened.
    uncovered_at: Option<f64>,
    /// Gets the keyboard back when the question has gone.
    focus: Option<Id>,
}

/// Messages whose spoilers are open, with their revision.
#[derive(Default)]
struct Covers {
    open: HashMap<(PeerId, MessageId), u64>,
    hasher: RandomState,
}

struct Question {
    scope: Scope,
    peer: PeerId,
    id: MessageId,
    links: Vec<Link>,
    /// When it has appeared.
    since: Option<f64>,
    /// What had the keyboard before it.
    focus: Option<Id>,
}

pub(super) struct Link {
    /// As it stands in the message, or behind its words.
    pub address: String,
    pub page: Option<Address>,
    /// The person has not seen the address, or it can mislead.
    pub unclear: bool,
}

/// A sign which ends an address for everybody who sees it.
fn apart(c: char) -> bool {
    match c {
        // Slashes, bars, dots, dashes and letters in other forms.
        '\u{1f650}'..='\u{1f67f}' | '\u{1f780}'..='\u{1f7d8}' => false,
        // Whole words in a box, such as NEW.
        '\u{1f191}'..='\u{1f19a}' => true,
        '\u{1f100}'..='\u{1f1ff}' | '\u{268a}' | '\u{268b}' | '\u{26aa}'..='\u{26ac}' => false,
        '\u{2758}'..='\u{275a}' | '\u{2796}' => false,
        '\u{1f000}'..='\u{1faff}' | '\u{2600}'..='\u{27bf}' | '\u{2b05}'..='\u{2b07}' => true,
        '\u{23e9}'..='\u{23f3}' => true,
        _ => "⭐⭕\u{20e3}←↑→↓↖↗↘↙↩↪⤴⤵▶◀►◄‼⁉،؛؟।，、：；！？（）「」『』【】《》".contains(c),
    }
}

/// They stand before the lines of a list. After a letter they are like a dot.
const BULLETS: &str = "•●■□▪▫◆◇◾◽▸▹※⚪⚫⚬";

/// Whether nothing beside a link looks like a part of its address. The author
/// can put the mark on a part of a longer one, or a space between the parts
/// which nobody can see.
fn stands_alone(before: &str, words: &str, after: &str) -> bool {
    let gap = |c: char| matches!(c, ' ' | '\t' | '\r' | '\n' | '\u{a0}' | '\u{3000}');
    let word = before.rsplit(gap).next().unwrap_or_default();
    // The words can show the whole name of the site, from its scheme to the
    // sign after it. Then nothing beside them changes where they seem to lead,
    // unless they stand inside of another address.
    let site = web::scheme(words).map(|scheme| &words[scheme.len() + 3..]);
    // A sign of an emoji which nobody sees by itself.
    let joins = |c: char| matches!(c, '\u{fe0f}' | '\u{200d}');
    let opens = |c: char| "([{<«„“\":".contains(c) || apart(c);
    // They also stand inside of names.
    let inside = |c: char| web::letter(c) || "-'’ʼ".contains(c);
    let begins = if site.is_some() {
        // Only known signs: many others look like a slash or a dot.
        let known = |c: char| {
            inside(c)
                || opens(c)
                || joins(c)
                || matches!(
                    c,
                    '\u{1f100}'..='\u{1f1ff}' | '\u{200b}' | '\u{200e}' | '\u{202f}'
                )
                || BULLETS.contains(c)
                || ".,;!…)]}>»”‘–—־=*+_~#&@%№₽$€£¥|·‹›°×¡¿。ℹ➖⏸⏹⏺⬛⬜".contains(c)
        };
        // The words before it can be an address which goes on behind them.
        let dot = |c: char| ".·。".contains(c) || BULLETS.contains(c);
        let later = |c: char| "?？#=&@%".contains(c);
        word.chars().all(known) && !(word.contains(dot) && word.contains(later))
    } else {
        // The first ones can belong to the name of a mailbox.
        let mail = words.contains('@');
        let lone = |c: char| {
            BULLETS.contains(c) || "'‘-–—>»”➖".contains(c) || !mail && "=*+_~#".contains(c)
        };
        let ends: &[char] = if mail { &[')'] } else { &['.', ')'] };
        let number = word.trim_end_matches(ends);
        let numbered = number.len() + 1 == word.len() && number.parse::<u16>().is_ok();
        numbered
            || word.chars().all(|c| opens(c) || lone(c) || joins(c))
            || word.trim_end_matches(joins).ends_with(opens)
                && word.chars().all(|c| inside(c) || opens(c) || joins(c))
    };
    let closes = |c: char| ")]}>»“”’\"'.,:;!?…。".contains(c);
    let whose = after.strip_prefix(['\'', '’']);
    let after = whose.and_then(|s| s.strip_prefix('s')).unwrap_or(after);
    let next = after.trim_start_matches(closes).chars().next();
    begins
        && (site.is_some_and(|site| site.contains(['/', '?', '#']))
            || next.is_none_or(|c| gap(c) || apart(c)))
}

impl Link {
    pub fn of(row: &Message, mark: &Mark) -> Option<Self> {
        let words = row.text.get(mark.range())?;
        let (address, page) = match &mark.style {
            Style::Address => (words, Address::page(words)),
            Style::Email => (words, Address::mail(words)),
            Style::Hidden(address) => (&**address, Address::page(address)),
            _ => return None,
        };
        let seen = !matches!(mark.style, Style::Hidden(_));
        let std::ops::Range { start, end } = mark.range();
        let alone = stands_alone(&row.text[..start], words, &row.text[end..]);
        let clear = page
            .as_ref()
            .is_some_and(|page| !page.doubtful && alone && (seen || page.is(words)));
        Some(Self {
            address: address.trim().to_owned(),
            unclear: !clear,
            page,
        })
    }

    pub fn number(row: &Message, index: usize) -> Option<Self> {
        Self::of(row, row.extra.marks.iter().nth(index)?)
    }
}

impl Covers {
    fn revision(&self, row: &Message) -> u64 {
        self.hasher.hash_one(&row.text)
    }
}

impl Links {
    pub(crate) fn modal_open(&self) -> bool {
        self.question.is_some()
    }

    /// Whether somebody has asked to see the spoilers of this message. A new
    /// text covers them again.
    pub fn uncovered(&self, row: &Message) -> bool {
        let key = (row.peer, row.id);
        !self.covers.open.is_empty()
            && row.extra.marks.has_spoiler()
            && self.covers.open.get(&key) == Some(&self.covers.revision(row))
    }

    pub fn uncover(&mut self, row: &Message, now: f64) {
        self.uncovered_at = Some(now);
        if self.covers.open.len() >= COVERS {
            self.covers.open.clear();
        }
        let revision = self.covers.revision(row);
        self.covers.open.insert((row.peer, row.id), revision);
    }

    /// The second press of a double click on a cover would open a link which
    /// nobody has seen yet.
    pub fn seen(&self, ctx: &Context) -> bool {
        let now = ctx.input(|i| i.time);
        let delay = ctx.options(|o| o.input_options.max_double_click_delay);
        self.uncovered_at.is_none_or(|at| now - at > delay)
    }

    /// A lost connection. The person still knows what they have uncovered.
    pub fn pause(&mut self) {
        if let Some(question) = self.question.take() {
            // The keyboard goes on where it was.
            self.focus = question.focus;
        }
        self.chosen.clear();
    }

    /// Nothing of another person stays after a lock or a sign-out.
    pub fn forget(&mut self) {
        self.pause();
        self.focus = None;
        self.covers.open.clear();
    }
}

/// An old copy of a message can be read, and so can its links.
fn loaded(m: &Model, peer: PeerId, id: MessageId) -> Option<&Message> {
    let rows = &m.timelines.get(&peer)?.rows;
    let index = rows.binary_search_by_key(&id.0, |row| row.id.0).ok()?;
    Some(&rows[index])
}

/// A press on one link, or on a whole row from the keyboard.
pub(super) fn press(m: &mut Model, peer: PeerId, id: MessageId, index: Option<usize>) {
    let Some(row) = loaded(m, peer, id) else {
        return;
    };
    let mut links: Vec<Link> = match index {
        Some(index) => Link::number(row, index).into_iter().collect(),
        None => row
            .extra
            .marks
            .iter()
            .filter_map(|mark| Link::of(row, mark))
            .collect(),
    };
    if let [link] = links.as_mut_slice()
        && !link.unclear
        && let Some(page) = link.page.take()
    {
        m.links.chosen.push(page);
    } else if !links.is_empty() {
        m.links.question = Some(Question {
            scope: m.scope,
            peer,
            id,
            links,
            since: None,
            focus: None,
        });
    }
}

impl Question {
    /// Copying is allowed now. That can end while the question is open.
    fn free(&self, m: &Model) -> bool {
        super::may_copy(m, self.peer) && loaded(m, self.peer, self.id).is_some_and(content::free)
    }

    /// The message is still there, and nobody has hidden its chat.
    fn valid(&self, m: &Model, p: &Palette) -> bool {
        self.scope == m.scope
            && [m.primary, m.secondary].contains(&Some(self.peer))
            && loaded(m, self.peer, self.id).is_some()
            && !m.group_unavailable(self.peer)
            && m.dialog(self.peer)
                .is_some_and(|d| !p.streamer.elsewhere(self.peer, d.group.as_deref()).text)
    }
}

pub(crate) fn show(ctx: &Context, m: &mut Model, p: Palette) {
    let mut failed = false;
    m.links.opening.retain(|one| match one.done() {
        None => true,
        Some(true) => false,
        Some(false) => {
            failed = true;
            false
        }
    });
    if failed {
        m.warn(FAILED);
    }
    let Some(mut question) = m.links.question.take() else {
        // egui takes the focus from everything below a window, also in the
        // frame after its last one.
        if m.links.focus.is_some() {
            if ctx.memory(|memory| memory.top_modal_layer().is_some()) {
                ctx.request_repaint();
            } else if let Some(focus) = m.links.focus.take()
                && ctx.memory(|memory| memory.focused().is_none())
            {
                ctx.memory_mut(|memory| memory.request_focus(focus));
                ctx.request_repaint();
            }
        }
        return;
    };
    if !question.valid(m, &p) {
        return;
    }
    let free = question.free(m);
    let (now, escape) = ctx.input(|i| (i.time, i.key_pressed(egui::Key::Escape)));
    let first = question.since.is_none();
    let since = *question.since.get_or_insert(now);
    if first {
        question.focus = ctx.memory(|memory| memory.focused());
    }
    // The second press of a double click belongs to the link. It would close
    // the question unseen, or open the address.
    let settled = now - since > ctx.options(|o| o.input_options.max_double_click_delay);
    let (mut closed, mut copied, mut chosen) = (false, false, None);
    let id = Id::unique(("message-links", question.scope, question.peer));
    // The system can have another theme than Oblique.
    let frame = egui::Frame::new()
        .fill(p.surface)
        .corner_radius(p.round)
        .inner_margin(14);
    let dialog = egui::Modal::new(id).frame(frame).show(ctx, |ui| {
        p.apply(ui);
        ui.set_width((ctx.content_rect().width() - 64.).clamp(210., 440.));
        let links = &question.links;
        let one = links.len() == 1;
        ui.heading(if one && links[0].page.is_none() {
            "Эту ссылку Oblique не открывает"
        } else if one {
            "Открыть ссылку?"
        } else {
            "Ссылки в сообщении"
        });
        let mut buttons = |ui: &mut egui::Ui, index: usize, link: &Link| {
            if link.page.is_some() && ui.button("Открыть").clicked() && settled {
                chosen = Some(index);
            }
            if free && ui.button("Скопировать").clicked() && settled {
                ui.ctx().copy_text(link.address.clone());
                copied = true;
            }
        };
        let height = (ctx.content_rect().height() - 220.).max(80.);
        // The area remembers the height of an earlier question.
        let area = ScrollArea::vertical().max_height(height);
        area.min_scrolled_height(height).show(ui, |ui| {
            for (index, link) in links.iter().take(LISTED).enumerate() {
                ui.push_id(index, |ui| {
                    describe(ui, link, p);
                    if !one {
                        ui.horizontal_wrapped(|ui| buttons(ui, index, link));
                    }
                });
            }
            if links.len() > LISTED {
                ui.weak(format!("Показаны первые {LISTED} ссылок."));
            }
        });
        ui.horizontal_wrapped(|ui| {
            if one {
                buttons(ui, 0, &links[0]);
            }
            let close = ui.button(if one {
                "Отмена"
            } else {
                "Закрыть"
            });
            if first {
                close.request_focus();
            }
            closed |= close.clicked() && settled;
        });
    });
    closed |= copied || dialog.should_close() && (settled || escape && !first);
    if closed || chosen.is_some() {
        // The keyboard goes on where it was.
        m.links.focus = question.focus;
        ctx.request_repaint();
        if let Some(index) = chosen {
            m.links
                .chosen
                .extend(question.links.swap_remove(index).page);
        }
    } else {
        m.links.question = Some(question);
    }
}

fn describe(ui: &mut egui::Ui, link: &Link, p: Palette) {
    if let Some(site) = link.page.as_ref().and_then(Address::site) {
        ui.label(RichText::new(format!("Сайт: {site}")).strong());
    }
    let shown = crate::model::short_line(&link.address, 400);
    ui.add(egui::Label::new(RichText::new(shown).monospace()).wrap());
    match &link.page {
        None if web::elsewhere(&link.address) => {
            ui.label("Открываются только сайты и почта.");
        }
        None => {
            ui.label("Oblique не может открыть этот адрес.");
        }
        Some(page) if page.doubtful => {
            let text = "Адрес может вводить в заблуждение. Проверьте имя сайта.";
            ui.colored_label(p.danger, text);
        }
        Some(_) => (),
    }
}

/// Runs after the window has been drawn. The lab and the tests open nothing.
pub(crate) fn open_chosen(ctx: &Context, m: &mut Model, offline: bool) {
    for address in std::mem::take(&mut m.links.chosen) {
        if offline {
            m.say("Стенд не открывает ссылки.".to_owned());
            continue;
        }
        let ctx = ctx.clone();
        let opening = web::open(&address, move || ctx.request_repaint());
        m.links.opening.push(opening);
    }
}

/// The items for the link below the pointer in the menu of a message.
pub(super) fn menu(ui: &mut egui::Ui, link: &Link, free: bool) -> bool {
    let mut open = false;
    if link.page.is_some() && ui.button("Открыть ссылку").clicked() {
        open = true;
        ui.close();
    }
    if free && ui.button("Скопировать ссылку").clicked() {
        ui.ctx().copy_text(link.address.clone());
        ui.close();
    }
    ui.separator();
    open
}

pub(super) fn has_links(row: &Message) -> bool {
    row.extra
        .marks
        .iter()
        .any(|mark| rich_text::is_link(&mark.style))
}

#[cfg(all(test, feature = "lab"))]
mod tests;
