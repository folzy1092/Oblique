// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2014-2026 The Telegram Desktop Authors.
// Adapted 2026-12-29 by the Oblique authors from MawGram contributors'
// maw_studio_bg.cpp (005e8da85278b1840fb67e38e31a21a6d253cd76).
// See ../../THIRD_PARTY_NOTICES.md for changes.

// 06: Ethereal Chromatic Silk
vec2 curlWarp(vec2 p, float ph) {
    vec2 c = vec2(cos(ph), sin(ph));
    vec2 q = p;
    q += 0.34 * vec2(sin(p.y * 2.2 + c.x * 1.5), cos(p.x * 2.0 + c.y * 1.5));
    q += 0.18 * vec2(cos(q.y * 3.7 - c.y * 1.8), sin(q.x * 3.4 + c.x * 1.8));
    q += 0.08 * vec2(sin(q.y * 6.2 + q.x * 2.5 + ph), cos(q.x * 5.8 - q.y * 2.2 - ph));
    return q;
}
void main() {
    vec2 uv = localUv();
    float aspect = u_res.x / u_res.y;
    vec2 p = (uv - 0.5) * vec2(aspect, 1.0) * 1.22;
    StudioPalette pal = makePalette(u_accent, u_dark);
    vec2 w1 = curlWarp(p * 1.05, u_phase);
    vec2 w2 = curlWarp(p * 1.35 + vec2(0.4, -0.3), -u_phase);
    float v1 = 0.5 + 0.5 * sin(w1.x * 3.4 + w1.y * 2.6);
    float v2 = 0.5 + 0.5 * cos(w2.x * 4.1 - w2.y * 3.2);
    float crest1 = pow(max(sin(v1 * PI), 0.0), 7.0);
    float crest2 = pow(max(sin(v2 * PI), 0.0), 8.0);
    float fineFold = exp(-sq(abs(sin(w1.x * 5.2 + w2.y * 4.4)) * 9.0));
    vec3 col = mix(pal.voidCol, pal.deepCol, smoothstep(0.18, 0.82, v1));
    col = mix(col, pal.midCol, crest1 * 0.78);
    col = mix(col, pal.altCol, crest2 * 0.48);
    col += pal.brightCol * (crest1 * crest2 * 1.05 + fineFold * 0.42);
    col += pal.specCol * pow(crest1 * fineFold, 1.6) * (u_dark > 0.5 ? 1.05 : 0.48);
    float pocket = smoothstep(0.08, 0.62, v1 * 0.65 + v2 * 0.35);
    col *= mix(u_dark > 0.5 ? 0.28 : 0.84, 1.10, pocket);
    fragColor = vec4(finalizeColor(col, gl_FragCoord.xy, u_dark), 1.0);
}
