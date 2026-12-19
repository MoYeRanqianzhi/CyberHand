// The head, notch and stem share the dimensions of the Harness light
// pointer. The third dimension turns that outline into a polished casting.
uniform sampler2D brand;
float outline(vec2 p){
    p.x=abs(p.x);
    vec2 a=vec2(0,-12), b=vec2(8.2,5.5), c=vec2(1.9,3.25), d=vec2(1.9,11.2);
    float side=min(sdSegment(p,a,b),sdSegment(p,b,c));
    float tail=min(sdSegment(p,c,d),sdSegment(p,d,vec2(0.,d.y)));
    bool head=p.x*17.5<=(p.y+12.)*8.2 && (p.y-3.25)*6.3<=max(p.x-1.9,0.)*2.25;
    bool stem=p.x<=1.9 && p.y>=3.25 && p.y<=11.2;
    return (head||stem?-1.:1.)*min(side,tail)-1.35;
}
float crystal(vec3 p){
    // A shallow crown gives broad, continuous highlights above the stem.
    float z=abs(p.z)+.0028*dot(p.xy,p.xy);
    vec2 v=vec2(outline(p.xy),z-2.32)+1.06;
    return min(max(v.x,v.y),0.)+length(max(v,0.))-1.06;
}
vec3 normalAt(vec3 p){
    vec2 k=vec2(.004,0);
    return normalize(vec3(
        crystal(p+k.xyy)-crystal(p-k.xyy),
        crystal(p+k.yxy)-crystal(p-k.yxy),
        crystal(p+k.yyx)-crystal(p-k.yyx)));
}

// Photographic strip lights are defined on an environment sphere. The
// highlights travel naturally when the glass turns under the fixed rig.
vec3 studio(vec3 v,float t){
    v.xz=rot(.26*t-.63)*v.xz;
    float q=dot(v,normalize(vec3(.26,.85,.39)));
    float m=dot(v,normalize(vec3(.88,-.09,-.46)));
    float w=dot(v,normalize(vec3(-.17,.56,-.87)));
    vec3 room=mix(vec3(.012,.04,.1),vec3(.33,.66,.82),sat(.26-.48*v.y));
    room+=vec3(1.,.92,.84)*(1.45*bell((q+.4)/.105)+3.*bell((q+.53)/.014));
    room+=vec3(.35,.82,1.)*(bell((m-.4)/.14)+2.55*bell((m-.32)/.027));
    room+=vec3(1.,.68,.33)*(1.4*bell((w-.12)/.057)+3.*bell((w-.26)/.014));
    room+=vec3(.7,.39,1.)*.86*bell((q-.69)/.21);
    room+=vec3(1.,.98,.93)*3.2*pow(sat(dot(v,normalize(vec3(-.8,-.32,.91)))),18.);
    return room;
}
vec3 through(vec3 hit,vec3 dir,vec3 normal,mat3 R,float t){
    vec3 eye=reflect(dir,normal);
    vec3 outside=studio(R*eye,t);
    float mu=sat(-dot(normal,dir));
    float f=.05+.95*pow(1.-mu,4.);
    vec3 v=refract(dir,normal,1./1.46);
    float len=.045;
    for(int j=0;j<19;j++){
        float stepSize=-crystal(hit+v*len);
        if(stepSize<.002)break;
        len+=stepSize;
    }
    vec3 back=hit+v*len;
    vec3 n=normalAt(back);
    vec3 backReflection=reflect(v,-n);
    vec3 refracted=refract(v,-n,1.46);
    float internal=1.-smoothstep(.67,.81,dot(v,n));
    if(dot(refracted,refracted)<.1) refracted=backReflection;
    vec3 bounce=studio(R*backReflection,t);
    vec3 trans=studio(R*refracted,t);
    float seam=abs(outline(hit.xy));
    float farSeam=abs(outline(back.xy));
    float facet=hit.x+.13*hit.y;
    float glint=hit.y+.61*hit.x-14.*sin(1.65*t);
    float flow=.5+.5*sin(.24*hit.y+.19*hit.x-2.4*t);
    vec3 color=mix(vec3(.038,.94,1.),vec3(.82,.51,1.),flow);
    vec3 core=mix(vec3(.06,.19,.53),vec3(.13,.33,.86),fade(-1.2,1.,facet));
    float edge=.19+.55*bell((seam-1.9)/1.38);
    float heel=.12+.24*bell(farSeam/2.8);
    vec3 body=mix(core,color,edge);
    body*=.88+.24*bell(glint/3.3);
    vec3 inside=body*.74+(.15+heel)*mix(trans,bounce,internal)*(.3+body*.89);
    // Internal reflection through the return and a fine dispersion band.
    vec3 second=reflect(backReflection,normal);
    inside+=mix(color,vec3(.98),.6)*studio(R*second,t)*(.12+.23*internal);
    inside+=.15*color*bell((farSeam-.69)/.27);
    float etch=.23*bell((facet+.54)/.66)+.22*bell((seam-1.87)/.26);
    float line=bell((seam-.64)/.58);
    vec3 c=mix(inside,outside,f);
    c+=vec3(.91,.99,1.)*(etch+.35*line+.2*bell(glint/2.6));
    c+=outside*(.08+.21*line+.11*bell((seam-1.5)/1.5));
    c+=vec3(.52,.91,1.)*.29*bell((seam-.1)/.12);
    c+=vec3(.51,.23,.99)*.42*bell((farSeam-.3)/.3);
    c+=vec3(.99,.89,.74)*.48*bell((facet-.23)/.12)*bell(glint/6.);
    float reveal=fade(-.22,.91,t+.018*hit.x-.031*hit.y);
    float key=bell((hit.x-.39*hit.y-21.*t+6.)/1.2);
    return (.383*c+.15*color*bell((seam-.79)/.42))*(.11+.89*reveal)
        +key*(line+.15)*vec3(.61,.88,1.);
}

// A dark lake from above. Flowing bands share one phase field, so the
// hairline gilding follows the broad silk ripples even at grazing angles.
vec3 pool(vec2 p,vec2 tip,float t,float expansion){
    vec2 s=p;
    s=rot(-.42+.11*t)*s;
    s+=vec2(.056*t,-.054*t);
    vec2 bend=s*vec2(1.22,2.3);
    float f=fb(bend+vec2(.53+.054*t,9.88));
    float a=s.y+.37*sin(s.x*2.2+.5*t-.25)+.16*sin(5.2*s.x-1.2*s.y+.21*t)+.13*(f-.53);
    float ribbon=a+.081*sin(a*9.+s.x*4.7+.3*t);
    vec3 c=vec3(.01,.041,.072);
    c+=vec3(.004,.22,.21)*bell((ribbon+.42)/.49)*(.18+1.4*f);
    c+=vec3(.03,.17,.22)*bell((ribbon-.21)/.32);
    c+=vec3(.04,.1,.17)*bell((ribbon+.75)/.17);
    float silk=sin(43.*ribbon+6.*f+3.8*sin(s.x*3.+t));
    c*=.68+.28*f+.065*silk;
    float z=.56*fb(5.*s+vec2(t*.12,.4))+.44*f;
    float thread=pow(sat(.5+.5*cos(412.*ribbon+27.*f)),15.);
    float ridge=ribbon+.38+.035*sin(14.*s.x);
    c+=vec3(.22,.53,.55)*(.09+.34*thread)*bell((ridge-.055)/.085)*z;
    c+=gold*(.51*bell(ridge/.003)+.28*bell((ridge-.013)/.0029)+
        .16*bell((ridge+.049)/.0018))*(z+.25);
    c+=vec3(.06,.12,.16)*bell(length(p-vec2(.09,-.21))/.45);
    c*=1.-.39*bell(length(p-vec2(.05,.17))/.45);
    c+=vec3(.04,.11,.19)*bell(length(p-tip)/.28);
    float d=length((p-tip)*vec2(.86,1.));
    float delta=d-expansion;
    float front=bell(delta/.027);
    float wake=cos(165.*delta+1.4*f)*bell((delta+.04)/.078);
    c+=mix(vec3(.14,.42,.44),gold,front)*(.73*bell(delta/.004)+.3*front+.17*wake)*fade(3.5,3.88,t);
    c+=vec3(.18,.61,.63)*bell((delta+.11)/.007)*.32*fade(3.57,4.05,t);
    return c;
}

void main(){
    vec2 p=(uv-.5)*ar;
    float t=time;
    float settle=fade(.01,3.04,t);
    float rush=pow(fade(4.12,4.82,t),3.);
    float pull=pow(1.-settle,1.26);
    float angle=-.52-.86*pull+.04*sin(1.36*t);
    mat3 R=rz(angle)*ry(-.70*pull-.46*cos(t*.85)+.03)*rx(.31+.25*sin(t*1.43));
    float frameSize=mix(13.,62.,settle)+5.3*fade(2.5,4.6,t);
    frameSize*=1.-.876*rush;
    float focal=1.65;
    vec3 center=R*vec3(-3.1*pull,-4.9*pull,0);
    center.y+=(.126-.016*sin(t*1.79))*(1.-pull)*frameSize;
    vec3 contact=R*vec3(0.,-16.,.17);
    center=mix(center,contact,rush);
    vec3 cam=center+vec3(0,0,frameSize*focal);
    vec3 dir=normalize(vec3(p,-focal));
    vec3 ro=transpose(R)*cam;
    vec3 rd=transpose(R)*dir;
    vec2 bead=(contact.xy-center.xy)*focal/(cam.z-contact.z);
    float expand=max(0.,t-3.52);
    vec3 c=pool(p*(1.-.42*rush),bead,t,expand*(.22+.19*expand));
    float blur=1.1+8.*pull+9.*rush;
    float limit=14.4;
    float b=dot(ro,rd);
    float discr=b*b-dot(ro,ro)+limit*limit;
    if(discr>0.){
        float d=max(.01,-b-sqrt(discr));
        float far=-b+sqrt(discr);
        float e=999.;
        for(int i=0;i<62;i++){
            e=crystal(ro+rd*d);
            if(e<.001 || d>far)break;
            d+=e*.92;
        }
        if(e<.001){
            vec3 hit=ro+rd*d;
            vec3 n=normalAt(hit);
            c=through(hit,rd,n,R,t);
            float focus=(R*hit).z-center.z;
            blur=abs(focus-1.2)*(.075+2.23*pull);
        }
    }
    float d=length(p-bead)*frameSize;
    float pop=bell((t-3.62)/.128)+.26*bell((t-4.2)/.24);
    c+=vec3(.02,.54,1.)*(.52+pop)*bell(d/3.13);
    c=mix(c,vec3(.17,.56,.82),1.-smoothstep(1.23,1.55,d));
    c+=vec3(1.,1.,1.)*(1.18+pop)*bell(d/1.11);
    c+=vec3(.30,.52,.86)*bell(d/6.)*pop;
    c+=dust(p*1.15+.17*pull,t,.52);
    vec2 size=textureSize(brand,0);
    vec2 u=(p-vec2(0.,.228+.055*pull))/.492*vec2(1.,size.x/size.y)+.5;
    float text=pulse(1.57,2.56,3.94,4.47,t);
    if(max(abs(u.x-.5),abs(u.y-.5))<.5){
        float a=textureLod(brand,u,log2(size.x/(res.y*.492))-.71+3.3*(1.-text)).r*text;
        c=mix(c,vec3(.959,.98,.969),a);
        blur=mix(blur,.12,fade(.001,.054,a));
    }
    c=mix(c,vec3(.76,1.01,1.07),fade(4.675,4.82,t));
    outColor=vec4(c,blur);
}
