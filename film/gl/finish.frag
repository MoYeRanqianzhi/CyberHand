#version 430 core
uniform sampler2D plates, name;
uniform float t, unit, width;
uniform int mode;
in vec2 uv;
out vec4 frag;
float sat(float x){return clamp(x,0.,1.);}
float bell(float x){return exp(-x*x);}
float ease(float a,float b){float v=sat((t-a)/(b-a));return v*v*v*(10.-15.*v+6.*v*v);}
float line(vec2 v,vec2 a,vec2 b){
    vec2 d=b-a;return length(v-a-d*sat(dot(v-a,d)/dot(d,d)));
}
float shape(vec2 p) {
    p=mat2(.8660254,.5,-.5,.8660254)*p;
    p.x=abs(p.x);
    vec2 a=vec2(0,-12),b=vec2(8.2,5.5),c=vec2(1.9,3.25),d=vec2(1.9,11.2);
    float sd=min(min(line(p,a,b),line(p,b,c)),min(line(p,c,d),line(p,d,vec2(0,d.y))));
    bool inHead=p.x*17.5<=(p.y+12.)*8.2&&(p.y-3.25)*6.3<=max(0.,p.x-1.9)*2.25;
    bool inStem=p.x<=1.9&&p.y>=3.25&&p.y<=11.2;
    return (inHead||inStem?-sd:sd)-1.35;
}

// A real rounded solid, parametric over the upper face. The smooth
// crown and the bevel have distinct radii. The back surface supplies
// the second internal highlight as the room turns about the pointer.
float high(vec2 p){
    float d=max(0.,.98+shape(p));
    float u=.8660254*p.x-.5*p.y;
    return 1.54+sqrt(max(.00001,.98*.98-d*d))-.0032*dot(p,p)-.094*sqrt(u*u+.15);
}

vec3 lighting(vec3 ray,float a){
    float u=dot(ray,normalize(vec3(.88,.37,-.23)));
    float v=dot(ray,normalize(vec3(-.37,.94,.04)));
    float s=dot(ray,normalize(vec3(.48,-.53,.69)));
    float shift=.17*cos(a*.61);
    vec3 k=vec3(.025,.037,.12);
    k+=vec3(.64,.93,1.1)*(.96*bell((u+shift-.32)*8.)+4.*bell((u+shift-.21)*56.));
    k+=vec3(.33,.65,1.2)*(1.86*bell((v-.54)*15.)+3.1*bell((v-.61)*61.));
    k+=vec3(1.,.56,.71)*1.3*bell((s-.11-shift)*13.);
    k+=vec3(.49,.15,1.1)*.72*bell((v+.35)*4.);
    k+=vec3(1.,.96,.86)*(4.*bell((s+.17-shift)*42.)+1.8*bell((u+.67)*30.));
    return k;
}
vec3 lens(vec2 p,float d,float a) {
    vec2 dx=vec2(.012,0);
    vec3 n=normalize(vec3(high(p-dx)-high(p+dx),high(p-dx.yx)-high(p+dx.yx),.024));
    vec3 eye=normalize(vec3(p.xy*.008,-1.));
    float u=dot(p,vec2(.8660254,-.5)), v=dot(p,vec2(.5,.8660254));
    vec3 reflected=reflect(eye,n);
    vec3 into=refract(eye,n,.67);
    vec2 back=p+into.xy*high(p)*2./max(.35,-into.z);
    float under=shape(back);
    float fresnel=.045+.955*pow(1.-sat(dot(-eye,n)),5.);
    float phase=v*.30+.22*u+.85*sin(u*.67-a*.61)-a*1.15;
    float wave=pow(.5+.5*cos(phase),1.18);
    vec3 cold=vec3(.035,1.09,1.43);
    vec3 warm=vec3(.70,.21,1.12);
    vec3 iris=mix(cold,warm,wave);
    vec3 tint=mix(vec3(.009,.049,.195),vec3(.084,.129,.76),smoothstep(-.4,.55,u+.13*v));
    float facet=u+.13*v;
    float rim=.27*bell((d+2.)/.84)+.59*bell((d+.48)/.65);
    float caustic=bell((v-.38*u-11.*sin(a*.83))/4.);
    vec3 trans=mix(tint,iris,.087+.13*caustic+rim*.61);
    trans+=(.01+.11*rim)*lighting(reflect(into,-n),a*.41);
    trans+=iris*(.23*bell((under+.71)*1.4)+.22*bell((under+.23)*7.8));
    trans+=vec3(.16,.39,.79)*bell((facet+.35)*2.)+.28*iris*bell((facet-.29)*1.);
    trans+=vec3(.67,.89,1.)*(.53*bell((facet+.6)*10.)+.13*bell((facet+.55)*1.5));
    float scan=bell((v+u*.61-14.*sin(a*.86))*.42);
    vec3 c=mix(trans,lighting(reflected,a),fresnel+.10*rim);
    c+=lighting(reflected,a)*(.04+.39*rim);
    c+=vec3(.6,.96,1.2)*(.92*bell((d+.072)*10.)+.21*bell((d+.99)*6.));
    c+=scan*(.08+rim*.93+bell(facet*1.6))*vec3(.82,.94,1.2);
    c+=vec3(.44,.91,1.4)*2.2*bell(length(p-vec2(-6.45,-11.19))*1.37);
    // Keep the body several stops below the caustics. The darker facet
    // makes the original glass edge readable on a phone as well as in UHD.
    return c*(.63+.19*rim);
}

vec3 level(vec3 val){
    // Preserve the toe and neutral pictorial whites. A smooth shoulder
    // keeps the hot caustics roll-off colorful instead of clipping grey.
    vec3 over=max(val-.65,vec3(0));
    return min(val,vec3(.65))+.35*(1.-exp(-over/.35));
}
vec3 spread(vec2 pos,float lod){
    vec2 stepUV=exp2(lod)*vec2(1.,1.7777778)/width;
    vec3 g=textureLod(plates,pos,lod).rgb*2.;
    g+=textureLod(plates,pos+stepUV*vec2(-.66,-.66),lod).rgb;
    g+=textureLod(plates,pos+stepUV*vec2(.66,-.66),lod).rgb;
    g+=textureLod(plates,pos+stepUV*vec2(-.66,.66),lod).rgb;
    g+=textureLod(plates,pos+stepUV*vec2(.66,.66),lod).rgb;
    return g/6.;
}
float noise(vec2 pos){
    return fract(52.982*.999991*fract(dot(pos,vec2(.06711056,.00583715))));
}
void main(){
    vec2 xy=(uv-.5)*vec2(1.77777778,1.);
    vec3 c=textureLod(plates,uv,0.).rgb;
    if(mode==1) {
        float lit=smoothstep(0.,2.45,t);
        float size=log2(width/1920.);
        float fuse=ease(12.21,14.38);
        float settle=ease(14.21,16.45);
        vec3 halfLight=spread(uv,max(1.,2.38+size));
        vec3 light=spread(uv,5.00+size);
        vec3 fog=spread(uv,6.39+size);
        float lensUnit=mix(unit,.01035,settle);
        vec2 center=vec2(0.,-.110*settle);
        vec2 p=(xy-center)/lensUnit+vec2(1.925704,.12859);
        float d=shape(p);
        float px=1.78/(width*lensUnit);
        vec3 bg=vec3(.00038,.00078,.0024);
        bg+=vec3(.0025,.008,.018)*bell(length((xy-vec2(.06,-.08))*vec2(1.45,1.8)))*
            (.62+.38*cos(11.*xy.x-8.*xy.y-.4*t));
        // Let the room fall to black behind the tiles, then reflect a
        // small amount of the arrow's light as the wall melts away.
        float glow=lit*mix(.135,1.,ease(5.,8.));
        c+=glow*(.084*halfLight+.115*light+.084*fog)+lit*bg*.33;
        c*=1.0-.32*lit*dot(xy,xy);
        c=mix(c,level(c),lit);
        // A diagonal front travels from the bright tip into the stem.
        // It fills the tiny gaps first and only then turns into glass.
        float wave=t-13.27-(p.x*.56+p.y*.78)*.032;
        float melt=smoothstep(-.58,.58,wave);
        melt=mix(melt,fuse,smoothstep(16.,26.,length(p)));
        vec3 clearGlass=bg+vec3(.012,.061,.18)*bell(max(0.,d)*.87)*.56;
        if(d<px+.1){
            vec3 bevel=lens(p,d,t-11.);
            float mask=1.-smoothstep(-.65*px,.65*px,d);
            clearGlass=mix(clearGlass,level(bevel),mask);
        }
        float radiance=bell(length((p-vec2(-6.47,-11.21))*vec2(.66,1.44))*.71);
        clearGlass+=vec3(.11,.5,.67)*radiance*.48;
        float crest=bell(wave*6.8)*(1.-smoothstep(-.35,.68,d));
        c=mix(c,clearGlass,melt)+vec3(.75,.92,1.)*.52*crest;
        // Place the type only after the eye has recognized the arrow.
        vec2 txt=(xy-vec2(0.,.143+.022*(1.-settle)))/vec2(.87,.2175)+.5;
        vec2 layer=texture(name,clamp(txt,0.,1.)).rg;
        float mainTitle=smoothstep(16.03,16.79,t-xy.x*.35)*layer.x;
        float sub=smoothstep(16.46,17.16,t)*layer.y;
        c=mix(c,vec3(.96,.975,1.),mainTitle);
        c=mix(c,vec3(.63,.79,1.),sub*.96);
    }
    c=pow(max(c,vec3(0)),vec3(1./2.18));
    c+=(noise(gl_FragCoord.xy)-.5)*.0036;
    frag=vec4(c,1.);
}
