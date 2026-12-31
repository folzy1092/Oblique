// SPDX-License-Identifier: GPL-3.0-or-later
//! One explicit, bounded decode. No URLs, disk paths, thumbnail loaders or cache.
use eframe::egui::{self, ColorImage, Context, TextureHandle};
use image::{
    DynamicImage, ImageDecoder, Limits,
    codecs::{jpeg::JpegDecoder, png::PngDecoder},
};
use oblique_telegram::{Document, DocumentKind};
use std::{
    io::Cursor,
    sync::{Weak, mpsc},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

pub(super) enum Preview {
    Downloading(Instant),
    Decoding(mpsc::Receiver<Option<ColorImage>>, Instant),
    Ready { texture: TextureHandle, view: View },
    Failed { reason: String, again: bool },
}

#[derive(PartialEq)]
pub(super) enum Answer {
    Keep,
    Close,
    Again,
}

const FORMATS: &str = "Поддерживаются статичные PNG и JPEG до 256 КиБ, до 2048 пикселей по каждой стороне и до 2 097 152 пикселей суммарно.";

/// Only transform a clipped texture. Zoom never decodes a second copy or
/// creates a resized buffer, and closing the modal drops all view state.
#[derive(Default)]
pub(super) struct View {
    scale: Option<f32>,
    offset: egui::Vec2,
}

impl View {
    #[cfg(all(test, feature = "lab"))]
    pub(super) fn offset(&self) -> egui::Vec2 {
        self.offset
    }

    fn show(&mut self, ui: &mut egui::Ui, texture: &TextureHandle, height: f32, name: &str) {
        use egui::{Button, Color32, CursorIcon, Pos2, Rect, Sense, Vec2, vec2};
        let size = texture.resolution_vec2();
        let width = ui.available_width();
        let fit = (width / size.x).min(height / size.y).min(1.);
        let current = self.scale.unwrap_or(fit).max(fit);
        let mut target = current;
        ui.horizontal_wrapped(|ui| {
            let minus = ui
                .add_enabled(current > fit, Button::new("−"))
                .on_hover_text("Уменьшить");
            let plus = ui
                .add_enabled(current < 4., Button::new("+"))
                .on_hover_text("Увеличить");
            ui.ctx()
                .accesskit_node_builder(minus.id, |node| node.set_label("Уменьшить"));
            ui.ctx()
                .accesskit_node_builder(plus.id, |node| node.set_label("Увеличить"));
            if minus.clicked() {
                target = (current / 1.5).max(fit);
            } else if plus.clicked() {
                target = (current * 1.5).min(4.);
            }
            if ui.button("Вписать").clicked() {
                target = fit;
            }
            if ui.button("1:1").on_hover_text("Исходный размер").clicked() {
                target = 1.;
            }
            ui.label(format!("{:.0} %", target * 100.));
        });
        let (viewport, response) = ui.allocate_exact_size(
            vec2(width, height.min((size.y * fit).max(190.))),
            Sense::drag(),
        );
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, name));
        let scaled = size * target;
        let edge = ((scaled - viewport.size()) * 0.5).max(Vec2::ZERO);
        let mut drag = response.drag_delta();
        if edge != Vec2::ZERO && response.has_focus() {
            // Tab still leaves the picture. The keys show the side they name.
            let filter = egui::EventFilter {
                horizontal_arrows: true,
                vertical_arrows: true,
                ..Default::default()
            };
            ui.memory_mut(|m| m.set_focus_lock_filter(response.id, filter));
            use egui::Key::*;
            for (key, step) in [
                (ArrowLeft, vec2(40., 0.)),
                (ArrowRight, vec2(-40., 0.)),
                (ArrowUp, vec2(0., 40.)),
                (ArrowDown, vec2(0., -40.)),
            ] {
                let times = ui.input_mut(|i| i.count_and_consume_key(egui::Modifiers::NONE, key));
                drag += step * times as f32;
            }
        }
        if edge != Vec2::ZERO {
            let cursor = if response.dragged() {
                CursorIcon::Grabbing
            } else {
                CursorIcon::Grab
            };
            response.clone().on_hover_cursor(cursor);
        }
        // Keep the current image point under the center, then constrain pan
        // independently in each axis, including after a window resize.
        self.scale = (target > fit).then_some(target);
        self.offset = (self.offset * (target / current) + drag).clamp(-edge, edge);
        ui.painter_at(viewport).image(
            texture.id(),
            Rect::from_center_size(viewport.center() + self.offset, scaled),
            Rect::from_min_max(Pos2::ZERO, egui::pos2(1., 1.)),
            Color32::WHITE,
        );
        if response.has_focus() {
            let ring = ui.visuals().selection.stroke;
            ui.painter()
                .rect_stroke(viewport, 2., ring, egui::StrokeKind::Inside);
        }
    }
}

/// Cameras store the sensor's picture and how to turn it. Senders declare the
/// size either before or after the turn.
fn pixels(mut decoder: impl ImageDecoder, declared: Option<(u32, u32)>) -> Option<DynamicImage> {
    use image::metadata::Orientation::*;
    let turn = decoder.orientation().unwrap_or(NoTransforms);
    let sideways = matches!(turn, Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH);
    let (w, h) = decoder.dimensions();
    if !DocumentKind::valid_dimensions(w, h)
        || declared.is_some_and(|size| size != (w, h) && !(sideways && size == (h, w)))
        || decoder.total_bytes() > 16 * 1024 * 1024
    {
        return None;
    }
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(turn);
    Some(image)
}

pub(super) fn decode(
    kind: DocumentKind,
    declared: Option<(u32, u32)>,
    bytes: &[u8],
) -> Option<ColorImage> {
    if !(1..=256 * 1024).contains(&bytes.len()) {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(16 * 1024 * 1024);
    let input = Cursor::new(bytes);
    let image = match kind {
        DocumentKind::Png => {
            let decoder = PngDecoder::with_limits(input, limits).ok()?;
            if decoder.is_apng().ok()? {
                return None;
            }
            pixels(decoder, declared)?
        }
        DocumentKind::Jpeg => {
            let mut decoder = JpegDecoder::new(input).ok()?;
            decoder.set_limits(limits).ok()?;
            pixels(decoder, declared)?
        }
        DocumentKind::Text => return None,
    };
    let (w, h) = (image.width() as usize, image.height() as usize);
    let rgba = Zeroizing::new(image.into_rgba8().into_raw());
    Some(ColorImage::from_rgba_unmultiplied([w, h], &rgba))
}

pub(super) fn start(doc: Document, ticket: Weak<()>, bytes: Zeroizing<Vec<u8>>) -> Option<Preview> {
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("oblique-image-preview".into())
        .spawn(move || {
            if ticket.strong_count() == 0 {
                return;
            }
            let image = (doc.size() == bytes.len())
                .then(|| decode(doc.kind(), doc.dimensions(), &bytes))
                .flatten();
            if ticket.strong_count() != 0 {
                let _ = tx.send(image);
            }
        })
        .ok()?;
    Some(Preview::Decoding(rx, Instant::now()))
}

impl Preview {
    pub(super) fn failed(reason: &str, again: bool) -> Self {
        Self::Failed {
            reason: format!("Не удалось открыть изображение. {reason}"),
            again,
        }
    }

    /// The second click of a double-click must not close a `fresh` window,
    /// whether it lands on the backdrop or on a button that has just appeared.
    pub(super) fn show(&mut self, ctx: &Context, id: egui::Id, name: &str, fresh: bool) -> Answer {
        if let Self::Decoding(rx, started) = self {
            match rx.try_recv() {
                Ok(Some(image))
                    if image
                        .resolution()
                        .iter()
                        .all(|n| *n <= ctx.input(|i| i.max_texture_side)) =>
                {
                    *self = Self::Ready {
                        texture: ctx.load_texture(
                            "image-preview",
                            image,
                            egui::TextureOptions::LINEAR,
                        ),
                        view: View::default(),
                    };
                }
                Err(mpsc::TryRecvError::Empty) if started.elapsed() < Duration::from_secs(10) => (),
                Err(mpsc::TryRecvError::Empty) => {
                    *self = Self::failed("Обработка заняла слишком много времени.", true);
                }
                _ => *self = Self::failed(FORMATS, false),
            }
        }
        let size = ctx.content_rect().size();
        let width = (size.x - 64.).clamp(210., 880.);
        let height = (size.y - 164.).clamp(80., 680.);
        let modal = egui::Modal::new(id).show(ctx, |ui| {
            ui.set_width(width);
            ui.add(
                egui::Label::new(egui::RichText::new(name).strong())
                    .truncate()
                    .selectable(false),
            );
            let label = match self {
                Self::Downloading(_) | Self::Decoding(..) => {
                    ctx.request_repaint_after(Duration::from_millis(100));
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Проверяем изображение…");
                    });
                    "Отмена"
                }
                Self::Ready { texture, view } => {
                    view.show(ui, texture, height, name);
                    ui.weak(format!(
                        "{} × {} пикс.",
                        texture.resolution()[0],
                        texture.resolution()[1]
                    ));
                    "Закрыть"
                }
                Self::Failed { reason, again } => {
                    ui.label(reason.as_str());
                    if *again && ui.button("Повторить").clicked() {
                        return Answer::Again;
                    }
                    "Закрыть"
                }
            };
            let end = ui.button(label);
            if end.clicked() && !(fresh && end.clicked_by(egui::PointerButton::Primary)) {
                Answer::Close
            } else {
                Answer::Keep
            }
        });
        let stray = fresh && modal.backdrop_response.clicked();
        if modal.should_close() && !stray {
            return Answer::Close;
        }
        modal.inner
    }
}
