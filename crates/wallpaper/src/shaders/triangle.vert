#version 330 core
// SPDX-License-Identifier: GPL-3.0-or-later

// One oversized triangle avoids a fragment seam and needs no vertex buffer.
out vec2 uv;

void main() {
    vec2 p = vec2((gl_VertexID << 1) & 2, gl_VertexID & 2);
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
    // The source programs write their first scanline at the bottom for Qt.
    uv = vec2(p.x, 1.0 - p.y);
}
