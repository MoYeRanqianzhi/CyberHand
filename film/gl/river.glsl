// Successive paper planes are registered at a 1920 x 1080 reference
// exposure. Moving the pinhole, rather than scaling a single painting,
// gives the pine, shore, boat and four mountain ranges different parallax.
uniform sampler2D sky, peaks0, peaks1, peaks2, peaks3;
uniform sampler2D waves, shore, redSail, pine, brand, line, nib;
uniform vec4 lens;
const vec2 extent=vec2(1920,1080);
const vec2 origin=extent*.5;
float t, opening, finale;
vec2 p;

vec2 project(float depth){
    float z=depth*opening*(1.-finale);
    vec2 ray=rot(lens.w)*p;
    vec2 q=origin+(lens.xy-origin+ray*(lens.z-z*1080.))/(1.-z);
    // The last pull opens a broad expanse of unpainted silk at the
    // top of the scroll. Distant ridges recede further into the mist.
    float squeeze=mix(1.,.629,finale);
    q.y=(q.y-1080.)/squeeze+1080.;
    return q;
}

vec4 sheet(sampler2D face,vec2 q){
    vec2 st=q/extent;
    // A few millimetres of bleed outside the page protect the lake
    // while the lens is banking near the horizon.
    st.x=1.-abs(1.-abs(st.x));
    st.y=clamp(st.y,0.,1.);
    return texture(face,st,-.28);
}
float type(sampler2D letters,vec2 c,float width,float a){
    vec2 dim=textureSize(letters,0);
    vec2 coord=(p-c)/width*vec2(1.,dim.x/dim.y)+.5;
    if(max(abs(coord.x-.5),abs(coord.y-.5))>=.5)return 0.;
    return textureLod(letters,coord,log2(dim.x/(res.y*width))-.48+4.85*(1.-a)).r*a;
}

// Each goose has two articulated wings. Lift propagates from the shoulder
// to the wrist to the tips, with the flexible outer feathers lagging.
float flock(vec2 u){
    float coverage=0.;
    const vec4 formation[7]=vec4[](
        vec4(830,282,29,.18),vec4(911,206,36,2.37),vec4(989,239,22,1.4),
        vec4(788,225,16,4.6),vec4(1040,173,15,.82),vec4(1089,190,10,2.96),vec4(756,319,12,5.37));
    float life=fade(.14,.87,t);
    for(int i=0;i<7;i++){
        vec4 bird=formation[i];
        float o=bird.w;
        float k=t*(.54+bird.z*.013);
        vec2 at=bird.xy+vec2((k-1.61)*77.+141.*finale,14.*sin(.83*k+o)-7.*k);
        at.y+=42.*finale;
        vec2 q=rot(.134+.097*sin(k+o))*(u-at)/bird.z;
        if(any(greaterThan(abs(q),vec2(1.08,.91))))continue;
        float x=abs(q.x)*(1.+.087*sin(o+t));
        float phase=5.*t+o-.83*x;
        float height=-.77*x*(1.-.38*x)*cos(phase)-.28*sin(x*pi);
        float feather=.067*(1.-x)+.015;
        float aa=lens.z/res.y/bird.z;
        float wing=fade(feather+aa*.57,feather-aa*.65,abs(q.y-height)) * fade(1.,.73,x);
        float body=fade(.069+.5*aa,.05-.5*aa,length(q*vec2(.34,.94)));
        coverage=max(coverage,max(wing,body));
    }
    return coverage*life;
}

// Refract gold and red in the wave troughs. Their spatial frequency
// rises toward the horizon and their phase speed differs by wavelength.
vec3 swell(vec2 q){
    float depth=fade(612.,1086.,q.y);
    float h=1./(.36+depth*1.56);
    float r=q.y*.467*h;
    float fine=n2(vec2(q.x*.067+t*.72,q.y*.61+t*2.1));
    float chop=n2(vec2(q.x*.022-t*.37,q.y*.31+t*.9));
    float a=sin(r+chop*3.21+q.x*.013+t*1.93);
    float b=sin(q.y*.086+fine*.46+q.x*.012-t*1.54);
    float blend=(.29*a+.19*b+.89*chop+.51*fine-.7);
    return vec3((14.*blend+3.5*b),1.46*a+2.84*blend,blend)*(.44+depth);
}

vec4 skiff(vec2 q,float timeOnWater){
    // Hull and masts share the same rolling axis. Only the head of
    // the pennant and the soft parts of the sail catch gusts of wind.
    vec2 center=vec2(1178,864);
    q=center+rot(.012*sin(timeOnWater*2.7)+.005*sin(timeOnWater*4.47))*(q-center);
    q.y-=1.7*sin(timeOnWater*2.07)+.92*cos(timeOnWater*1.23);
    float pennant=fade(556.,538.,q.y)*fade(1180.,1102.,q.x);
    pennant+=fade(674.,655.,q.y)*fade(1079.,1039.,q.x)*fade(997.,1024.,q.x);
    q.y+=pennant*5.4*sin(timeOnWater*6.7+.087*q.x);
    float upright=fade(798.,604.,q.y);
    float luff=fade(1184.,1268.,q.x)*upright;
    q.x+=luff*(1.86*sin(q.y*.032+timeOnWater*2.73));
    vec4 obj=texture(redSail,q/extent,-.48);
    obj.rgb*=1.+.08*upright*sin(.051*q.x+.007*q.y+1.82*timeOnWater);
    obj.rgb+=vec3(.18,.096,.031)*bell((q.x-1260.+75.*cos(timeOnWater*1.2))/41.)*upright;
    return obj;
}

void main(){
    t=time-46.4;
    p=(uv-.5)*ar;
    opening=fade(.0,1.87,t);
    finale=fade(8.05,10.11,t);
    vec2 high=project(-.68);
    vec2 page=uv*extent;
    // Move a single sun along a continuous arc. The aperture changes
    // focal length while the lower sky stays pinned to the horizon.
    vec2 closeUp=(page-vec2(1462.,405.))*1.575+vec2(1220,310);
    vec2 skyAt=mix(high,closeUp,finale*fade(876.,604.,page.y));
    vec3 heaven=sheet(sky,skyAt).rgb;
    float tooth=.022*(n2(page*vec2(.63,2.31))-.5)+.029*(fb(page*.021)-.5);
    vec3 linen=mix(vec3(.841,.896,.859),vec3(1.,.976,.888),
                    fade(-.46,.31,p.x-.44*p.y+.12*sin(t*.45)))+tooth;
    float distanceToSun=length(skyAt-vec2(1220,310));
    heaven=mix(heaven,linen,finale*fade(864.,556.,page.y)*fade(91.,312.,distanceToSun));
    // Sunbeams shift behind the silhouettes as a low bank of vapour
    // moves across the backlit valley.
    float slant=high.x-.35*high.y;
    float rays=fb(vec2(slant*.029,t*.21));
    float sunspot=bell(distanceToSun/365.);
    heaven+=vec3(.156,.101,.03)*rays*sunspot*opening*(1.-finale);
    vec3 c=heaven;
    vec2 a=project(-.43), b=project(-.23), m=project(-.045), f=project(.064);
    vec4 rear=sheet(peaks0,a);
    vec4 wall=sheet(peaks1,b);
    vec4 jade=sheet(peaks2,m);
    vec4 front=sheet(peaks3,f);
    float twine=.035*(rays-.4)+.035*tooth;
    c=paint(c,rear);
    c=paint(c,wall);
    float mist=fb(b*vec2(.006,.025)+vec2(-.156*t,.06*t));
    float haze=bell((b.y-524.+111.*(mist-.52))/112.);
    c=mix(c,vec3(1.,.93,.764)+twine,haze*(.07+.53*mist)*opening);
    c=paint(c,jade);
    c+=vec3(.15,.096,.037)*opening*jade.a*rays*(.6+sunspot);
    c=paint(c,front);
    float flicker=bell((f.x+.3*f.y-800.-193.*sin(t*.78))/227.);
    float metal=fade(.06,.41,c.r-c.b)*fade(.22,.66,c.g);
    c+=gold*metal*opening*flicker*.91;
    float sheetCloud=fb(vec2(f.x*.004+t*.125,f.y*.024-t*.04));
    float drift=bell((f.y-652.+(sheetCloud-.5)*126.)/68.);
    c=mix(c,vec3(.97,.937,.802),opening*drift*(.12+.55*sheetCloud));
    // Sail downriver. The boat remains upright and uncompressed in the
    // final landscape, even as perspective tucks the banks below it.
    vec2 bank=project(.088);
    vec2 water=project(.13);
    vec2 ship=project(.152);
    float route=-243.+t*30.+32.*finale;
    ship.x-=route;
    ship.x=(ship.x-1178.)*(1.+.59*finale)+1178.;
    vec3 wave=swell(water);
    vec4 flecks=sheet(waves,water+wave.xy*.75);
    float lake=fade(645.,706.,water.y)*opening;
    vec3 lagoon=sheet(sky,water+vec2(0.,wave.y)).rgb;
    lagoon+=.056*wave.z;
    c=mix(c,lagoon,lake);
    c=paint(c,flecks*vec4(vec3(1.),lake));
    float blink=fade(.18,.59,wave.z)*bell((water.x-1220.)/221.);
    c+=vec3(1.,.78,.33)*blink*.65*lake;
    c=paint(c,sheet(shore,bank)*vec4(vec3(1.),opening));
    float bird=flock(project(-.044));
    c=mix(c,vec3(.027,.129,.158),bird);
    float reveal=fade(1.3,2.18,t);
    vec2 local=ship-vec2(1178,864);
    vec2 mirrored=vec2(ship.x,864.-local.y*1.44);
    mirrored+=vec2(2.7*wave.x,2.31*wave.y);
    vec4 reflection=skiff(mirrored,t);
    float body=fade(-2.,7.,local.y)*fade(228.,9.,local.y)*reveal;
    c=mix(c,reflection.rgb,reflection.a*body*sat(.31+.71*wave.z));
    // A pair of converging V-shaped wakes, clipped at the bow.
    float behind=174.-local.x;
    float trail=fade(-6.,31.,behind)*fade(955.,215.,behind);
    float wake=local.y-.097*behind+7.*wave.z+18.;
    float white=bell(wake/3.)+.44*bell((wake-12.)/1.7)+.21*bell((wake-27.)/1.5);
    c+=vec3(.61,.662,.52)*white*trail*reveal*sat(.52+.51*wave.z);
    c*=1.-.41*bell((local.y+1.4*wave.y)/5.8)*bell(local.x/151.)*reveal;
    vec4 boat=skiff(ship,t);
    c=mix(c,boat.rgb,boat.a*reveal);

    // Close foreground catches only the very latest light.
    vec2 apron=project(.358);
    apron.x+=3.03*sin(t*1.9+.012*apron.y)*fade(974.,531.,apron.y);
    vec4 needle=sheet(pine,apron);
    float near=fade(4.82,6.99,t)*needle.a;
    c=mix(c,needle.rgb,near);
    float blur=near*mix(8.,.39,fade(5.6,8.62,t));
    float rack=pulse(2.16,3.04,4.98,6.61,t);
    blur+=rack*(1.-boat.a)*2.45;
    c+=gold*opening*.27*dust(p,t,.65)*(1.-finale);
    float words=pulse(8.61,9.58,13.9,14.8,t);
    float sub=fade(9.12,9.96,t);
    vec2 pos=vec2(0.,-.198+.033*(1.-words));
    float alpha=type(brand,pos,.671+.017*(1.-words),words);
    float desc=type(line,vec2(0.,-.055+.021*(1.-sub)),.423,sub);
    c=mix(c,vec3(.029,.137,.172),alpha);
    c=mix(c,vec3(.068,.184,.196),desc);
    float enter=fade(8.47,9.43,t);
    vec2 spot=vec2(-.032+.64*sq(1.-enter),-.421+.36*sq(1.-enter)+.0034*sin(2.*t));
    float k=.00411+.00082*(1.-enter);
    vec2 sprite=((p-spot)/k+vec2(8,7))/vec2(34,39);
    vec4 pt=texture(nib,sprite,-.5);
    pt*=fade(.52,.499,max(abs(sprite.x-.5),abs(sprite.y-.5)));
    c=premult(c,pt*enter);
    float tap=bell((t-9.47)/.135);
    c+=vec3(.19,.58,.93)*tap*bell(length(p-spot)/.015);
    outColor=vec4(c,blur);
}
