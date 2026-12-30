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

// The unoccupied space is a frosted backplate. Two curved caustic
// families move in opposite directions and a low, circular pressure
// front races across the glass on the last downbeat. None uses the
// distance field of the mark. Its silhouette must not appear in advance.
vec3 reflections(vec2 q,float gaps,vec3 bounce){
    float f=t-10.84;
    float bend=.092*sin(3.58*q.x+1.51*q.y-.53*f)
              +.131*sin(2.19*q.y-1.7*q.x+.426*f);
    float r=.77*q.x+.86*q.y+bend-.576-.044*f;
    float s=-.692*q.x+.53*q.y-.916*bend-.615+.052*f;
    vec3 lilac=vec3(.32,.22,1.51);
    vec3 cyan=vec3(.026,.717,1.46);
    vec3 pearl=vec3(1.39,.83,.74);
    float frost=(.145+.855*smoothstep(.14,.72,gaps))*
                (.29+.83*smoothstep(.174,.83,length(q*vec2(1.24,.837))));
    vec3 veil=.017*lilac+.025*cyan;
    veil+=.072*mix(cyan,lilac,smoothstep(-.7,.6,q.x))*
          (.75+.25*cos(5.29*q.y+bend-.47*f));
    // A strong grazing reflection at the edges, softer behind the
    // small interstices. Offset RGB lobes like the real bracket.
    veil+=.165*cyan*bell(6.73*r)+.11*lilac*bell(11.1*(r-.096));
    veil+=.135*lilac*bell(s*5.92)+.081*pearl*bell(7.68*(s-.064));
    veil+=.071*pearl*bell((r+.021)*33.)+.057*cyan*bell((s+.035)*29.);
    veil+=.084*pearl*bell((.66*q.y-q.x-.69+.063*f+bend)*4.7);
    float flight=t-11.25;
    float front=length(q-vec2(-.093,-.076))-.068*bend-.26-.98*flight;
    veil+=ease(11.207,11.283)*(1.-ease(11.87,12.32))*
          (.073*pearl*bell(front*14.)+.087*cyan*bell((front+.061)*6.3));
    // A narrower second reflection breaks up the otherwise flat corners.
    float contour=.055*sin(5.041*q.y-6.21*q.x+.51*f);
    veil+=.095*cyan*bell((r+.198+contour)*13.)+.116*pearl*bell((s-.137+contour)*19.);
    veil+=.127*lilac*bell((r+.216+contour)*23.);
    veil+=.057*sqrt(bounce)*bell(1.4*length(q));
    return frost*veil;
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
    // Carry a little of each projection into the space around it. Two
    // image scales collect a soft colour return even when only a few
    // panels remain close to the camera. The graded field must never
    // wash out type on the central monitor or pre-draw a silhouette.
    float visible=textureLod(plates,uv,0.).a;
    if(visible>0.){
        vec2 wake=xy+vec2(.025,.05)*(1.-hero);
        float air=textureLod(plates,uv,min(7.,4.87+size)).a;
        float space=open*visible*(.44+.56*air);
        float brighten=smoothstep(5.,10.45,t);
        float sky=bell(dot(wake,vec2(.53,-.64))+.2-.08*sin(.83*t));
        float fold=.12*sin(1.85*wake.x-2.75*wake.y-.26*t);
        float aperture=.104+.145*brighten;
        vec3 mirror=spread(.50+xy*vec2(.29,.57),min(7.,6.57+size));
        vec3 bounce=spread(.50+xy*vec2(.17,.405),min(7.,6.76+size));
        vec3 tint=mix(vec3(.018,.126,.31),vec3(.147,.074,.31),
                      smoothstep(-.51,.55,xy.x+.31*xy.y+fold));
        vec3 atmosphere=aperture*tint*(.31+1.26*sky)+
                        vec3(.20,.26,.39)*(.18+.38*sky)*aperture;
        atmosphere+=.137*brighten*sqrt(bounce)*bell(1.6*length(xy));
        atmosphere+=.104*brighten*mirror;
        atmosphere+=vec3(.005,.051,.098)*bell((xy.y-.84*xy.x+fold+.07)*4.2);
        c+=space*.31*atmosphere*vec3(.71,.85,1.23);
        float exposure=ease(2.4,10.31);
        c+=open*visible*(.058+.418*exposure)*reflections(xy,air,bounce);
        c+=visible*hero*.127*vec3(.24,.41,.58)*bell((xy.y-xy.x*.58-.29+fold)*8.)*bell(2.*xy.x);
    }
    vec3 glow=.083*local+.103*halo+.125*fog;
    c+=open*mix(.092,1.,hero)*glow;
    c+=open*room*(.35+.129*hero)*vec3(.76,.84,1.24);
    c*=1.-.13*open*dot(xy,xy);
    // A momentary luma surge carries the downbeat only through emitting
    // pixels. Leave the gaps visible on a 1080p distribution print.
    float grey=dot(c,vec3(.223,.69,.087));
    c=max(vec3(0.),mix(vec3(grey),c,1.+.174*hero));
    c+=.22*local*bell((t-11.32)*9.51)*(1.-visible);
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
