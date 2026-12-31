// SPDX-License-Identifier: GPL-3.0-or-later
//! The small pictures of the tray and of the taskbar button, drawn here
//! because they contain a number. Straight RGBA, from the top row down.

/// A square picture.
#[derive(Clone)]
pub struct Picture {
    pub size: usize,
    pub rgba: Vec<u8>,
}

const LOUD: [u8; 3] = [214, 53, 63];
/// All unread chats are muted.
const MUTED: [u8; 3] = [120, 124, 132];
/// Samples along one side of a pixel.
const FINE: usize = 4;

/// Three columns and five rows, the top row first.
const GLYPHS: [[u8; 5]; 11] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b010, 0b010, 0b010],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
    [0b000, 0b010, 0b111, 0b010, 0b000],
];
const PLUS: usize = 10;

impl Picture {
    /// Average the colours of the area which each new pixel covers.
    fn scaled(&self, size: usize) -> Self {
        let mut rgba = Vec::with_capacity(size * size * 4);
        let edge = |n: usize| n * self.size / size;
        for y in 0..size {
            for x in 0..size {
                let (top, left) = (edge(y), edge(x));
                let bottom = edge(y + 1).max(top + 1);
                let right = edge(x + 1).max(left + 1);
                let mut sum = [0u32; 4];
                for row in top..bottom {
                    for column in left..right {
                        let at = (row * self.size + column) * 4;
                        let alpha = u32::from(self.rgba[at + 3]);
                        for (sum, &value) in sum.iter_mut().zip(&self.rgba[at..at + 3]) {
                            *sum += u32::from(value) * alpha;
                        }
                        sum[3] += alpha;
                    }
                }
                let count = ((bottom - top) * (right - left)) as u32;
                let colour = |sum: u32, alpha: u32| (sum / alpha.max(1)) as u8;
                let [r, g, b, alpha] = sum;
                rgba.extend([r, g, b].map(|c| colour(c, alpha)));
                rgba.push((alpha / count) as u8);
            }
        }
        Self { size, rgba }
    }

    /// The program's icon, with a dot while something is unread, and without
    /// its colours while the account is not connected.
    pub fn tray(&self, size: usize, unread: bool, muted: bool, cut: bool) -> Self {
        let mut picture = self.scaled(size);
        if cut {
            for [r, g, b, _] in picture.rgba.as_chunks_mut::<4>().0 {
                let [red, green, blue] = [*r, *g, *b].map(u32::from);
                let grey = (red * 77 + green * 150 + blue * 29) / 256;
                // Not quite, so that it differs from a grey icon too.
                [*r, *g, *b] = [((grey + 128) / 2) as u8; 3];
            }
        }
        if unread {
            let radius = size as f32 * 0.26;
            let middle = size as f32 - radius;
            let colour = if muted { MUTED } else { LOUD };
            picture.paint(colour, |x, y| (x - middle).hypot(y - middle) <= radius);
        }
        picture
    }

    /// The number for the corner of the taskbar button.
    pub fn number(size: usize, unread: u32, muted: bool) -> Self {
        let mut picture = Self {
            size,
            rgba: vec![0; size * size * 4],
        };
        let side = size as f32;
        let digits: Vec<usize> = match unread {
            0..=9 => vec![unread as usize],
            10..=99 => vec![unread as usize / 10, unread as usize % 10],
            _ => vec![9, 9, PLUS],
        };
        // One digit has a round field, more of them need its corners.
        let corner = side * if digits.len() == 1 { 0.5 } else { 0.3 };
        let colour = if muted { MUTED } else { LOUD };
        let half = side / 2.;
        picture.paint(colour, |x, y| {
            let beyond = |v: f32| ((v - half).abs() - half + corner).max(0.);
            beyond(x).hypot(beyond(y)) <= corner
        });
        let columns = (digits.len() * 4 - 1) as f32;
        // Leave a margin of one cell, but do not let a single digit get too big.
        let cell = (side * 0.86 / columns).min(side * 0.66 / 5.);
        let (left, top) = (half - columns * cell / 2., half - 2.5 * cell);
        picture.paint([255; 3], |x, y| {
            let (column, row) = ((x - left) / cell, (y - top) / cell);
            if column < 0. || row < 0. || column >= columns || row >= 5. {
                return false;
            }
            let (column, row) = (column as usize, row as usize);
            column % 4 < 3 && GLYPHS[digits[column / 4]][row] >> (2 - column % 4) & 1 == 1
        });
        picture
    }

    /// Lay a colour over the pixels whose samples lie inside.
    fn paint(&mut self, colour: [u8; 3], inside: impl Fn(f32, f32) -> bool) {
        let place = |pixel: usize, part: usize| pixel as f32 + (part as f32 + 0.5) / FINE as f32;
        for (at, pixel) in self.rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (x, y) = (at % self.size, at / self.size);
            let samples = (0..FINE * FINE)
                .filter(|n| inside(place(x, n % FINE), place(y, n / FINE)))
                .count();
            let over = samples as f32 / (FINE * FINE) as f32;
            let under = f32::from(pixel[3]) / 255. * (1. - over);
            let alpha = over + under;
            if over > 0. {
                for (old, new) in pixel.iter_mut().zip(colour) {
                    *old = ((f32::from(new) * over + f32::from(*old) * under) / alpha) as u8;
                }
                pixel[3] = (alpha * 255.) as u8;
            }
        }
    }

    /// The two planes of a Windows icon: a mask of the empty pixels, one bit
    /// each in rows of whole 16-bit words, and the colours as BGRA.
    pub fn planes(&self) -> (Vec<u8>, Vec<u8>) {
        let row = self.size.div_ceil(16) * 2;
        let mut mask = vec![0; row * self.size];
        let mut colours = Vec::with_capacity(self.rgba.len());
        for (at, &[r, g, b, a]) in self.rgba.as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (at % self.size, at / self.size);
            if a == 0 {
                mask[y * row + x / 8] |= 0x80 >> (x % 8);
            }
            colours.extend([b, g, r, a]);
        }
        (mask, colours)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(size: usize, pixel: [u8; 4]) -> Picture {
        Picture {
            size,
            rgba: pixel.repeat(size * size),
        }
    }

    fn at(picture: &Picture, x: usize, y: usize) -> [u8; 4] {
        let at = (y * picture.size + x) * 4;
        picture.rgba[at..at + 4].try_into().unwrap()
    }

    #[test]
    fn the_icon_keeps_its_colour_at_every_size() {
        let logo = plain(128, [10, 20, 30, 255]);
        for size in [16, 20, 24, 32, 40, 48, 64, 128, 200] {
            let icon = logo.tray(size, false, false, false);
            assert_eq!(icon.rgba, plain(size, [10, 20, 30, 255]).rgba, "{size}");
        }
        // An empty neighbour must not darken an edge.
        let mut half = plain(2, [200, 200, 200, 255]);
        half.rgba[4..8].fill(0);
        half.rgba[12..16].fill(0);
        assert_eq!(at(&half.scaled(1), 0, 0), [200, 200, 200, 127]);
    }

    #[test]
    fn a_dot_marks_unread_messages() {
        let logo = plain(128, [10, 20, 30, 255]);
        for (muted, colour) in [(false, LOUD), (true, MUTED)] {
            let icon = logo.tray(32, true, muted, false);
            assert_eq!(at(&icon, 23, 23)[..3], colour);
            assert_eq!(at(&icon, 2, 2), [10, 20, 30, 255]);
        }
    }

    #[test]
    fn a_lost_connection_takes_the_colours_but_not_the_dot() {
        let icon = plain(128, [200, 20, 30, 77]).tray(32, true, false, true);
        assert_eq!(at(&icon, 2, 2), [101, 101, 101, 77]);
        assert_eq!(at(&icon, 23, 23)[..3], LOUD);
    }

    #[test]
    fn numbers_differ_and_stop_at_ninety_nine() {
        let draw = |number| Picture::number(16, number, false).rgba;
        let all: Vec<_> = (1..=100).map(draw).collect();
        for (n, one) in all.iter().enumerate() {
            assert!(one.chunks(4).any(|p| p == [255; 4]), "{n}");
            assert!(!all[..n].contains(one), "{n}");
        }
        assert_eq!(draw(100), draw(u32::MAX));
        assert_ne!(draw(5), Picture::number(16, 5, true).rgba);
        for size in [16, 20, 24, 32, 48] {
            let icon = Picture::number(size, 7, false);
            assert_eq!(at(&icon, 0, 0)[3], 0, "{size}");
            assert_eq!(at(&icon, size / 2, 0)[3], 255, "{size}");
        }
    }

    #[test]
    fn planes_have_the_layout_of_a_windows_icon() {
        for (size, row) in [(16, 2), (17, 4), (20, 4), (32, 4), (40, 6)] {
            let mut picture = plain(size, [1, 2, 3, 4]);
            picture.rgba[4..8].fill(0);
            let (mask, colours) = picture.planes();
            assert_eq!(mask.len(), row * size, "{size}");
            assert_eq!(mask[0], 0b0100_0000);
            assert!(mask[1..].iter().all(|byte| *byte == 0));
            assert_eq!(colours[..8], [3, 2, 1, 4, 0, 0, 0, 0]);
            assert_eq!(colours.len(), size * size * 4);
        }
    }
}
