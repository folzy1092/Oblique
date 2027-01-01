// SPDX-License-Identifier: GPL-3.0-or-later
//! What a message says about its photograph: the shape, the tiny preview which
//! comes inside the message, and where the files are. MawGram 005e8da8,
//! Data::Session::photoApplyFields.
use crate::PeerId;
use grammers_client::{
    media::{Downloadable, Photo},
    tl::{enums as e, types as t},
};
use std::sync::{Arc, Mutex, PoisonError};

pub(crate) mod lane;
mod shares;
pub use lane::{LoadedPicture, PictureFailure, WantedPicture};

/// From the best size to the worst.
const LETTERS: &str = "ydxcwmbsa";
/// Three bytes with the size and a picture of at most 40 points. Normally some
/// hundred bytes.
const PREVIEW: usize = 2048;
/// A file above these limits is not loaded for the history.
pub const MAX_PICTURE_FILE: u32 = 512 * 1024;
pub const MAX_PICTURE_SIDE: u16 = 1280;
/// Both sides of the small photograph of a person or a chat.
const FACE: u16 = 160;

/// The same photograph in every message and every page.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct PhotoId(pub(crate) i64);

/// One of the JPEG files which the server has made of a photograph.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct PictureFile {
    letter: u8,
    pub width: u16,
    pub height: u16,
    bytes: u32,
}

impl PictureFile {
    /// Its whole length. Zero if nobody has said it.
    pub fn size(&self) -> usize {
        self.bytes as usize
    }

    /// Whether it belongs to `Picture::is_face`.
    pub fn is_face(&self) -> bool {
        self.bytes == 0
    }

    #[cfg(feature = "lab")]
    pub fn lab(letter: u8, width: u16, height: u16, bytes: u32) -> Self {
        Self {
            letter,
            width,
            height,
            bytes,
        }
    }
}

/// Where the files are. It stays in this process and is never shown.
struct Source {
    /// The photograph of a person or a chat, which is asked for by its owner.
    /// It has neither an access hash nor a reference, and nobody says how long
    /// its file is.
    face: Option<Owner>,
    access_hash: i64,
    dc: i32,
    /// Telegram gives a new one from time to time and refuses the old one.
    reference: Mutex<Vec<u8>>,
    /// From the smallest to the largest.
    files: Box<[PictureFile]>,
}

/// With the access hash of the record which has named the photograph. The
/// session does not know everybody, such as a contact without a chat. The hash
/// of a reduced record serves for this purpose only.
type Owner = (PeerId, Option<i64>);

pub struct Picture {
    id: PhotoId,
    width: u16,
    height: u16,
    /// Without the header, which is the same for all.
    preview: Box<[u8]>,
    source: Option<Source>,
    /// The author or the server wants the person to be asked before it is shown.
    pub spoiler: bool,
}

/// Pages of different times differ in the reference alone.
impl PartialEq for Picture {
    fn eq(&self, other: &Self) -> bool {
        let shown = |p: &Self| (p.id, p.width, p.height, p.spoiler);
        shown(self) == shown(other) && self.preview == other.preview
    }
}

impl Eq for Picture {}

impl Picture {
    #[cfg(feature = "lab")]
    pub fn lab(width: u16, height: u16, preview: &[u8], spoiler: bool) -> Arc<Self> {
        Self::lab_with_files(0, (width, height), preview, spoiler, &[])
    }

    /// Nothing can be requested with it: there is no such data centre.
    #[cfg(feature = "lab")]
    pub fn lab_with_files(
        id: i64,
        (width, height): (u16, u16),
        preview: &[u8],
        spoiler: bool,
        files: &[PictureFile],
    ) -> Arc<Self> {
        Arc::new(Self {
            id: PhotoId(id),
            width,
            height,
            preview: preview.into(),
            source: Some(Source {
                face: None,
                access_hash: 0,
                dc: 0,
                reference: Default::default(),
                files: files.into(),
            }),
            spoiler,
        })
    }

    /// Of a data centre which does not exist, so that nothing can ask for it.
    #[cfg(feature = "lab")]
    pub fn lab_face(peer: PeerId, photo: i64, preview: &[u8]) -> Arc<Self> {
        Self::face((peer, None), photo, 0, Some(preview)).expect("a photograph has a number")
    }

    /// The small photograph of a person or a chat. `inputPeerPhotoFileLocation`.
    pub(crate) fn face(
        owner: Owner,
        photo: i64,
        dc: i32,
        preview: Option<&[u8]>,
    ) -> Option<Arc<Self>> {
        let file = PictureFile {
            letter: b'a',
            width: FACE,
            height: FACE,
            bytes: 0,
        };
        (photo != 0).then(|| {
            Arc::new(Self {
                id: PhotoId(photo),
                width: FACE,
                height: FACE,
                preview: usable(preview),
                source: Some(Source {
                    face: Some(owner),
                    access_hash: 0,
                    dc,
                    reference: Default::default(),
                    files: [file].into(),
                }),
                spoiler: false,
            })
        })
    }

    /// Of a person or a chat, and not from a message. A message can show the
    /// same photograph, with the same number and with other files.
    pub fn is_face(&self) -> bool {
        self.source.as_ref().is_some_and(|s| s.face.is_some())
    }

    pub fn id(&self) -> PhotoId {
        self.id
    }

    /// The smallest file which looks sharp on so many pixels, or the largest
    /// one if none does. None if every file is too big.
    pub fn file(&self, (width, height): (u32, u32)) -> Option<PictureFile> {
        let files = &self.source.as_ref()?.files;
        let enough = |f: &&PictureFile| {
            u32::from(f.width) * 5 >= width * 4 && u32::from(f.height) * 5 >= height * 4
        };
        files.iter().find(enough).or(files.last()).copied()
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
        let source = self.source.as_ref().map_or(0, |source| {
            source.reference().len() + size_of_val(&*source.files)
        });
        size_of::<Self>() + self.preview.len() + source
    }
}

impl Source {
    fn reference(&self) -> std::sync::MutexGuard<'_, Vec<u8>> {
        self.reference
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn of(photo: &t::Photo, whole: (u16, u16)) -> Option<Self> {
        if photo.id == 0
            || photo.dc_id <= 0
            || !(1..=1024).contains(&photo.file_reference.len())
            || photo.sizes.len() > 20
        {
            return None;
        }
        let mut files: Vec<_> = photo.sizes.iter().filter_map(|s| file(s, whole)).collect();
        files.sort_by_key(|f| (u32::from(f.width) * u32::from(f.height), f.bytes));
        (!files.is_empty()).then(|| Self {
            face: None,
            access_hash: photo.access_hash,
            dc: photo.dc_id,
            reference: Mutex::new(photo.file_reference.clone()),
            files: files.into(),
        })
    }
}

/// None for a preview, for a file above the limits and for one which has been
/// cut to other proportions.
fn file(size: &e::PhotoSize, whole: (u16, u16)) -> Option<PictureFile> {
    let (letter, w, h, bytes) = match size {
        e::PhotoSize::Size(s) => (&s.r#type, s.w, s.h, s.size),
        e::PhotoSize::Progressive(s) => (&s.r#type, s.w, s.h, *s.sizes.iter().max()?),
        _ => return None,
    };
    let &[letter @ b'a'..=b'z'] = letter.as_bytes() else {
        return None;
    };
    let side = |n: i32| {
        u16::try_from(n)
            .ok()
            .filter(|n| (1..=MAX_PICTURE_SIDE).contains(n))
    };
    let (width, height) = (side(w)?, side(h)?);
    let bytes = u32::try_from(bytes)
        .ok()
        .filter(|n| (1..=MAX_PICTURE_FILE).contains(n))?;
    // One point of rounding, or two parts of a hundred.
    let (a, b) = (
        u64::from(width) * u64::from(whole.1),
        u64::from(height) * u64::from(whole.0),
    );
    let round = u64::from(whole.0.max(whole.1));
    (a.abs_diff(b) <= round.max(a.max(b) / 50)).then_some(PictureFile {
        letter,
        width,
        height,
        bytes,
    })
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
    Some(Arc::new(Picture {
        id: PhotoId(photo.id),
        width,
        height,
        preview: usable(preview.map(Vec::as_slice)),
        source: Source::of(photo, (width, height)),
        spoiler: media.spoiler || covered,
    }))
}

fn usable(preview: Option<&[u8]>) -> Box<[u8]> {
    let preview = preview.filter(|b| (4..=PREVIEW).contains(&b.len()) && b[0] == 1);
    preview.unwrap_or_default().into()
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
