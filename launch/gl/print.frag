#version 430
// A physical printed plane under a thin cover or a free strip of glass.
// Window contents are never baked into the lens. Only editorial surfaces
// can opt into the bevel. Product readbacks take the unlit texture route.
uniform sampler2D ink;
uniform sampler2D background;
uniform vec4 box;       // world centre, dimensions
uniform vec4 finish;    // corner, altitude shadow, polish, reveal
uniform vec4 tint;
uniform vec4 crop;
uniform vec4 optical;   // thickness, body dye, frost, rim stroke
uniform vec4 paper;     // time, physical width, bevel boost, page travel mask
uniform int mode;       // 0 flat, 1 premul texture, 2 lens, 3/4/5 Harness
in vec2 pos;
in vec2 uv;
in float depth;
out vec4 outColor;
float bell(float x){return exp(-x*x);}
float sat(float a){return clamp(a,0.,1.);}
float rounded(vec2 p,vec2 b,float r) {
    vec2 v=abs(p)-b+r;
    return length(max(v,vec2(0)))+min(max(v.x,v.y),0.)-r;
}
float smoothCover(float d,float aa){
    return 1.-smoothstep(-aa,aa,d);
}
vec3 filterPaper(vec2 xy, float size){
    // Sample the same desk behind each piece of glass. Keep transmission
    // sharp at the lip, then diffuse at the centre of a ground-glass sheet.
    float lev=max(0.,log2(max(1.,size)));
    vec2 k=size*vec2(1.,1.77777778)/paper.y;
    vec3 a=textureLod(background,xy,lev).rgb*2.;
    a+=textureLod(background,xy+k*vec2(.82,.36),lev).rgb;
    a+=textureLod(background,xy+k*vec2(-.82,-.36),lev).rgb;
    a+=textureLod(background,xy+k*vec2(.36,-.82),lev).rgb;
    a+=textureLod(background,xy+k*vec2(-.36,.82),lev).rgb;
    return a/6.;
}
vec3 crystal(float d, float px, float aa){
    float t=paper.x;
    vec2 size=vec2(paper.y,paper.y*9./16.);
    vec2 st=gl_FragCoord.xy/size;
    float thick=max(px,optical.x);
    float h=sat(1.+d/thick);
    // A convex quarter circle at the edge. Its screen gradient determines
    // both the direction of the transmitted ray and the reflection lobe.
    vec2 n=vec2(dFdx(d),dFdy(d))/max(.0001,px);
    vec3 norm=normalize(vec3(n*h,sqrt(max(.0001,1.-h*h))));
    float fresnel=.04+.96*pow(1.-norm.z,4.5);
    vec3 ray=refract(vec3(0,0,-1),norm,.672);
    vec2 shift=(ray.xy+.03*(vec2(.5)-uv))*thick*1.83/(size*px);
    float blur=max(1.,optical.z*pow(1.-h,.55)/px);
    vec3 through=filterPaper(st+shift,blur);
    if(h>.1){
        through.r=filterPaper(st+shift*.931,blur).r;
        through.b=filterPaper(st+shift*1.073,blur).b;
    }
    vec2 reflection=reflect(vec3(0,0,-1),norm).xy;
    vec2 r=reflection+st*.61;
    float h1=dot(r,vec2(-.42,.91))+.18*sin(.97*t);
    float h2=dot(r,vec2(.78,.29))-.25*cos(t*.79);
    vec3 cold=vec3(.30,.59,1.26);
    vec3 w=vec3(1.28,1.24,1.27);
    vec3 light=vec3(.08,.18,.39)+cold*bell((h2-.24)*3.9);
    light+=w*(1.9*bell((h1+.30)*8.6)+3.2*bell((h2-.8)*12.));
    light+=vec3(1.28,.72,.66)*bell((h2+.39)*8.7);
    light+=cold*.66*bell(h1*13.);
    float dir=dot(n,vec2(-.46,-.82));
    float rim=max(.71*px,.97*aa);
    vec3 body=mix(through,tint.rgb,optical.y*(1.-.45*h));
    body=mix(body,light,fresnel*.66+.16*h);
    body*=1.-.20*bell((h-.62)*4.)*(1.-dir*.6);
    body+=w*bell((d+.85*rim)/rim)*(.48+.23*dir);
    body+=vec3(.52,.80,1.05)*bell((d+thick*.84)/max(aa,thick*.13))*.19;
    return body;
}
void main(){
    vec2 halfSize=.5*box.zw;
    float px=max(.0001,length(vec2(length(dFdx(pos)),length(dFdy(pos))))*.70710678);
    float blurPx=max(depth,0.)*paper.y/1920.;
    float aa=px*sqrt(.37+.66*blurPx*blurPx);
    float d=rounded(pos,halfSize,finish.x);
    float a=smoothCover(d,aa);
    float stroke=optical.w;
    if(stroke>0.)a*=1.-smoothCover(d+stroke,aa);
    if(finish.w<1.)a*=smoothCover((uv.x-finish.w)*box.z,aa);
    vec3 c=tint.rgb;
    if(mode==1){
        vec2 p=crop.xy+clamp(uv,vec2(0),vec2(1))*crop.zw;
        // Camera defocus is applied to premultiplied pixels. Filtering
        // straight alpha would print a dark hairline on white stationery.
        // A slight in-focus bias keeps hairlines from falling halfway
        // between two mip levels at nonintegral zoom. Fade that correction
        // out well before the lens falls out of focus.
        float bias=.5*log2(1.+.95*blurPx*blurPx)-.35*bell(blurPx*1.8);
        vec4 tex=texture(ink,p,bias);
        c*=pow(sat(tex.a)>.00001?clamp(tex.rgb/tex.a,vec3(0),vec3(1)):vec3(0),vec3(2.18));
        a*=tex.a;
    }
    if(mode==2)c=crystal(d,px,aa);
    if(mode>=3){
        // Windows composites this particular surface in display space.
        // Match the product test, then convert its flattened result to
        // linear light for any editorial fade, lens or shutter operation.
        vec2 p=clamp(uv,vec2(0),vec2(1));
        vec2 st=gl_FragCoord.xy/vec2(paper.y,paper.y*9./16.);
        ivec2 extent=textureSize(ink,0);
        vec4 nativeUI=mode==4?texelFetch(ink,min(ivec2(p*extent),extent-1),0):texture(ink,p);
        if(mode==5 && nativeUI.a<.00001)discard;
        vec3 desktop=mode==4?texelFetch(background,ivec2(gl_FragCoord.xy),0).rgb:
                             textureLod(background,st,0.).rgb;
        if(mode==5)desktop=pow(max(vec3(0),desktop),vec3(1./2.18));
        vec3 display=clamp(nativeUI.rgb+desktop*(1.-nativeUI.a),vec3(0),vec3(1));
        c=pow(round(255.*display)/255.,vec3(2.18));
    }
    if(finish.z>0.){
        float s=sin(.39*paper.x+1.9*uv.x-1.32*uv.y);
        float slope=uv.x+uv.y*.25+.072*s;
        float mover=.15+.69*(.5+.5*sin(.73*paper.x));
        c+=vec3(.91,.94,1.)*finish.z*(.084*bell((slope-mover)*4.)+
           .28*bell((d+px)/max(1.14,aa))+.014*(1.-uv.y));
    }
    float shade=0.;
    if(finish.y>0.){
        float z=finish.y;
        float soft=rounded(pos-vec2(.108,.43)*z,halfSize,finish.x);
        float contact=rounded(pos-vec2(.019,.057)*z,halfSize,finish.x);
        // Separate contact occlusion from the wide penumbra. A lifted
        // object can throw a long shadow without a heavy all-round outline.
        shade=(.24*bell(max(0.,soft)/z)+.126*bell(max(0.,contact)/(.21*z))
              +.105*bell(max(0.,contact)/(.065*z+aa)))*(1.-a);
    }
    outColor=vec4(c*a+vec3(.019,.043,.104)*shade,a+shade)*tint.a;
    if(paper.w>.5){
        // Let passing pages go underneath the fixed viewport label.
        // Use display coordinates, independent of the rotating lens.
        float y=gl_FragCoord.y*1920./paper.y;
        outColor*=smoothstep(157.,215.,y)*(1.-smoothstep(1005.,1080.,y));
    }
}
