// SPDX-License-Identifier: GPL-3.0-or-later
//! The round button in the corner of the history: back to the answer from which
//! a person has come, otherwise down to the new messages or to the end.
//! MawGram 005e8da8, history/view/history_view_corner_buttons.cpp and
//! HistoryWidget::cornerButtonsDownShown.
use crate::{model::Timeline, theme::Palette};
use eframe::egui::{
    Color32, FontId, Id, Rect, Response, Sense, Shadow, Stroke, Ui, WidgetInfo, accesskit::Role,
    pos2, vec2,
};
use oblique_telegram::MessageId;

/// How far the end has to be below the view.
const AFTER: f32 = 480.;
const SIZE: f32 = 42.;
const BADGE: f32 = 22.;
/// From the circle to the right and the lower edge of the history.
const RIGHT: f32 = 17.;
const BELOW: f32 = 15.;
/// The deepest chain of answers which can be walked back.
const MOST: usize = 64;

/// Where a person has pressed a header, and what stood on the screen then.
#[derive(Clone, Copy)]
pub struct Return {
    pub answer: MessageId,
    place: Option<(MessageId, f32)>,
    width: f32,
}

#[derive(Default)]
pub struct Returns(Vec<Return>);

impl Returns {
    /// The view goes from an answer to the message which it answers.
    pub(super) fn leave(
        &mut self,
        answer: MessageId,
        to: MessageId,
        place: Option<(MessageId, f32)>,
        width: f32,
    ) {
        self.reached(to);
        self.reached(answer);
        if self.0.len() == MOST {
            self.0.remove(0);
        }
        self.0.push(Return {
            answer,
            place,
            width,
        });
    }

    fn reached(&mut self, id: MessageId) {
        while self.0.pop_if(|last| last.answer == id).is_some() {}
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
    /// This is the second press of a double click.
    pub echo: bool,
}

fn index(t: &Timeline, id: MessageId) -> Option<usize> {
    t.rows.binary_search_by_key(&id.0, |row| row.id.0).ok()
}

pub(super) fn show(ui: &Ui, t: &mut Timeline, view: &View, p: &Palette) -> Option<Way> {
    let bottom = view.y + view.area.height();
    // A place which is still being looked for says nothing yet.
    if !t.restore && !t.rows.is_empty() {
        while let Some(back) = t.returns.0.last() {
            let passed = bottom >= view.content - 0.5
                || index(t, back.answer)
                    .is_none_or(|i| t.heights.top(i) < view.y + view.area.height() / 2.);
            if !passed {
                break;
            }
            t.returns.0.pop();
        }
    }
    let back = t.returns.0.last().copied();
    let unread = view
        .unread
        .filter(|id| index(t, *id).is_some_and(|i| t.heights.top(i) >= bottom));
    let shown =
        !t.rows.is_empty() && (back.is_some() || unread.is_some() || bottom + AFTER < view.content);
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
    let response = ui.interact(circle, view.id, sense);
    paint(ui, view, circle, &response, p);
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
            ui.weak("С клавишей Ctrl: к последним сообщениям");
        }
    });
    if !response.clicked() || view.echo && response.interact_pointer_pos().is_some() {
        return None;
    }
    let down = ui.input(|i| i.modifiers.command);
    Some(match (back.filter(|_| !down), unread) {
        (Some(back), _) => Way::Back(back),
        (None, Some(id)) => Way::Unread(id),
        (None, None) => Way::End,
    })
}

fn paint(ui: &Ui, view: &View, circle: Rect, response: &Response, p: &Palette) {
    let painter = ui.painter_at(view.area);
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
    if let Some(count) = view.count {
        let font = FontId::proportional(12.);
        let text = painter.layout_no_wrap(count.to_owned(), font, p.on_primary);
        let size = vec2((14. + text.size().x).max(BADGE), BADGE);
        let badge = Rect::from_center_size(circle.center_top() - vec2(0., 4.), size);
        painter.rect_filled(badge, BADGE as u8 / 2, p.primary);
        painter.galley(badge.center() - text.size() / 2., text, p.on_primary);
    }
}

impl Timeline {
    /// The view stands again as it did when the person has left the answer.
    pub(super) fn go_back(&mut self, back: Return, width: f32) {
        self.returns.reached(back.answer);
        // In another width the same offset would show other rows.
        if let Some((id, offset)) = back.place
            && width == back.width
            && index(self, id).is_some()
        {
            self.begin_at(id);
            self.anchor = Some((id, offset));
        }
    }

    /// The next frame shows the end and follows it.
    pub(super) fn go_to_end(&mut self) {
        self.returns.0.clear();
        self.anchor = None;
        self.restore = false;
        self.at_bottom = true;
    }
}
