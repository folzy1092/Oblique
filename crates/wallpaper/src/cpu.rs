// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2014-2026 The Telegram Desktop Authors.
// Adapted 2026-12-29 by the Oblique authors from MawGram contributors'
// maw_studio_bg.cpp (005e8da85278b1840fb67e38e31a21a6d253cd76).
// See ../THIRD_PARTY_NOTICES.md for the exact changes.

//! Deterministic software reference for static fallback and GPU image tests.
//! Use the shader equations even where upstream CPU code uses a different
//! rotation or sequential update. This keeps the same scene on driver failure.
use super::{Effect, Scene};
use egui::{Color32, ColorImage, Vec2, vec2};
use std::{
    f32::consts::{PI, TAU},
    ops::{Add, Mul},
};

#[derive(Clone, Copy)]
struct V(f32, f32, f32);

impl Add for V {
    type Output = Self;
    fn add(self, b: Self) -> Self {
        Self(self.0 + b.0, self.1 + b.1, self.2 + b.2)
    }
}

impl Mul<f32> for V {
    type Output = Self;
    fn mul(self, b: f32) -> Self {
        Self(self.0 * b, self.1 * b, self.2 * b)
    }
}

impl V {
    fn dot(self, b: Self) -> f32 {
        self.0 * b.0 + self.1 * b.1 + self.2 * b.2
    }
    fn unit(self) -> Self {
        self * self.dot(self).sqrt().recip()
    }
    fn mix(self, b: Self, t: f32) -> Self {
        self * (1. - t) + b * t
    }
    fn color(self, x: usize, y: usize, dark: bool) -> Color32 {
        // Match the upstream CPU anti-banding dither (at most half an LSB).
        let hash = (x as u32)
            .wrapping_mul(374761393)
            .wrapping_add((y as u32).wrapping_mul(668265263))
            ^ 0x5bd1e995;
        let dither = ((hash ^ (hash >> 13)) & 255) as f32 / 255. - 0.5;
        let channel = |c: f32| {
            let x = c * if dark { 1.16 } else { 1.1 };
            let aces = ((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14)).clamp(0., 1.);
            let value = if dark { aces } else { mix(c, aces, 0.35) };
            (value * 255. + dither).round() as u8
        };
        Color32::from_rgb(channel(self.0), channel(self.1), channel(self.2))
    }
}

fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
fn step(lo: f32, hi: f32, v: f32) -> f32 {
    let t = ((v - lo) / (hi - lo)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}
fn gaussian(x: f32) -> f32 {
    (-x * x).exp()
}

fn hue_sat([r, g, b]: [u8; 3]) -> (f32, f32) {
    let [r, g, b] = [r, g, b].map(|v| f32::from(v) / 255.);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let diff = max - min;
    if diff < 1e-5 {
        return (0., 0.);
    }
    let h = if max == r {
        (g - b) / diff
    } else if max == g {
        (b - r) / diff + 2.
    } else {
        (r - g) / diff + 4.
    };
    (
        (h / 6.).rem_euclid(1.),
        diff / (1. - (max + min - 1.).abs()),
    )
}

fn hsl(h: f32, s: f32, l: f32) -> V {
    let channel = |n: f32| {
        let k = (n + h * 12.).rem_euclid(12.);
        l - s * l.min(1. - l) * (k - 3.).min(9. - k).clamp(-1., 1.)
    };
    V(channel(0.), channel(8.), channel(4.))
}

struct Palette {
    base: V,
    deep: V,
    mid: V,
    bright: V,
    spec: V,
    alt: V,
    dark: bool,
}

impl Palette {
    fn new(accent: [u8; 3], dark: bool) -> Self {
        let (h, s) = hue_sat(accent);
        let s = mix(s * 0.85, (s * 1.1).min(0.84), step(0.08, 0.45, s));
        if dark {
            Self {
                base: hsl(h, s * 0.45, 0.022),
                deep: hsl(h, s * 0.68, 0.095),
                mid: hsl(h, s * 0.8, 0.34),
                bright: hsl(h + 0.02, s * 0.64, 0.77),
                spec: hsl(h, s * 0.24, 0.96),
                alt: hsl(h - 0.08, s * 0.74, 0.46),
                dark,
            }
        } else {
            Self {
                base: hsl(h, s * 0.22, 0.94),
                deep: hsl(h, s * 0.42, 0.81),
                mid: hsl(h, s * 0.64, 0.56),
                bright: hsl(h + 0.02, s * 0.58, 0.32),
                spec: hsl(h, s * 0.14, 0.99),
                alt: hsl(h - 0.08, s * 0.60, 0.66),
                dark,
            }
        }
    }
    fn mode(&self, dark: f32, light: f32) -> f32 {
        if self.dark { dark } else { light }
    }

    fn ribbons(&self, p: Vec2, ph: f32, vignetting: f32) -> V {
        let delta = p - vec2(0.88, -0.62);
        let r = delta.length();
        let angle = delta.y.atan2(-delta.x);
        let anti_alias = 0.018 + 0.016 / r.max(0.25);
        let l1 = V(-0.48, 0.62, 0.65).unit();
        let l2 = V(0.7, -0.25, 0.55).unit();
        let mut color = self.base;
        for i in 0..14 {
            let index = i as f32;
            let k = index / 13.;
            let base = mix(-0.14, 1.62, k) + 0.032 * (ph + k * TAU).sin();
            if (angle - base).abs() > 0.4 {
                continue;
            }
            let wave = 0.105 * (r * 4.4 - ph + k * 5.2).sin()
                + 0.048 * (r * 8.2 + ph - k * 8.6).sin()
                + 0.022 * (r * 2.4 - ph * 2. + k * 3.).cos();
            let width = mix(0.038, 0.062, 0.5 + 0.5 * (r * 3.4 - ph + k * 4.).sin());
            let d = (angle - base - wave * step(0.06, 0.55, r)) / width;
            let shadow = (-(d + 0.88).max(0.) * 3.8).exp() * step(-1.4, -0.55, d);
            color = color * mix(1., self.mode(0.1, 0.68), shadow * 0.94);
            let inside = step(-1. - anti_alias, -1. + anti_alias, d)
                * (1. - step(1. - anti_alias, 1. + anti_alias, d));
            if inside <= 0.001 {
                continue;
            }
            let u = d.clamp(-1., 1.);
            let n = V(u * 0.88, -0.25 + wave * 2.4, (1. - u * u).max(0.02).sqrt()).unit();
            let diffuse = n.dot(l1).max(0.);
            let ridge = 0.5 + 0.5 * (r * 5.2 - ph + index * 1.7).sin();
            let base = self.deep.mix(self.mid, step(-0.82, 0.42, u)).mix(
                self.bright,
                step(-0.1, 0.82, diffuse) * (0.65 + 0.35 * ridge),
            );
            let spec = |l, power| n.dot((V(0., 0., 1.) + l).unit()).max(0.).powf(power);
            let rim = gaussian((u - 0.90) * 28.) * self.mode(0.82, 0.48);
            let lit = base * ((0.18 + 1.02 * diffuse) * mix(0.20, 1., step(-1.02, -0.35, u)))
                + self.alt * (n.dot(l2).max(0.) * 0.24)
                + self.spec
                    * (spec(l1, 48.) * 0.92
                        + spec(l2, 26.) * 0.26
                        + (1. - n.2).powf(3.6) * 0.36
                        + rim);
            color = color.mix(lit * mix(0.65, 1.06, step(0.05, 0.48, r)), inside);
        }
        color * (1. - 0.30 * vignetting * self.mode(0.85, 0.25))
    }

    fn silk(&self, p: Vec2, ph: f32, vignetting: f32) -> V {
        let height = |p: Vec2| {
            let s = p.dot(vec2(0.62, 0.78));
            let t = p.dot(vec2(-0.78, 0.62));
            let w1 = (t * 3.1 + 0.85 * (s * 1.9 + ph).sin() + 0.35 * (s * 3.1 - ph).cos()).sin();
            let w2 = (t * 5.8 - 0.65 * (s * 2.4 - ph).cos() + 1.2).sin();
            w1 * 0.62 + w2 * 0.28 + (s * 1.4 - ph).cos() * 0.35 * 0.22
        };
        let p = p * 1.48;
        let (h, grad) = gradient(p, 0.003, height);
        let n = V(-grad.x * 0.42, -grad.y * 0.42, 1.).unit();
        let s = p.dot(vec2(0.64, 0.77));
        let t = p.dot(vec2(-0.77, 0.64));
        let flow = t
            + (0.28 * (s * 2.2 - ph).sin()
                + 0.14 * (s * 3.9 + ph).cos()
                + 0.07 * (s * 6. - ph * 2.).sin());
        let folds = (gaussian((flow + 0.28) * 5.2) * 0.88
            + gaussian((flow - 0.05) * 4.) * 1.04
            + gaussian((flow - 0.42) * 5.8) * 0.78)
            .clamp(0., 1.2);
        let strand = flow * 108. + 4.5 * (s * 2.6 - ph).sin();
        let filament = ((0.5 + 0.5 * strand.sin()).powf(2.8) * 0.55
            + (0.5 + 0.5 * (strand * 1.618 + 2.1 * (s * 3.2 + ph).cos()).sin()).powf(3.2) * 0.35
            + (0.5 + 0.5 * (strand * 2.41 + 1.4 * (s * 1.8 - ph).sin()).sin()).powf(4.) * 0.22)
            .clamp(0., 1.);
        let l1 = V(0.42, 0.58, 0.7).unit();
        let l2 = V(-0.62, -0.30, 0.68).unit();
        let spec1 = n.dot((l1 + V(0., 0., 1.)).unit()).max(0.).powf(34.);
        let spec2 = n.dot((l2 + V(0., 0., 1.)).unit()).max(0.).powf(18.);
        let shimmer = 0.66 + 0.34 * (s * 2.6 - ph + flow * 3.).sin();
        let base = self
            .deep
            .mix(self.mid, 0.32 + 0.68 * n.dot(l1).max(0.))
            .mix(self.alt, 0.28 * step(-0.5, 0.6, s));
        let color = (self.base * self.mode(0.45, 1.)).mix(base, (folds * 0.72).clamp(0., 1.))
            + self.bright * (folds * (0.20 + 0.80 * filament) * shimmer * (0.48 + 0.72 * spec1))
            + self.spec * (filament.powf(2.4) * folds * (0.42 + 0.85 * spec1) * shimmer)
            + self.alt * (spec2 * folds * 0.24);
        color
            * mix(self.mode(0.30, 0.84), 1.08, step(-0.32, 0.42, h))
            * (1. - 0.32 * vignetting * self.mode(0.88, 0.2))
    }

    fn titanium(&self, p: Vec2, ph: f32, _: f32) -> V {
        let field = |p: Vec2| {
            let c1 = Vec2::angled(ph);
            let c2 = Vec2::angled(ph * 2. + 1.1);
            let q = p + vec2(
                (p.y * 2.3 + c1.x * 1.4).sin(),
                (p.x * 2.1 + c1.y * 1.4).cos(),
            ) * 0.28;
            let q = q + vec2(
                (q.y * 3.8 - c2.y * 1.2).cos(),
                (q.x * 3.5 + c2.x * 1.2).sin(),
            ) * 0.14;
            (q.x * 2.8 + q.y * 2. + c1.x).sin() * 0.52
                + (q.x * 4.4 - q.y * 3.1 + c1.y * 1.3).cos() * 0.28
                + ((q * 2.6).length() - ph).sin() * 0.22
        };
        let (h, grad) = gradient(p * 1.55, 0.0025, field);
        let n = V(-grad.x * 0.46, -grad.y * 0.46, 1.).unit();
        let reflection = n * (2. * n.2) + V(0., 0., -1.);
        let soft1 = step(0.62, 0.89, reflection.dot(V(-0.45, 0.65, 0.60).unit()));
        let soft2 = step(0.68, 0.94, reflection.dot(V(0.72, -0.35, 0.55).unit()));
        let horizon = gaussian((reflection.1 - 0.12 * (reflection.0 * 2.5 + ph).sin()) * 14.);
        let color = self
            .base
            .mix(self.deep, step(-0.85, 0.85, h))
            .mix(self.mid, step(-0.15, 0.80, n.1 * 0.6 + 0.5) * 0.72)
            + self.bright * (soft1 * 0.88 + (1. - n.2).powf(3.6) * 0.58)
            + self.spec * (soft1.powf(3.8) * 0.92 + horizon * 0.72)
            + self.alt * (soft2 * 0.64);
        color
            * mix(
                self.mode(0.28, 0.82),
                1.08,
                step(-0.82, -0.02, reflection.1),
            )
    }

    fn caustics(&self, p: Vec2, ph: f32, vignetting: f32) -> V {
        let layer = |mut q: Vec2| {
            let mut sum = 0.;
            for i in 0..4 {
                let index = i as f32;
                // The reference matrix is column-major and uses a truncated quarter turn.
                let (s, c) = (index * (15707. / 10000.) + 0.45).sin_cos();
                let r = vec2(c * q.x + s * q.y, -s * q.x + c * q.y);
                let wave = (r.x * 2.1 + (r.y * 1.7 + ph + index * 1.4).sin()).sin()
                    + (r.y * 2.3 - (r.x * 1.6 - ph + index * 1.9).cos()).cos();
                sum += (-wave.abs() * 6.8).exp();
                q = r * 1.18 + vec2(0.35, -0.22);
            }
            sum * 0.42
        };
        let r2 = p.length_sq();
        let lens = p * (1. + 0.22 * r2);
        let disp = (p + Vec2::splat(1e-4)).normalized() * (0.005 + 0.009 * r2);
        let g = layer(lens * 1.62);
        let pool = layer((lens * 0.72 + vec2(0.15, -0.1)) * 1.1);
        let base = self
            .base
            .mix(self.deep, 0.28 + 0.52 * (pool * 0.75).clamp(0., 1.));
        let tint = self.mid.mix(self.bright, g.clamp(0., 1.));
        let color = if self.dark {
            let r = layer((lens + disp) * 1.62);
            let b = layer((lens - disp) * 1.62);
            base + V(tint.0 * r, tint.1 * g, tint.2 * b) * 0.92
                + self.spec * (g.powf(2.1) * 1.05)
                + self.alt * ((r - b).max(0.) * 0.55)
        } else {
            base.mix(tint, (g * 0.62).clamp(0., 0.70)) + self.spec * (g * g * 0.52)
        };
        color * (1. - 0.34 * vignetting * self.mode(0.9, 0.2))
    }

    fn velvet(&self, p: Vec2, ph: f32, _: f32) -> V {
        let field = |p: Vec2| {
            let o1 = vec2(ph.cos() * 0.32, ph.sin() * 0.24);
            let o2 = vec2(ph.sin() * 0.28, -ph.cos() * 0.30);
            (-(p - o1 - vec2(-0.22, 0.14)).length_sq() * 2.3).exp() * 1.15
                + (-(p - o2 - vec2(0.28, -0.16)).length_sq() * 2.).exp() * 1.05
                - (-(p + o1 * 0.8 - vec2(0.05, 0.22)).length_sq() * 2.8).exp() * 0.65
                + 0.24
                    * (p.x * 2.6 + (p.y * 2.2 + ph).cos()).sin()
                    * (p.y * 2.1 - (p.x * 1.8 - ph).sin()).cos()
        };
        let (h, grad) = gradient(p * 1.5, 0.0025, field);
        let n = V(-grad.x * 0.48, -grad.y * 0.48, 1.).unit();
        let band = h * 11.;
        let t = band - band.floor();
        let distance = t.min(1. - t) / (grad.length().max(0.08) * 11. * 0.0046 + 0.012);
        let contour = (-distance * distance * 4.5).exp();
        let shade = step(0., 0.14, t) * (1. - 0.28 * step(0.82, 1., t));
        let diffuse = n.dot(V(-0.5, 0.65, 0.7).unit()).max(0.);
        let elevation = (band.floor() / 11. * 0.75 + 0.32).clamp(0., 1.);
        let color = self
            .base
            .mix(self.deep, elevation * 0.85)
            .mix(self.mid, elevation * diffuse * 0.72)
            * mix(0.80, 1.10, shade);
        if self.dark {
            color + self.bright.mix(self.spec, elevation) * (contour * (0.42 + 0.52 * elevation))
        } else {
            color.mix(self.spec, contour * 0.58)
        }
    }

    fn chromatic(&self, p: Vec2, ph: f32, _: f32) -> V {
        let warp = |p: Vec2, ph: f32| {
            let c = Vec2::angled(ph);
            let q = p + vec2((p.y * 2.2 + c.x * 1.5).sin(), (p.x * 2. + c.y * 1.5).cos()) * 0.34;
            let q = q + vec2((q.y * 3.7 - c.y * 1.8).cos(), (q.x * 3.4 + c.x * 1.8).sin()) * 0.18;
            q + vec2(
                (q.y * 6.2 + q.x * 2.5 + ph).sin(),
                (q.x * 5.8 - q.y * 2.2 - ph).cos(),
            ) * 0.08
        };
        let p = p * 1.22;
        let w1 = warp(p * 1.05, ph);
        let w2 = warp(p * 1.35 + vec2(0.4, -0.3), -ph);
        let v1 = 0.5 + 0.5 * (w1.x * 3.4 + w1.y * 2.6).sin();
        let v2 = 0.5 + 0.5 * (w2.x * 4.1 - w2.y * 3.2).cos();
        let crest1 = (v1 * PI).sin().max(0.).powi(7);
        let crest2 = (v2 * PI).sin().max(0.).powi(8);
        let fold = gaussian((w1.x * 5.2 + w2.y * 4.4).sin() * 9.);
        let color = self
            .base
            .mix(self.deep, step(0.18, 0.82, v1))
            .mix(self.mid, crest1 * 0.78)
            .mix(self.alt, crest2 * 0.48)
            + self.bright * (crest1 * crest2 * 1.05 + fold * 0.42)
            + self.spec * ((crest1 * fold).powf(1.6) * self.mode(1.05, 0.48));
        color
            * mix(
                self.mode(0.28, 0.84),
                1.10,
                step(0.08, 0.62, v1 * 0.65 + v2 * 0.35),
            )
    }
}

fn gradient(p: Vec2, eps: f32, field: impl Fn(Vec2) -> f32) -> (f32, Vec2) {
    let h = field(p);
    let dx = field(p + vec2(eps, 0.)) - h;
    let dy = field(p + vec2(0., eps)) - h;
    (h, vec2(dx, dy) / eps)
}

pub(super) fn render(scene: Scene, cancelled: impl Fn() -> bool) -> Option<ColorImage> {
    let [w, h] = scene.size;
    if w == 0 || h == 0 || w.max(h) > 1920 || cancelled() {
        return None;
    }
    let palette = Palette::new(scene.accent, scene.dark);
    let phase = scene.effect.still_phase();
    let shader = match scene.effect {
        Effect::Ribbons => Palette::ribbons,
        Effect::Silk => Palette::silk,
        Effect::Titanium => Palette::titanium,
        Effect::Caustics => Palette::caustics,
        Effect::Velvet => Palette::velvet,
        Effect::Chromatic => Palette::chromatic,
    };
    let mut pixels = Vec::with_capacity(w * h);
    let aspect = w as f32 / h as f32;
    for y in 0..h {
        if cancelled() {
            return None;
        }
        let v = (1. - (y as f32 + 0.5) / h as f32) - 0.5;
        for x in 0..w {
            let u = (x as f32 + 0.5) / w as f32 - 0.5;
            let color = shader(&palette, vec2(u * aspect, v), phase, u * u + v * v);
            pixels.push(color.color(x, y, scene.dark));
        }
    }
    Some(ColorImage::new(scene.size, pixels))
}
