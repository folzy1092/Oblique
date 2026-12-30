// SPDX-License-Identifier: GPL-3.0-or-later
//! Build coverage from egui's own shaped glyph quads in a private 1:1 atlas.
//! No screen reads, system clipboard reads or shared text layout cache.
use crate::message_shot::{ShotError, TextMask, TextRasterizer, TextRole};
use eframe::egui::{Color32, Context, FontId, epaint::text::Fonts};

pub(super) struct Raster(Fonts);

impl Raster {
    pub fn new(ctx: &Context) -> Self {
        let definitions = ctx.fonts(|f| f.definitions().clone());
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
        if !text
            .chars()
            .all(|c| matches!(c, '\n' | '\t') || self.0.has_glyph(&font, c))
        {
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
        let (w, h) = (size.x as usize, size.y as usize);
        let mut coverage = vec![0_u8; w * h];
        let atlas = self.0.texture_atlas().image();
        for row in &galley.rows {
            let visuals = &row.visuals;
            let verts = &visuals.mesh.vertices[visuals.glyph_vertex_range.clone()];
            if !verts.len().is_multiple_of(4) {
                return Err(ShotError::Rasterization);
            }
            for quad in verts.as_chunks::<4>().0 {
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
                        let a = atlas[(u, v)].a();
                        let dst =
                            &mut coverage[(origin.y as usize + dy) * w + origin.x as usize + dx];
                        *dst = a + ((255 - u16::from(a)) * u16::from(*dst) / 255) as u8;
                    }
                }
            }
        }
        Ok(TextMask {
            width: w as u32,
            height: h as u32,
            coverage,
        })
    }
}
