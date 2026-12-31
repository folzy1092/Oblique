// SPDX-License-Identifier: GPL-3.0-or-later
//! F-03: isolated, in-memory composition for explicitly selected ordinary text.
//! The desktop adapter in chats/shot.rs handles permission checks and supplies
//! the egui font rasterizer from chats/shot/raster.rs.
use std::collections::BTreeSet;

pub const MAX_MESSAGES: usize = 64;
pub const MAX_MESSAGE_BYTES: usize = 4_096;
pub const MAX_TEXT_BYTES: usize = 32_768;
pub const MIN_WIDTH: u32 = 320;
pub const MAX_WIDTH: u32 = 1_200;
pub const MAX_HEIGHT: u32 = 8_192;
pub const MAX_PIXELS: u64 = 8_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ChatScope {
    pub account: u64,
    pub peer: i64,
    pub generation: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ChatAccess {
    ConfirmedOrdinary,
    Unknown,
    Protected,
    Secret,
    Unauthorized,
    Unavailable,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RowAccess {
    ConfirmedOrdinaryText,
    Unknown,
    Protected,
    Secret,
    Expired,
    Deleted,
    NotLoaded,
    Unsupported,
}

pub struct SelectedMessage<'a> {
    pub scope: ChatScope,
    pub id: i32,
    pub selected: bool,
    pub access: RowAccess,
    pub outgoing: bool,
    pub body: &'a str,
    pub sender: Option<&'a str>,
    pub timestamp: Option<&'a str>,
    /// Draw a pencil before the timestamp. Hidden together with it.
    pub pencil: bool,
    /// The local date, drawn above the first row of another day than the row
    /// before it. Hidden together with the timestamps.
    pub day: Option<&'a str>,
}

pub struct Selection<'a> {
    pub scope: ChatScope,
    pub chat_access: ChatAccess,
    pub messages: &'a [SelectedMessage<'a>],
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    Light,
    Dark,
}

#[derive(Clone, Copy)]
pub struct Options {
    pub width: u32,
    pub palette: Palette,
    pub transparent: bool,
    pub hide_names: bool,
    pub hide_timestamps: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            width: 720,
            palette: Palette::of(Theme::Dark),
            transparent: false,
            hide_names: false,
            hide_timestamps: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShotError {
    UnauthorizedChat,
    InvalidSelection,
    ContentNotExportable,
    InvalidText,
    Limit,
    Rasterization,
    InvalidMask,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextRole {
    Body,
    Sender,
    Timestamp,
    Day,
}

impl TextRole {
    pub fn font_px(self) -> u32 {
        match self {
            Self::Body => 20,
            Self::Sender | Self::Day => 16,
            Self::Timestamp => 14,
        }
    }
}

/// Straight-alpha coverage of a shaped and wrapped block of text.
/// No text clipping, substitution or ellipsis is allowed by the adapter.
pub struct TextMask {
    pub width: u32,
    pub height: u32,
    pub coverage: Vec<u8>,
    /// The pixels of glyphs with colors of their own, such as color emoji.
    /// They lie above the coverage. Empty if the text has no such glyph.
    pub own: Vec<Color>,
}

/// A trusted local font backend, not a plugin or network callback. It must
/// return all supplied text, honoring both limits before allocating a mask,
/// or report failure (including unavailable glyphs). Use the same backend for
/// preview and export. The current module performs no font I/O itself.
pub trait TextRasterizer {
    fn rasterize(
        &mut self,
        text: &str,
        role: TextRole,
        max_width: u32,
        max_height: u32,
    ) -> Result<TextMask, ShotError>;
}

pub struct Preview {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl Preview {
    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }
    /// Transfer the pixel buffer into lifecycle-managed UI storage without
    /// another copy. This does not authorize clipboard or file export.
    pub fn into_rgba(self) -> Vec<u8> {
        self.rgba
    }
}

/// Render a local preview. The UI adapter must discard it on history,
/// permission, account or lock changes; never reuse cached preview bytes as
/// authorization for export.
pub fn render_preview(
    selection: &Selection<'_>,
    options: Options,
    font: &mut impl TextRasterizer,
) -> Result<Preview, ShotError> {
    render(selection, options, font)
}

/// Rebuild the image from the fresh, reauthorized loaded selection, rather
/// than serializing a cached preview. This function returns bytes only; the
/// caller must obtain explicit copy/save intent and recheck before handoff.
pub fn render_png(
    selection: &Selection<'_>,
    options: Options,
    font: &mut impl TextRasterizer,
) -> Result<Vec<u8>, ShotError> {
    encode_png(&render(selection, options, font)?)
}

fn valid_scope(scope: ChatScope) -> bool {
    scope.account != 0 && scope.peer != 0 && scope.generation != 0
}

fn valid_text(text: &str, max_bytes: usize, multiline: bool) -> Result<usize, ShotError> {
    if text.len() > max_bytes {
        return Err(ShotError::Limit);
    }
    if text.trim().is_empty()
        || text
            .chars()
            .any(|c| c.is_control() && !(multiline && matches!(c, '\n' | '\t')))
    {
        return Err(ShotError::InvalidText);
    }
    Ok(text.len())
}

fn selected_rows<'a>(
    selection: &Selection<'a>,
    options: Options,
) -> Result<Vec<&'a SelectedMessage<'a>>, ShotError> {
    if selection.chat_access != ChatAccess::ConfirmedOrdinary || !valid_scope(selection.scope) {
        return Err(ShotError::UnauthorizedChat);
    }
    if selection.messages.is_empty() {
        return Err(ShotError::InvalidSelection);
    }
    if selection.messages.len() > MAX_MESSAGES || !(MIN_WIDTH..=MAX_WIDTH).contains(&options.width)
    {
        return Err(ShotError::Limit);
    }

    // Validate the entire selection before rendering even its first row.
    // Unknown or disallowed rows invalidate the whole export, never a partial
    // image. Only the caller's explicitly selected, loaded generation is used.
    let mut ids = BTreeSet::new();
    let mut total = 0usize;
    for row in selection.messages {
        if row.scope != selection.scope || row.id <= 0 || !row.selected || !ids.insert(row.id) {
            return Err(ShotError::InvalidSelection);
        }
        if row.access != RowAccess::ConfirmedOrdinaryText {
            return Err(ShotError::ContentNotExportable);
        }
        total += valid_text(row.body, MAX_MESSAGE_BYTES, true)?;
        if !options.hide_names
            && let Some(name) = row.sender
        {
            total += valid_text(name, 128, false)?;
        }
        if !options.hide_timestamps
            && let Some(timestamp) = row.timestamp
        {
            total += valid_text(timestamp, 64, false)?;
        }
        if !options.hide_timestamps
            && let Some(day) = row.day
        {
            valid_text(day, 64, false)?;
        }
    }
    let mut rows: Vec<_> = selection.messages.iter().collect();
    rows.sort_unstable_by_key(|row| row.id);
    // The limit covers visible text, and one date can stand for many rows.
    if !options.hide_timestamps {
        let days = rows.windows(2).filter(|pair| starts_day(pair[0], pair[1]));
        total += days
            .filter_map(|pair| pair[1].day)
            .map(str::len)
            .sum::<usize>();
    }
    if total > MAX_TEXT_BYTES {
        return Err(ShotError::Limit);
    }
    Ok(rows)
}

fn starts_day(before: &SelectedMessage<'_>, row: &SelectedMessage<'_>) -> bool {
    before.day != row.day
}

const OUTER: u32 = 24;
const INSET: u32 = 14;
const ROW_GAP: u32 = 10;
const TEXT_GAP: u32 = 5;
const RADIUS: u32 = 16;
const DAY_INSET: [u32; 2] = [12, 5];

struct RowLayout {
    outgoing: bool,
    day: Option<TextMask>,
    pencil: bool,
    name: Option<TextMask>,
    body: TextMask,
    stamp: Option<TextMask>,
    width: u32,
    height: u32,
}

fn mask(
    font: &mut impl TextRasterizer,
    text: &str,
    role: TextRole,
    max_width: u32,
    max_height: u32,
) -> Result<TextMask, ShotError> {
    if max_width == 0 || max_height == 0 {
        return Err(ShotError::Limit);
    }
    let mask = font.rasterize(text, role, max_width, max_height)?;
    let pixels = u64::from(mask.width) * u64::from(mask.height);
    let visible = if mask.own.is_empty() {
        mask.coverage.iter().any(|&a| a != 0)
    } else {
        mask.own.len() as u64 == pixels && mask.own.iter().any(|color| color[3] != 0)
    };
    if mask.width == 0
        || mask.height == 0
        || mask.width > max_width
        || mask.height > max_height
        || mask.coverage.len() as u64 != pixels
        || !visible
    {
        return Err(ShotError::InvalidMask);
    }
    Ok(mask)
}

fn remaining_text_height(used: u32, width: u32) -> Result<u32, ShotError> {
    let pixel_height =
        u32::try_from(MAX_PIXELS / u64::from(width)).map_err(|_| ShotError::Limit)?;
    MAX_HEIGHT
        .min(pixel_height)
        .checked_sub(used)
        .and_then(|h| h.checked_sub(OUTER + 2 * INSET + ROW_GAP))
        .filter(|&h| h > 0)
        .ok_or(ShotError::Limit)
}

fn render(
    selection: &Selection<'_>,
    options: Options,
    font: &mut impl TextRasterizer,
) -> Result<Preview, ShotError> {
    let rows = selected_rows(selection, options)?;
    let width = options.width;
    let text_width = (width - 2 * OUTER) * 78 / 100 - 2 * INSET;
    let mut layouts = Vec::with_capacity(rows.len());
    let mut used = OUTER;

    // Rows are in chat order here, so the caller's order cannot repeat a date.
    let mut shown = None;
    for row in rows {
        let starts = shown.is_some_and(|before| starts_day(before, row));
        shown = Some(row);
        let day = match (options.hide_timestamps || !starts, row.day) {
            (false, Some(day)) => {
                let budget = remaining_text_height(used, width)?;
                let mask = mask(font, day, TextRole::Day, text_width, budget)?;
                used += mask.height + 2 * DAY_INSET[1] + ROW_GAP;
                Some(mask)
            }
            _ => None,
        };
        let budget = remaining_text_height(used, width)?;
        let name = match (options.hide_names, row.sender) {
            (false, Some(name)) => Some(mask(font, name, TextRole::Sender, text_width, budget)?),
            _ => None,
        };
        let name_height = name.as_ref().map_or(0, |m| m.height + TEXT_GAP);
        let body = mask(
            font,
            row.body,
            TextRole::Body,
            text_width,
            budget.checked_sub(name_height).ok_or(ShotError::Limit)?,
        )?;
        let body_height = name_height + body.height;
        let stamp = match (options.hide_timestamps, row.timestamp) {
            (false, Some(stamp)) => Some(mask(
                font,
                stamp,
                TextRole::Timestamp,
                text_width - PENCIL_SPACE,
                budget
                    .checked_sub(body_height + TEXT_GAP)
                    .ok_or(ShotError::Limit)?,
            )?),
            _ => None,
        };
        let pencil = row.pencil && stamp.is_some();
        let text_height = body_height + stamp.as_ref().map_or(0, |m| m.height + TEXT_GAP);
        let bubble_width =
            (body.width.max(name.as_ref().map_or(0, |m| m.width)).max(
                stamp.as_ref().map_or(0, |m| m.width) + if pencil { PENCIL_SPACE } else { 0 },
            ) + 2 * INSET)
                .max(72);
        let height = text_height + 2 * INSET;
        used += height + ROW_GAP;
        layouts.push(RowLayout {
            outgoing: row.outgoing,
            day,
            pencil,
            name,
            body,
            stamp,
            width: bubble_width,
            height,
        });
    }

    let height = used - ROW_GAP + OUTER;
    let area = u64::from(width) * u64::from(height);
    if height > MAX_HEIGHT || area > MAX_PIXELS {
        return Err(ShotError::Limit);
    }
    let length = usize::try_from(area * 4).map_err(|_| ShotError::Limit)?;
    let mut rgba = Vec::new();
    rgba.try_reserve_exact(length)
        .map_err(|_| ShotError::Limit)?;
    rgba.resize(length, 0);
    let palette = options.palette;
    if !options.transparent {
        let (pixels, remainder) = rgba.as_chunks_mut::<4>();
        debug_assert!(remainder.is_empty()); // length is area * 4 above.
        for pixel in pixels {
            pixel.copy_from_slice(&palette.background);
        }
    }
    let mut image = Preview {
        width,
        height,
        rgba,
    };
    let mut top = OUTER;
    for row in layouts {
        if let Some(day) = row.day {
            let [x, y] = DAY_INSET;
            let (chip, high) = (day.width + 2 * x, day.height + 2 * y);
            let left = (width - chip) / 2;
            rounded_rect(&mut image, left, top, chip, high, palette.day.fill);
            paint_text(&mut image, left + x, top + y, &day, palette.day.text);
            top += high + ROW_GAP;
        }
        let left = if row.outgoing {
            width - OUTER - row.width
        } else {
            OUTER
        };
        let colors = if row.outgoing {
            palette.outgoing
        } else {
            palette.incoming
        };
        rounded_rect(&mut image, left, top, row.width, row.height, colors.fill);
        let mut y = top + INSET;
        if let Some(name) = row.name {
            paint_text(&mut image, left + INSET, y, &name, colors.text);
            y += name.height + TEXT_GAP;
        }
        paint_text(&mut image, left + INSET, y, &row.body, colors.text);
        y += row.body.height;
        if let Some(stamp) = row.stamp {
            let (x, y) = (left + row.width - INSET - stamp.width, y + TEXT_GAP);
            paint_text(&mut image, x, y, &stamp, colors.stamp);
            if row.pencil {
                let mark = pencil();
                let y = y + stamp.height / 2 - mark.height / 2;
                paint_text(&mut image, x - PENCIL_SPACE, y, &mark, colors.stamp);
            }
        }
        top += row.height + ROW_GAP;
    }
    Ok(image)
}

/// Straight-alpha RGBA.
pub type Color = [u8; 4];

/// `stamp` is the color of the time in a bubble. A date label does not use it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BubbleColors {
    pub fill: Color,
    pub text: Color,
    pub stamp: Color,
}

/// Opaque colors for transparent exports as well as solid backgrounds. Text
/// and stamp colors must be readable against the fill of their own bubble.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub background: Color,
    pub incoming: BubbleColors,
    pub outgoing: BubbleColors,
    pub day: BubbleColors,
}

impl Palette {
    pub fn of(theme: Theme) -> Self {
        match theme {
            Theme::Light => Self {
                background: [207, 226, 222, 255],
                incoming: BubbleColors {
                    fill: [255, 255, 255, 255],
                    text: [25, 30, 35, 255],
                    stamp: [80, 90, 97, 255],
                },
                outgoing: BubbleColors {
                    fill: [210, 234, 250, 255],
                    text: [25, 30, 35, 255],
                    stamp: [63, 76, 88, 255],
                },
                day: BubbleColors {
                    fill: [236, 244, 242, 255],
                    text: [25, 30, 35, 255],
                    stamp: [25, 30, 35, 255],
                },
            },
            Theme::Dark => Self {
                background: [14, 22, 33, 255],
                incoming: BubbleColors {
                    fill: [36, 47, 61, 255],
                    text: [248, 249, 250, 255],
                    stamp: [182, 198, 208, 255],
                },
                outgoing: BubbleColors {
                    fill: [43, 82, 120, 255],
                    text: [248, 249, 250, 255],
                    stamp: [224, 234, 244, 255],
                },
                day: BubbleColors {
                    fill: [30, 41, 54, 255],
                    text: [248, 249, 250, 255],
                    stamp: [248, 249, 250, 255],
                },
            },
        }
    }
}

fn blend_pixel(image: &mut Preview, x: u32, y: u32, color: Color, coverage: u8) {
    debug_assert!(x < image.width && y < image.height);
    if coverage == 0 {
        return;
    }
    let offset = ((y * image.width + x) * 4) as usize;
    let dst = &mut image.rgba[offset..offset + 4];
    let sa = u32::from(color[3]) * u32::from(coverage) / 255;
    let da = u32::from(dst[3]);
    let oa = sa * 255 + da * (255 - sa);
    if oa == 0 {
        return;
    }
    for i in 0..3 {
        let channel = u32::from(color[i]) * sa * 255 + u32::from(dst[i]) * da * (255 - sa);
        dst[i] = ((channel + oa / 2) / oa) as u8;
    }
    dst[3] = ((oa + 127) / 255) as u8;
}

fn rounded_rect(image: &mut Preview, x: u32, y: u32, width: u32, height: u32, color: Color) {
    let radius = RADIUS.min(width / 2).min(height / 2);
    // Only the corners need supersampling; the remaining pixels are opaque.
    for dy in 0..height {
        for dx in 0..width {
            let corner_x = dx < radius || dx >= width - radius;
            let corner_y = dy < radius || dy >= height - radius;
            let coverage = if corner_x && corner_y {
                let px = dx.min(width - 1 - dx) as i32;
                let py = dy.min(height - 1 - dy) as i32;
                let center = 8 * radius as i32;
                let mut inside = 0;
                for sy in [1, 3, 5, 7] {
                    for sx in [1, 3, 5, 7] {
                        let ax = center - (8 * px + sx);
                        let ay = center - (8 * py + sy);
                        if ax * ax + ay * ay <= center * center {
                            inside += 1;
                        }
                    }
                }
                (inside * 255 / 16) as u8
            } else {
                255
            };
            blend_pixel(image, x + dx, y + dy, color, coverage);
        }
    }
}

fn paint_text(image: &mut Preview, x: u32, y: u32, text: &TextMask, color: Color) {
    for dy in 0..text.height {
        for dx in 0..text.width {
            let at = (dy * text.width + dx) as usize;
            blend_pixel(image, x + dx, y + dy, color, text.coverage[at]);
            if let Some(&own) = text.own.get(at) {
                blend_pixel(image, x + dx, y + dy, own, 255);
            }
        }
    }
}

/// The edit mark of the chat history, in points around its center. A vector
/// shape cannot be replaced by an emoji font or fail as a missing glyph.
pub const PENCIL: [[f32; 2]; 5] = [[-5., 5.], [-4.5, 2.], [1.5, -4.], [4., -1.5], [-2., 4.5]];
/// Ends of the eraser stroke and its width.
pub const ERASER: ([[f32; 2]; 2], f32) = ([[3., -4.5], [4.5, -3.]], 1.6);
const PENCIL_SIZE: u32 = 14;
const PENCIL_SPACE: u32 = PENCIL_SIZE + 3;

fn pencil() -> TextMask {
    // The history draws it for text of 11.5 points.
    let scale = TextRole::Timestamp.font_px() as f32 / 11.5;
    let ([a, b], stroke) = ERASER;
    let inside = |x: f32, y: f32| {
        let body = (0..PENCIL.len()).all(|i| {
            let ([ax, ay], [bx, by]) = (PENCIL[i], PENCIL[(i + 1) % PENCIL.len()]);
            (bx - ax) * (y - ay) - (by - ay) * (x - ax) >= 0.
        });
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let t = ((x - a[0]) * dx + (y - a[1]) * dy) / (dx * dx + dy * dy);
        let (ex, ey) = (x - a[0] - t * dx, y - a[1] - t * dy);
        body || ((0. ..=1.).contains(&t) && ex.hypot(ey) <= stroke / 2.)
    };
    let half = PENCIL_SIZE as f32 / 2.;
    let mut coverage = Vec::with_capacity((PENCIL_SIZE * PENCIL_SIZE) as usize);
    for y in 0..PENCIL_SIZE {
        for x in 0..PENCIL_SIZE {
            let mut hits = 0;
            for sy in [0.125, 0.375, 0.625, 0.875] {
                for sx in [0.125, 0.375, 0.625, 0.875] {
                    let point = |v: u32, s: f32| (v as f32 + s - half) / scale;
                    hits += u32::from(inside(point(x, sx), point(y, sy)));
                }
            }
            coverage.push((hits * 255 / 16) as u8);
        }
    }
    TextMask {
        width: PENCIL_SIZE,
        height: PENCIL_SIZE,
        coverage,
        own: Vec::new(),
    }
}

const fn make_crc_table() -> [u32; 256] {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 {
                0xedb8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

const CRC: [u32; 256] = make_crc_table();

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], parts: &[&[u8]]) {
    let length: usize = parts.iter().map(|p| p.len()).sum();
    out.extend_from_slice(&(length as u32).to_be_bytes());
    out.extend_from_slice(kind);
    let mut crc = !0u32;
    for part in std::iter::once(kind.as_slice()).chain(parts.iter().copied()) {
        for &byte in part {
            crc = CRC[((crc ^ u32::from(byte)) & 255) as usize] ^ (crc >> 8);
        }
    }
    for part in parts {
        out.extend_from_slice(part);
    }
    out.extend_from_slice(&(!crc).to_be_bytes());
}

struct StoredDeflate<'a> {
    out: &'a mut Vec<u8>,
    block: Vec<u8>,
    adler_a: u32,
    adler_b: u32,
}

impl StoredDeflate<'_> {
    fn append(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(5_552) {
            for &byte in chunk {
                self.adler_a += u32::from(byte);
                self.adler_b += self.adler_a;
            }
            self.adler_a %= 65_521;
            self.adler_b %= 65_521;
        }
        let mut rest = bytes;
        while !rest.is_empty() {
            let n = rest.len().min(65_535 - self.block.len());
            self.block.extend_from_slice(&rest[..n]);
            rest = &rest[n..];
            if self.block.len() == 65_535 {
                self.flush(false);
            }
        }
    }

    fn flush(&mut self, final_block: bool) {
        let size = self.block.len() as u16;
        let [lo, hi] = size.to_le_bytes();
        let [nlo, nhi] = (!size).to_le_bytes();
        let header = [u8::from(final_block), lo, hi, nlo, nhi];
        png_chunk(self.out, b"IDAT", &[&header, &self.block]);
        self.block.clear();
    }
}

fn encode_png(image: &Preview) -> Result<Vec<u8>, ShotError> {
    // PNG's zlib stream uses bounded uncompressed DEFLATE blocks. Encode
    // one scanline at a time; no second full RGBA/filtered-image allocation.
    let row_bytes = image.width as usize * 4;
    let raw = (row_bytes + 1) * image.height as usize;
    let overhead = (raw / 65_535 + 1) * 17 + 100;
    let mut out = Vec::new();
    out.try_reserve_exact(raw + overhead)
        .map_err(|_| ShotError::Limit)?;
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = [0u8; 13];
    ihdr[..4].copy_from_slice(&image.width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&image.height.to_be_bytes());
    ihdr[8] = 8; // bits per channel
    ihdr[9] = 6; // RGBA
    png_chunk(&mut out, b"IHDR", &[&ihdr]);
    png_chunk(&mut out, b"IDAT", &[&[0x78, 0x01]]);
    let mut deflate = StoredDeflate {
        out: &mut out,
        block: Vec::with_capacity(65_535),
        adler_a: 1,
        adler_b: 0,
    };
    for row in image.rgba.chunks_exact(row_bytes) {
        deflate.append(&[0]); // PNG filter None
        deflate.append(row);
    }
    deflate.flush(true);
    let adler = (deflate.adler_b << 16 | deflate.adler_a).to_be_bytes();
    png_chunk(&mut out, b"IDAT", &[&adler]);
    png_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

#[cfg(test)]
mod tests;
