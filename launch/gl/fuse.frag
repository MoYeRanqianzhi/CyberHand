#version 430 core
// The two cameras share their physical scale. Keep the projectors fully
// discrete while the mark is recognizable. Only the moving front is
// allowed to bridge the air gaps and expose the Cycles glass underneath.
uniform sampler2D plates, crystal;
uniform float t, unit, width;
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

void main(){
    vec2 xy=(uv-.5)*vec2(1.77777778,1.);
    vec3 c=textureLod(plates,uv,0.).rgb;
    float size=log2(width/1920.);
    float open=smoothstep(0.,1.54,t);
    float hero=smoothstep(4.4,9.9,t);
    vec3 local=spread(uv,max(1.,2.16+size));
    vec3 halo=spread(uv,min(6.94,4.78+size));
    vec3 fog=spread(uv,min(7.,6.47+size));
    // Use the reflected light of contiguous screens to set the room
    // colour. The narrow, cool seams stay luminous at phone resolution.
    vec3 room=vec3(.014,.030,.083);
    room+=vec3(.031,.075,.13)*bell(length((xy-vec2(.07,-.15))*vec2(1.34,1.25)))*
        (.62+.38*cos(7.*xy.x-6.2*xy.y-.4*t));
    vec3 glow=.083*local+.103*halo+.125*fog;
    c+=open*mix(.092,1.,hero)*glow;
    c+=open*room*(.35+.16*hero);
    c*=1.-.20*open*dot(xy,xy);
    c=mix(c,level(c),open);
    if(t>=12.){
        vec3 glass=pow(textureLod(crystal,uv,0.).rgb,vec3(2.18));
        // At t=12..14.1 the Cycles model is exactly frontal. A short
        // flying caustic reveals the same silhouette from tip to heel.
        vec2 p=xy/unit+vec2(1.925704,.12859);
        float d=shape(p);
        float wave=t-13.12-dot(p,vec2(.53,.848))*.045;
        float dissolve=smoothstep(-.48,.48,wave);
        float day=ease(12.0,14.06);
        float front=1.-smoothstep(-.03,.34,d);
        float lightUp=mix(day,dissolve,front);
        float unite=smoothstep(-.79,-.13,wave)*(1.-smoothstep(-.25,.16,wave))*ease(12.,12.19);
        float crest=bell(wave*8.65);
        float inside=1.-smoothstep(-.115,.085,d);
        // In the instant before fusion, refraction first fills a single
        // panel pitch. The travelling highlight underlines the profile.
        vec3 liquid=mix(local,halo,.37);
        c=mix(c,level(liquid*1.18),unite*.81*inside);
        // let the pool of blue light on the desk grow out of the
        // formation instead of leaving a dark halo on its unlit side
        c+=vec3(.063,.197,.425)*smoothstep(-.12,1.22,d)
           *sin(1.57*day)*(.51+.72*bell((p.x+p.y+17.-39.*day)*.061));
        c=mix(c,glass,lightUp);
        c+=crest*(1.-smoothstep(.0,.74,d))*(.36+.25*bell(d*2.))*vec3(.67,.86,1.);
        c+=.092*bell(wave*3.4)*bell(d*1.64)*vec3(.31,.63,.93)*ease(12.,12.15);
    }
    frag=vec4(c,1.);
}
