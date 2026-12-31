// SPDX-License-Identifier: GPL-3.0-or-later
//! What a photograph shows before anything of it is loaded: its shape and the
//! tiny preview which comes inside the message. MawGram 005e8da8,
//! Data::Session::photoApplyFields.
use grammers_client::{
    media::{Downloadable, Photo},
    tl::{enums as e, types as t},
};
use std::sync::Arc;

/// From the best size to the worst.
const LETTERS: &str = "ydxcwmbsa";
/// Three bytes with the size and a picture of at most 40 points. Normally some
/// hundred bytes.
const PREVIEW: usize = 2048;

#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    width: u16,
    height: u16,
    /// Without the header, which is the same for all.
    preview: Box<[u8]>,
    /// The author or the server wants the person to be asked before it is shown.
    pub spoiler: bool,
}

impl Picture {
    #[cfg(feature = "lab")]
    pub fn lab(width: u16, height: u16, preview: &[u8], spoiler: bool) -> Arc<Self> {
        Arc::new(Self {
            width,
            height,
            preview: preview.into(),
            spoiler,
        })
    }

    /// In points of the whole photograph. Never zero.
    pub fn size(&self) -> (u16, u16) {
        (self.width, self.height)
    }

    /// A JPEG file of at most 255x255 points. The server has written it, so
    /// it can still be broken.
    pub fn preview(&self) -> Option<Vec<u8>> {
        if self.preview.is_empty() {
            return None;
        }
        let whole = t::Photo {
            has_stickers: false,
            id: 0,
            access_hash: 0,
            file_reference: Vec::new(),
            date: 0,
            sizes: vec![
                t::PhotoStrippedSize {
                    r#type: "i".into(),
                    bytes: self.preview.to_vec(),
                }
                .into(),
            ],
            video_sizes: None,
            dc_id: 0,
        };
        Photo::from_raw(whole.into()).thumbs().first()?.to_data()
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        size_of::<Self>() + self.preview.len()
    }
}

/// None for a photograph which has been deleted or has no usable size.
pub(crate) fn of(media: &t::MessageMediaPhoto, covered: bool) -> Option<Arc<Picture>> {
    let Some(e::Photo::Photo(photo)) = &media.photo else {
        return None;
    };
    let (width, height) = shape(&photo.sizes)?;
    let preview = photo.sizes.iter().find_map(|size| match size {
        e::PhotoSize::PhotoStrippedSize(s) => Some(&s.bytes),
        _ => None,
    });
    let preview = preview.filter(|b| (4..=PREVIEW).contains(&b.len()) && b[0] == 1);
    Some(Arc::new(Picture {
        width,
        height,
        preview: preview.map(|b| b.as_slice().into()).unwrap_or_default(),
        spoiler: media.spoiler || covered,
    }))
}

fn shape(sizes: &[e::PhotoSize]) -> Option<(u16, u16)> {
    let side = |side: i32| u16::try_from(side).ok().filter(|side| *side > 0);
    let whole = sizes.iter().filter_map(|size| match size {
        e::PhotoSize::Progressive(s) => Some((side(s.w)?, side(s.h)?)),
        _ => None,
    });
    if let Some(best) = whole.max_by_key(|(w, h)| u32::from(*w) * u32::from(*h)) {
        return Some(best);
    }
    let single = sizes.iter().filter_map(|size| {
        let (letter, w, h) = match size {
            e::PhotoSize::Size(s) => (&s.r#type, s.w, s.h),
            e::PhotoSize::PhotoCachedSize(s) => (&s.r#type, s.w, s.h),
            _ => return None,
        };
        let level = LETTERS.find(letter.chars().next()?)?;
        Some((level, (side(w)?, side(h)?)))
    });
    single
        .min_by_key(|(level, _)| *level)
        .map(|(_, shape)| shape)
}

#[cfg(test)]
mod tests;
