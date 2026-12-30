#version 430
// The same wheel centres and slider offsets drive both the color console
// and the live preview. Grade before converting to linear camera values.
// The monitor is a second projection of a fully exposed older picture.
in vec2 pos;
in vec2 uv;
in float depth;
uniform sampler2D previous;
uniform vec4 exposure; // warmth, contrast, chroma, curve lift
uniform vec3 balance;
uniform float pdf;
out vec4 outColor;
void main() {
    float soft=depth*pdf;
    vec3 a=texture(previous,uv,.5*log2(1.+.9*soft*soft)-.265).rgb;
    float y=dot(a,vec3(.21,.72,.07));
    vec3 c=mix(vec3(y),a,1.+exposure.z);
    c+=vec3(.95,.12,-1.)*exposure.x+balance;
    c=(c-.49)*(1.+exposure.y)+.49;
    c+=y*(1.-y)*exposure.w;
    outColor=vec4(pow(clamp(c,0.,1.),vec3(2.18)),1.);
}
