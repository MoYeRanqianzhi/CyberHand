uniform sampler2D scene;
uniform sampler2D bloom;
uniform float glow;
uniform float cut;
uniform float phase;

// A band-limited bokeh gather. Blur radii are stored with the scene at
// a 1080-line reference, so a high-resolution print has the same focus.
vec3 lens(vec2 st,vec4 center){
    float rad=abs(center.a);
    if(rad<.45) return center.rgb;
    float stepAngle=2.3999632;
    float angle=6.283*hash(floor(st*res));
    vec2 dir=vec2(sin(angle),cos(angle));
    mat2 turn=rot(stepAngle);
    vec3 acc=center.rgb;
    float total=1.;
    float lod=max(0.,log2(rad*.35*res.y/1080.));
    for(int i=0;i<16;i++){
        float r=sqrt((float(i)+.5)/16.);
        vec2 at=st+dir*rad*r/(1080.*ar);
        vec4 tap=textureLod(scene,at,lod);
        float w=.38+.62*fade(.2,.68,abs(tap.a)/rad);
        acc+=tap.rgb*w;
        total+=w;
        dir=turn*dir;
    }
    return mix(center.rgb,acc/total,fade(.45,1.6,rad));
}

void main(){
    vec2 p=(uv-.5)*ar;
    vec4 src=textureLod(scene,uv,0.);
    vec3 c=lens(uv,src);
    vec3 halo=.33*textureLod(bloom,uv,1.3).rgb
            +.29*textureLod(bloom,uv,2.8).rgb
            +.23*textureLod(bloom,uv,4.4).rgb
            +.16*textureLod(bloom,uv,6.2).rgb;
    c+=glow*halo;
    // Roll bright reflections into display white without clipping their
    // colored shoulders. Retain the paper's warm tone below the knee.
    vec3 over=max(c-.88,0.);
    c=min(c,vec3(.88))+.12*(1.-exp(-over/.12));
    c+=.055*max(max(over.x,over.y),over.z);
    c*=1.-.11*pow(dot(p,p),1.62);
    float grain=textureLod(noiseMap,(gl_FragCoord.xy+vec2(12,67)*phase)/512.,0.).r-.5;
    c+=grain*.009;
    outColor=vec4(clamp(c*cut,0.,1.),1.);
}
