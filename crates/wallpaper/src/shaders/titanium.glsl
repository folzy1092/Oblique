// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) 2014-2026 The Telegram Desktop Authors.
// Adapted 2026-12-29 by the Oblique authors from MawGram contributors'
// maw_studio_bg.cpp (005e8da85278b1840fb67e38e31a21a6d253cd76).
// See ../../THIRD_PARTY_NOTICES.md for changes.

// 03: Liquid Titanium Folds
float metalField(vec2 p, float ph) {
    vec2 q = p;
    vec2 c1 = vec2(cos(ph), sin(ph));
    vec2 c2 = vec2(cos(ph * 2.0 + 1.1), sin(ph * 2.0 + 1.1));
    q += 0.28 * vec2(sin(p.y * 2.3 + c1.x * 1.4), cos(p.x * 2.1 + c1.y * 1.4));
    q += 0.14 * vec2(cos(q.y * 3.8 - c2.y * 1.2), sin(q.x * 3.5 + c2.x * 1.2));
    return sin(q.x * 2.8 + q.y * 2.0 + c1.x) * 0.52
         + cos(q.x * 4.4 - q.y * 3.1 + c1.y * 1.3) * 0.28
         + sin(length(q * 2.6) - ph) * 0.22;
}
void main() {
    vec2 uv = localUv();
    float aspect = u_res.x / u_res.y;
    vec2 p = (uv - 0.5) * vec2(aspect, 1.0) * 1.55;
    StudioPalette pal = makePalette(u_accent, u_dark);
    float e = 0.0025;
    float h0 = metalField(p, u_phase);
    float hx = metalField(p + vec2(e, 0.0), u_phase);
    float hy = metalField(p + vec2(0.0, e), u_phase);
    vec3 Nrm = normalize(vec3((h0 - hx) / e * 0.46, (h0 - hy) / e * 0.46, 1.0));
    vec3 V = vec3(0.0, 0.0, 1.0);
    vec3 R = reflect(-V, Nrm);
    float softbox1 = smoothstep(0.62, 0.89, dot(R, normalize(vec3(-0.45, 0.65, 0.60))));
    float softbox2 = smoothstep(0.68, 0.94, dot(R, normalize(vec3(0.72, -0.35, 0.55))));
    float horizonStrip = exp(-sq((R.y - 0.12 * sin(R.x * 2.5 + u_phase)) * 14.0));
    float fres = pow(1.0 - max(dot(Nrm, V), 0.0), 3.6);
    vec3 col = mix(pal.voidCol, pal.deepCol, smoothstep(-0.85, 0.85, h0));
    col = mix(col, pal.midCol, smoothstep(-0.15, 0.80, Nrm.y * 0.6 + 0.5) * 0.72);
    col += pal.brightCol * softbox1 * 0.88;
    col += pal.specCol * pow(softbox1, 3.8) * 0.92;
    col += pal.altCol * softbox2 * 0.64;
    col += pal.specCol * horizonStrip * 0.72;
    col += pal.brightCol * fres * 0.58;
    float trough = smoothstep(-0.82, -0.02, R.y);
    col *= mix(u_dark > 0.5 ? 0.28 : 0.82, 1.08, trough);
    fragColor = vec4(finalizeColor(col, gl_FragCoord.xy, u_dark), 1.0);
}
