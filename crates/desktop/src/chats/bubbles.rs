// SPDX-License-Identifier: GPL-3.0-or-later
//! Text and file bubble corners. MawGram 005e8da8, Message::countMessageRounding,
//! Element::computeIsAttachToPrevious, and Ui::PaintBubble.
use crate::theme::{Bubble, Mode, Theme};
use eframe::egui::{Color32, CornerRadius, Mesh, Painter, Rect, Stroke, StrokeKind, vec2};
use oblique_telegram::{Message, TextKind};

fn ordinary(row: &Message) -> bool {
    row.text_kind == TextKind::Plain && row.document.is_none() && !row.text.is_empty()
}

pub(super) fn can_join(previous: &Message, row: &Message) -> bool {
    // Only a direct chat has a known sender on both sides of the projection.
    // For groups, channels and forwards the direction alone is insufficient.
    previous.peer.0 > 0
        && previous.peer == row.peer
        && previous.outgoing == row.outgoing
        && previous.id.0 > 0
        && previous.id.0 < row.id.0
        && previous.date > 0
        && row.date > 0
        && previous.date.abs_diff(row.date) < 900
        && ordinary(previous)
        && ordinary(row)
}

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
    let (top, bottom) = if row.outgoing {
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
    } else if !theme.remove_message_tail {
        // Every row here is text or a file. MawGram omits the tail only for
        // media that fills the bubble's bottom edge and for bot keyboards.
        // Only Classic extends beyond the bubble. Glass and both MD3 modes
        // represent the same tail with a tighter corner, inside the border.
        pointed = theme.mode == Mode::Classic;
        *bottom = if pointed { 0 } else { 4 };
    }
    Shape {
        corners,
        pointed,
        outgoing: row.outgoing,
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
            painter.rect_stroke(
                rect,
                self.corners,
                Stroke::new(2., color),
                StrokeKind::Inside,
            );
        }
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
