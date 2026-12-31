// SPDX-License-Identifier: GPL-3.0-or-later
//! Build coverage from egui's own shaped glyph quads in a private 1:1 atlas.
//! No screen reads, system clipboard reads or shared text layout cache.
use crate::message_shot::{ShotError, TextMask, TextRasterizer, TextRole};
use eframe::egui::{Color32, Context, FontFamily, FontId, epaint::text::Fonts};
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

pub(super) struct Raster(Fonts);

/// The first character of each cluster. epaint looks for a font by this one
/// alone. That font draws or drops the rest, such as accents, skin tones,
/// joined emoji and keycaps, so the image has what the chat history shows.
fn bases(text: &str) -> impl Iterator<Item = char> {
    text.graphemes(true).filter_map(|c| c.chars().next())
}

impl Raster {
    /// `texts` are all the texts to draw. egui looks for a system font only
    /// when a character needs it. Let the fonts of the chat find them, then
    /// copy the result, so nothing scans the system fonts a second time.
    pub fn new<'a>(ctx: &Context, texts: impl IntoIterator<Item = &'a str>) -> Self {
        let family = FontFamily::Proportional;
        let definitions = ctx.fonts_mut(|fonts| {
            let font = FontId::proportional(1.);
            for c in texts.into_iter().flat_map(bases) {
                fonts.has_glyph(&font, c);
            }
            let mut definitions = fonts.definitions().clone();
            let chain = definitions.families.entry(family.clone()).or_default();
            for found in fonts.discovered_fonts() {
                if found.families.iter().any(|f| f.family == family) {
                    chain.push(found.name.clone());
                    definitions
                        .font_data
                        .insert(found.name.clone(), Arc::new(found.data.clone()));
                }
            }
            definitions
        });
        Self(Fonts::new(Default::default(), definitions))
    }
}

impl TextRasterizer for Raster {
    fn rasterize(
        &mut self,
        text: &str,
        role: TextRole,
        max_width: u32,
        max_height: u32,
    ) -> Result<TextMask, ShotError> {
        let font = FontId::proportional(role.font_px() as f32);
        // No font has the variation selectors. Shaping hides those it does not use.
        let hidden = |c| matches!(c, '\n' | '\t' | '\u{fe00}'..='\u{fe0f}');
        if !bases(text).all(|c| hidden(c) || self.0.has_glyph(&font, c)) {
            return Err(ShotError::Rasterization);
        }
        let galley = self.0.with_pixels_per_point(1.).layout(
            text.to_owned(),
            font,
            Color32::WHITE,
            max_width.saturating_sub(6) as f32,
        );
        let bounds = galley.rect.union(galley.mesh_bounds);
        let min = bounds.min.floor();
        let size = bounds.max.ceil() - min;
        if galley.elided
            || !size.is_finite()
            || size.x > max_width as f32
            || size.y > max_height as f32
        {
            return Err(ShotError::Limit);
        }
        // A full atlas puts new glyphs over earlier ones.
        if self.0.font_atlas_fill_ratio() >= 1. {
            return Err(ShotError::Limit);
        }
        let (w, h) = (size.x as usize, size.y as usize);
        let mut coverage = vec![0_u8; w * h];
        let mut own = Vec::new();
        let atlas = self.0.texture_atlas().image();
        for row in &galley.rows {
            let visuals = &row.visuals;
            let verts = &visuals.mesh.vertices[visuals.glyph_vertex_range.clone()];
            // Each glyph with pixels has one quad, in the same order.
            let (quads, rest) = verts.as_chunks::<4>();
            let glyphs = row.glyphs.iter().filter(|g| !g.uv_rect.is_nothing());
            if !rest.is_empty() || glyphs.clone().count() != quads.len() {
                return Err(ShotError::Rasterization);
            }
            for (glyph, quad) in glyphs.zip(quads) {
                let origin = (quad[0].pos + row.pos.to_vec2() - min).round();
                let extent = (quad[3].pos - quad[0].pos).round();
                let uv = quad[0].uv;
                let uv_size = quad[3].uv - uv;
                if origin.x < 0.
                    || origin.y < 0.
                    || extent.x < 1.
                    || extent.y < 1.
                    || origin.x + extent.x > w as f32
                    || origin.y + extent.y > h as f32
                    || uv.x < 0.
                    || uv.y < 0.
                    || uv_size.x < 1.
                    || uv_size.y < 1.
                    || quad[3].uv.x > atlas.resolution()[0] as f32
                    || quad[3].uv.y > atlas.resolution()[1] as f32
                {
                    return Err(ShotError::Rasterization);
                }
                for dy in 0..extent.y as usize {
                    for dx in 0..extent.x as usize {
                        let u = (uv.x + (dx as f32 + 0.5) * uv_size.x / extent.x) as usize;
                        let v = (uv.y + (dy as f32 + 0.5) * uv_size.y / extent.y) as usize;
                        let at = (origin.y as usize + dy) * w + origin.x as usize + dx;
                        let pixel = atlas[(u, v)];
                        if glyph.is_color {
                            own.resize(w * h, Color32::TRANSPARENT);
                            own[at] = own[at].blend(pixel);
                            continue;
                        }
                        let (a, dst) = (pixel.a(), &mut coverage[at]);
                        *dst = a + ((255 - u16::from(a)) * u16::from(*dst) / 255) as u8;
                    }
                }
            }
        }
        Ok(TextMask {
            width: w as u32,
            height: h as u32,
            coverage,
            own: own.iter().map(Color32::to_srgba_unmultiplied).collect(),
        })
    }
}

#[cfg(test)]
pub(super) mod tests;
