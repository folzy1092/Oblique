// SPDX-License-Identifier: GPL-3.0-or-later
//! A photograph in the history: its place, the blurred preview which comes with
//! the message, and the picture itself when it has been loaded. MawGram 005e8da8,
//! history/view/media/history_view_photo.cpp and history_view_media_common.cpp.
use super::{bubbles, indicators, ticks};
use crate::theme::{Bubble, Palette};
use eframe::egui::{
    Align2, Color32, ColorImage, Context, FontId, Painter, Rect, TextureHandle, TextureOptions,
    Vec2, epaint::RectShape, pos2, vec2,
};
use image::{DynamicImage, ImageDecoder, Limits, codecs::jpeg::JpegDecoder};
use oblique_telegram::{Message, Picture, RowEnd};
use std::{
    collections::HashMap,
    io::Cursor,
    sync::{Arc, Weak},
};

/// chat.style: maxMediaSize, minPhotoSize, historyPhotoBubbleMinWidth,
/// mediaInBubbleSkip, msgDateImgDelta and msgDateImgPadding.
const MOST: f32 = 430.;
const LEAST: f32 = 100.;
const BUBBLE: f32 = 200.;
pub(super) const SKIP: f32 = 5.;
const EDGE: f32 = 4.;
const PAD: Vec2 = vec2(8., 2.);
const PILL: Color32 = Color32::from_black_alpha(0x54);

mod loads;
pub(crate) use loads::Loads;
pub(super) use loads::State;

pub(super) fn of(row: &Message) -> Option<&Arc<Picture>> {
    row.extra.picture.as_ref()
}

/// Nothing stands below the picture, neither a caption nor the time.
pub(super) fn ends(row: &Message) -> bool {
    of(row).is_some() && (row.text.is_empty() || row.byline.end == RowEnd::Media)
}

/// The room for a picture of this size. `stamp` is the width of the time and
/// `bubble` the width which the caption needs, zero for a name alone.
/// Photo::countCurrentSize.
pub(super) fn area(size: (u16, u16), room: f32, stamp: f32, bubble: Option<f32>) -> Vec2 {
    let whole = vec2(size.0.into(), size.1.into());
    let room = room.min(MOST);
    let scale = (room / whole.x).min(room / whole.y).min(1.);
    let mut area = whole * scale;
    let least = if bubble.is_some() { BUBBLE } else { LEAST };
    let least = least.max(stamp + 2. * (EDGE + PAD.x)).min(room);
    area.x = area.x.max(bubble.unwrap_or(0.)).clamp(least, room);
    area.y = area.y.max(LEAST);
    // A bubble can be wider than the picture. Give it more height if that
    // shows nearly all of it, instead of cutting it.
    if bubble.is_some() && fills(area, whole) {
        area.y = area.y.max(area.x * whole.y / whole.x);
    }
    area.round()
}

/// Whether a picture as wide as `area` loses at most a quarter of its height.
/// media_streaming_utility.cpp, FrameResizeMayExpand.
fn fills(area: Vec2, whole: Vec2) -> bool {
    let least = area.min_elem().min(whole.min_elem());
    let visible = 0.75 - 1. / least;
    let height = area.x * whole.y / whole.x;
    visible >= 0.5 && height >= area.y && height * visible <= area.y
}

/// The part of a texture which fills `area` without changing its proportions.
fn cover(area: Vec2, texture: Vec2) -> Rect {
    let scale = (area.x / texture.x).max(area.y / texture.y);
    Rect::from_center_size(pos2(0.5, 0.5), area / (texture * scale))
}

/// The previews on the screen. One is 40 points wide and quickly decoded, so
/// none is kept after it has left the screen.
#[derive(Default)]
pub(crate) struct Previews(HashMap<usize, Preview>);

struct Preview {
    /// Keeps the address, which is the key, from being used again. The bytes go
    /// together with the message.
    picture: Weak<Picture>,
    /// None if it cannot be decoded.
    texture: Option<TextureHandle>,
    shown: bool,
}

impl Previews {
    /// Once before anything is drawn.
    pub fn begin(&mut self) {
        self.0
            .retain(|_, preview| std::mem::take(&mut preview.shown));
    }

    /// Without the messages which have gone. Also while no chat is drawn.
    pub fn tidy(&mut self) {
        self.0
            .retain(|_, preview| preview.picture.strong_count() > 0);
    }

    pub(super) fn get(&mut self, ctx: &Context, picture: &Arc<Picture>) -> Option<&TextureHandle> {
        let entry = self.0.entry(Arc::as_ptr(picture).addr());
        let preview = entry.or_insert_with(|| Preview {
            picture: Arc::downgrade(picture),
            texture: decode(picture)
                .map(|image| ctx.load_texture("photo-preview", image, TextureOptions::LINEAR)),
            shown: true,
        });
        preview.shown = true;
        preview.texture.as_ref()
    }
}

fn decode(picture: &Picture) -> Option<ColorImage> {
    let mut decoder = JpegDecoder::new(Cursor::new(picture.preview()?)).ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(255);
    limits.max_image_height = Some(255);
    limits.max_alloc = Some(1024 * 1024);
    decoder.set_limits(limits).ok()?;
    let image = DynamicImage::from_decoder(decoder).ok()?.into_rgb8();
    let image = image::imageops::fast_blur(&image, 1.);
    let size = [image.width() as usize, image.height() as usize];
    Some(ColorImage::from_rgb(size, &image))
}

/// A picture and the bubble around it. Both are the same for one without a
/// name and a caption.
pub(super) struct Framed<'a> {
    pub picture: &'a Arc<Picture>,
    pub rect: Rect,
    pub bubble: Rect,
    pub shape: bubbles::Shape,
    pub colors: Bubble,
    pub highlight: Option<Color32>,
    pub veiled: bool,
    /// The whole picture, if it is there.
    pub sharp: Option<&'a TextureHandle>,
    pub word: Option<&'static str>,
}

impl Framed<'_> {
    pub fn paint(self, painter: &Painter, previews: &mut Previews, p: &Palette) {
        let (rect, bubble) = (self.rect, self.bubble);
        let (top, bottom) = (rect.top() <= bubble.top(), rect.bottom() >= bubble.bottom());
        let corners = self.shape.picture(top, bottom);
        let texture = match self.sharp {
            _ if self.veiled => None,
            Some(sharp) => Some(sharp),
            None => previews.get(painter.ctx(), self.picture),
        };
        // Its colour would shine through the round corners of a bare picture.
        if texture.is_none() || !(top && bottom) {
            self.shape.paint(painter, bubble, self.colors, None);
        }
        if let Some(texture) = texture {
            let uv = cover(rect.size(), texture.resolution_vec2());
            let shape = RectShape::filled(rect, corners, Color32::WHITE);
            painter.add(shape.with_texture(texture.id(), uv));
            if let Some(word) = self.word {
                self.word(painter, word);
            }
        } else if self.veiled {
            painter.rect_filled(rect, corners, p.muted.gamma_multiply(0.35));
        } else {
            let (center, font) = (Align2::CENTER_CENTER, FontId::proportional(15.));
            let word = self.word.unwrap_or("Фотография");
            painter.text(rect.center(), center, word, font, self.colors.stamp);
        }
        if let Some(color) = self.highlight {
            self.shape.outline(painter, bubble, color);
        }
    }

    fn word(&self, painter: &Painter, word: &str) {
        let font = FontId::proportional(13.);
        let word = painter.layout_no_wrap(word.into(), font, Color32::WHITE);
        let place = Rect::from_center_size(self.rect.center(), word.size() + 2. * PAD);
        painter.rect_filled(place, place.height() * 0.5, PILL);
        painter.galley(place.min + PAD, word, Color32::WHITE);
    }
}

/// The time over a picture. Data::drawInfo, InfoDisplayType::Image.
pub(super) fn paint_stamp(painter: &Painter, rect: Rect, stamp: indicators::Stamp, icon: bool) {
    let mut size = stamp.0.size() + 2. * PAD;
    size.x -= indicators::narrower(painter, &stamp.0, icon);
    size.x += stamp.1.map_or(0., |_| ticks::ROOM);
    let place = Rect::from_min_size(rect.max - size - Vec2::splat(EDGE), size);
    painter.rect_filled(place, size.y * 0.5, PILL);
    let right = place.right_top() + vec2(-PAD.x, PAD.y);
    indicators::stamp(painter, right, stamp, icon, Color32::WHITE);
}

/// Where the parts of a bubble stand, from its upper left corner.
pub(super) struct Place {
    pub size: Vec2,
    pub text: f32,
    pub picture: Rect,
}

/// `name` and `text` are heights, zero without a name or a caption.
pub(super) fn place(row: &Message, area: Vec2, name: f32, text: f32) -> Place {
    let (name, text) = (name.ceil(), text.ceil());
    let head = if name > 0. { 9. + name } else { 0. };
    let (top, caption, height);
    if text > 0. && ends(row) {
        caption = head.max(9.);
        top = caption + text + SKIP;
        height = top + area.y;
    } else {
        top = if name > 0. { head + SKIP } else { 0. };
        caption = top + area.y + SKIP;
        height = if text > 0. {
            caption + text + 9.
        } else {
            top + area.y
        };
    }
    Place {
        size: vec2(area.x, height),
        text: caption,
        picture: Rect::from_min_size(pos2(0., top), area),
    }
}

#[cfg(all(test, feature = "lab"))]
mod tests;
