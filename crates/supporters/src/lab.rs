//! No live source or peer input. All entry points except the labelled
//! preview stay private. This module is absent from ordinary builds.
use super::{Id, InvalidSnapshot, MAX_ID, Snapshot};
use egui::{Color32, Rect, Role, Sense, Stroke, Ui, Vec2, WidgetInfo, vec2};
use std::sync::Arc;

// Both fixture values are outside the valid Telegram user and channel
// ranges. They exercise the 48-bit compact format only.
const SAMPLE: &[u8] =
    br#"{"supporters":["281474976710655"],"supporterChannels":[281474976710654]}"#;
const TOGGLE: &str = "Пример стрелки AyuGram / exteraGram";
const CAPTION: &str = "Вымышленные примеры без доступа к сети. Стрелка не подтверждает личность и не даёт привилегий.";

enum Peer {
    User(u64),
    Channel(u64),
}

#[derive(Default, Clone)]
struct Arrows {
    enabled: bool,
    snapshot: Option<Arc<Snapshot>>,
}

impl Arrows {
    fn enable(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.snapshot = None;
        }
    }

    // Synchronous, fixture-only. Invalid data leaves the previous list
    // untouched. A valid empty response revokes all previous matches.
    fn refresh(&mut self, bytes: &[u8]) -> Result<bool, InvalidSnapshot> {
        if !self.enabled {
            return Ok(false);
        }
        let next = Snapshot::parse(bytes)?;
        if self.snapshot.as_deref() == Some(&next) {
            return Ok(false);
        }
        self.snapshot = Some(Arc::new(next));
        Ok(true)
    }

    fn matches(&self, peer: Peer) -> bool {
        self.snapshot.as_ref().is_some_and(|snapshot| match peer {
            Peer::User(id) => snapshot.0.supporters.contains(&Id(id)),
            Peer::Channel(id) => snapshot.0.channels.contains(&Id(id)),
        })
    }

    // The caller offers a free secondary slot after official statuses
    // and any higher priority client badge. No slot means no layout cost.
    fn secondary(&self, ui: &mut Ui, peer: Peer, free_side: Option<f32>, color: Color32) {
        let Some(side) = free_side else { return };
        if !(12.0..=96.0).contains(&side) || side > ui.available_width() || !self.matches(peer) {
            return;
        }
        let (rect, response) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
        response.widget_info(|| {
            WidgetInfo::labeled(
                Role::Image,
                ui.is_enabled(),
                "Пример стрелки поддержки AyuGram / exteraGram",
            )
        });
        response.on_hover_text(CAPTION);
        paint(ui, rect, color);
    }
}

// An original open diagonal arrow. Using native points and an explicit
// clip keeps the anti-aliased ends inside the reserved area at every DPI.
fn paint(ui: &Ui, rect: Rect, color: Color32) {
    let side = rect.width().min(rect.height());
    let point = |x, y| rect.center() + vec2(x, y) * side;
    let painter = ui.painter_at(rect);
    let stroke = Stroke::new(side * 0.145, color);
    let tip = point(0.27, -0.27);
    for end in [point(-0.28, 0.28), point(-0.16, -0.27), point(0.27, 0.16)] {
        painter.line_segment([end, tip], stroke);
        painter.circle_filled(end, stroke.width * 0.5, color);
    }
    painter.circle_filled(tip, stroke.width * 0.5, color);
}

/// Opt-in visual sample for the isolated lab settings page. This does
/// not read or set the legacy preference and cannot receive a real peer.
pub fn preview(ui: &mut Ui, accent: Color32) {
    let key = ui.make_persistent_id("oblique.supporter.sample");
    let mut arrows = ui.data(|d| d.get_temp::<Arrows>(key)).unwrap_or_default();
    let mut enabled = arrows.enabled;
    if ui.checkbox(&mut enabled, TOGGLE).changed() {
        arrows.enable(enabled);
        if enabled {
            if arrows.refresh(SAMPLE).is_err() {
                ui.label("Не удалось показать пример.");
                return;
            }
            ui.data_mut(|d| d.insert_temp(key, arrows.clone()));
        } else {
            ui.data_mut(|d| d.remove::<Arrows>(key));
        }
    }
    if enabled {
        ui.label(CAPTION);
        for (title, peer) in [
            ("Пользователь", Peer::User(MAX_ID)),
            ("Канал", Peer::Channel(MAX_ID - 1)),
            ("Канал без значка", Peer::Channel(MAX_ID)),
        ] {
            ui.horizontal(|ui| {
                ui.label(title);
                arrows.secondary(ui, peer, Some(20.0), accent);
            });
        }
    }
}

#[cfg(test)]
mod tests;
