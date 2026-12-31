// SPDX-License-Identifier: GPL-3.0-or-later
//! The round button in the corner of the history: back to the answer from which
//! a person has come, otherwise down to the new messages or to the end.
//! MawGram 005e8da8, history/view/history_view_corner_buttons.cpp and
//! HistoryWidget::cornerButtonsDownShown.
use super::photo;
use crate::{model::Timeline, theme::Palette};
use eframe::egui::{
    Color32, Event, FontId, Galley, Id, Rect, Response, Sense, Shadow, Stroke, Ui, WidgetInfo,
    accesskit::Role, pos2, vec2,
};
use oblique_telegram::MessageId;
use std::sync::Arc;

/// How far the end has to be below the view.
const AFTER: f32 = 480.;
const SIZE: f32 = 42.;
const BADGE: f32 = 22.;
/// From the circle to the right and the lower edge of the history.
const RIGHT: f32 = 17.;
const BELOW: f32 = 15.;
/// The deepest chain of answers which can be walked back.
const MOST: usize = 64;
/// How often a place is corrected after its rows have been measured.
const TRIES: u8 = 4;

/// Where a person has pressed a header, and what stood on the screen then.
#[derive(Clone, Copy)]
pub struct Return {
    pub answer: MessageId,
    place: Option<(MessageId, f32)>,
    room: Room,
    /// How much of the answer was above the lower edge.
    seen: f32,
}

/// The bubbles are at most so wide, and the history is so high.
#[derive(Clone, Copy)]
pub(super) struct Room {
    pub width: f32,
    pub height: f32,
}

#[derive(Default)]
pub struct Returns {
    places: Vec<Return>,
    /// The new messages which the person has asked for are not on the screen
    /// yet. They count as read also with an open field for a search.
    pub(super) arriving: bool,
    /// The view has just gone back there. Rows which are drawn for the first
    /// time can still move the answer out of it.
    landing: Option<(Return, u8)>,
}

impl Returns {
    fn reached(&mut self, id: MessageId) {
        while self.places.pop_if(|last| last.answer == id).is_some() {}
    }
}

pub(super) enum Way {
    Back(Return),
    Unread(MessageId),
    End,
}

/// The history after it has been shown.
pub(super) struct View<'a> {
    pub id: Id,
    pub area: Rect,
    /// From the first row to the upper edge of the area.
    pub y: f32,
    pub content: f32,
    pub unread: Option<MessageId>,
    /// The number of new messages.
    pub count: Option<&'a str>,
    /// For the bubbles.
    pub width: f32,
    /// A click belongs to something else: it is the second one on a header, or
    /// it closes a menu.
    pub deaf: bool,
}

fn index(t: &Timeline, id: MessageId) -> Option<usize> {
    t.rows.binary_search_by_key(&id.0, |row| row.id.0).ok()
}

/// Whether the end is far. What stands below the view and has not been drawn
/// since the last change still counts as one line of text.
fn far(t: &Timeline, bottom: f32, view: &View) -> bool {
    let mut left = view.content - bottom;
    let mut i = t.rows.len();
    while left <= AFTER && i > 0 && t.heights.top(i - 1) >= bottom {
        i -= 1;
        let known = t.heights.top(i + 1) - t.heights.top(i);
        let row = &t.rows[i];
        let mut whole = least(&row.text, view.width);
        if let Some(picture) = photo::of(row) {
            whole += photo::area(picture.size(), view.width, 0., None).y;
        }
        left += (whole - known).max(0.);
    }
    left > AFTER
}

/// A text of narrow letters is at least so high.
fn least(text: &str, width: f32) -> f32 {
    let lines = |line: &str| (line.chars().count() as f32 * 5. / width).ceil().max(1.);
    text.lines().map(lines).sum::<f32>() * 16.
}

pub(super) fn show(ui: &Ui, t: &mut Timeline, view: &View, p: &Palette) -> Option<Way> {
    let bottom = view.y + view.area.height();
    t.land_again(view);
    // A place which is still being looked for says nothing yet.
    if !t.restore && !t.rows.is_empty() {
        while let Some(back) = t.returns.places.last() {
            let passed = bottom >= view.content - 0.5
                || index(t, back.answer)
                    .is_none_or(|i| t.heights.top(i) < view.y + view.area.height() / 2.);
            if !passed {
                break;
            }
            t.returns.places.pop();
        }
    }
    let back = t.returns.places.last().copied();
    let unread = view
        .unread
        .filter(|id| index(t, *id).is_some_and(|i| t.heights.top(i) >= bottom));
    let shown = !t.rows.is_empty() && (back.is_some() || unread.is_some() || far(t, bottom, view));
    let time = if p.motion { 0.15 } else { 0. };
    let part = ui
        .ctx()
        .animate_bool_with_time(view.id.with("shown"), shown, time);
    if part <= 0. {
        return None;
    }
    // It comes from below the edge.
    let hidden = (1. - part) * (SIZE + 2. * BELOW);
    let corner = pos2(view.area.right() - RIGHT, view.area.bottom() - BELOW);
    let circle = Rect::from_min_size(corner - vec2(SIZE, SIZE), vec2(SIZE, SIZE))
        .translate(vec2(0., hidden));
    let sense = if shown {
        Sense::click()
    } else {
        Sense::hover()
    };
    let badge = view.count.map(|count| {
        let font = FontId::proportional(12.);
        let text = ui
            .painter()
            .layout_no_wrap(count.to_owned(), font, p.on_primary);
        let size = vec2((14. + text.size().x).max(BADGE), BADGE);
        let center = circle.center_top() - vec2(0., 4.);
        (Rect::from_center_size(center, size), text)
    });
    let whole = badge
        .as_ref()
        .map_or(circle, |(rect, _)| circle.union(*rect));
    let response = ui.interact(whole, view.id, sense);
    paint(ui, view.area, circle, badge, &response, p);
    if !shown {
        return None;
    }
    let label = match (back, unread) {
        (Some(_), _) => "Вернуться к ответу",
        (None, Some(_)) => "К новым сообщениям",
        (None, None) => "К последним сообщениям",
    };
    response.widget_info(|| {
        let label = match view.count {
            Some(count) => format!("{label}. Непрочитанных: {count}"),
            None => label.to_owned(),
        };
        WidgetInfo::labeled(Role::Button, true, label)
    });
    let response = response.on_hover_ui(|ui| {
        ui.label(label);
        if back.is_some() {
            let key = if ui.ctx().os().is_mac() {
                "Cmd"
            } else {
                "Ctrl"
            };
            let to = if unread.is_some() {
                "новым"
            } else {
                "последним"
            };
            ui.weak(format!("С клавишей {key}: к {to} сообщениям"));
        }
    });
    // A held key would run past everything on the way.
    let held = |event: &Event| matches!(event, Event::Key { repeat: true, .. });
    let ignored = match response.interact_pointer_pos() {
        Some(_) => view.deaf,
        None => ui.input(|i| i.events.iter().any(held)),
    };
    if !response.clicked() || ignored {
        return None;
    }
    let down = ui.input(|i| i.modifiers.command);
    Some(match (back.filter(|_| !down), unread) {
        (Some(back), _) => Way::Back(back),
        (None, Some(id)) => Way::Unread(id),
        (None, None) => Way::End,
    })
}

fn paint(
    ui: &Ui,
    area: Rect,
    circle: Rect,
    badge: Option<(Rect, Arc<Galley>)>,
    response: &Response,
    p: &Palette,
) {
    let painter = ui.painter_at(area);
    let over = response.hovered() || response.is_pointer_button_down_on();
    let shadow = Shadow {
        offset: [0, 1],
        blur: 5,
        spread: 0,
        color: Color32::from_black_alpha(70),
    };
    painter.add(shadow.as_shape(circle, SIZE as u8 / 2));
    // Words behind it must not shine through a glass surface.
    let fill = if over { p.highest } else { p.high };
    painter.circle_filled(circle.center(), SIZE / 2., fill.to_opaque());
    if response.has_focus() {
        let ring = Stroke::new(2., p.primary);
        painter.circle_stroke(circle.center(), SIZE / 2. - 1., ring);
    }
    let ink = Stroke::new(2., if over { p.text } else { p.muted });
    let tip = circle.center() + vec2(0., 4.);
    for side in [-7., 7.] {
        painter.line_segment([tip + vec2(side, -7.), tip], ink);
    }
    if let Some((badge, text)) = badge {
        painter.rect_filled(badge, BADGE as u8 / 2, p.primary);
        painter.galley(badge.center() - text.size() / 2., text, p.on_primary);
    }
}

impl Timeline {
    /// The view goes from an answer to the message which it answers.
    pub(super) fn leave_answer(&mut self, answer: MessageId, to: MessageId, room: Room) {
        self.returns.reached(to);
        self.returns.reached(answer);
        if self.returns.places.len() == MOST {
            self.returns.places.remove(0);
        }
        let place = self.anchor;
        let y = place.and_then(|place| self.offset(place));
        let row = index(self, answer).map(|i| (self.heights.top(i), self.heights.top(i + 1)));
        let seen = |(y, (top, end)): (f32, (f32, f32))| end.min(y + room.height) - top;
        self.returns.places.push(Return {
            answer,
            place,
            room,
            seen: y.zip(row).map_or(0., seen).max(0.),
        });
    }

    fn offset(&self, (id, offset): (MessageId, f32)) -> Option<f32> {
        index(self, id).map(|i| self.heights.top(i) + offset)
    }

    /// The view stands again as it did when the person has left the answer.
    pub(super) fn go_back(&mut self, back: Return, room: Room) {
        self.returns.reached(back.answer);
        // In another width the same offset would show other rows.
        if let Some(place) = back.place.filter(|(id, _)| index(self, *id).is_some())
            && room.width == back.room.width
        {
            // The rows between may not have been measured yet, so whether the
            // answer is there can only be seen after the next frame.
            self.returns.landing = Some((back, TRIES));
            self.begin_at(place.0);
            self.anchor = Some(place);
        }
    }

    /// Next to `y`, but with as much of the answer as there was. The history
    /// can be lower now, or the rows between longer.
    fn with_answer(&self, i: usize, y: f32, back: &Return, height: f32) -> f32 {
        let top = self.heights.top(i);
        // It could have begun above the view.
        y.max((top + back.seen - height).min(top))
    }

    fn show_at(&mut self, y: f32) {
        let first = self.heights.row(y);
        let id = self.rows[first].id;
        self.begin_at(id);
        self.anchor = Some((id, y - self.heights.top(first)));
    }

    fn land_again(&mut self, view: &View) {
        if self.restore {
            return;
        }
        if let Some((back, tries)) = self.returns.landing.take()
            && let Some(i) = index(self, back.answer)
        {
            let y = self.with_answer(i, view.y, &back, view.area.height());
            if (y - view.y).abs() > 1. && tries > 0 {
                self.returns.landing = Some((back, tries - 1));
                self.show_at(y);
            }
        }
    }

    /// The next frame shows the end and follows it.
    pub(super) fn go_to_end(&mut self) {
        self.returns.places.clear();
        self.anchor = None;
        self.restore = false;
        self.at_bottom = true;
    }
}
