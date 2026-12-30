#version 430 core
// All luminance values leave this pass in linear light. At distance the
// light *in* a screen is what colors the arrow. Keep blue interstices
// between machines until the separate glass fusion in the optical pass.
uniform sampler2DArray bankA,bankB,neighbours;
uniform int frames, closeFrames;
uniform sampler2D github;
uniform float t, span, width;
in vec2 coords;
flat in vec4 data;
flat in vec4 info;
out vec4 frag;
float sat(float a){return clamp(a,0.,1.);}
float bell(float a){return exp(-a*a);}
float box(vec2 v,vec2 b,float r){
    vec2 s=abs(v)-b+r;
    return min(max(s.x,s.y),0.)+length(max(s,0.))-r;
}

vec3 task(vec2 uv){
    int clip=int(data.x+.5);
    if(clip==64) return texture(github,uv).rgb;
    bool closeUp=clip>64;
    float n=float(closeUp?closeFrames:frames);
    // Each near panel plays forwards while the audience can read it.
    // Farther away only the natural light of each action is visible.
    float phase=closeUp?fract(.018+.044*data.z+t*(.122+.017*data.z)):
                        fract(data.y+t*(.153+.093*data.z));
    float frame=(n-1.)*(1.-abs(2.*phase-1.));
    float layer=float(closeUp?clip-65:clip%32)*n+min(n-2.,floor(frame));
    vec3 a=vec3(uv,layer), b=a+vec3(0,0,1);
    float f=frame-min(n-2.,floor(frame));
    if(closeUp)return mix(texture(neighbours,a).rgb,texture(neighbours,b).rgb,f);
    if(clip<32)return mix(texture(bankA,a).rgb,texture(bankA,b).rgb,f);
    return mix(texture(bankB,a).rgb,texture(bankB,b).rgb,f);
}

vec3 prism(vec2 p,float a) {
    // Broad, irregular caustics in the cyan and lilac of the native
    // pointer, then a thin warm band at the point of refraction.
    float f=.193*p.x+.096*p.y+.59*sin(.33*p.y+.21*p.x-.42*a)+.86*sin(.16*p.x-.19*p.y+.52*a)-1.02*a;
    vec3 low=mix(vec3(.016,.09,1.16),vec3(.007,.92,1.16),.5+.5*sin(f+.23));
    vec3 hot=mix(vec3(.52,.076,1.13),vec3(1.28,.072,.36),.5+.5*sin(1.17*f-.3));
    vec3 c=mix(low,hot,smoothstep(-.64,.64,sin(.38*p.x-.18*p.y+1.22*sin(.28*p.y)+.62*a)));
    c=mix(c,vec3(1.3,.47,.085),.72*pow(max(0.,sin(f-.33*p.y+.51*a)),14.));
    c=mix(c,vec3(.65,1.25,1.05),.63*pow(max(0.,sin(f*.94+.25*p.y+.18*a)),21.));
    return c;
}

void main(){
    vec2 q=coords, p=info.xy;
    vec2 film=q*vec2(1.,1.77777778)+.5;
    float px=clamp(.93*span/width/info.w,.00015,.20);
    float open=smoothstep(0.,.43,t);
    float shape=box(q,vec2(.508,.28925),.022*open);
    if(shape>px*.65)discard;
    float pane=box(q,vec2(.5,.28125),.016*open);
    float fine=1.-smoothstep(-px*.58,px*.58,pane);
    float cover=1.-smoothstep(-px*.59,px*.59,shape);
    float aa=smoothstep(.007,.04,px);
    vec3 raw=task(clamp(film,0.,1.));
    float grain=data.z*2.-1.;
    float edge=max(-info.z,0.);
    vec3 c=pow(raw,vec3(2.18));
    float l=dot(c,vec3(.216,.71,.074));
    float sweep=sin(.56*p.x+.39*p.y-.95*t+sin(.56*p.y));
    float blaze=pow(sat(sweep),6.);
    float activation=data.w;
    vec3 gel=prism(p,t*.84+grain*.64);
    float tint=smoothstep(4.05,10.12,t);
    float pulse=bell((length(p-vec2(-5.9,-10.4))-(t-10.57)*12.7)/1.10);
    float ref=.23+.65*data.y+.29*data.z;
    vec3 distant=(.083+.79*sqrt(l))*gel*(.34+1.01*ref*ref+.59*blaze);
    distant+=gel*1.07*bell((edge-.38)*2.)+.44*gel*bell((p.x*.866-.5*p.y+.7)*1.5);
    distant+=vec3(.43,.68,1.10)*(1.33*pulse+.16*blaze)*ref;
    // The last glint is a wave through the lights already on the set.
    float white=bell((p.x+.74*p.y-16.*(t-13.47))*.46);
    distant+=white*vec3(.38,.74,.97)*ref*1.8;
    c=mix(c,distant,tint*.975);
    c*=mix(.83,1.,info.w);
    c+=open*(1.-tint)*vec3(.018,.025,.037)*.62*bell((q.x+.47*q.y+.6-.35*t-.54*grain)*3.5);
    float flash=bell((activation-.66)*5.);
    c*=activation;
    c+=.095*gel*flash;
    float metal=smoothstep(-.008,.003,shape)-smoothstep(-.001,.001,shape);
    vec3 edgeLight=mix(vec3(.068,.096,.14),gel*.3,tint);
    vec3 rim=edgeLight*(metal+.14)*(1.08+sin(4.*q.x-.7*t+7.*grain))*(1.-aa)*activation;
    c=mix(rim,c,fine)*cover;
    // This pass has depth testing but no blending. The attachment was
    // cleared to alpha one, so its fourth channel can store the fraction
    // of the room still visible at this pixel. Use it only for the light
    // falling behind the projectors, never to fade the actual exhibits.
    frag=vec4(c,1.-cover);
}
