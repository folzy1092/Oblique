#version 330 core
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2014-2026 The Telegram Desktop Authors.
// Adapted 2026-12-29 by the Oblique authors from MawGram contributors'
// maw_studio_bg.cpp (005e8da85278b1840fb67e38e31a21a6d253cd76).
// See ../../THIRD_PARTY_NOTICES.md for changes.
out vec4 fragColor;

float sq(float value) {
    return value * value;
}

uniform vec2 u_res;
uniform float u_phase;
uniform vec3 u_accent;
uniform float u_dark;

const float PI = 3.14159265359;
const float TAU = 6.28318530718;

vec2 localUv() {
    return vec2(gl_FragCoord.x / u_res.x, 1.0 - gl_FragCoord.y / u_res.y);
}

vec3 rgb2hsl(vec3 c) {
    float mx = max(max(c.r, c.g), c.b);
    float mn = min(min(c.r, c.g), c.b);
    float h = 0.0, s = 0.0, l = 0.5 * (mx + mn);
    float d = mx - mn;
    if (d > 1e-5) {
        s = l > 0.5 ? d / (2.0 - mx - mn) : d / (mx + mn);
        if (mx == c.r) h = (c.g - c.b) / d + (c.g < c.b ? 6.0 : 0.0);
        else if (mx == c.g) h = (c.b - c.r) / d + 2.0;
        else h = (c.r - c.g) / d + 4.0;
        h /= 6.0;
    }
    return vec3(h, s, l);
}

float hue2rgb(float p, float q, float t) {
    t = fract(t);
    if (t < 1.0/6.0) return p + (q - p) * 6.0 * t;
    if (t < 0.5) return q;
    if (t < 2.0/3.0) return p + (q - p) * (2.0/3.0 - t) * 6.0;
    return p;
}

vec3 hsl2rgb(vec3 hsl) {
    float h = hsl.x, s = clamp(hsl.y, 0.0, 1.0), l = clamp(hsl.z, 0.0, 1.0);
    if (s < 1e-5) return vec3(l);
    float q = l < 0.5 ? l * (1.0 + s) : l + s - l * s;
    float p = 2.0 * l - q;
    return vec3(hue2rgb(p, q, h + 1.0/3.0), hue2rgb(p, q, h), hue2rgb(p, q, h - 1.0/3.0));
}

struct StudioPalette {
    vec3 voidCol;
    vec3 deepCol;
    vec3 midCol;
    vec3 brightCol;
    vec3 specCol;
    vec3 altCol;
};

StudioPalette makePalette(vec3 acc, float darkMode) {
    vec3 hsl = rgb2hsl(acc);
    float h = hsl.x;
    float s = hsl.y;
    float sRich = mix(s * 0.85, min(s * 1.10, 0.84), smoothstep(0.08, 0.45, s));
    StudioPalette pal;
    if (darkMode > 0.5) {
        pal.voidCol   = hsl2rgb(vec3(h, sRich * 0.45, 0.022));
        pal.deepCol   = hsl2rgb(vec3(h, sRich * 0.68, 0.095));
        pal.midCol    = hsl2rgb(vec3(h, sRich * 0.80, 0.34));
        pal.brightCol = hsl2rgb(vec3(fract(h + 0.02), sRich * 0.64, 0.77));
        pal.specCol   = hsl2rgb(vec3(h, sRich * 0.24, 0.96));
        pal.altCol    = hsl2rgb(vec3(fract(h - 0.08), sRich * 0.74, 0.46));
    } else {
        pal.voidCol   = hsl2rgb(vec3(h, sRich * 0.22, 0.94));
        pal.deepCol   = hsl2rgb(vec3(h, sRich * 0.42, 0.81));
        pal.midCol    = hsl2rgb(vec3(h, sRich * 0.64, 0.56));
        pal.brightCol = hsl2rgb(vec3(fract(h + 0.02), sRich * 0.58, 0.32));
        pal.specCol   = hsl2rgb(vec3(h, sRich * 0.14, 0.99));
        pal.altCol    = hsl2rgb(vec3(fract(h - 0.08), sRich * 0.60, 0.66));
    }
    return pal;
}

vec3 aces(vec3 x) {
    const float a = 2.51;
    const float b = 0.03;
    const float c = 2.43;
    const float d = 0.59;
    const float e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), 0.0, 1.0);
}

float hash12(vec2 p) {
    vec3 p3 = fract(vec3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

vec3 finalizeColor(vec3 col, vec2 fragCoord, float darkMode) {
    if (darkMode > 0.5) {
        col = aces(col * 1.16);
    } else {
        col = mix(col, aces(col * 1.10), 0.35);
    }
    float dither = (hash12(fragCoord) - 0.5) / 255.0;
    vec3 c = clamp(col + dither, 0.0, 1.0);
    return c;
}
