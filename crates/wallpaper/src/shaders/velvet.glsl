// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2014-2026 The Telegram Desktop Authors.
// Adapted 2026-12-29 by the Oblique authors from MawGram contributors'
// maw_studio_bg.cpp (005e8da85278b1840fb67e38e31a21a6d253cd76).
// See ../../THIRD_PARTY_NOTICES.md for changes.

// 05: Velvet Glass Contours
float topoField(vec2 p, float ph) {
    vec2 o1 = vec2(cos(ph) * 0.32, sin(ph) * 0.24);
    vec2 o2 = vec2(sin(ph) * 0.28, -cos(ph) * 0.30);
    float f = 0.0;
    f += exp(-dot(p - o1 - vec2(-0.22, 0.14), p - o1 - vec2(-0.22, 0.14)) * 2.3) * 1.15;
    f += exp(-dot(p - o2 - vec2(0.28, -0.16), p - o2 - vec2(0.28, -0.16)) * 2.0) * 1.05;
    f -= exp(-dot(p + o1 * 0.8 - vec2(0.05, 0.22), p + o1 * 0.8 - vec2(0.05, 0.22)) * 2.8) * 0.65;
    f += 0.24 * sin(p.x * 2.6 + cos(p.y * 2.2 + ph)) * cos(p.y * 2.1 - sin(p.x * 1.8 - ph));
    return f;
}
void main() {
    vec2 uv = localUv();
    float aspect = u_res.x / u_res.y;
    vec2 p = (uv - 0.5) * vec2(aspect, 1.0) * 1.50;
    StudioPalette pal = makePalette(u_accent, u_dark);
    float e = 0.0025;
    float h = topoField(p, u_phase);
    float hx = topoField(p + vec2(e, 0.0), u_phase);
    float hy = topoField(p + vec2(0.0, e), u_phase);
    vec2 grad = vec2(hx - h, hy - h) / e;
    float gradLen = max(length(grad), 0.08);
    vec3 Nrm = normalize(vec3(-grad * 0.48, 1.0));
    float bands = 11.0;
    float bandCoord = h * bands;
    float bandId = floor(bandCoord);
    float bandFrac = fract(bandCoord);
    float distToEdge = min(bandFrac, 1.0 - bandFrac) / (gradLen * bands * 0.0046 + 0.012);
    float contourLine = exp(-distToEdge * distToEdge * 4.5);
    float terraceShade = smoothstep(0.0, 0.14, bandFrac) * (1.0 - 0.28 * smoothstep(0.82, 1.0, bandFrac));
    vec3 L = normalize(vec3(-0.5, 0.65, 0.7));
    float diff = max(dot(Nrm, L), 0.0);
    float elevNorm = clamp((bandId / bands) * 0.75 + 0.32, 0.0, 1.0);
    vec3 col = mix(pal.voidCol, pal.deepCol, elevNorm * 0.85);
    col = mix(col, pal.midCol, elevNorm * diff * 0.72);
    col *= mix(0.80, 1.10, terraceShade);
    vec3 rimCol = mix(pal.brightCol, pal.specCol, elevNorm);
    if (u_dark > 0.5) {
        col += rimCol * contourLine * (0.42 + 0.52 * elevNorm);
    } else {
        col = mix(col, pal.specCol, contourLine * 0.58);
    }
    fragColor = vec4(finalizeColor(col, gl_FragCoord.xy, u_dark), 1.0);
}
