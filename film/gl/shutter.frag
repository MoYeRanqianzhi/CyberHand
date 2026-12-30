#version 430 core
// Accumulate in linear light before processing a single set of optical
// glints and the type. Do not blur the brand to fix motion in the wall.
uniform sampler2D instant;
uniform float weight;
in vec2 uv;
out vec4 frag;
void main() {
    frag=vec4(texelFetch(instant,ivec2(gl_FragCoord.xy),0).rgb*weight,1.);
}
