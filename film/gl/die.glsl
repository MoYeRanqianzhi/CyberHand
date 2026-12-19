// A dark sapphire die, a plated carrier and a recessed bed of traces.
// The lettering is engraved in the actual surface. A narrow lip around
// each letter catches the strip lights as the viewing angle changes.
uniform sampler2D code, pcb, craft, purpose;

float field(vec3 p, out int material){
    float d=99.;
    material=0;
    for(int k=0;k<3;k++){
        vec4 part=k==0?vec4(1.,.046,-.046,.054):
                  k==1?vec4(1.084,.031,-.122,.081):vec4(1.232,.086,-.238,.095);
        float chamfer=k==1?.009:.016;
        vec2 q=vec2(sdBox(p.xy,vec2(part.x),part.w),abs(p.z-part.z)-part.y)+chamfer;
        float dist=min(0.,max(q.x,q.y))+length(max(q,vec2(0.)))-chamfer;
        if(dist<d){material=k;d=dist;}
    }
    return d;
}
vec3 gradient(vec3 p){
    int m;
    vec2 e=vec2(.00023,0);
    return normalize(vec3(field(p+e.xyy,m)-field(p-e.xyy,m),
                          field(p+e.yxy,m)-field(p-e.yxy,m),
                          field(p+e.yyx,m)-field(p-e.yyx,m)));
}

vec3 room(vec3 v,float t){
    // These wide banks are reflected by the wafer and its sidewalls.
    v.xy=rot(.068*t)*v.xy;
    float a=dot(v,normalize(vec3(.88,.36,.57)));
    float b=dot(v,normalize(vec3(-.27,.74,.46)));
    float d=dot(v,normalize(vec3(-.72,.57,-.22)));
    vec3 c=vec3(.11,.16,.21)+vec3(.2,.24,.26)*v.z;
    c+=vec3(.34,.85,1.)*(2.41*bell((b+.195)/.155)+4.31*bell((b+.34)/.021));
    c+=vec3(.97,.96,.88)*(3.1*bell((a-.7)/.24)+3.8*bell((a-.51)/.024));
    c+=vec3(1.,.68,.21)*(1.79*bell((d+.67)/.105)+5.51*bell((d+.58)/.038));
    return max(c,vec3(.03));
}

vec3 copper(vec3 q,vec3 v,vec3 n,float t,int id,float scale){
    // Grain has a direction on each cut surface. Diffuse and specular
    // light remain independent so the edges stay readable in silhouette.
    vec2 p=q.xy;
    float border=sdBox(p,vec2(1.),.054);
    float metal=n2(p*vec2(131.,1343.))-.5;
    float ripple=sin(p.y*3680.+7.*metal)*fade(.0023,.00062,scale);
    float ray=bell((p.x-.21*p.y-.68*sin(t*1.96))/.23);
    float w=fade(.91,.997,n.z);
    float edge=1.-w;
    float f=pow(1.-sat(-dot(v,n)),3.);
    vec3 refl=room(reflect(v,n),t);
    float sweep=cos((p.x-p.y*.52)*3.-2.3*t);
    float brushed=.86+.063*ripple+.16*metal;
    if(id==1){
        return gold*(.25+refl*.39)*brushed*(.75+.23*sweep);
    }
    if(id==2){
        float teeth=abs(fract(41.6*min(abs(p.x),abs(p.y)))-.5);
        float pads=fade(.29,.244,teeth)*fade(-1.107,-1.17,-max(abs(p.x),abs(p.y)));
        float rack=bell((q.z+.233)/.065);
        vec3 c=vec3(.026,.07,.106)+refl*.116;
        c+=mix(vec3(.19,.26,.3),gold,pads)*refl*(.13+edge*.42)*brushed;
        c+=pads*rack*vec3(.16,.58,.49)*(.19+ray);
        return c;
    }
    vec3 lacquer=vec3(.014,.053,.081)+.019*metal;
    lacquer+=vec3(.03,.09,.118)*(.4+.59*ray+.15*sweep);
    lacquer+=refl*(.043+.21*f+.50*edge)*brushed;
    float inlay=bell((border+.044)/.0013)+.67*bell((border+.056)/.0023);
    lacquer+=gold*inlay*(.18+.55*ray+.16*refl);
    float frame=fade(-.115,-.086,border);
    vec2 chip=fract((p+1.)*26.)-.5;
    lacquer+=vec3(.11,.33,.325)*frame*(.32+.62*ray)*fade(.355,.324,max(abs(chip.x),abs(chip.y)));
    if(w<.045) return lacquer;

    vec2 st=p*.5+.5;
    float lod=log2(scale*2048.)-.28;
    vec4 mask=textureLod(code,st,lod);
    // A normal sampled from the distance field makes two opposing facets
    // on the inlaid letters. Small highlights skate around every counter.
    vec2 e=vec2(max(.0003,scale*.44),0.);
    vec2 delta=vec2(textureLod(code,st+e.xy,lod).a-textureLod(code,st-e.xy,lod).a,
                    textureLod(code,st+e.yx,lod).a-textureLod(code,st-e.yx,lod).a);
    float lip=bell((mask.a-.52)/.181)*fade(.0038,.0007,scale);
    vec3 normal=normalize(vec3(delta*2.23*lip,1.));
    vec3 shine=room(reflect(v,normal),t);
    float bar=p.x+.21*p.y;
    float scan=bell((bar+.86-mod(t+.25,2.65)*.85)/.11);
    float on=fade(-1.51,-.98,bar+1.33*t);
    vec3 silver=vec3(.53,.75,.84);
    vec3 op=mix(gold,vec3(1.,.902,.69),.32+.34*ray);
    vec3 arg=mix(silver,vec3(.51,.97,.95),.33+.31*sweep);
    vec3 c=op*mask.r+arg*mask.g+vec3(.47,.94,.87)*mask.b;
    float pattern=max(mask.r,max(mask.g,mask.b));
    float fall=bell((mask.a-.32)/.16);
    lacquer*=1.-.54*fall;
    float sheen=.63+.14*sweep+.042*ripple+.29*ray+.73*scan;
    vec3 type=c*(.85+.34*shine*lip+.24*shine)*sheen;
    type+=lip*(.11+.56*scan)*shine*mix(vec3(.43,.79,.96),gold,mask.r);
    type+=c*(.34+.54*ray)*fade(2.28,4.18,t);
    lacquer*=1.-pattern*w*on;
    lacquer+=type*w*on;
    lacquer+=vec3(.11,.64,.74)*scan*.063;
    return lacquer;
}

vec3 base(vec2 p,vec3 dir,float t,float size){
    float dist=sdBox(p,vec2(1.24),.086);
    vec2 st=p*.1+.5;
    float lod=log2(max(.1,.1*4096.*size))-.48;
    vec3 trace=textureLod(pcb,st,lod).rgb;
    float sector=atan(p.y,p.x);
    float x=max(abs(p.x),abs(p.y));
    float tilt=cos(sector*3.+t);
    float bead=bell((x-1.18-mod(t+.31,1.62)*2.37+.22*tilt)/.173);
    float extra=bell((x-1.38-mod(t+.27,1.62)*2.37+.22*tilt)/.033);
    float flash=bell((t-5.48)/.43);
    float mask=fade(.0,.275,dist);
    float shade=.08+.92*mask;
    float pulses=bell((cos(3.1*x+.8*sector-4.32*t)-.9)/.4);
    vec3 n=normalize(vec3(.044*trace.rr,1.));
    vec3 env=room(reflect(dir,n),t);
    vec3 jade=vec3(.10,.64,.63);
    vec3 c=vec3(.012,.036,.052)+.025*env;
    c+=trace.r*mix(jade,gold,.18+.31*tilt+.48*trace.g)*(.25+.07*env);
    c+=trace.g*gold*(.39+.4*env)*(.41+.83*pulses);
    c+=trace.b*jade*(.36+.72*pulses);
    c+=(trace.r*jade+.78*trace.g*gold+.49*trace.b)*(.31+flash)*(1.13*bead+.78*extra);
    c+=vec3(.08,.31,.43)*bell((dist-.114)/.32)*(.41+bead);
    // Woven gold paths light up from under the package as current runs
    // toward the four sides of the exposed copper field.
    c+=gold*bell((dist-.04)/.026)*(.64+flash);
    return c*shade*fade(5.,2.,x);
}

float inscription(sampler2D words,vec2 p,vec2 center,float width,float visible){
    vec2 pixels=textureSize(words,0);
    vec2 st=(p-center)/width*vec2(1.,pixels.x/pixels.y)+.5;
    if(max(abs(st.x-.5),abs(st.y-.5))>=.5)return 0.;
    return textureLod(words,st,log2(pixels.x/(width*res.y))-.6+4.*(1.-visible)).r*visible;
}

void main(){
    vec2 p=(uv-.5)*ar;
    float t=time-35.6;
    float scan=fade(-.55,2.78,t);
    float pull=fade(1.83,3.51,t);
    float rise=fade(4.93,5.85,t);
    float thrust=pow(fade(5.29,6.05,t),2.);
    vec3 pivot=mix(vec3(-.665,-.59,0.),vec3(-.072,.352,0.),scan)*(1.-pull);
    float span=mix(.284,.523,scan)*mix(1.,7.26,pull)*(1.-.08*rise);
    span*=1.-thrust*.961;
    float yaw=mix(-.51,.21,scan)+.24*pull-.31*rise;
    float pitch=.899-.31*scan+.18*pull-.72*rise;
    float roll=-.284+.427*scan-.55*pull-.41*rise-.62*thrust-.245*fade(3.16,5.51,t);
    vec2 screen=vec2(.352*pull*(1.-rise),-.004*pull*(1.-rise));
    mat3 orient=transpose(rz(roll)*ry(yaw)*rx(pitch));
    float focal=1.93;
    vec3 ro=pivot+orient*vec3(0,0,span*focal);
    vec3 rd=normalize(orient*vec3(p-screen,-focal));
    float ground=(-.339-ro.z)/rd.z;
    float stepSize=-ro.z/rd.z;
    vec3 col=vec3(0.);
    float depth=ground;
    int tile=0;
    for(int i=0;i<46;i++){
        vec3 q=ro+rd*stepSize;
        float h=field(q,tile);
        if(h<.000031){depth=stepSize;break;}
        stepSize+=h;
        if(stepSize>ground)break;
    }
    float forward=dot(rd,orient*vec3(0,0,-1));
    float sharp=(forward*depth-focal*span)/span;
    float size=span/(res.y*max(.17,-rd.z));
    vec3 hit=ro+rd*depth;
    if(depth<ground){
        col=copper(hit,rd,gradient(hit),t,tile,size);
    }else{
        col=base(hit.xy,rd,t,size);
    }
    float blur=abs(sharp)*mix(23.,3.5,pull);
    col*=.92-.49*smoothstep(.0,1.21,length(p-screen));
    float first=pulse(.39,.95,2.01,2.56,t);
    float last=pulse(2.93,3.38,4.87,5.21,t);
    vec2 left=vec2(-.461-.014*(1.-last),.003);
    vec2 low=vec2(-.572+.015*(1.-first),.28+.017*(1.-first));
    float veil=first*bell(length((p-low)*vec2(1.23,3.41)))*1.19;
    veil+=last*bell(length((p-left)*vec2(1.39,3.7)))*1.07;
    col=mix(col,vec3(.008,.025,.042),.94*sat(veil));
    float a=inscription(craft,p,low,.397,first)+inscription(purpose,p,left,.618,last);
    col=mix(col,vec3(1.,.962,.85),a);
    blur*=1.-fade(.01,.14,a);
    col+=dust(p,t,.29*pull);
    float burst=fade(5.72,6.,t);
    col=mix(col,vec3(.99,.821,.57),burst);
    outColor=vec4(col,blur);
}
