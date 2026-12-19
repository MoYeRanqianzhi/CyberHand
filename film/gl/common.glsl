// Lens coordinates increase to the right and down from the upper left.
// Distances in image space use the frame height, independent of delivery size.
in vec2 uv;
out vec4 outColor;
uniform vec2 res;
uniform float time;
uniform sampler2D noiseMap;
const float aspect = 16./9.;
const vec2 ar = vec2(aspect,1.);
const float pi = 3.141592654;
float sat(float t){return clamp(t,0.,1.);}
float fade(float a,float b,float t){float u=sat((t-a)/(b-a));return u*u*(3.-2.*u);}
float pulse(float a,float b,float c,float d,float t){return fade(a,b,t)*fade(d,c,t);}
float sq(float a){return a*a;}
float bell(float x){return exp2(-x*x);}
float n2(vec2 st){return textureLod(noiseMap,st/512.,0.).r;}
float fb(vec2 st){
    float k=.52, v=0.;
    for(int i=0;i<5;i++){
        v+=k*n2(st);
        st=mat2(1.71,-1.15,1.15,1.71)*st+vec2(71.,13.);
        k*=.49;
    }
    return v;
}
float hash(vec2 p){
    vec3 q=fract(p.xyx*vec3(.1031,.11369,.13787));
    q+=dot(q,q.yzx+19.19);
    return fract((q.x+q.y)*q.z);
}
vec2 hash2(vec2 p){return vec2(hash(p),hash(p+vec2(7.13,1.43)));}
mat2 rot(float a){float c=cos(a),s=sin(a);return mat2(c,s,-s,c);}
mat3 rx(float a){float c=cos(a),s=sin(a);return mat3(1,0,0,0,c,s,0,-s,c);}
mat3 ry(float a){float c=cos(a),s=sin(a);return mat3(c,0,-s,0,1,0,s,0,c);}
mat3 rz(float a){float c=cos(a),s=sin(a);return mat3(c,s,0,-s,c,0,0,0,1);}
float sdBox(vec2 p,vec2 h,float r){
    vec2 q=abs(p)-h+r;
    return length(max(q,0.))+min(0.,max(q.x,q.y))-r;
}
float sdSegment(vec2 p,vec2 a,vec2 b){
    vec2 ab=b-a;
    return length(p-a-ab*sat(dot(p-a,ab)/dot(ab,ab)));
}
vec3 paint(vec3 c,vec4 top){return mix(c,top.rgb,top.a);}
vec3 premult(vec3 c,vec4 top){return c*(1.-top.a)+top.rgb;}
vec3 ink=vec3(.039,.135,.155);
vec3 paper=vec3(.989,.962,.88);
vec3 gold=vec3(1.,.761,.413);

// A lens cone clipped against a tilted plane. The returned coordinates
// are in a plane centered at center, with one full image-height per unit.
vec3 plane(vec2 p,vec2 center,float focal,mat3 basis){
    vec3 eye=vec3(0,0,focal);
    vec3 ray=vec3(p,-focal);
    vec3 pos=vec3(center,0.);
    float t=dot(pos-eye,basis[2])/dot(ray,basis[2]);
    return vec3((transpose(basis)*(eye+ray*t-pos)).xy,t);
}

// Sparse gold dust at multiple depths. Glints depend on rotation so the
// flecks drift with the air instead of twinkling randomly in screen space.
vec3 dust(vec2 p,float t,float amount){
    vec3 c=vec3(0);
    for(int i=0;i<4;i++){
        float l=float(i);
        vec2 v=rot(.21*l)*(p+vec2(.026*t,-.008*t)*(1.+l*.37))*(6.+l*5.8);
        vec2 g=floor(v), r=hash2(g+l*11.);
        vec2 q=fract(v)-.5-(r-.5)*.9;
        q+=.026*vec2(sin(l+.5*t+20.*r.y),cos(.28*t+r.x*40.));
        float radius=.003+.019*pow(r.y,4.)+.027*float(i==0);
        float shine=.5+.5*sin(t*(1.+r.y)+42.*r.x);
        float a=(.08+.9*pow(shine,5.))*fade(.16,.5,r.x);
        float d=length(q);
        float disk=i==0 ? .45*fade(radius*1.4,radius*.7,d) : bell(d/radius);
        float edge=max(abs(fract(v).x-.5),abs(fract(v).y-.5));
        c+=(disk+.08*bell(d/(radius*4.)))*a*mix(gold,vec3(.92,1.,1.),r.y*.52)*fade(.5,.44,edge);
    }
    return c*amount;
}
