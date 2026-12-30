#version 430 core
// All luminance values leave this pass in linear light. At distance the
// light *in* a screen is what colors the arrow. Leave black interstices
// between machines until the separate glass fusion in the optical pass.
uniform sampler2DArray bankA,bankB;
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
float seg(vec2 q,vec2 a,vec2 b){
    // A click collapses its tail to a single point. Keep those samples
    // finite even when the two segment endpoints coincide exactly.
    vec2 d=b-a; return length(q-a-d*sat(dot(q-a,d)/max(dot(d,d),1e-12)));
}
float pointer(vec2 q){
    q=mat2(.8660254,.5,-.5,.8660254)*q;
    q.x=abs(q.x);
    vec2 a=vec2(0,-12),b=vec2(8.2,5.5),c=vec2(1.9,3.25),d=vec2(1.9,11.2);
    bool inside=(q.x*17.5<=(q.y+12.)*8.2&&(q.y-3.25)*6.3<=max(0.,q.x-1.9)*2.25)
             || (q.x<=1.9&&q.y>=3.25&&q.y<=11.2);
    return (inside?-1.:1.)*min(min(seg(q,a,b),seg(q,b,c)),min(seg(q,c,d),seg(q,d,vec2(0,d.y))))-1.35;
}

vec3 task(vec2 uv){
    int clip=int(data.x+.5);
    if(clip==64) return texture(github,uv).rgb;
    float phase=fract(data.y+(t*(.131+.062*data.z)));
    // Use a triangular shuttle to close the film loops at either end.
    float frame=63.*(1.-abs(2.*phase-1.));
    float level=float(clip%32*64)+floor(frame);
    vec3 v=vec3(uv,level), delta=vec3(0,0,1);
    if (clip<32) return mix(texture(bankA,v).rgb,texture(bankA,v+delta).rgb,fract(frame));
    return mix(texture(bankB,v).rgb,texture(bankB,v+delta).rgb,fract(frame));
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
    float shape=box(q,vec2(.508,.28925),.022);
    if(shape>px*.65)discard;
    float pane=box(q,vec2(.5,.28125),.016);
    float fine=1.-smoothstep(-px*.58,px*.58,pane);
    float cover=1.-smoothstep(-px*.59,px*.59,shape);
    float aa=smoothstep(.007,.04,px);
    vec3 raw=task(clamp(film,.0005,.9995));
    // Cursor motions stop for a short hold at every target. The click
    // ring, tail and arrow all use this same local clock.
    if(data.x<63.5 && px<.047){
        float phase=t*(.98+.75*data.z)+data.y*38.;
        float n=floor(phase);
        float dt=fract(phase);
        vec2 seed=vec2(data.z,data.y)*94.;
        vec2 end=vec2(.298,.148)*sin(seed+vec2(3.52,2.125)*n);
        vec2 prev=vec2(.298,.148)*sin(seed+vec2(3.52,2.125)*(n-1.));
        vec2 tip=mix(prev,end,smoothstep(.02,.74,dt));
        tip.y-=.064*sin(3.14159*smoothstep(.02,.74,dt));
        vec3 ink=.57+.42*cos(vec3(0,2.1,4.2)+data.z*12.56);
        float event=smoothstep(.74,.96,dt);
        float sz=.00235*(1.-.13*bell((dt-.77)*27.));
        float mark=pointer((q-tip)/sz-vec2(6.65,11.54))*sz;
        float trail=seg(q,tip,mix(tip,prev,.12*(1.-event)));
        float tap=length(q-end);
        raw=mix(raw,ink,.37*bell(trail/.005)*bell((dt-.35)*4.));
        raw=mix(raw,ink,.91*bell((tap-.065*event)/.004)*sin(3.14159*event));
        raw=mix(raw,vec3(1),1.-smoothstep(.002-px*.55,.002+px*.55,mark));
        raw=mix(raw,ink,1.-smoothstep(-px*.55,px*.55,mark));
    }
    float grain=data.z*2.-1.;
    float edge=max(-info.z,0.);
    vec3 c=pow(raw,vec3(2.18));
    float l=dot(c,vec3(.216,.71,.074));
    float sweep=sin(.56*p.x+.39*p.y-.95*t+sin(.56*p.y));
    float blaze=pow(sat(sweep),6.);
    float activation=data.w;
    vec3 gel=prism(p,t*.84+grain*.64);
    float tint=smoothstep(3.2,9.95,t);
    float pulse=bell((length(p-vec2(-5.9,-10.4))-(t-10.57)*12.7)/1.10);
    float ref=.23+.65*data.y+.29*data.z;
    vec3 distant=(.14+.88*sqrt(l))*gel*(.43+1.23*ref*ref+.72*blaze);
    distant+=gel*1.07*bell((edge-.38)*2.)+.44*gel*bell((p.x*.866-.5*p.y+.7)*1.5);
    distant+=vec3(.43,.68,1.10)*(1.33*pulse+.16*blaze)*ref;
    // The last glint is a wave through the lights already on the set.
    float white=bell((p.x+.74*p.y-16.*(t-13.47))*.46);
    distant+=white*vec3(.38,.74,.97)*ref*1.8;
    c=mix(c,distant,tint*.95);
    c*=mix(.83,1.,info.w);
    c+=(1.-tint)*vec3(.018,.025,.037)*.62*bell((q.x+.47*q.y+.6-.35*t-.54*grain)*3.5);
    float flash=bell((activation-.66)*5.);
    c*=activation;
    c+=.095*gel*flash;
    float metal=smoothstep(-.008,.003,shape)-smoothstep(-.001,.001,shape);
    vec3 edgeLight=mix(vec3(.068,.096,.14),gel*.3,tint);
    vec3 rim=edgeLight*(metal+.14)*(1.08+sin(4.*q.x-.7*t+7.*grain))*(1.-aa)*activation;
    c=mix(rim,c,fine)*cover;
    frag=vec4(c,1.);
}
