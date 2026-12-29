#version 330 core
// SPDX-License-Identifier: GPL-3.0-or-later

in vec2 uv;
out vec4 fragColor;
uniform sampler2D u_image;
uniform vec2 u_res;

void main() {
    // Only part of the allocated target may be in use after a resize.
    vec2 pixel = clamp(uv * u_res, vec2(0.5), u_res - vec2(0.5));
    fragColor = texture(u_image, pixel / vec2(textureSize(u_image, 0)));
}
