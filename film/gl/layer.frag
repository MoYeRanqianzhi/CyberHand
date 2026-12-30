#version 430 core
// Composite in scene-linear HDR with premultiplied output. Each pane
// has a signed-distance contact shadow, a one-pixel bright edge and a
// variable light sweep independent of the rendered content or font.
uniform sampler2D plate;
uniform vec4 rect, paint, surface, view;
uniform vec3 fx;
uniform int kind;
in vec2 q;
in vec2 uv;
out vec4 frag;
float sat(float a){return clamp(a,0.,1.);}
float sqr(float x){return x*x;}
float bell(float x){return exp(-x*x);}
float pane(vec2 p,vec2 b,float r){
    vec2 u=abs(p)-b+r;
    return length(max(vec2(0),u))+min(0.,max(u.x,u.y))-r;
}
float segment(vec2 p,vec2 a,vec2 b){
    vec2 d=b-a;return length(p-a-d*sat(dot(p-a,d)/max(1e-8,dot(d,d))));
}
float shape(vec2 p){
    p=mat2(.8660254,.5,-.5,.8660254)*p;
    p.x=abs(p.x);
    vec2 a=vec2(0,-12),b=vec2(8.2,5.5),c=vec2(1.9,3.25),d=vec2(1.9,11.2);
    float sd=min(min(segment(p,a,b),segment(p,b,c)),min(segment(p,c,d),segment(p,d,vec2(0,d.y))));
    bool head=p.x*17.5<=(p.y+12.)*8.2&&(p.y-3.25)*6.3<=max(0.,p.x-1.9)*2.25;
    bool stem=p.x<=1.9&&p.y>=3.25&&p.y<=11.2;
    return (head||stem?-sd:sd)-1.35;
}
vec4 arrow(float px){
    // The centre of this sprite is always the physical hotspot. A fixed
    // contact stays luminous while the facet colours travel through it.
    float k=rect.z/96.;
    vec2 p=q/k-vec2(6.675,11.562);
    float d=shape(p), aa=max(.007,px/k*.62);
    float u=.8660254*p.x-.5*p.y;
    float v=.5*p.x+.8660254*p.y;
    float line=u+.13*v;
    float wave=.5+.5*sin(.24*v+.19*u-2.4*fx.x);
    vec3 hue=mix(vec3(.012,.84,1.),vec3(.66,.26,1.),wave);
    vec3 ink=mix(hue,paint.rgb,fx.y);
    float rim=bell((d+.52)*1.9);
    float facet=bell((line+.64)*1.39);
    float glint=bell((v+.61*u-14.*sin(1.65*fx.x))*.37);
    vec3 c=ink*(.47+.32*smoothstep(-.7,.8,line)+.28*rim);
    c=mix(c,vec3(.86,.98,1.),(.64*rim+.36*glint+.65*facet)*(1.-.73*fx.y));
    c+=ink*bell((d+2.)*.63)*.15;
    float edge=1.-smoothstep(-aa,aa,d);
    float outer=1.-smoothstep(1.13-aa,1.13+aa,d);
    float shadow=.45*bell(max(0.,shape(p-vec2(.8,1.75)))/2.6);
    float halo=.37*bell(max(0.,d)/3.)*(1.-fx.y);
    float radius=length(p+vec2(6.675,11.562));
    float ring=(1.-fx.z)*(.33*bell((radius-24.*fx.z)/3.2)+.90*bell((radius-24.*fx.z)/1.25));
    vec3 color=mix(vec3(.97,.99,1.),c,edge)*outer+ink*(halo+ring)*(1.-outer);
    float alpha=outer+(1.-outer)*sat(shadow+halo+.78*ring);
    return vec4(color,alpha)*paint.a;
}
void main(){
    float px=max(.0001,length(fwidth(q))*.7071);
    if(kind==2){frag=arrow(px);return;}
    float radius=surface.x, blur=surface.y, shine=surface.z, wipe=surface.w;
    float d=pane(q,.5*rect.zw,radius);
    float a=1.-smoothstep(-px*.59,px*.59,d);
    if(wipe<1.)a*=1.-smoothstep(wipe*rect.z-px,wipe*rect.z+px,uv.x*rect.z);
    vec4 tex=vec4(1.);
    if(kind==1)tex=texture(plate,view.xy+clamp(uv,0.,1.)*view.zw);
    vec3 rgb=pow(tex.rgb,vec3(2.18))*paint.rgb;
    a*=tex.a;
    if(shine>0.){
        float b=sin(fx.x*.66+uv.y*.45);
        rgb+=shine*vec3(.86,.93,1.)*(
            (.037+.13*bell((uv.x+.22*uv.y-.48-.9*b)*3.6))+
            (.28+.13*b)*bell((d+1.)/max(.93,px)));
    }
    float s=0.;
    if(blur>0.){
        float z=max(0.,pane(q-vec2(0.,blur*.40),.5*rect.zw,radius));
        s=(.25*bell(z/blur)+.18*bell(3.6*z/blur))*(1.-a);
    }
    frag=vec4(rgb*a+vec3(.004,.007,.016)*s,a+s)*paint.a;
}
