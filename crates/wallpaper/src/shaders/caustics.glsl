// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2014-2026 The Telegram Desktop Authors.
// Adapted 2026-12-29 by the Oblique authors from MawGram contributors'
// maw_studio_bg.cpp (005e8da85278b1840fb67e38e31a21a6d253cd76).
// See ../../THIRD_PARTY_NOTICES.md for changes.

// 04: Crystal Lens Caustics
float causticLayer(vec2 p, float ph, float scale) {
    vec2 q = p * scale;
    float v = 0.0;
    for (int i = 0; i < 4; i++) {
        float fi = float(i);
        float a = fi * 1.5707 + 0.45;
        mat2 m = mat2(cos(a), -sin(a), sin(a), cos(a));
        vec2 r = m * q;
        float w = sin(r.x * 2.1 + sin(r.y * 1.7 + ph + fi * 1.4))
                + cos(r.y * 2.3 - cos(r.x * 1.6 - ph + fi * 1.9));
        v += exp(-abs(w) * 6.8);
        q = m * q * 1.18 + vec2(0.35, -0.22);
    }
    return v * 0.42;
}
void main() {
    vec2 uv = localUv();
    float aspect = u_res.x / u_res.y;
    vec2 p = (uv - 0.5) * vec2(aspect, 1.0);
    StudioPalette pal = makePalette(u_accent, u_dark);
    float r2 = dot(p, p);
    vec2 lp = p * (1.0 + 0.22 * r2);
    vec2 disp = normalize(p + vec2(1e-4)) * (0.005 + 0.009 * r2);
    float cR = causticLayer(lp + disp, u_phase, 1.62);
    float cG = causticLayer(lp,        u_phase, 1.62);
    float cB = causticLayer(lp - disp, u_phase, 1.62);
    float softPool = causticLayer(lp * 0.72 + vec2(0.15, -0.1), u_phase, 1.1);
    vec3 col = mix(pal.voidCol, pal.deepCol, 0.28 + 0.52 * clamp(softPool * 0.75, 0.0, 1.0));
    vec3 causticRGB = vec3(cR, cG, cB);
    vec3 tinted = mix(pal.midCol, pal.brightCol, clamp(cG, 0.0, 1.0));
    if (u_dark > 0.5) {
        col += tinted * causticRGB * 0.92;
        col += pal.specCol * pow(max(cG, 0.0), 2.1) * 1.05;
        col += pal.altCol * max(cR - cB, 0.0) * 0.55;
    } else {
        col = mix(col, tinted, clamp(cG * 0.62, 0.0, 0.70));
        col += pal.specCol * pow(max(cG, 0.0), 2.0) * 0.52;
    }
    float vig = 1.0 - 0.34 * dot(uv - 0.5, uv - 0.5);
    col *= mix(1.0, vig, u_dark > 0.5 ? 0.9 : 0.2);
    fragColor = vec4(finalizeColor(col, gl_FragCoord.xy, u_dark), 1.0);
}
