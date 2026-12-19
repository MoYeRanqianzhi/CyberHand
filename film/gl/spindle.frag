#version 430
uniform sampler2D negatives;
uniform float time;
in vec3 local;
in vec3 normal;
in vec4 state;
in vec3 view;
flat in int photo;
out vec4 outColor;

float bell(float x){return exp2(-x*x);}
void main(){
    float t=time-41.6;
    float wide=state.w;
    vec3 r=reflect(normalize(view),normalize(normal));
    float light=dot(r,normalize(vec3(.67,.37,.53)));
    float shade=smoothstep(-.87,.97,normal.z);
    float rim=bell((light-.51)/.119)+.74*bell((light+.63)/.082);
    float flare=bell((state.z-.965)/.053);
    vec2 st=(local.xy*.5+.5);
    vec2 cell=vec2(photo%6,photo/6);
    vec3 neg=texture(negatives,(cell+clamp(st,.015,.985))/vec2(6.,4.),-.5).rgb;
    vec2 q=abs(local.xy);
    float margin=min((1.-q.x)*1.89,1.-q.y);
    float lum=dot(neg,vec3(.26,.60,.14));
    vec3 gold=vec3(1.,.732,.36);
    vec3 jade=vec3(.21,.87,.85);
    vec3 metal=mix(jade,gold,.5+.5*cos(.61*state.x+2.1*t));
    vec3 lacquer=vec3(.023,.097,.119)+.11*jade*shade;
    vec3 picture=mix(neg,metal*lum,wide*.92);
    float outside=smoothstep(.0,8.,state.x);
    float fall=1.-.52*outside;
    vec3 panel=mix(lacquer,picture,smoothstep(.051,.092,margin));
    panel*=mix(1.,.43,wide);
    panel*=.67+.32*shade;
    panel+=mix(vec3(.72,.89,1.),metal,.34)*rim*(.09+.24*wide);
    float bevel=bell((margin-.03)/(.014+.025*wide));
    panel+=metal*(.072+.56*rim+.43*flare)*bevel;
    panel+=gold*.045*flare;
    vec3 edge=metal*(.223+.23*state.z+.46*rim);
    vec3 c=mix(edge,panel,smoothstep(.81,.96,abs(local.z)));
    c*=fall;
    outColor=vec4(c,1.+state.y);
}
