// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2014-2026 The Telegram Desktop Authors.
// Adapted 2026-12-29 by the Oblique authors from MawGram contributors'
// maw_studio_bg.cpp (005e8da85278b1840fb67e38e31a21a6d253cd76).
// See ../../THIRD_PARTY_NOTICES.md for changes.

// 02: Brushed Optical Silk
float silkHeight(vec2 p, float ph) {
    float s = p.x * 0.62 + p.y * 0.78;
    float t = -p.x * 0.78 + p.y * 0.62;
    float wave1 = sin(t * 3.1 + 0.85 * sin(s * 1.9 + ph) + 0.35 * cos(s * 3.1 - ph));
    float wave2 = sin(t * 5.8 - 0.65 * cos(s * 2.4 - ph) + 1.2);
    float swell = cos(s * 1.4 - ph) * 0.35;
    return wave1 * 0.62 + wave2 * 0.28 + swell * 0.22;
}
void main() {
    vec2 uv = localUv();
    float aspect = u_res.x / u_res.y;
    vec2 p = (uv - 0.5) * vec2(aspect, 1.0) * 1.48;
    StudioPalette pal = makePalette(u_accent, u_dark);
    float s = p.x * 0.64 + p.y * 0.77;
    float t = -p.x * 0.77 + p.y * 0.64;
    float warp = 0.28 * sin(s * 2.2 - u_phase)
               + 0.14 * cos(s * 3.9 + u_phase)
               + 0.07 * sin(s * 6.0 - u_phase * 2.0);
    float flowT = t + warp;
    float eps = 0.003;
    float h0 = silkHeight(p, u_phase);
    float hx = silkHeight(p + vec2(eps, 0.0), u_phase);
    float hy = silkHeight(p + vec2(0.0, eps), u_phase);
    vec3 Nrm = normalize(vec3((h0 - hx) / eps * 0.42, (h0 - hy) / eps * 0.42, 1.0));
    float fold1 = exp(-sq((flowT + 0.28) * 5.2));
    float fold2 = exp(-sq((flowT - 0.05) * 4.0));
    float fold3 = exp(-sq((flowT - 0.42) * 5.8));
    float foldEnvelope = clamp(fold1 * 0.88 + fold2 * 1.04 + fold3 * 0.78, 0.0, 1.2);
    float strandCoord = flowT * 108.0 + 4.5 * sin(s * 2.6 - u_phase);
    float m1 = pow(0.5 + 0.5 * sin(strandCoord), 2.8);
    float m2 = pow(0.5 + 0.5 * sin(strandCoord * 1.618 + 2.1 * cos(s * 3.2 + u_phase)), 3.2);
    float m3 = pow(0.5 + 0.5 * sin(strandCoord * 2.41 + 1.4 * sin(s * 1.8 - u_phase)), 4.0);
    float filament = clamp(m1 * 0.55 + m2 * 0.35 + m3 * 0.22, 0.0, 1.0);
    vec3 L1 = normalize(vec3(0.42, 0.58, 0.70));
    vec3 L2 = normalize(vec3(-0.62, -0.30, 0.68));
    vec3 V = vec3(0.0, 0.0, 1.0);
    float diff1 = max(dot(Nrm, L1), 0.0);
    float spec1 = pow(max(dot(normalize(L1 + V), Nrm), 0.0), 34.0);
    float spec2 = pow(max(dot(normalize(L2 + V), Nrm), 0.0), 18.0);
    float shimmer = 0.66 + 0.34 * sin(s * 2.6 - u_phase + flowT * 3.0);
    vec3 col = pal.voidCol * (u_dark > 0.5 ? 0.45 : 1.0);
    vec3 silkBase = mix(pal.deepCol, pal.midCol, 0.32 + 0.68 * diff1);
    silkBase = mix(silkBase, pal.altCol, 0.28 * smoothstep(-0.5, 0.6, s));
    float lightMask = foldEnvelope * (0.20 + 0.80 * filament) * shimmer;
    col = mix(col, silkBase, clamp(foldEnvelope * 0.72, 0.0, 1.0));
    col += pal.brightCol * lightMask * (0.48 + 0.72 * spec1);
    col += pal.specCol * pow(filament, 2.4) * foldEnvelope * (0.42 + 0.85 * spec1) * shimmer;
    col += pal.altCol * spec2 * foldEnvelope * 0.24;
    float valley = smoothstep(-0.32, 0.42, h0);
    col *= mix(u_dark > 0.5 ? 0.30 : 0.84, 1.08, valley);
    float vig = 1.0 - 0.32 * dot(uv - 0.5, uv - 0.5);
    col *= mix(1.0, vig, u_dark > 0.5 ? 0.88 : 0.2);
    fragColor = vec4(finalizeColor(col, gl_FragCoord.xy, u_dark), 1.0);
}
