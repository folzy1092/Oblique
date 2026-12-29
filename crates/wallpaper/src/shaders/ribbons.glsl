// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2014-2026 The Telegram Desktop Authors.
// Adapted 2026-12-29 by the Oblique authors from MawGram contributors'
// maw_studio_bg.cpp (005e8da85278b1840fb67e38e31a21a6d253cd76).
// See ../../THIRD_PARTY_NOTICES.md for changes.

// 01: Sculpted Fan Ribbons
float ribbonEval(vec2 p, float iNorm, float ph, out float waveVal) {
    vec2 pivot = vec2(0.88, -0.62);
    vec2 d = p - pivot;
    float r = length(d);
    float ang = atan(d.y, -d.x);
    float baseAng = mix(-0.14, 1.62, iNorm);
    float breathe = 0.032 * sin(ph + iNorm * TAU);
    float wave = 0.105 * sin(r * 4.4 - ph + iNorm * 5.2)
               + 0.048 * sin(r * 8.2 + ph - iNorm * 8.6)
               + 0.022 * cos(r * 2.4 - ph * 2.0 + iNorm * 3.0);
    waveVal = wave;
    float bladeAng = baseAng + breathe + wave * smoothstep(0.06, 0.55, r);
    float halfW = mix(0.038, 0.062, 0.5 + 0.5 * sin(r * 3.4 - ph + iNorm * 4.0));
    return (ang - bladeAng) / max(halfW, 0.015);
}
void main() {
    vec2 uv = localUv();
    float aspect = u_res.x / u_res.y;
    vec2 p = (uv - 0.5) * vec2(aspect, 1.0);
    StudioPalette pal = makePalette(u_accent, u_dark);
    vec3 col = pal.voidCol;
    vec2 pivot = vec2(0.88, -0.62);
    float rGlobal = length(p - pivot);
    for (int i = 0; i < 14; i++) {
        float fi = float(i);
        float iNorm = fi / 13.0;
        float wv;
        float d = ribbonEval(p, iNorm, u_phase, wv);
        float shadow = exp(-max(d + 0.88, 0.0) * 3.8) * smoothstep(-1.40, -0.55, d);
        col *= mix(1.0, u_dark > 0.5 ? 0.10 : 0.68, shadow * 0.94);
        float edgeAA = 0.018 + 0.016 / max(rGlobal, 0.25);
        float inside = smoothstep(-1.0 - edgeAA, -1.0 + edgeAA, d) * (1.0 - smoothstep(1.0 - edgeAA, 1.0 + edgeAA, d));
        if (inside > 0.001) {
            float u = clamp(d, -1.0, 1.0);
            float nz = sqrt(max(0.02, 1.0 - u * u));
            float ridge = 0.5 + 0.5 * sin(rGlobal * 5.2 - u_phase + fi * 1.7);
            vec3 Nrm = normalize(vec3(u * 0.88, -0.25 + wv * 2.4, nz));
            vec3 L1 = normalize(vec3(-0.48, 0.62, 0.65));
            vec3 L2 = normalize(vec3(0.70, -0.25, 0.55));
            vec3 V = vec3(0.0, 0.0, 1.0);
            float diff1 = max(dot(Nrm, L1), 0.0);
            float diff2 = max(dot(Nrm, L2), 0.0);
            float spec1 = pow(max(dot(normalize(L1 + V), Nrm), 0.0), 48.0);
            float spec2 = pow(max(dot(normalize(L2 + V), Nrm), 0.0), 26.0);
            float fres = pow(1.0 - max(dot(Nrm, V), 0.0), 3.6);
            vec3 base = mix(pal.deepCol, pal.midCol, smoothstep(-0.82, 0.42, u));
            base = mix(base, pal.brightCol, smoothstep(-0.10, 0.82, diff1) * (0.65 + 0.35 * ridge));
            float ao = smoothstep(-1.02, -0.35, u);
            vec3 lit = base * (0.18 + 1.02 * diff1) * mix(0.20, 1.0, ao);
            lit += pal.altCol * diff2 * 0.24;
            lit += pal.specCol * (spec1 * 0.92 + spec2 * 0.26 + fres * 0.36);
            float rimLine = exp(-sq((u - 0.90) * 28.0));
            lit += pal.specCol * rimLine * (u_dark > 0.5 ? 0.82 : 0.48);
            lit *= mix(0.65, 1.06, smoothstep(0.05, 0.48, rGlobal));
            col = mix(col, lit, inside);
        }
    }
    float vig = 1.0 - 0.30 * dot(uv - 0.5, uv - 0.5);
    col *= mix(1.0, vig, u_dark > 0.5 ? 0.85 : 0.25);
    fragColor = vec4(finalizeColor(col, gl_FragCoord.xy, u_dark), 1.0);
}
