// SPDX-License-Identifier: GPL-3.0-or-later
//! Bubble corners and groups of one author. MawGram 005e8da8, Message::countMessageRounding,
//! Element::computeIsAttachToPrevious, and Ui::PaintBubble.
use super::portraits;
use crate::theme::{Bubble, Mode, Palette, Theme};
use eframe::egui::{
    Color32, CornerRadius, FontId, Galley, Mesh, Painter, Rect, Stroke, StrokeKind, Ui,
    text::{LayoutJob, TextWrapping},
    vec2,
};
use oblique_telegram::{Message, RowEnd};
use std::sync::Arc;

pub(super) fn can_join(previous: &Message, row: &Message) -> bool {
    // The transport compares authors, topics and forwards. A row without a
    // known author, such as one that only has an ID yet, stays on its own.
    previous.byline.group != 0
        && previous.byline.group == row.byline.group
        && previous.byline.end != RowEnd::Buttons
        && previous.peer == row.peer
        && portraits::own(previous) == portraits::own(row)
        && previous.id.0 > 0
        && previous.id.0 < row.id.0
        && previous.date > 0
        && row.date > 0
        && previous.date.abs_diff(row.date) < 900
}

/// The author's name on one line, only above the first row of a group.
pub(super) fn name(
    ui: &Ui,
    row: &Message,
    joined_above: bool,
    width: f32,
    palette: &Palette,
) -> Option<Arc<Galley>> {
    let author = row.byline.author.as_ref()?;
    if joined_above || author.name.trim().is_empty() {
        return None;
    }
    // A message can be outgoing and still speak as a channel.
    let ink = if portraits::own(row) {
        palette.outgoing.text
    } else {
        palette.names[usize::from(author.color) % palette.names.len()]
    };
    let shown = if palette.streamer.authors() {
        crate::streamer::HIDDEN.to_owned()
    } else {
        author.name.replace(['\n', '\r'], " ")
    };
    let mut job = LayoutJob::simple_singleline(shown, FontId::proportional(15.), ink);
    job.wrap = TextWrapping::truncate_at_width(width.max(40.));
    Some(ui.painter().layout_job(job))
}

#[derive(Clone, Copy)]
pub(super) struct Shape {
    corners: CornerRadius,
    pointed: bool,
    outgoing: bool,
}

pub(super) fn shape(
    row: &Message,
    joined_above: bool,
    joined_below: bool,
    radius: u8,
    theme: Theme,
) -> Shape {
    let mut corners = CornerRadius::same(radius);
    let own = portraits::own(row);
    let (top, bottom) = if own {
        (&mut corners.ne, &mut corners.se)
    } else {
        (&mut corners.nw, &mut corners.sw)
    };
    if joined_above {
        *top = 6;
    }
    let mut pointed = false;
    if joined_below {
        *bottom = 6;
    } else if !theme.remove_message_tail
        && row.byline.end == RowEnd::Text
        && !super::photo::ends(row)
    {
        // Only Classic extends beyond the bubble. Glass and both MD3 modes
        // represent the same tail with a tighter corner, inside the border.
        pointed = theme.mode == Mode::Classic;
        *bottom = if pointed { 0 } else { 4 };
    }
    Shape {
        corners,
        pointed,
        outgoing: own,
    }
}

impl Shape {
    pub(super) fn paint(
        self,
        painter: &Painter,
        rect: Rect,
        colors: Bubble,
        highlight: Option<Color32>,
    ) {
        if self.pointed {
            paint_tail(painter, rect, self.outgoing, colors.fill);
        }
        painter.rect(
            rect,
            self.corners,
            colors.fill,
            colors.border,
            StrokeKind::Inside,
        );
        if let Some(color) = highlight {
            self.outline(painter, rect, color);
        }
    }

    pub(super) fn outline(self, painter: &Painter, rect: Rect, color: Color32) {
        let stroke = Stroke::new(2., color);
        painter.rect_stroke(rect, self.corners, stroke, StrokeKind::Inside);
    }

    /// The corners of a picture which touches the top or the bottom.
    pub(super) fn picture(self, top: bool, bottom: bool) -> CornerRadius {
        let mut corners = self.corners;
        if !top {
            (corners.nw, corners.ne) = (0, 0);
        }
        if !bottom {
            (corners.sw, corners.se) = (0, 0);
        }
        corners
    }
}

// A 6×10 quadratic curve in the existing gutter. The concave shape needs a
// fan with an explicit origin. An inner overlap of one physical pixel keeps
// the opaque Classic fill continuous across the antialiased rectangle edge.
fn paint_tail(painter: &Painter, rect: Rect, outgoing: bool, fill: Color32) {
    let (base, sign) = if outgoing {
        (rect.right_bottom(), 1.)
    } else {
        (rect.left_bottom(), -1.)
    };
    let pixel = 1. / painter.pixels_per_point();
    const STEPS: u32 = 8;
    let mut mesh = Mesh::default();
    mesh.reserve_vertices((2 * STEPS + 3) as usize);
    mesh.reserve_triangles((3 * STEPS) as usize);
    mesh.colored_vertex(base - vec2(pixel * sign, 0.), fill);
    for i in 0..=STEPS {
        let t = i as f32 / STEPS as f32;
        let s = 1. - t;
        let inside = base + vec2(sign * (6. * t * t - pixel * s), -10. * s * s);
        let normal = vec2(sign * 20. * s, -12. * t - pixel).normalized();
        mesh.colored_vertex(inside, fill);
        mesh.colored_vertex(inside + pixel * normal, Color32::TRANSPARENT);
        if i > 0 {
            let v = 2 * i + 1;
            mesh.add_triangle(0, v - 2, v);
            mesh.add_triangle(v - 2, v - 1, v);
            mesh.add_triangle(v - 1, v + 1, v);
        }
    }
    painter.add(mesh);
}

#[cfg(test)]
mod tests;
